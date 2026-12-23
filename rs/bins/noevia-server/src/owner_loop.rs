//! Owner-account loop — Slice 1 (default-off; Spec v2.1 + v2.2 + v2.3 N1).
//!
//! Responsibilities in Slice 1:
//! - Ephemeral per-start Ed25519 signing seed handoff over an inherited read-only pipe FD
//!   (`NOEVIA_OWNER_LOOP_SIGNING_KEY_FD`, never env/argv/files/logs, closed immediately after read).
//!   Node Core receives only the public verifying key (`NOEVIA_OWNER_LOOP_VERIFY_KEY_FD`).
//! - Strip any client-supplied `x-noevia-owner-loop*` header on forwarded and relayed traffic
//!   (AT-1) and refuse public access to `/internal/owner-loop*` (AT-45).
//! - Positive enable marker (`<state_dir>/enabled`, outside `UI_DATA_DIR`/backups; mode 0600 is
//!   hygiene only — same-UID processes in the container are not separated by file modes, Spec v2.2)
//!   created ONLY by an explicit CSRF-protected browser admin-session action (AT-44).
//! - Sticky off-flag (`<state_dir>/off`, unified JSON format, `O_NOFOLLOW`, any error other than
//!   `ENOENT` treated as off, cleared ONLY by an explicit CSRF-protected browser admin-session
//!   action). `NOEVIA_OWNER_LOOP_STATE_DIR` has NO default when `NOEVIA_OWNER_LOOP=1` and must be
//!   mounted on a dedicated named volume outside `UI_DATA_DIR` / offsite backups (writable by the
//!   web UID in every profile) so the sticky off-flag survives container recreates (F1, AT-31).
//! - Zero model calls or runner execution in Slice 1.

use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use ed25519_dalek::{Signer, SigningKey};
use nix::errno::Errno;
use nix::fcntl::{open, OFlag};
use nix::sys::stat::{fstat, Mode, SFlag};
use rand_core::{OsRng, RngCore};
use serde_json::{json, Value};
use server_auth::{Credential, Role};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::loop_window::{Zone, ZoneError, BACKUP_ZONE_ENV};
use crate::{identity, reply, App};

pub const SWITCH_ENV: &str = "NOEVIA_OWNER_LOOP";
pub const USER_ENV: &str = "NOEVIA_OWNER_LOOP_USER";
pub const STATE_DIR_ENV: &str = "NOEVIA_OWNER_LOOP_STATE_DIR";

pub const OWNER_LOOP_SIGNING_KEY_FD_ENV: &str = "NOEVIA_OWNER_LOOP_SIGNING_KEY_FD";
pub const OWNER_LOOP_SIGNING_KEY_ENV: &str = "NOEVIA_OWNER_LOOP_SIGNING_KEY";
pub const OWNER_LOOP_SIGNING_KEY_FILE_ENV: &str = "NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE";
pub const OWNER_LOOP_VERIFY_KEY_FD_ENV: &str = "NOEVIA_OWNER_LOOP_VERIFY_KEY_FD";
pub const OWNER_LOOP_VERIFY_KEY_ENV: &str = "NOEVIA_OWNER_LOOP_VERIFY_KEY";
pub const OWNER_LOOP_VERIFY_KEY_FILE_ENV: &str = "NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE";
// Legacy symmetric secret names: forbidden and scrubbed on boot (never accepted).
pub const OWNER_LOOP_SECRET_FD_ENV: &str = "NOEVIA_OWNER_LOOP_SECRET_FD";
pub const OWNER_LOOP_SECRET_ENV: &str = "NOEVIA_OWNER_LOOP_SECRET";
pub const OWNER_LOOP_SECRET_FILE_ENV: &str = "NOEVIA_OWNER_LOOP_SECRET_FILE";

pub const ALL_OWNER_LOOP_KEY_ENVS: &[&str] = &[
    OWNER_LOOP_SIGNING_KEY_FD_ENV,
    OWNER_LOOP_SIGNING_KEY_ENV,
    OWNER_LOOP_SIGNING_KEY_FILE_ENV,
    OWNER_LOOP_VERIFY_KEY_FD_ENV,
    OWNER_LOOP_VERIFY_KEY_ENV,
    OWNER_LOOP_VERIFY_KEY_FILE_ENV,
    OWNER_LOOP_SECRET_FD_ENV,
    OWNER_LOOP_SECRET_ENV,
    OWNER_LOOP_SECRET_FILE_ENV,
];

const FORBIDDEN_FRONT_KEY_ENVS: &[&str] = &[
    OWNER_LOOP_SIGNING_KEY_ENV,
    OWNER_LOOP_SIGNING_KEY_FILE_ENV,
    OWNER_LOOP_VERIFY_KEY_ENV,
    OWNER_LOOP_VERIFY_KEY_FILE_ENV,
    OWNER_LOOP_VERIFY_KEY_FD_ENV,
    OWNER_LOOP_SECRET_ENV,
    OWNER_LOOP_SECRET_FILE_ENV,
    OWNER_LOOP_SECRET_FD_ENV,
];

const SIBLING_FD_ENVS: &[&str] = &[
    OWNER_LOOP_SIGNING_KEY_FD_ENV,
    OWNER_LOOP_VERIFY_KEY_FD_ENV,
    OWNER_LOOP_SECRET_FD_ENV,
];

pub const HEADER_PREFIX: &str = "x-noevia-owner-loop";
pub const CAP_HEADER: &str = "x-noevia-owner-loop-cap";
pub const CAP_DOMAIN: &str = "noevia-owner-loop-cap-v1";
pub const CAP_TTL_MS: u64 = 30_000;
pub const MAX_BODY_BYTES: usize = 16 * 1024;
pub const TURN_PATH: &str = "/internal/owner-loop/turn";
pub const INTERNAL_PREFIX: &str = "/internal/owner-loop";
pub const ADMIN_PREFIX: &str = "/api/admin/agents/owner-loop";

const MAX_MARKER_BYTES: u64 = 4096;
const MAX_OFF_BYTES: u64 = 4096;
const MIN_EPOCH_MS_13_DIGITS: u64 = 1_000_000_000_000;
const MAX_EPOCH_MS_15_DIGITS: u64 = 999_999_999_999_999;

/// Closed reason-code enum shared with Core (`core/server/owner-loop.cjs`, Spec §7/§9).
pub const REASON_DISABLED: &str = "disabled";
pub const REASON_NOT_ENABLED: &str = "not-enabled";
pub const REASON_OFF: &str = "off";
pub const REASON_ACCOUNT: &str = "account";
pub const REASON_SECRET: &str = "secret";
pub const REASON_UNTRUSTED_PROCESS: &str = "untrusted-process";
pub const REASON_CONFIG: &str = "config";

const VALID_REASONS: &[&str] = &[
    REASON_DISABLED,
    REASON_NOT_ENABLED,
    REASON_OFF,
    REASON_SECRET,
    REASON_ACCOUNT,
    REASON_UNTRUSTED_PROCESS,
    "not-local",
    "model-changed",
    "no-model",
    "gate-busy",
    "maintenance",
    "held",
    "quiet-window",
    "mark",
    "name-collision",
    "write-refused",
    "bad-tool-call",
    "bad-output",
    "budget",
    "diary-off",
    "bad-request",
    REASON_CONFIG,
    "internal",
    "not-implemented",
    "ledger",
    "max-per-day",
    "min-spacing",
];

/// Maps any raw string onto the closed reason-code enum; unknown values become `"off"` (F6).
pub fn parse_reason_code(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    VALID_REASONS
        .iter()
        .copied()
        .find(|code| *code == trimmed)
        .unwrap_or(REASON_OFF)
}

/// Removes every `x-noevia-owner-loop*` header (case-insensitive) from `headers`.
/// Called on all client-facing forwarded and relayed traffic so a client-supplied marker header
/// can never reach Core on `/internal/chat/turn` or any other path (AT-1).
pub fn strip_owner_loop_headers(headers: &mut HeaderMap) {
    let to_remove: Vec<HeaderName> = headers
        .keys()
        .filter(|name| {
            name.as_str()
                .to_ascii_lowercase()
                .starts_with(HEADER_PREFIX)
        })
        .cloned()
        .collect();
    for name in to_remove {
        headers.remove(name);
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_ascii_lower(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let Some(&b) = bytes.get(i) else { break };
        if b == b'%' {
            if let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(v1), Some(v2)) = (hex_val(h1), hex_val(h2)) {
                    let decoded = (v1 << 4) | v2;
                    if decoded.is_ascii() {
                        out.push((decoded as char).to_ascii_lowercase());
                        i += 3;
                        continue;
                    }
                }
            }
        }
        out.push((b as char).to_ascii_lowercase());
        i += 1;
    }
    out
}

fn collapse_slashes_and_dots(path: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = segs.pop();
            }
            other => segs.push(other),
        }
    }
    format!("/{}", segs.join("/"))
}

/// True for any `/internal/owner-loop` path (including double-slash, dot-segment, and
/// percent-encoded variants) that must never be reachable from the public listener (AT-1/AT-45/F7).
pub fn is_internal_path(path: &str) -> bool {
    let check = |p: &str| {
        p == INTERNAL_PREFIX
            || p.strip_prefix(INTERNAL_PREFIX)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    if check(path) {
        return true;
    }
    let decoded = percent_decode_ascii_lower(path);
    let collapsed = collapse_slashes_and_dots(&decoded);
    check(&decoded) || check(&collapsed)
}

/// True for `/api/admin/agents/owner-loop` and its sub-paths.
pub fn owns(path: &str) -> bool {
    path == ADMIN_PREFIX
        || path
            .strip_prefix(ADMIN_PREFIX)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// True when Code is configured in local spawn mode (`CODE_HARNESS_COMMAND` set without
/// `CODE_HARNESS_ENDPOINT`). Refused when `NOEVIA_OWNER_LOOP=1`, even with
/// `NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1` (Spec §1.4 item 5, AT-3).
pub fn is_code_spawn_mode(get: &impl Fn(&str) -> Option<String>) -> bool {
    let cmd = get("CODE_HARNESS_COMMAND").unwrap_or_default();
    let endpoint = get("CODE_HARNESS_ENDPOINT").unwrap_or_default();
    !cmd.trim().is_empty() && endpoint.trim().is_empty()
}

fn lower_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(b & 0x0f), 16).unwrap_or('0'));
    }
    out
}

fn is_lower_hex_n(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Parses an exact 64-character lowercase hex Ed25519 private seed into a `SigningKey`,
/// zeroizing intermediate seed buffers and rejecting weak derived verifying keys.
pub fn parse_signing_key_hex(raw: &str) -> Result<SigningKey, &'static str> {
    if raw.len() != 64 {
        return Err(REASON_SECRET);
    }
    let bytes = raw.as_bytes();
    let mut seed = Zeroizing::new([0u8; 32]);
    for i in 0..32 {
        let hi = hex_nibble(*bytes.get(i * 2).ok_or(REASON_SECRET)?).ok_or(REASON_SECRET)?;
        let lo = hex_nibble(*bytes.get(i * 2 + 1).ok_or(REASON_SECRET)?).ok_or(REASON_SECRET)?;
        if let Some(slot) = seed.get_mut(i) {
            *slot = (hi << 4) | lo;
        }
    }
    let sk = SigningKey::from_bytes(&seed);
    if sk.verifying_key().is_weak() {
        return Err(REASON_SECRET);
    }
    Ok(sk)
}

fn read_exact_hex64_from_pipe(file: File) -> Result<SigningKey, &'static str> {
    let mut buf = Zeroizing::new(Vec::with_capacity(65));
    file.take(65)
        .read_to_end(&mut buf)
        .map_err(|_| REASON_SECRET)?;
    if buf.len() != 64 {
        return Err(REASON_SECRET);
    }
    let text =
        Zeroizing::new(String::from_utf8(std::mem::take(&mut *buf)).map_err(|_| REASON_SECRET)?);
    parse_signing_key_hex(&text)
}

fn parse_fd_number(raw: &str) -> Option<i32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<i32>().ok().filter(|&fd| fd >= 3)
}

fn close_all_sibling_fds(get: &impl Fn(&str) -> Option<String>) {
    let mut closed = Vec::with_capacity(SIBLING_FD_ENVS.len());
    for name in SIBLING_FD_ENVS {
        if let Some(fd) = get(name).as_deref().and_then(parse_fd_number) {
            if !closed.contains(&fd) {
                let _ = nix::unistd::close(fd);
                closed.push(fd);
            }
        }
    }
}

/// Consumes the ephemeral per-start Ed25519 private signing seed strictly from
/// `NOEVIA_OWNER_LOOP_SIGNING_KEY_FD`.
/// Pipe-only (Spec v2.4 B1, v2.5 C5, Option c C1):
/// - If any forbidden env/file/cross-role variable (`NOEVIA_OWNER_LOOP_SIGNING_KEY{,_FILE}`,
///   `NOEVIA_OWNER_LOOP_VERIFY_KEY{,_FILE,_FD}`, `NOEVIA_OWNER_LOOP_SECRET{,_FILE,_FD}`) is set,
///   unconditionally closes any valid numeric FD in all sibling `*_FD` vars, logs only
///   `owner_loop.refused reason=secret`, and refuses (`Ok(None)`).
/// - Verifies via `stat`/`fstat` (`S_ISFIFO`) that the inherited FD is a pipe; reads exact 64
///   lowercase hex ASCII bytes, rejects weak derived keys, and unconditionally closes the FD.
pub fn resolve_signing_key_from_fd(
    get: &impl Fn(&str) -> Option<String>,
) -> Result<Option<Arc<SigningKey>>, String> {
    use std::os::unix::fs::FileTypeExt;

    let forbidden_env = FORBIDDEN_FRONT_KEY_ENVS.iter().any(|k| get(k).is_some());
    let raw_fd = get(OWNER_LOOP_SIGNING_KEY_FD_ENV).filter(|v| !v.is_empty());

    if forbidden_env {
        close_all_sibling_fds(get);
        eprintln!("noevia-server: owner_loop.refused reason=secret");
        return Ok(None);
    }
    let Some(raw_fd) = raw_fd else {
        return Ok(None);
    };
    let Some(fd) = parse_fd_number(&raw_fd) else {
        close_all_sibling_fds(get);
        eprintln!("noevia-server: owner_loop.refused reason=secret");
        return Ok(None);
    };

    #[cfg(target_os = "linux")]
    let fd_path = format!("/proc/self/fd/{fd}");
    #[cfg(not(target_os = "linux"))]
    let fd_path = format!("/dev/fd/{fd}");

    // C5: verify S_ISFIFO before opening `/proc/self/fd/{fd}` so sockets (ENXIO), regular files,
    // and ttys/char devices are rejected immediately without opening them.
    let is_pipe_before = fs::metadata(&fd_path)
        .map(|m| m.file_type().is_fifo())
        .unwrap_or(false);
    if !is_pipe_before {
        close_all_sibling_fds(get);
        eprintln!("noevia-server: owner_loop.refused reason=secret");
        return Ok(None);
    }

    // Open and re-verify via fstat (`file.metadata().is_fifo()`) to close any TOCTOU window, then
    // read exact 64 lowercase hex bytes and unconditionally close the original inherited descriptor.
    let read_res = match File::open(&fd_path) {
        Ok(file) => {
            let is_pipe_after = file
                .metadata()
                .map(|m| m.file_type().is_fifo())
                .unwrap_or(false);
            if !is_pipe_after {
                Err(REASON_SECRET)
            } else {
                read_exact_hex64_from_pipe(file)
            }
        }
        Err(_) => Err(REASON_SECRET),
    };

    // Close `fd` exactly once: `close_all_sibling_fds` covers it on refusal, and a second close
    // could hit an unrelated descriptor that was given the same number in between.
    match read_res {
        Ok(sk) => {
            let _ = nix::unistd::close(fd);
            Ok(Some(Arc::new(sk)))
        }
        Err(_) => {
            close_all_sibling_fds(get);
            eprintln!("noevia-server: owner_loop.refused reason=secret");
            Ok(None)
        }
    }
}

fn parse_strict_switch(raw: Option<String>) -> Result<bool, String> {
    match raw.as_deref().map(str::trim) {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{SWITCH_ENV} must be 0 or 1")),
    }
}

/// Lexically normalizes an absolute path (collapsing `.` and `..` without touching the filesystem).
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            Component::Normal(part) => out.push(part),
            Component::Prefix(p) => out.push(p.as_os_str()),
        }
    }
    out
}

/// Canonicalizes `path` if it exists, or canonicalizes the deepest existing ancestor and appends
/// the remaining normalized components.
fn canonicalize_deepest(path: &Path) -> PathBuf {
    let norm = normalize_lexical(path);
    if let Ok(real) = fs::canonicalize(&norm) {
        return real;
    }
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = norm.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            suffix.push(name.to_os_string());
        }
        if let Ok(real_parent) = fs::canonicalize(parent) {
            let mut out = real_parent;
            for part in suffix.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        cur = parent;
    }
    norm
}

/// True if `candidate` equals `base` or is a descendant of `base` (checked both lexically and
/// through canonicalized existing ancestors).
fn is_same_or_inside(candidate: &Path, base: &Path) -> bool {
    let c_lex = normalize_lexical(candidate);
    let b_lex = normalize_lexical(base);
    if c_lex == b_lex || c_lex.starts_with(&b_lex) {
        return true;
    }
    let c_real = canonicalize_deepest(candidate);
    let b_real = canonicalize_deepest(base);
    c_real == b_real || c_real.starts_with(&b_real)
}

/// Resolves `NOEVIA_OWNER_LOOP_STATE_DIR` with NO default (F1): must be set explicitly to an
/// absolute path outside `UI_DATA_DIR` / backups (mounted on a dedicated named volume writable
/// by the web UID). Returns `None` if unset or misconfigured.
fn resolve_state_dir(raw_state: Option<String>, raw_data_dir: Option<String>) -> Option<PathBuf> {
    let raw = raw_state
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())?;
    if raw.contains('\0') {
        return None;
    }
    let candidate = PathBuf::from(&raw);
    if !candidate.is_absolute() {
        return None;
    }
    if let Some(data_raw) = raw_data_dir
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        let data_path = PathBuf::from(data_raw);
        if data_path.is_absolute() && is_same_or_inside(&candidate, &data_path) {
            return None;
        }
    }
    Some(normalize_lexical(&candidate))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickyOffState {
    Clear,
    Off(&'static str),
}

impl StickyOffState {
    pub fn is_off(&self) -> bool {
        matches!(self, Self::Off(_))
    }

    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Clear => None,
            Self::Off(r) => Some(*r),
        }
    }
}

#[derive(Clone)]
pub struct Settings {
    pub enabled_switch: bool,
    pub owner_user: Option<String>,
    pub state_dir: Option<PathBuf>,
    pub code_spawn_mode: bool,
    /// The zone of the backup window (`NOEVIA_BACKUP_WINDOW_TZ`, no default): the loop refuses to enable
    /// (`config`) while it is unset or not an IANA zone name.
    pub backup_zone: Result<Zone, ZoneError>,
    // Shared via Arc so cloning Settings never copies signing key bytes.
    signing_key: Option<Arc<SigningKey>>,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("enabled_switch", &self.enabled_switch)
            .field("owner_user", &self.owner_user)
            .field("state_dir", &self.state_dir)
            .field("code_spawn_mode", &self.code_spawn_mode)
            .field("backup_zone", &self.backup_zone.as_ref().map(Zone::name))
            .field("has_signing_key", &self.signing_key.is_some())
            .finish()
    }
}

impl Settings {
    pub fn from_lookup(
        get: &impl Fn(&str) -> Option<String>,
        preloaded_signing_key: Option<Arc<SigningKey>>,
    ) -> Result<Self, String> {
        let enabled_switch = parse_strict_switch(get(SWITCH_ENV))?;
        let owner_user = get(USER_ENV)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        let state_dir = resolve_state_dir(get(STATE_DIR_ENV), get("UI_DATA_DIR"));
        let code_spawn_mode = is_code_spawn_mode(get);
        Ok(Self {
            enabled_switch,
            owner_user,
            state_dir,
            code_spawn_mode,
            backup_zone: Zone::parse(get(BACKUP_ZONE_ENV).as_deref()),
            signing_key: preloaded_signing_key,
        })
    }

    pub fn has_signing_key(&self) -> bool {
        self.signing_key.is_some()
    }

    /// Mints a single-use per-turn Ed25519 capability header value (`v1.<iat>.<exp>.<jti>.<sha256>.<sig>`)
    /// bound to `start_id`, `POST /internal/owner-loop/turn`, a 30 s window, a 128-bit CSPRNG `jti`,
    /// and `SHA-256(raw_body)`.
    ///
    /// Fails closed if no signing key is loaded, `start_id` is not 32 lowercase hex chars,
    /// `raw_body.len() > MAX_BODY_BYTES` (16 KiB), or `now_ms`/`exp_ms` is outside 13-15 digits.
    pub fn mint_turn_capability(
        &self,
        start_id: &str,
        raw_body: &[u8],
        now_ms: u64,
    ) -> Result<String, &'static str> {
        let sk = self.signing_key.as_deref().ok_or(REASON_SECRET)?;
        if !is_lower_hex_n(start_id, 32) {
            return Err(REASON_CONFIG);
        }
        if raw_body.len() > MAX_BODY_BYTES {
            return Err("bad-request");
        }
        if !(MIN_EPOCH_MS_13_DIGITS..=MAX_EPOCH_MS_15_DIGITS).contains(&now_ms) {
            return Err(REASON_CONFIG);
        }
        let exp_ms = now_ms
            .checked_add(CAP_TTL_MS)
            .filter(|&e| (MIN_EPOCH_MS_13_DIGITS..=MAX_EPOCH_MS_15_DIGITS).contains(&e))
            .ok_or(REASON_CONFIG)?;

        let mut jti = [0u8; 16];
        OsRng.fill_bytes(&mut jti);
        let jti_hex = lower_hex(&jti);
        let digest = Sha256::digest(raw_body);
        let body_sha256_hex = lower_hex(&digest);

        let canonical = format!(
            "{CAP_DOMAIN}\n{start_id}\nPOST\n{TURN_PATH}\n{now_ms}\n{exp_ms}\n{jti_hex}\n{body_sha256_hex}"
        );
        let sig = sk.sign(canonical.as_bytes());
        let sig_hex = lower_hex(&sig.to_bytes());
        Ok(format!(
            "v1.{now_ms}.{exp_ms}.{jti_hex}.{body_sha256_hex}.{sig_hex}"
        ))
    }

    fn verified_existing_state_dir(&self) -> Result<Option<&Path>, &'static str> {
        let Some(dir) = self.state_dir.as_deref() else {
            return Err(REASON_CONFIG);
        };
        match fs::symlink_metadata(dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(REASON_OFF);
                }
                Ok(Some(dir))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(REASON_OFF),
        }
    }

    fn ensure_state_dir(&self) -> Result<&Path, String> {
        let Some(dir) = self.state_dir.as_deref() else {
            return Err(
                "NOEVIA_OWNER_LOOP_STATE_DIR is unset, invalid, or inside UI_DATA_DIR".into(),
            );
        };
        match fs::symlink_metadata(dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err("owner-loop state directory must be a real directory".into());
                }
                return Ok(dir);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot inspect owner-loop state directory: {e}")),
        }
        fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create owner-loop state directory: {e}"))?;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        let meta = fs::symlink_metadata(dir)
            .map_err(|e| format!("cannot verify owner-loop state directory: {e}"))?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err("owner-loop state directory must be a real directory".into());
        }
        Ok(dir)
    }

    /// Reads `<state_dir>/off` with `O_NOFOLLOW | O_CLOEXEC` in the unified JSON format
    /// `{"v":1,"reason":"<code>","at":<epoch-ms>}`. Any error other than `ENOENT` fails closed as
    /// `StickyOffState::Off(REASON_OFF)`. Unknown or non-JSON content maps to `REASON_OFF` (never
    /// echoing arbitrary free text — F6).
    pub fn check_sticky_off(&self) -> StickyOffState {
        let dir = match self.verified_existing_state_dir() {
            Ok(Some(d)) => d,
            Ok(None) => return StickyOffState::Clear,
            Err(why) => return StickyOffState::Off(why),
        };
        let off_path = dir.join("off");
        match open(
            &off_path,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
            Mode::empty(),
        ) {
            Ok(fd) => {
                let is_regular = fstat(&fd).ok().is_some_and(|st| {
                    (SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT) == SFlag::S_IFREG
                });
                if !is_regular {
                    return StickyOffState::Off(REASON_OFF);
                }
                let mut buf = Vec::new();
                let _ = File::from(fd).take(MAX_OFF_BYTES).read_to_end(&mut buf);
                let reason = serde_json::from_slice::<Value>(&buf)
                    .ok()
                    .and_then(|v| {
                        v.get("reason")
                            .and_then(Value::as_str)
                            .map(parse_reason_code)
                    })
                    .unwrap_or(REASON_OFF);
                StickyOffState::Off(reason)
            }
            Err(Errno::ENOENT) => StickyOffState::Clear,
            Err(_) => StickyOffState::Off(REASON_OFF),
        }
    }

    /// Returns `true` only when `<state_dir>/enabled` exists as a non-symlink regular file with
    /// non-empty bounded contents and expected mode `0600` (hygiene check only; same-UID processes
    /// are not separated by file modes — Spec v2.2 §1).
    pub fn check_enable_marker(&self) -> bool {
        let Ok(Some(dir)) = self.verified_existing_state_dir() else {
            return false;
        };
        let enabled_path = dir.join("enabled");
        let Ok(fd) = open(
            &enabled_path,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) else {
            return false;
        };
        let Ok(stat) = fstat(&fd) else {
            return false;
        };
        let file_type = SFlag::from_bits_truncate(stat.st_mode) & SFlag::S_IFMT;
        if file_type != SFlag::S_IFREG || (stat.st_mode & 0o077) != 0 {
            return false;
        }
        let size = u64::try_from(stat.st_size).unwrap_or(0);
        (1..=MAX_MARKER_BYTES).contains(&size)
    }

    fn write_private_file_atomic(dir: &Path, filename: &str, bytes: &[u8]) -> Result<(), String> {
        let mut nonce = [0u8; 8];
        OsRng.fill_bytes(&mut nonce);
        let mut hex = String::with_capacity(16);
        for b in nonce {
            hex.push_str(&format!("{b:02x}"));
        }
        let tmp_path = dir.join(format!(".{filename}.tmp.{hex}"));
        let final_path = dir.join(filename);
        let fd = open(
            &tmp_path,
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )
        .map_err(|e| format!("cannot create temporary state file: {e}"))?;
        let mut file = File::from(fd);
        let write_res = (|| -> Result<(), String> {
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("cannot set 0600 mode on state file: {e}"))?;
            file.write_all(bytes)
                .map_err(|e| format!("cannot write state file: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("cannot sync state file: {e}"))?;
            Ok(())
        })();
        drop(file);
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
        if let Err(e) = fs::rename(&tmp_path, &final_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("cannot publish state file: {e}"));
        }
        Ok(())
    }

    /// Writes the sticky `<state_dir>/off` file in the unified JSON format
    /// `{"v":1,"reason":"<code>","at":<epoch-ms>}` (F6). Persistence across container recreates
    /// requires mounting `NOEVIA_OWNER_LOOP_STATE_DIR` on a dedicated named volume outside
    /// `UI_DATA_DIR` / backups (F1).
    pub fn set_sticky_off(&self, reason: &str) -> Result<(), String> {
        let dir = self.ensure_state_dir()?;
        let code = parse_reason_code(reason);
        let payload = json!({
            "v": 1,
            "reason": code,
            "at": identity::now_ms(),
        });
        let mut bytes =
            serde_json::to_vec(&payload).map_err(|e| format!("cannot encode off file: {e}"))?;
        bytes.push(b'\n');
        Self::write_private_file_atomic(dir, "off", &bytes)
    }

    /// Removes the sticky `<state_dir>/off` file. Does NOT create the enable marker.
    pub fn clear_sticky_off(&self) -> Result<(), String> {
        let Some(dir) = self
            .verified_existing_state_dir()
            .map_err(|e| format!("cannot access owner-loop state directory: {e}"))?
        else {
            return Ok(());
        };
        let off_path = dir.join("off");
        match fs::remove_file(&off_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot clear sticky off-flag: {e}")),
        }
    }

    /// Writes the positive `<state_dir>/enabled` marker (mode 0600 hygiene).
    pub fn create_enable_marker(&self, admin_id: &str) -> Result<(), String> {
        let dir = self.ensure_state_dir()?;
        let payload = json!({
            "v": 1,
            "enabledAt": identity::now_ms(),
            "enabledBy": admin_id,
        });
        let mut bytes =
            serde_json::to_vec(&payload).map_err(|e| format!("cannot encode marker: {e}"))?;
        bytes.push(b'\n');
        Self::write_private_file_atomic(dir, "enabled", &bytes)
    }

    /// Removes `<state_dir>/enabled` if present.
    pub fn remove_enable_marker(&self) -> Result<(), String> {
        let Some(dir) = self
            .verified_existing_state_dir()
            .map_err(|e| format!("cannot access owner-loop state directory: {e}"))?
        else {
            return Ok(());
        };
        let enabled_path = dir.join("enabled");
        match fs::remove_file(&enabled_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot remove enable marker: {e}")),
        }
    }
}

/// Live active-admin check for `NOEVIA_OWNER_LOOP_USER` against `cowork.db`.
pub fn is_active_admin_owner(store: &server_store::Store, owner_id: &str) -> Result<bool, String> {
    let owner = owner_id.trim();
    if owner.is_empty() {
        return Ok(false);
    }
    let row = store
        .read(|r| {
            r.row(
                "SELECT role, disabled_at FROM users WHERE id = ?1",
                [owner],
                |row| {
                    let role: Option<String> = row.get(0)?;
                    let disabled_at: Option<i64> = row.get(1)?;
                    Ok((role, disabled_at))
                },
            )
        })
        .map_err(|e| format!("cannot read user record: {e}"))?;
    Ok(matches!(row, Some((Some(role), None)) if role == "admin"))
}

fn effective_block_reason(
    settings: &Settings,
    owner_is_active_admin: bool,
) -> Option<&'static str> {
    if !settings.enabled_switch {
        return Some(REASON_DISABLED);
    }
    if settings.state_dir.is_none() || settings.backup_zone.is_err() {
        return Some(REASON_CONFIG);
    }
    if settings.code_spawn_mode {
        return Some(REASON_UNTRUSTED_PROCESS);
    }
    if !settings.has_signing_key() {
        return Some(REASON_SECRET);
    }
    if settings.check_sticky_off().is_off() {
        return Some(REASON_OFF);
    }
    if !settings.check_enable_marker() {
        return Some(REASON_NOT_ENABLED);
    }
    if !owner_is_active_admin {
        return Some(REASON_ACCOUNT);
    }
    None
}

/// Serves `/api/admin/agents/owner-loop/{status,enable,disable,clear-off}`.
///
/// Requires a CSRF-valid browser admin session (`Credential::Session` + `Role::Admin`).
/// Non-admin accounts receive 404; device/service/legacy tokens receive 403; missing/invalid CSRF
/// on POST receives 403 from `identity::gate_current_blocking`.
pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    if req.uri().path() != path {
        return identity::Rejection::BadUrl.into_response();
    }
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let gate_path = path.clone();
    let authn =
        match tokio::task::spawn_blocking(move || layer.gate_current_blocking(&creds, &gate_path))
            .await
        {
            Ok(Ok(id)) => id,
            Ok(Err(r)) => return r.into_response(),
            Err(_) => return identity::Rejection::Unavailable.into_response(),
        };

    // Hide admin route from non-admin accounts.
    if authn.account_role != Role::Admin {
        return reply::error(StatusCode::NOT_FOUND, "not found", true);
    }
    // Browser admin session ONLY (never device token, service token, or legacy bearer token).
    if !matches!(authn.credential, Credential::Session { .. }) || authn.user.role != Role::Admin {
        return reply::error(
            StatusCode::FORBIDDEN,
            "Browser admin session required.",
            true,
        );
    }

    let suffix = path.strip_prefix(ADMIN_PREFIX).unwrap_or("");
    let settings = app.config.owner_loop.clone();
    let admin_id = authn.user.id.clone();

    match (parts.method, suffix) {
        (Method::GET, "" | "/status") => {
            let layer = Arc::clone(&app.identity);
            let owner_id = settings.owner_user.clone();
            let owner_ok = match owner_id {
                Some(id) => tokio::task::spawn_blocking(move || {
                    let store = layer.store_blocking().map_err(|e| e.to_string())?;
                    is_active_admin_owner(&store, &id)
                })
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(false),
                None => false,
            };
            let (sticky_off_json, sticky_reason_json) = if settings.state_dir.is_some() {
                let sticky = settings.check_sticky_off();
                (json!(sticky.is_off()), json!(sticky.reason()))
            } else {
                (Value::Null, Value::Null)
            };
            let marker = settings.check_enable_marker();
            let reason = effective_block_reason(&settings, owner_ok);
            reply::json(
                StatusCode::OK,
                &json!({
                    "ok": true,
                    "switchEnabled": settings.enabled_switch,
                    "stateDirConfigured": settings.state_dir.is_some(),
                    "enableMarker": marker,
                    "stickyOff": sticky_off_json,
                    "stickyOffReason": sticky_reason_json,
                    "codeSpawnMode": settings.code_spawn_mode,
                    "ownerConfigured": settings.owner_user.is_some(),
                    "ownerActiveAdmin": owner_ok,
                    "hasSecret": settings.has_signing_key(),
                    "backupZoneConfigured": settings.backup_zone.is_ok(),
                    "ready": reason.is_none(),
                    "reason": reason,
                }),
                true,
            )
        }
        (Method::POST, "/enable") => {
            if !settings.enabled_switch {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_DISABLED }),
                    true,
                );
            }
            if settings.state_dir.is_none() || settings.backup_zone.is_err() {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_CONFIG }),
                    true,
                );
            }
            if settings.code_spawn_mode {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_UNTRUSTED_PROCESS }),
                    true,
                );
            }
            if !settings.has_signing_key() {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_SECRET }),
                    true,
                );
            }
            if settings.check_sticky_off().is_off() {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_OFF }),
                    true,
                );
            }
            let Some(owner_id) = settings.owner_user.clone() else {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_ACCOUNT }),
                    true,
                );
            };
            let layer = Arc::clone(&app.identity);
            let owner_ok = tokio::task::spawn_blocking(move || {
                let store = layer.store_blocking().map_err(|e| e.to_string())?;
                is_active_admin_owner(&store, &owner_id)
            })
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false);
            if !owner_ok {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_ACCOUNT }),
                    true,
                );
            }
            let s_clone = settings.clone();
            let created =
                tokio::task::spawn_blocking(move || s_clone.create_enable_marker(&admin_id)).await;
            match created {
                Ok(Ok(())) => reply::json(
                    StatusCode::OK,
                    &json!({
                        "ok": true,
                        "enableMarker": true,
                        "stickyOff": false,
                    }),
                    true,
                ),
                _ => reply::error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not write owner-loop enable marker.",
                    true,
                ),
            }
        }
        (Method::POST, "/disable") => {
            // Default-off writes nothing (same guard as admin_stop, F3).
            if !settings.enabled_switch {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_DISABLED }),
                    true,
                );
            }
            if settings.state_dir.is_none() {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_CONFIG }),
                    true,
                );
            }
            let s_clone = settings.clone();
            let res = tokio::task::spawn_blocking(move || {
                let _ = s_clone.remove_enable_marker();
                s_clone.set_sticky_off(REASON_OFF)
            })
            .await;
            match res {
                Ok(Ok(())) => reply::json(
                    StatusCode::OK,
                    &json!({
                        "ok": true,
                        "enableMarker": false,
                        "stickyOff": true,
                        "reason": REASON_OFF,
                    }),
                    true,
                ),
                _ => reply::error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not set owner-loop off-flag.",
                    true,
                ),
            }
        }
        (Method::POST, "/clear-off") => {
            if !settings.enabled_switch {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_DISABLED }),
                    true,
                );
            }
            if settings.state_dir.is_none() {
                return reply::json(
                    StatusCode::CONFLICT,
                    &json!({ "ok": false, "reason": REASON_CONFIG }),
                    true,
                );
            }
            let s_clone = settings.clone();
            let res = tokio::task::spawn_blocking(move || s_clone.clear_sticky_off()).await;
            match res {
                Ok(Ok(())) => reply::json(
                    StatusCode::OK,
                    &json!({
                        "ok": true,
                        "stickyOff": false,
                        "enableMarker": settings.check_enable_marker(),
                    }),
                    true,
                ),
                _ => reply::error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not clear owner-loop off-flag.",
                    true,
                ),
            }
        }
        (_, "" | "/status" | "/enable" | "/disable" | "/clear-off") => {
            reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true)
        }
        _ => reply::error(StatusCode::NOT_FOUND, "not found", true),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::collections::HashMap;
    use std::os::fd::IntoRawFd;

    const VALID_SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    static FD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    #[test]
    fn strip_owner_loop_headers_removes_every_prefixed_header() {
        let mut headers = HeaderMap::new();
        headers.insert("x-noevia-owner-loop", HeaderValue::from_static("1"));
        headers.insert(
            "x-noevia-owner-loop-cap",
            HeaderValue::from_static(VALID_SECRET),
        );
        headers.insert(
            "x-noevia-owner-loop-run",
            HeaderValue::from_static("run-123"),
        );
        headers.insert("x-other-header", HeaderValue::from_static("keep"));
        strip_owner_loop_headers(&mut headers);
        assert!(headers.get("x-noevia-owner-loop").is_none());
        assert!(headers.get("x-noevia-owner-loop-cap").is_none());
        assert!(headers.get("x-noevia-owner-loop-run").is_none());
        assert_eq!(
            headers.get("x-other-header").and_then(|v| v.to_str().ok()),
            Some("keep")
        );
    }

    #[test]
    fn is_internal_path_matches_normalized_and_encoded_variants() {
        for p in [
            "/internal/owner-loop",
            "/internal/owner-loop/turn",
            "/internal/owner-loop/turn/",
            "//internal/owner-loop/turn",
            "/internal/owner-loop/../owner-loop/turn",
            "/internal/%6Fwner-loop/turn",
            "/internal%2Fowner-loop/turn",
            "/internal/owner-loop/%74urn",
        ] {
            assert!(is_internal_path(p), "must match internal path: {p}");
        }
        assert!(!is_internal_path("/api/admin/agents/owner-loop/status"));
        assert!(!is_internal_path("/internal/chat/turn"));
    }

    #[test]
    fn strict_switch_defaults_off_and_rejects_bad_values() {
        let off = Settings::from_lookup(&env_map(&[]), None).unwrap();
        assert!(!off.enabled_switch);
        assert!(off.state_dir.is_none(), "no default state dir when unset");
        let zero = Settings::from_lookup(&env_map(&[(SWITCH_ENV, "0")]), None).unwrap();
        assert!(!zero.enabled_switch);
        let on = Settings::from_lookup(&env_map(&[(SWITCH_ENV, "1")]), None).unwrap();
        assert!(on.enabled_switch);
        assert!(on.state_dir.is_none(), "no default state dir when unset");
        for bad in ["true", "yes", "2", "on"] {
            assert!(
                Settings::from_lookup(&env_map(&[(SWITCH_ENV, bad)]), None).is_err(),
                "bad switch {bad:?}"
            );
        }
    }

    #[test]
    fn state_dir_inside_ui_data_dir_is_rejected_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("ui-data");
        fs::create_dir_all(&data_dir).unwrap();
        let inside = data_dir.join("owner-loop");
        fs::create_dir_all(&inside).unwrap();

        let s_same = Settings::from_lookup(
            &env_map(&[
                (SWITCH_ENV, "1"),
                ("UI_DATA_DIR", data_dir.to_str().unwrap()),
                (STATE_DIR_ENV, data_dir.to_str().unwrap()),
            ]),
            None,
        )
        .unwrap();
        assert!(s_same.state_dir.is_none());
        assert!(s_same.check_sticky_off().is_off());
        assert!(!s_same.check_enable_marker());

        let s_inside = Settings::from_lookup(
            &env_map(&[
                (SWITCH_ENV, "1"),
                ("UI_DATA_DIR", data_dir.to_str().unwrap()),
                (STATE_DIR_ENV, inside.to_str().unwrap()),
            ]),
            None,
        )
        .unwrap();
        assert!(s_inside.state_dir.is_none());
        assert!(s_inside.check_sticky_off().is_off());
        assert!(s_inside.create_enable_marker("u1").is_err());

        let s_rel = Settings::from_lookup(
            &env_map(&[(SWITCH_ENV, "1"), (STATE_DIR_ENV, "relative/state")]),
            None,
        )
        .unwrap();
        assert!(s_rel.state_dir.is_none());
        assert!(s_rel.check_sticky_off().is_off());
    }

    #[test]
    fn sticky_off_uses_unified_json_maps_free_text_and_symlinks_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("ui-data");
        let state_dir = dir.path().join("owner-loop-state");
        fs::create_dir_all(&data_dir).unwrap();

        let s1 = Settings::from_lookup(
            &env_map(&[
                (SWITCH_ENV, "1"),
                ("UI_DATA_DIR", data_dir.to_str().unwrap()),
                (STATE_DIR_ENV, state_dir.to_str().unwrap()),
            ]),
            None,
        )
        .unwrap();
        assert_eq!(s1.check_sticky_off(), StickyOffState::Clear);
        assert!(!s1.check_enable_marker());

        s1.create_enable_marker("admin-1").unwrap();
        assert!(s1.check_enable_marker());
        let mode = fs::metadata(state_dir.join("enabled"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        // Unified JSON format written by Rust and readable by both front and Core (F6).
        s1.set_sticky_off("account").unwrap();
        let raw_json: Value =
            serde_json::from_str(&fs::read_to_string(state_dir.join("off")).unwrap()).unwrap();
        assert_eq!(raw_json["v"], 1);
        assert_eq!(raw_json["reason"], "account");
        assert!(raw_json["at"].is_i64());

        // Simulate restart with fresh Settings on the same volume path.
        let s2 = Settings::from_lookup(
            &env_map(&[
                (SWITCH_ENV, "1"),
                ("UI_DATA_DIR", data_dir.to_str().unwrap()),
                (STATE_DIR_ENV, state_dir.to_str().unwrap()),
            ]),
            None,
        )
        .unwrap();
        assert_eq!(s2.check_sticky_off(), StickyOffState::Off("account"));

        // Arbitrary free text in `off` MUST map to closed enum "off" (never echoed — F6).
        fs::write(state_dir.join("off"), "free text from rogue writer\n").unwrap();
        assert_eq!(s2.check_sticky_off(), StickyOffState::Off(REASON_OFF));

        // Clear sticky off.
        s2.clear_sticky_off().unwrap();
        assert_eq!(s2.check_sticky_off(), StickyOffState::Clear);

        // Symlink as `off` MUST fail closed (O_NOFOLLOW -> ELOOP -> Off).
        let target = dir.path().join("other");
        fs::write(&target, "hi").unwrap();
        std::os::unix::fs::symlink(&target, state_dir.join("off")).unwrap();
        assert_eq!(s2.check_sticky_off(), StickyOffState::Off(REASON_OFF));
        fs::remove_file(state_dir.join("off")).unwrap();

        // Loose mode on `enabled` (0644) fails hygiene check.
        fs::set_permissions(state_dir.join("enabled"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!s2.check_enable_marker());
    }

    #[test]
    fn resolve_signing_key_uses_fd_only_closes_siblings_and_refuses_forbidden_env_keys() {
        let _guard = FD_LOCK.lock().unwrap();
        // 1. Clean pipe FD alone -> loads signing key and closes FD.
        let (r_fd, w_fd) = nix::unistd::pipe().unwrap();
        {
            let mut w = File::from(w_fd);
            w.write_all(VALID_SECRET.as_bytes()).unwrap();
        }
        let raw = r_fd.into_raw_fd();
        let raw_str = raw.to_string();
        #[cfg(target_os = "linux")]
        let pipe1_link = fs::read_link(format!("/proc/self/fd/{raw}")).unwrap();
        let sk =
            resolve_signing_key_from_fd(&env_map(&[(OWNER_LOOP_SIGNING_KEY_FD_ENV, &raw_str)]))
                .unwrap()
                .unwrap();
        let expected_sk = parse_signing_key_hex(VALID_SECRET).unwrap();
        assert_eq!(
            sk.verifying_key().as_bytes(),
            expected_sk.verifying_key().as_bytes()
        );
        #[cfg(target_os = "linux")]
        assert_ne!(
            fs::read_link(format!("/proc/self/fd/{raw}")).ok(),
            Some(pipe1_link),
            "original pipe inode must be closed at fd {raw}"
        );

        // 2. B1 + Nit 4: every forbidden/cross-role env key refuses EVEN when a valid pipe FD is
        //    also passed, and unconditionally closes all inherited sibling *_FD descriptors.
        for (bad_k, bad_v) in [
            (OWNER_LOOP_SIGNING_KEY_ENV, VALID_SECRET),
            (
                OWNER_LOOP_SIGNING_KEY_FILE_ENV,
                "/tmp/forbidden-signing-key",
            ),
            (OWNER_LOOP_VERIFY_KEY_ENV, VALID_SECRET),
            (OWNER_LOOP_VERIFY_KEY_FILE_ENV, "/tmp/forbidden-verify-key"),
            (OWNER_LOOP_SECRET_ENV, VALID_SECRET),
            (OWNER_LOOP_SECRET_FILE_ENV, "/tmp/forbidden-loop-secret"),
        ] {
            let (r_fd2, w_fd2) = nix::unistd::pipe().unwrap();
            {
                let mut w = File::from(w_fd2);
                w.write_all(VALID_SECRET.as_bytes()).unwrap();
            }
            let raw2 = r_fd2.into_raw_fd();
            let raw2_str = raw2.to_string();
            #[cfg(target_os = "linux")]
            let pipe2_link = fs::read_link(format!("/proc/self/fd/{raw2}")).unwrap();
            assert!(
                resolve_signing_key_from_fd(&env_map(&[
                    (OWNER_LOOP_SIGNING_KEY_FD_ENV, &raw2_str),
                    (bad_k, bad_v),
                ]))
                .unwrap()
                .is_none(),
                "must refuse when {bad_k} is set"
            );
            #[cfg(target_os = "linux")]
            assert_ne!(
                fs::read_link(format!("/proc/self/fd/{raw2}")).ok(),
                Some(pipe2_link),
                "inherited pipe FD must still be closed when refusing {bad_k}"
            );
        }

        // Cross-role sibling FD (VERIFY_KEY_FD) refuses AND closes BOTH FDs.
        let (s_r, s_w) = nix::unistd::pipe().unwrap();
        let (v_r, v_w) = nix::unistd::pipe().unwrap();
        File::from(s_w).write_all(VALID_SECRET.as_bytes()).unwrap();
        File::from(v_w).write_all(VALID_SECRET.as_bytes()).unwrap();
        let s_raw = s_r.into_raw_fd();
        let v_raw = v_r.into_raw_fd();
        let s_str = s_raw.to_string();
        let v_str = v_raw.to_string();
        #[cfg(target_os = "linux")]
        let s_link = fs::read_link(format!("/proc/self/fd/{s_raw}")).unwrap();
        #[cfg(target_os = "linux")]
        let v_link = fs::read_link(format!("/proc/self/fd/{v_raw}")).unwrap();
        assert!(resolve_signing_key_from_fd(&env_map(&[
            (OWNER_LOOP_SIGNING_KEY_FD_ENV, &s_str),
            (OWNER_LOOP_VERIFY_KEY_FD_ENV, &v_str),
        ]))
        .unwrap()
        .is_none());
        #[cfg(target_os = "linux")]
        assert_ne!(
            fs::read_link(format!("/proc/self/fd/{s_raw}")).ok(),
            Some(s_link)
        );
        #[cfg(target_os = "linux")]
        assert_ne!(
            fs::read_link(format!("/proc/self/fd/{v_raw}")).ok(),
            Some(v_link)
        );
    }

    #[test]
    fn debug_impl_redacts_signing_key_clone_shares_arc_and_mint_validates_inputs() {
        let sk = Arc::new(parse_signing_key_hex(VALID_SECRET).unwrap());
        let s =
            Settings::from_lookup(&env_map(&[(SWITCH_ENV, "1")]), Some(Arc::clone(&sk))).unwrap();
        let s_clone = s.clone();
        assert!(Arc::ptr_eq(
            s.signing_key.as_ref().unwrap(),
            s_clone.signing_key.as_ref().unwrap()
        ));
        let rendered = format!("{s:?}");
        assert!(!rendered.contains(VALID_SECRET), "key leaked: {rendered}");
        assert!(rendered.contains("has_signing_key: true"));

        let good_sid = "0123456789abcdef0123456789abcdef";
        let good_now = 1_766_000_000_000u64;
        let cap = s
            .mint_turn_capability(good_sid, br#"{"v":1}"#, good_now)
            .unwrap();
        assert!(cap.starts_with("v1.1766000000000.1766000030000."));
        // Nit 6 validation: bad start_id, oversize body, non-13-15-digit now_ms.
        assert!(s.mint_turn_capability("bad", br#"{}"#, good_now).is_err());
        assert!(s
            .mint_turn_capability(&"A".repeat(32), br#"{}"#, good_now)
            .is_err());
        assert!(s
            .mint_turn_capability(good_sid, &vec![b'x'; MAX_BODY_BYTES + 1], good_now)
            .is_err());
        assert!(s
            .mint_turn_capability(good_sid, br#"{}"#, 999_999_999_999)
            .is_err());
        assert!(s
            .mint_turn_capability(good_sid, br#"{}"#, 1_000_000_000_000_000)
            .is_err());
    }

    /// A bad key on a real pipe is refused and its descriptor closed once, not twice: when the
    /// refusal looks the number up again to close it, it must still be the inherited pipe.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_key_pipe_is_closed_exactly_once() {
        let _guard = FD_LOCK.lock().unwrap();
        let (r_fd, w_fd) = nix::unistd::pipe().unwrap();
        File::from(w_fd).write_all(b"not a key").unwrap();
        let raw = r_fd.into_raw_fd();
        let link = || fs::read_link(format!("/proc/self/fd/{raw}")).ok();
        let pipe = link().unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let get = |k: &str| {
            (k == OWNER_LOOP_SIGNING_KEY_FD_ENV).then(|| {
                seen.borrow_mut().push(link());
                raw.to_string()
            })
        };
        assert!(resolve_signing_key_from_fd(&get).unwrap().is_none());
        let seen = seen.into_inner();
        assert!(
            seen.len() >= 2,
            "the refusal closes by looking up: {seen:?}"
        );
        assert!(seen.iter().all(|l| l.as_ref() == Some(&pipe)), "{seen:?}");
        assert_ne!(link(), Some(pipe), "fd must be closed after the refusal");
    }

    #[test]
    fn resolve_signing_key_refuses_non_pipe_fds_c5() {
        use std::os::unix::net::UnixStream;
        let _guard = FD_LOCK.lock().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let reg_path = dir.path().join("reg-key");
        fs::write(&reg_path, VALID_SECRET).unwrap();

        let reg_raw = File::open(&reg_path).unwrap().into_raw_fd();
        let reg_str = reg_raw.to_string();
        #[cfg(target_os = "linux")]
        let reg_link = fs::read_link(format!("/proc/self/fd/{reg_raw}")).unwrap();
        assert!(resolve_signing_key_from_fd(&env_map(&[(
            OWNER_LOOP_SIGNING_KEY_FD_ENV,
            &reg_str
        )]))
        .unwrap()
        .is_none());
        #[cfg(target_os = "linux")]
        assert_ne!(
            fs::read_link(format!("/proc/self/fd/{reg_raw}")).ok(),
            Some(reg_link)
        );

        let (s1, mut s2) = UnixStream::pair().unwrap();
        s2.write_all(VALID_SECRET.as_bytes()).unwrap();
        drop(s2);
        let sock_raw = s1.into_raw_fd();
        let sock_str = sock_raw.to_string();
        #[cfg(target_os = "linux")]
        let sock_link = fs::read_link(format!("/proc/self/fd/{sock_raw}")).unwrap();
        assert!(resolve_signing_key_from_fd(&env_map(&[(
            OWNER_LOOP_SIGNING_KEY_FD_ENV,
            &sock_str
        )]))
        .unwrap()
        .is_none());
        #[cfg(target_os = "linux")]
        assert_ne!(
            fs::read_link(format!("/proc/self/fd/{sock_raw}")).ok(),
            Some(sock_link)
        );

        let null_raw = File::open("/dev/null").unwrap().into_raw_fd();
        let null_str = null_raw.to_string();
        #[cfg(target_os = "linux")]
        let null_link = fs::read_link(format!("/proc/self/fd/{null_raw}")).unwrap();
        assert!(resolve_signing_key_from_fd(&env_map(&[(
            OWNER_LOOP_SIGNING_KEY_FD_ENV,
            &null_str
        )]))
        .unwrap()
        .is_none());
        #[cfg(target_os = "linux")]
        assert_ne!(
            fs::read_link(format!("/proc/self/fd/{null_raw}")).ok(),
            Some(null_link)
        );
    }
}
