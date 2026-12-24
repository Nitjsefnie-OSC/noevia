//! Two-factor sign-in with a time-based one-time code (TOTP, RFC 6238: HMAC-SHA1, 6 digits, 30 s
//! steps, the setup every authenticator app understands), with one-time recovery codes.
//!
//! Where it lives: the account's own folder holds `account-mfa.json` (nothing else reads or writes
//! it). The authenticator secret is sealed with the server's credential-encryption key, bound to the
//! account (`enc:v2`, AAD `noevia:user:<id>`, the same envelope every other stored credential
//! uses), so a copied file does not open for another account. Recovery codes are stored only as
//! HMAC-SHA256 digests keyed from that same server key; a leaked file alone cannot be searched.
//!
//! Routes (browser sessions only):
//! - `GET  /api/auth/mfa`          state: `{enabled, pending, recoveryRemaining, enabledAt}`
//! - `POST /api/auth/mfa/enroll`   a fresh secret + `otpauth://` URI (the page renders the QR); not yet on
//! - `POST /api/auth/mfa/confirm`  `{code}` proves the app works, turns it on, returns the recovery codes ONCE
//! - `POST /api/auth/mfa/disable`  `{code}` (a current code or a recovery code) turns it off
//! - `POST /api/auth/login/mfa`    signed out: `{mfaToken, code}` finishes a password sign-in
//!
//! Password sign-in on an account with two-factor on answers `200 {mfaRequired, mfaToken, methods}`
//! and issues no session; `mfaToken` is a five-minute challenge (the `challenges` table, kind
//! `mfa`) that only `POST /api/auth/login/mfa` accepts. Passkey sign-in is unchanged (a passkey is
//! already two factors: the device and the user verification it requires).
//!
//! Checks: a code is compared in constant time against the steps -1, 0 and +1 (all three always
//! computed); a step at or below the last accepted one is refused (a code works once, even inside
//! its window); every attempt is rate-limited per account and per address; a recovery code works
//! once. State changes happen inside the one IMMEDIATE writer transaction, so two requests cannot
//! both spend the same code.

use crate::framing_preferences::{ensure_workspace, refusal};
use crate::users::{self, audit};
use crate::util;
use crate::{files, Account, Fault, Handled, Outcome, Reply, Request};
use hmac::{Hmac, Mac};
use js_json::JValue;
use serde::{Deserialize, Serialize};
use server_auth::secrets::SecretKeys;
use server_auth::{Credential, Identity};
use server_store::rusqlite::types::Value;
use server_store::{RustAuth, StoreError};
use sha1::Sha1;
use std::path::Path;
use subtle::ConstantTimeEq;

pub const STATUS_PATH: &str = "/api/auth/mfa";
pub const LOGIN_PATH: &str = "/api/auth/login/mfa";
const FILE: &str = "account-mfa.json";
/// RFC 6238's step.
const STEP_MS: i64 = 30_000;
/// How long an enrolment (secret shown, code not yet confirmed) stays valid.
const PENDING_MS: i64 = 10 * 60 * 1000;
/// Recovery codes made at confirmation.
pub const RECOVERY_CODES: usize = 10;
/// Wrong or right, attempts per account per window (the password sign-in's own limit).
const ATTEMPTS_PER_ACCOUNT: u64 = 5;
/// Attempts per client address per window, across accounts.
const ATTEMPTS_PER_ADDRESS: u64 = 60;
const ISSUER: &str = "Noevia";
const KIND: &str = "mfa";
const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Pending {
    secret: String,
    created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Recovery {
    /// Hex HMAC-SHA256 of the normalised code.
    h: String,
    /// When it was spent; absent while unused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    used_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Record {
    #[serde(default)]
    enabled: bool,
    /// `enc:v2` sealed base32 secret (empty until enabled).
    #[serde(default)]
    secret: String,
    #[serde(default)]
    enabled_at: i64,
    /// The last accepted TOTP step; a code at or below it is a replay.
    #[serde(default)]
    last_step: i64,
    #[serde(default)]
    recovery: Vec<Recovery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<Pending>,
}

enum Stored {
    Absent,
    Record(Record),
    Unreadable,
}

fn load(dir: &Path) -> Stored {
    match std::fs::read_to_string(dir.join(FILE)) {
        Ok(text) => match serde_json::from_str::<Record>(&text) {
            Ok(r) => Stored::Record(r),
            Err(_) => Stored::Unreadable,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Stored::Absent,
        Err(_) => Stored::Unreadable,
    }
}

/// Writes the record beside itself, then renames it over the file (never a torn file), readable by the server user
/// only. It is a file nothing else reads or writes, so it is not on the store's shared-file list (that list sits in
/// a crate the model-manager image pins).
fn save(dir: &Path, rec: &Record, _switch: RustAuth) -> Result<(), Fault> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let text = serde_json::to_string(rec).map_err(|_| Fault::Internal)?;
    let tmp = dir.join(format!(".{FILE}.tmp"));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|_| Fault::Internal)?;
    f.write_all(text.as_bytes()).map_err(|_| Fault::Internal)?;
    f.sync_all().map_err(|_| Fault::Internal)?;
    std::fs::rename(&tmp, dir.join(FILE)).map_err(|_| Fault::Internal)
}

/// Removes the record; already gone is fine.
fn remove(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(dir.join(FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether the account has two-factor on. A file that exists but cannot be read is never "off".
pub(crate) fn is_enabled(acct: &Account, user_id: &str) -> Result<bool, Fault> {
    let dir = files::user_dir(acct, user_id)?;
    match load(&dir) {
        Stored::Absent => Ok(false),
        Stored::Record(r) => Ok(r.enabled),
        Stored::Unreadable => Err(Fault::Unavailable),
    }
}

/// An account's recovery completed (an administrator's link, the owner's own proof): the lost
/// device is exactly why, so two-factor is reset with the password and the passkeys.
pub(crate) fn clear(acct: &Account, user_id: &str) {
    if let Ok(dir) = files::user_dir(acct, user_id) {
        let _ = remove(&dir);
    }
}

// ---- TOTP ----------------------------------------------------------------------------------

/// RFC 4226 HOTP, 6 digits.
fn hotp(secret: &[u8], counter: u64) -> u32 {
    let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(secret) else {
        return 0;
    };
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest.last().copied().unwrap_or(0) & 0x0f);
    let byte = |i: usize| u32::from(digest.get(offset + i).copied().unwrap_or(0));
    let bin = ((byte(0) & 0x7f) << 24) | (byte(1) << 16) | (byte(2) << 8) | byte(3);
    bin % 1_000_000
}

/// The code for TOTP step `step` (`now_ms / 30000`).
pub fn totp_code(secret: &[u8], step: u64) -> String {
    format!("{:06}", hotp(secret, step))
}

/// A code the user typed: digits only, six of them (spaces and dashes are what people paste).
fn clean_totp_input(code: &str) -> Option<String> {
    let digits: String = code.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// The accepted step for `code` at `now_ms`, within ±1 step and strictly after `last_step`.
/// All three candidate codes are always computed and compared in constant time.
pub fn verify_totp(secret: &[u8], code: &str, now_ms: i64, last_step: i64) -> Option<i64> {
    let code = clean_totp_input(code)?;
    let step = now_ms.div_euclid(STEP_MS);
    let mut hit: i64 = -1;
    for s in [step - 1, step, step + 1] {
        let Ok(counter) = u64::try_from(s) else {
            continue;
        };
        let expected = totp_code(secret, counter);
        if bool::from(expected.as_bytes().ct_eq(code.as_bytes())) {
            hit = hit.max(s);
        }
    }
    (hit >= 0 && hit > last_step).then_some(hit)
}

pub fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = usize::try_from((acc >> bits) & 31).unwrap_or(0);
            out.push(char::from(B32.get(idx).copied().unwrap_or(b'A')));
        }
        acc &= (1 << bits) - 1;
    }
    if bits > 0 {
        let idx = usize::try_from((acc << (5 - bits)) & 31).unwrap_or(0);
        out.push(char::from(B32.get(idx).copied().unwrap_or(b'A')));
    }
    out
}

pub fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes().filter(|b| *b != b'=' && *b != b' ') {
        let v = u32::try_from(B32.iter().position(|a| *a == c.to_ascii_uppercase())?).ok()?;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((acc >> bits) & 0xff).ok()?);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `otpauth://` URI authenticator apps scan (Google Authenticator key-URI format).
pub fn otpauth_uri(account: &str, secret_b32: &str) -> String {
    format!(
        "otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits=6&period=30",
        pct(ISSUER),
        pct(account),
        secret_b32,
        pct(ISSUER)
    )
}

// ---- recovery codes ------------------------------------------------------------------------

/// `xxxxx-xxxxx` from 50 random bits of the base32 alphabet, lower case.
fn new_recovery_code() -> String {
    let raw = util::random_bytes(7);
    let text = base32_encode(&raw).to_lowercase();
    let body: String = text.chars().take(10).collect();
    let (a, b) = body.split_at(5.min(body.len()));
    format!("{a}-{b}")
}

fn normalise_recovery(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

fn recovery_looks_valid(norm: &str) -> bool {
    norm.len() == 10 && norm.bytes().all(|b| B32.contains(&b.to_ascii_uppercase()))
}

fn hmac_hex(key: &[u8], parts: &[&[u8]]) -> String {
    let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(key) else {
        return String::new();
    };
    for p in parts {
        mac.update(p);
    }
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Digest keys for recovery codes: derived from the current server key and, while a rotation is
/// pending, the retired one (so codes made before the rotation still match).
fn recovery_keys(keys: &SecretKeys) -> Vec<Vec<u8>> {
    let derive = |k: &[u8]| -> Vec<u8> {
        let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(k) else {
            return Vec::new();
        };
        mac.update(b"noevia:mfa:recovery:v1");
        mac.finalize().into_bytes().to_vec()
    };
    let (current, previous) = keys.derive_with(derive);
    let mut out = vec![current];
    out.extend(previous);
    out
}

fn recovery_digest(key: &[u8], user_id: &str, norm: &str) -> String {
    hmac_hex(key, &[user_id.as_bytes(), b"|", norm.as_bytes()])
}

/// The unused recovery code `norm` matches, if any: every stored digest is compared (constant
/// time per comparison, no early exit) under every digest key.
fn match_recovery(rec: &Record, keys: &SecretKeys, user_id: &str, norm: &str) -> Option<usize> {
    if !recovery_looks_valid(norm) {
        return None;
    }
    let dks = recovery_keys(keys);
    let candidates: Vec<String> = dks
        .iter()
        .map(|k| recovery_digest(k, user_id, norm))
        .collect();
    let mut found: Option<usize> = None;
    for (i, r) in rec.recovery.iter().enumerate() {
        let mut eq = false;
        for c in &candidates {
            eq |= bool::from(c.as_bytes().ct_eq(r.h.as_bytes()));
        }
        if eq && r.used_at.is_none() {
            found = Some(i);
        }
    }
    found
}

// ---- sealing -------------------------------------------------------------------------------

fn seal_secret(keys: &SecretKeys, user_id: &str, secret_b32: &str) -> Result<String, Fault> {
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&util::random_bytes(12));
    keys.seal(secret_b32, Some(user_id), &nonce)
        .map_err(|_| Fault::Internal)
}

/// The raw secret behind a stored envelope; `None` for anything that is not an `enc:v2` value for
/// this account (a plaintext secret written into the file by hand is refused, never trusted).
fn open_secret(
    keys: &SecretKeys,
    user_id: &str,
    stored: &str,
) -> Option<zeroize::Zeroizing<Vec<u8>>> {
    if !stored.starts_with("enc:v2:") {
        return None;
    }
    let (plain, _) = keys.open(stored, Some(user_id)).ok()?;
    base32_decode(&plain).map(zeroize::Zeroizing::new)
}

// ---- what a code proves --------------------------------------------------------------------

enum Spent {
    /// A TOTP code at this step.
    Totp(i64),
    /// The recovery code at this index.
    Recovery(usize),
}

/// Judge `code` against an enabled record (a TOTP code or a recovery code) without changing it.
fn judge(keys: &SecretKeys, user_id: &str, rec: &Record, code: &str, now: i64) -> Option<Spent> {
    if clean_totp_input(code).is_some() {
        let secret = open_secret(keys, user_id, &rec.secret)?;
        return verify_totp(&secret, code, now, rec.last_step).map(Spent::Totp);
    }
    match_recovery(rec, keys, user_id, &normalise_recovery(code)).map(Spent::Recovery)
}

fn apply(rec: &mut Record, spent: &Spent, now: i64) {
    match spent {
        Spent::Totp(step) => rec.last_step = *step,
        Spent::Recovery(i) => {
            if let Some(r) = rec.recovery.get_mut(*i) {
                r.used_at = Some(now);
            }
        }
    }
}

// ---- rate limits ---------------------------------------------------------------------------

fn limited(acct: &Account, key: &str, limit: u64, now: i64) -> Result<bool, Fault> {
    Ok(acct.rate.lock().map_err(|_| Fault::Internal)?.limited(
        key,
        limit,
        crate::open::LOGIN_WINDOW_MS,
        now,
    ))
}

fn clear_limit(acct: &Account, key: &str) {
    if let Ok(mut rate) = acct.rate.lock() {
        rate.clear(key);
    }
}

fn too_many() -> Outcome {
    Reply::error(429, "Too many attempts. Try again in a few minutes.").into()
}

// ---- replies -------------------------------------------------------------------------------

fn state_json(rec: Option<&Record>) -> JValue {
    let remaining = rec.map_or(0, |r| {
        r.recovery.iter().filter(|c| c.used_at.is_none()).count()
    });
    JValue::obj([
        ("enabled", JValue::from(rec.is_some_and(|r| r.enabled))),
        (
            "pending",
            JValue::from(rec.is_some_and(|r| !r.enabled && r.pending.is_some())),
        ),
        (
            "recoveryRemaining",
            JValue::from(i64::try_from(remaining).unwrap_or(0)),
        ),
        (
            "enabledAt",
            match rec {
                Some(r) if r.enabled => JValue::from(r.enabled_at),
                _ => JValue::Null,
            },
        ),
    ])
}

fn bad_code() -> Outcome {
    Reply::error(400, "That code is not right.").into()
}

fn store_fault(f: Fault) -> StoreError {
    match f {
        Fault::Unavailable => StoreError::NotReady("mfa".into()),
        _ => StoreError::Sqlite("mfa".into()),
    }
}

// ---- authenticated routes ------------------------------------------------------------------

pub(crate) fn handle(
    acct: &Account,
    req: &Request,
    authn: &Identity,
    current_time: &dyn Fn() -> i64,
) -> Result<Option<Outcome>, Fault> {
    let (p, m) = (req.path.as_str(), req.method.as_str());
    let want = match p {
        STATUS_PATH => "GET",
        "/api/auth/mfa/enroll" | "/api/auth/mfa/confirm" | "/api/auth/mfa/disable" => "POST",
        _ => return Ok(None),
    };
    if m != want {
        let mut reply = Reply::error(405, "method not allowed");
        reply.headers.push(("Allow".into(), want.into()));
        return Ok(Some(reply.into()));
    }
    // Managing sign-in factors needs the browser session itself, like passkeys and app passwords.
    if !matches!(authn.credential, Credential::Session { .. }) {
        return Ok(Some(refusal(server_auth::identity::Refusal::BrowserOnly)));
    }
    let uid = authn.user.id.clone();
    let dir = files::user_dir(acct, &uid)?;
    if m == "GET" {
        return Ok(Some(match load(&dir) {
            Stored::Absent => Reply::json(200, &state_json(None)).into(),
            Stored::Record(r) => Reply::json(200, &state_json(Some(&r))).into(),
            Stored::Unreadable => return Err(Fault::Unavailable),
        }));
    }
    let keys = acct.mfa_keys()?;
    let now = current_time();
    let body = crate::read_object(req)?;
    let code = util::js_string_or(body.get("code"), "")?;
    let attempt_key = format!("mfa-verify:{uid}");
    let needs_code = p != "/api/auth/mfa/enroll";
    if needs_code
        && (limited(
            acct,
            &format!("mfa-ip:{}", acct.limit_address(req)),
            ATTEMPTS_PER_ADDRESS,
            now,
        )? || limited(acct, &attempt_key, ATTEMPTS_PER_ACCOUNT, now)?)
    {
        return Ok(Some(too_many()));
    }
    let inner = acct.writer.write(|tx| {
        let reader = tx.reader();
        let current = match acct
            .auth
            .gate_in(&reader, &req.creds, &req.path, current_time())?
        {
            Ok(current) if current.user.id == uid => current,
            Ok(_) => return Ok(Ok(refusal(server_auth::identity::Refusal::Unauthorized))),
            Err(why) => return Ok(Ok(refusal(why))),
        };
        if let Err(error) = ensure_workspace(acct, &current, &dir) {
            return Ok(Err(error));
        }
        let stored = load(&dir);
        let result = match p {
            "/api/auth/mfa/enroll" => enroll(acct, &keys, tx, &dir, authn, stored, now),
            "/api/auth/mfa/confirm" => confirm(acct, &keys, tx, &dir, &uid, stored, &code, now),
            _ => disable(&keys, tx, &dir, &uid, stored, &code, now),
        };
        Ok(result)
    })?;
    let out = inner?;
    if needs_code && matches!(&out, Outcome::Reply(r) if r.status == 200) {
        clear_limit(acct, &attempt_key);
    }
    Ok(Some(out))
}

fn enroll(
    acct: &Account,
    keys: &SecretKeys,
    tx: &server_store::WriteTx<'_>,
    dir: &Path,
    authn: &Identity,
    stored: Stored,
    now: i64,
) -> Handled {
    let mut rec = match stored {
        Stored::Unreadable => return Err(Fault::Unavailable),
        Stored::Record(r) if r.enabled => {
            return Ok(Reply::error(409, "Two-factor sign-in is already on.").into())
        }
        Stored::Record(r) => r,
        Stored::Absent => Record::default(),
    };
    let secret = zeroize::Zeroizing::new(util::random_bytes(20));
    let b32 = zeroize::Zeroizing::new(base32_encode(&secret));
    rec.pending = Some(Pending {
        secret: seal_secret(keys, &authn.user.id, &b32)?,
        created_at: now,
    });
    save(dir, &rec, acct.switch)?;
    audit(
        tx,
        "mfa.enroll",
        Some(&authn.user.id),
        Some(&authn.user.id),
        &JValue::obj::<&str>([]),
        now,
    )
    .map_err(Fault::from)?;
    Ok(Reply::json(
        200,
        &JValue::obj([
            ("secret", JValue::from(b32.as_str())),
            (
                "otpauthUri",
                JValue::from(otpauth_uri(&authn.user.username, &b32)),
            ),
            ("issuer", JValue::from(ISSUER)),
            ("account", JValue::from(authn.user.username.as_str())),
            ("algorithm", JValue::from("SHA1")),
            ("digits", JValue::from(6i64)),
            ("period", JValue::from(30i64)),
        ]),
    )
    .into())
}

#[allow(clippy::too_many_arguments)]
fn confirm(
    acct: &Account,
    keys: &SecretKeys,
    tx: &server_store::WriteTx<'_>,
    dir: &Path,
    uid: &str,
    stored: Stored,
    code: &str,
    now: i64,
) -> Handled {
    let mut rec = match stored {
        Stored::Unreadable => return Err(Fault::Unavailable),
        Stored::Record(r) if r.enabled => {
            return Ok(Reply::error(409, "Two-factor sign-in is already on.").into())
        }
        Stored::Record(r) => r,
        Stored::Absent => Record::default(),
    };
    let Some(pending) = rec.pending.clone() else {
        return Ok(Reply::error(409, "Start two-factor setup first.").into());
    };
    if now - pending.created_at > PENDING_MS {
        rec.pending = None;
        save(dir, &rec, acct.switch)?;
        return Ok(Reply::error(409, "That setup expired. Start again.").into());
    }
    let Some(secret) = open_secret(keys, uid, &pending.secret) else {
        return Err(Fault::Internal);
    };
    let Some(step) = verify_totp(&secret, code, now, rec.last_step) else {
        return Ok(bad_code());
    };
    let dks = recovery_keys(keys);
    let current_key = dks.first().ok_or(Fault::Internal)?;
    let mut codes = Vec::with_capacity(RECOVERY_CODES);
    let mut stored_codes = Vec::with_capacity(RECOVERY_CODES);
    for _ in 0..RECOVERY_CODES {
        let c = new_recovery_code();
        stored_codes.push(Recovery {
            h: recovery_digest(current_key, uid, &normalise_recovery(&c)),
            used_at: None,
        });
        codes.push(c);
    }
    rec.enabled = true;
    rec.secret = pending.secret;
    rec.pending = None;
    rec.enabled_at = now;
    rec.last_step = step;
    rec.recovery = stored_codes;
    save(dir, &rec, acct.switch)?;
    audit(
        tx,
        "mfa.enable",
        Some(uid),
        Some(uid),
        &JValue::obj::<&str>([]),
        now,
    )
    .map_err(Fault::from)?;
    Ok(Reply::json(
        200,
        &JValue::obj([
            ("enabled", JValue::from(true)),
            (
                "recoveryCodes",
                JValue::Arr(codes.into_iter().map(JValue::from).collect()),
            ),
        ]),
    )
    .into())
}

#[allow(clippy::too_many_arguments)]
fn disable(
    keys: &SecretKeys,
    tx: &server_store::WriteTx<'_>,
    dir: &Path,
    uid: &str,
    stored: Stored,
    code: &str,
    now: i64,
) -> Handled {
    let rec = match stored {
        Stored::Unreadable => return Err(Fault::Unavailable),
        Stored::Record(r) if r.enabled => r,
        _ => return Ok(Reply::error(409, "Two-factor sign-in is not on.").into()),
    };
    if code.trim().is_empty() {
        return Ok(
            Reply::error(400, "Enter a current code to turn two-factor sign-in off.").into(),
        );
    }
    if judge(keys, uid, &rec, code, now).is_none() {
        audit(
            tx,
            "mfa.disable.refused",
            Some(uid),
            Some(uid),
            &JValue::obj::<&str>([]),
            now,
        )
        .map_err(Fault::from)?;
        return Ok(bad_code());
    }
    remove(dir).map_err(|_| Fault::Internal)?;
    audit(
        tx,
        "mfa.disable",
        Some(uid),
        Some(uid),
        &JValue::obj::<&str>([]),
        now,
    )
    .map_err(Fault::from)?;
    Ok(Reply::json(200, &state_json(None)).into())
}

// ---- sign-in -------------------------------------------------------------------------------

/// A password was right for an account with two-factor on: no session, a five-minute challenge.
pub(crate) fn challenge(acct: &Account, user_id: &str, epoch: &Value, now: i64) -> Handled {
    let Value::Integer(epoch) = epoch else {
        return Ok(Reply::error(401, "sign-in failed").into());
    };
    match users::save_challenge(acct, Some(user_id), KIND, &epoch.to_string(), now)? {
        Ok(token) => Ok(Reply::json(
            200,
            &JValue::obj([
                ("mfaRequired", JValue::from(true)),
                ("mfaToken", JValue::from(token)),
                (
                    "methods",
                    JValue::Arr(vec![JValue::from("totp"), JValue::from("recovery")]),
                ),
            ]),
        )
        .into()),
        Err(()) => Ok(Reply::error(429, "try again later").into()),
    }
}

/// `POST /api/auth/login/mfa`: finish a password sign-in with a code from the app or a recovery code.
pub(crate) fn login(acct: &Account, req: &Request, body: &JValue, now: i64) -> Handled {
    let token = util::js_string_or(body.get("mfaToken"), "")?;
    let code = util::js_string_or(body.get("code"), "")?;
    if limited(
        acct,
        &format!("mfa-ip:{}", acct.limit_address(req)),
        ATTEMPTS_PER_ADDRESS,
        now,
    )? {
        return Ok(too_many());
    }
    let sign_in_failed = || -> Handled { Ok(Reply::error(401, "sign-in failed").into()) };
    let digest = util::digest(&token);
    let row = acct.writer.read(|r| {
        r.row(
            "SELECT user_id, challenge FROM challenges WHERE id_hash=?1 AND kind=?2 AND expires_at>?3",
            (&digest, KIND, now),
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
        )
    })?;
    let Some((Some(uid), epoch)) = row else {
        return sign_in_failed();
    };
    let Ok(epoch) = epoch.parse::<i64>() else {
        return sign_in_failed();
    };
    let attempt_key = format!("mfa-login:{uid}");
    if limited(acct, &attempt_key, ATTEMPTS_PER_ACCOUNT, now)? {
        return Ok(too_many());
    }
    let keys = acct.mfa_keys()?;
    let dir = files::user_dir(acct, &uid)?;
    let outcome = acct.writer.write(|tx| {
        // Another request may have spent the challenge while this one waited for the writer.
        let live = tx.reader().row(
            "SELECT 1 FROM challenges WHERE id_hash=?1 AND kind=?2 AND expires_at>?3",
            (&digest, KIND, now),
            |r| r.get::<_, i64>(0),
        )?;
        if live.is_none() {
            return Ok(Reply::error(401, "sign-in failed").into());
        }
        let mut rec = match load(&dir) {
            Stored::Record(r) if r.enabled => r,
            _ => return Ok(Reply::error(401, "sign-in failed").into()),
        };
        let Some(spent) = judge(&keys, &uid, &rec, &code, now) else {
            audit(
                tx,
                "mfa.login.refused",
                Some(&uid),
                Some(&uid),
                &JValue::obj::<&str>([]),
                now,
            )?;
            return Ok(bad_code());
        };
        let Some((user, issued)) =
            users::issue_session_if_current(acct, tx, req, &uid, &Value::Integer(epoch), now)
                .map_err(store_fault)?
        else {
            return Ok(Reply::error(401, "sign-in failed").into());
        };
        apply(&mut rec, &spent, now);
        save(&dir, &rec, acct.switch).map_err(store_fault)?;
        tx.execute("DELETE FROM challenges WHERE id_hash=?1", [&digest])?;
        let action = match spent {
            Spent::Totp(_) => "auth.mfa",
            Spent::Recovery(_) => "auth.mfa.recovery",
        };
        audit(
            tx,
            action,
            Some(&uid),
            Some(&uid),
            &req.seen(JValue::obj::<&str>([])),
            now,
        )?;
        Ok(crate::open::signed_in(200, user, issued))
    })?;
    if matches!(&outcome, Outcome::Reply(r) if r.status == 200) {
        clear_limit(acct, &attempt_key);
    }
    Ok(outcome)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// RFC 6238 Appendix B, SHA-1, secret "12345678901234567890" (8 digits there; the low six here).
    const RFC: &[u8] = b"12345678901234567890";

    #[test]
    fn matches_the_rfc_6238_vectors() {
        for (t, eight) in [
            (59u64, "94287082"),
            (1_111_111_109, "07081804"),
            (1_111_111_111, "14050471"),
            (1_234_567_890, "89005924"),
            (2_000_000_000, "69279037"),
            (20_000_000_000, "65353130"),
        ] {
            assert_eq!(totp_code(RFC, t / 30), eight[2..], "t={t}");
        }
    }

    #[test]
    fn base32_round_trips_and_matches_the_standard_vector() {
        assert_eq!(base32_encode(b"foobar"), "MZXW6YTBOI");
        assert_eq!(base32_decode("MZXW6YTBOI").unwrap(), b"foobar");
        let raw: Vec<u8> = (0u8..20).collect();
        assert_eq!(base32_decode(&base32_encode(&raw)).unwrap(), raw);
        assert!(base32_decode("not base32!").is_none());
    }

    #[test]
    fn the_window_is_one_step_either_side_and_a_step_works_once() {
        let now = 1_700_000_000_000i64;
        let step = now / STEP_MS;
        let at = |s: i64| totp_code(RFC, u64::try_from(s).unwrap());
        assert_eq!(verify_totp(RFC, &at(step), now, 0), Some(step));
        assert_eq!(verify_totp(RFC, &at(step - 1), now, 0), Some(step - 1));
        assert_eq!(verify_totp(RFC, &at(step + 1), now, 0), Some(step + 1));
        assert_eq!(verify_totp(RFC, &at(step - 2), now, 0), None);
        assert_eq!(verify_totp(RFC, &at(step + 2), now, 0), None);
        // Replay: the same step again, or an older one after a newer was used.
        assert_eq!(verify_totp(RFC, &at(step), now, step), None);
        assert_eq!(verify_totp(RFC, &at(step - 1), now, step), None);
        // Spaces from a pasted "123 456" are fine; anything else is not a code.
        let spaced = format!("{} {}", &at(step)[..3], &at(step)[3..]);
        assert_eq!(verify_totp(RFC, &spaced, now, 0), Some(step));
        for junk in ["", "12345", "1234567", "abcdef", "12345a"] {
            assert_eq!(verify_totp(RFC, junk, now, 0), None, "{junk}");
        }
    }

    #[test]
    fn otpauth_uri_is_the_key_uri_apps_scan() {
        assert_eq!(
            otpauth_uri("a b@x", "JBSWY3DPEHPK3PXP"),
            "otpauth://totp/Noevia:a%20b%40x?secret=JBSWY3DPEHPK3PXP&issuer=Noevia&algorithm=SHA1&digits=6&period=30"
        );
    }

    fn keys(byte: u8) -> SecretKeys {
        SecretKeys::from_existing_bytes(zeroize::Zeroizing::new(vec![byte; 32]), None).unwrap()
    }

    #[test]
    fn the_secret_is_sealed_to_the_account_and_a_plaintext_value_is_never_trusted() {
        let k = keys(7);
        let sealed = seal_secret(
            &k,
            "11111111-1111-4111-8111-111111111111",
            "JBSWY3DPEHPK3PXP",
        )
        .unwrap();
        assert!(sealed.starts_with("enc:v2:") && !sealed.contains("JBSWY3DPEHPK3PXP"));
        let opened = open_secret(&k, "11111111-1111-4111-8111-111111111111", &sealed).unwrap();
        assert_eq!(base32_decode("JBSWY3DPEHPK3PXP").unwrap(), opened.to_vec());
        // Copied to another account, opened under another server key, or written by hand in the clear: refused.
        assert!(open_secret(&k, "22222222-2222-4222-8222-222222222222", &sealed).is_none());
        assert!(open_secret(&keys(8), "11111111-1111-4111-8111-111111111111", &sealed).is_none());
        assert!(open_secret(
            &k,
            "11111111-1111-4111-8111-111111111111",
            "JBSWY3DPEHPK3PXP"
        )
        .is_none());
    }

    #[test]
    fn recovery_digests_depend_on_the_server_key_and_the_account() {
        let (a, b) = (keys(1), keys(2));
        let uid = "11111111-1111-4111-8111-111111111111";
        let dk = |k: &SecretKeys| recovery_keys(k).remove(0);
        let d = recovery_digest(&dk(&a), uid, "abcdefghij");
        assert_eq!(d.len(), 64);
        assert_ne!(d, recovery_digest(&dk(&b), uid, "abcdefghij"));
        assert_ne!(
            d,
            recovery_digest(
                &dk(&a),
                "22222222-2222-4222-8222-222222222222",
                "abcdefghij"
            )
        );
        let rec = Record {
            enabled: true,
            recovery: vec![Recovery {
                h: d,
                used_at: None,
            }],
            ..Record::default()
        };
        assert_eq!(match_recovery(&rec, &a, uid, "abcdefghij"), Some(0));
        assert_eq!(match_recovery(&rec, &a, uid, "abcdefghik"), None);
        assert_eq!(match_recovery(&rec, &b, uid, "abcdefghij"), None);
        let spent = Record {
            recovery: vec![Recovery {
                h: rec.recovery[0].h.clone(),
                used_at: Some(1),
            }],
            ..rec
        };
        assert_eq!(
            match_recovery(&spent, &a, uid, "abcdefghij"),
            None,
            "a spent code never matches"
        );
    }

    #[test]
    fn recovery_codes_have_the_shape_and_normalise() {
        let c = new_recovery_code();
        assert_eq!(c.len(), 11, "{c}");
        assert_eq!(c.as_bytes()[5], b'-');
        assert!(recovery_looks_valid(&normalise_recovery(&c)));
        assert_eq!(normalise_recovery(" AbCdE-fGhIj "), "abcdefghij");
        assert!(!recovery_looks_valid("short"));
    }
}
