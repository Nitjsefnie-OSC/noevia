//! Owner-explicit, local-only, read-only Diary bridge for Noevia-in-Hermes
//! (`docs/spec-hermes-diary-bridge.md`, approved D1–D10).
//!
//! Security & privacy invariants (fail closed):
//! 1. **Ships OFF by default:** gated by `NOEVIA_HERMES_DIARY_BRIDGE=1` (held in
//!    `deploy/release-kit/held-switches.txt`) AND a non-empty private-LAN/loopback
//!    `NOEVIA_HERMES_DIARY_ALLOWED_IPS` allowlist. Refuses startup in CI, on public/wildcard CIDRs,
//!    or on any malformed switch value.
//! 2. **Strictly separated auth surfaces:**
//!    - Owner management & D6 fact-approval routes (`/api/diary/hermes-bridge/*`) require a live
//!      owner browser session (`Credential::Session` + `Role::Admin` + `diary_enabled`). Service
//!      tokens, phone-app tokens (`workspace:hermes`), device tokens, and non-owners are refused.
//!    - Hermes bridge read routes (`/api/internal/hermes-diary/v1/*`) require a direct private-LAN
//!      peer IP (`conn.peer.ip()`, ignoring `X-Forwarded-For`), a valid short-lived signed grant
//!      (`ndb1.<b64-payload>.<b64-hmac>` in `Authorization: Bearer`, never `?token=`), matching
//!      `X-Hermes-Session-Id`, and a `provider_egress`-verified local model (`external == false`).
//! 3. **Read-only & bounded:** maps exclusively to `noevia-diary` read routes (`GET /api/months`,
//!    `GET /api/day`, allowlisted `POST /api/file`) using per-call `X-Cowork-Tenant-Assertion`
//!    (`v2`) headers signed for `grant.uid`. Structurally has no write, delete, or export upstream
//!    route. Enforces TTL (default 15m, max 60m), idle timeout (5m), call cap (20), byte cap
//!    (128 KiB cumulative, 16/32 KiB per call), date-range cap (14 days), rate limits (6/min),
//!    bad-token lockout (10/min), and 1 in-flight request per grant.
//! 4. **D6 owner-approved per-fact memory flow:** Hermes may only submit short distilled candidate
//!    facts (`<= 280` chars, single-line, raw Diary headers/quotes refused) into a `Pending` queue.
//!    Nothing persists to approved facts until the owner explicitly approves each individual
//!    proposal.
//! 5. **Metadata-only audit & zero secret/Diary leakage:** audit records, server logs, and error
//!    responses never include Diary text, entry titles, proposed fact text, or grant tokens.

use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use bytes::Bytes;
use chrono::NaiveDate;
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use server_auth::{Credential, Role};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// Deployment switch (held OFF by default in `deploy/release-kit/held-switches.txt`).
pub const SWITCH_ENV: &str = "NOEVIA_HERMES_DIARY_BRIDGE";
/// Comma-separated private-LAN / loopback IP or CIDR allowlist for the local Hermes host.
pub const ALLOWED_IPS_ENV: &str = "NOEVIA_HERMES_DIARY_ALLOWED_IPS";

/// Owner UI management prefix (owner browser session only).
pub const OWNER_PREFIX: &str = "/api/diary/hermes-bridge";
/// Local-LAN Hermes bridge prefix (signed `ndb1.` grant only).
pub const INTERNAL_PREFIX: &str = "/api/internal/hermes-diary/v1";

const GRANT_PREFIX: &str = "ndb1.";
const HKDF_INFO: &[u8] = b"noevia:hermes-diary-bridge-grant";
const MAX_TOKEN_BYTES: usize = 2048;
const MAX_BODY_BYTES: usize = 8 * 1024;
const CLOCK_SKEW_MS: i64 = 30_000;

/// Approved D2 defaults & hard ceilings.
pub const DEFAULT_TTL_MINUTES: u64 = 15;
pub const MAX_TTL_MINUTES: u64 = 60;
pub const DEFAULT_IDLE_MS: i64 = 5 * 60 * 1000;
/// Approved D4/D5 bounds.
pub const MAX_CALLS_PER_GRANT: u32 = 20;
pub const MAX_BYTES_PER_GRANT: usize = 128 * 1024;
pub const MAX_MONTHS_LIST: usize = 240;
pub const MAX_MONTHS_BYTES: usize = 8 * 1024;
pub const MAX_DAY_BYTES: usize = 16 * 1024;
pub const MAX_RANGE_DAYS: i64 = 14;
pub const MAX_RANGE_BYTES: usize = 32 * 1024;
pub const MAX_CONTEXT_BYTES: usize = 32 * 1024;
/// Approved D6 per-fact proposal bounds.
pub const MAX_FACT_CHARS: usize = 280;
pub const MAX_PENDING_PROPOSALS_PER_USER: usize = 50;
/// Sliding-window rate limits & lockout.
const RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_READS_PER_MIN: usize = 6;
const MAX_BAD_TOKENS_PER_MIN: usize = 10;
const SIDECAR_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_AUDIT_IN_MEMORY: usize = 500;

type HmacSha256 = Hmac<Sha256>;

/// A parsed private-LAN or loopback IPv4/IPv6 CIDR network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivateCidr {
    V4 { net: u32, mask: u32 },
    V6 { net: u128, mask: u128 },
}

impl PrivateCidr {
    /// Parse an IP or CIDR string and refuse any non-private / wildcard range (fail closed).
    pub fn parse_private(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.is_empty() {
            return Err("empty IP/CIDR entry".to_owned());
        }
        let (addr_s, prefix_opt) = match s.split_once('/') {
            Some((a, p)) => (a.trim(), Some(p.trim())),
            None => (s, None),
        };
        let ip: IpAddr = addr_s
            .parse()
            .map_err(|_| format!("invalid IP address in {ALLOWED_IPS_ENV}"))?;
        match ip {
            IpAddr::V4(v4) => {
                let prefix: u32 = match prefix_opt {
                    Some(p) => p
                        .parse()
                        .map_err(|_| format!("invalid IPv4 prefix in {ALLOWED_IPS_ENV}"))?,
                    None => 32,
                };
                if prefix == 0 || prefix > 32 {
                    return Err(format!(
                        "IPv4 prefix /{prefix} is not allowed in {ALLOWED_IPS_ENV}"
                    ));
                }
                let mask = if prefix == 32 {
                    u32::MAX
                } else {
                    !0u32 << (32 - prefix)
                };
                let net = u32::from(v4) & mask;
                let last = net | !mask;
                if !is_private_or_loopback_v4(Ipv4Addr::from(net))
                    || !is_private_or_loopback_v4(Ipv4Addr::from(last))
                {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV} permits private LAN or loopback addresses only"
                    ));
                }
                Ok(Self::V4 { net, mask })
            }
            IpAddr::V6(v6) => {
                let prefix: u32 = match prefix_opt {
                    Some(p) => p
                        .parse()
                        .map_err(|_| format!("invalid IPv6 prefix in {ALLOWED_IPS_ENV}"))?,
                    None => 128,
                };
                if prefix == 0 || prefix > 128 {
                    return Err(format!(
                        "IPv6 prefix /{prefix} is not allowed in {ALLOWED_IPS_ENV}"
                    ));
                }
                let mask = if prefix == 128 {
                    u128::MAX
                } else {
                    !0u128 << (128 - prefix)
                };
                let net = u128::from(v6) & mask;
                let last = net | !mask;
                if !is_private_or_loopback_v6(Ipv6Addr::from(net))
                    || !is_private_or_loopback_v6(Ipv6Addr::from(last))
                {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV} permits private LAN or loopback addresses only"
                    ));
                }
                Ok(Self::V6 { net, mask })
            }
        }
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let normalized = match ip {
            IpAddr::V6(v6) => v6
                .to_ipv4_mapped()
                .map(IpAddr::V4)
                .unwrap_or(IpAddr::V6(v6)),
            v4 => v4,
        };
        match (self, normalized) {
            (Self::V4 { net, mask }, IpAddr::V4(v4)) => (u32::from(v4) & *mask) == *net,
            (Self::V6 { net, mask }, IpAddr::V6(v6)) => (u128::from(v6) & *mask) == *net,
            _ => false,
        }
    }
}

fn is_private_or_loopback_v4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback()
}

fn is_private_or_loopback_v6(ip: Ipv6Addr) -> bool {
    ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00
}

fn is_private_or_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_loopback_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                is_private_or_loopback_v4(mapped)
            } else {
                is_private_or_loopback_v6(v6)
            }
        }
    }
}

/// Startup configuration for the Hermes Diary bridge (`None` = disabled / OFF by default).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeConfig {
    pub allowed_ips: Vec<PrivateCidr>,
}

impl BridgeConfig {
    /// Fail-closed env parser:
    /// - unset / empty / `"0"` -> `Ok(None)` (disabled)
    /// - `"1"` -> requires non-CI environment AND valid private-LAN/loopback `NOEVIA_HERMES_DIARY_ALLOWED_IPS`
    /// - any other non-empty value -> `Err(...)` (refuses startup)
    pub fn from_lookup<F>(get: F) -> Result<Option<Self>, String>
    where
        F: Fn(&str) -> Option<String>,
    {
        let raw = get(SWITCH_ENV);
        let enabled = match raw.as_deref().map(str::trim) {
            None | Some("") | Some("0") => false,
            Some("1") => true,
            Some(_) => {
                return Err(format!("{SWITCH_ENV} must be empty, 0, or 1"));
            }
        };
        if !enabled {
            return Ok(None);
        }
        if let Some(ci) = get("CI") {
            let v = ci.trim();
            if v.eq_ignore_ascii_case("true") || v == "1" {
                return Err(format!("{SWITCH_ENV} cannot be enabled when CI is set"));
            }
        }
        let ips_raw = get(ALLOWED_IPS_ENV).unwrap_or_default();
        let mut allowed_ips = Vec::new();
        for part in ips_raw.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            allowed_ips.push(PrivateCidr::parse_private(trimmed)?);
        }
        if allowed_ips.is_empty() {
            return Err(format!(
                "{SWITCH_ENV}=1 requires a non-empty private LAN {ALLOWED_IPS_ENV} allowlist"
            ));
        }
        Ok(Some(Self { allowed_ips }))
    }

    pub fn allows_ip(&self, ip: IpAddr) -> bool {
        is_private_or_loopback(ip) && self.allowed_ips.iter().any(|c| c.contains(ip))
    }
}

const ALL_SCOPES: [&str; 4] = ["months", "day", "range", "context"];

fn canonical_scopes(input: Option<&[String]>) -> Result<Vec<String>, &'static str> {
    let mut set: BTreeSet<&'static str> = BTreeSet::new();
    match input {
        None => {
            for s in ALL_SCOPES {
                set.insert(s);
            }
        }
        Some(list) => {
            if list.is_empty() {
                return Err("scope must include at least one read-only operation");
            }
            for item in list {
                match item.as_str() {
                    "months" => {
                        set.insert("months");
                    }
                    "day" => {
                        set.insert("day");
                    }
                    "range" => {
                        set.insert("range");
                    }
                    "context" => {
                        set.insert("context");
                    }
                    _ => return Err("unknown or forbidden scope (bridge is read-only)"),
                }
            }
        }
    }
    Ok(ALL_SCOPES
        .iter()
        .copied()
        .filter(|s| set.contains(s))
        .map(str::to_owned)
        .collect())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct GrantPayload {
    v: u32,
    gid: String,
    uid: String,
    sid: String,
    scope: Vec<String>,
    iat: i64,
    exp: i64,
    idle: i64,
    max_calls: u32,
    max_bytes: usize,
    nonce: String,
}

impl GrantPayload {
    fn canonical_json(&self) -> Result<String, &'static str> {
        if !is_safe_ascii_id(&self.gid)
            || !is_safe_ascii_id(&self.uid)
            || !is_safe_session_id(&self.sid)
            || !is_safe_nonce(&self.nonce)
        {
            return Err("grant is malformed");
        }
        let scopes_json: Vec<String> = self.scope.iter().map(|s| format!("\"{s}\"")).collect();
        Ok(format!(
            "{{\"v\":{},\"gid\":\"{}\",\"uid\":\"{}\",\"sid\":\"{}\",\"scope\":[{}],\"iat\":{},\"exp\":{},\"idle\":{},\"maxCalls\":{},\"maxBytes\":{},\"nonce\":\"{}\"}}",
            self.v,
            self.gid,
            self.uid,
            self.sid,
            scopes_json.join(","),
            self.iat,
            self.exp,
            self.idle,
            self.max_calls,
            self.max_bytes,
            self.nonce
        ))
    }
}

fn is_safe_ascii_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_safe_session_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn is_safe_nonce(s: &str) -> bool {
    s.len() == 22
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn hkdf_sha256_32(ikm: &[u8], info: &[u8]) -> Result<Zeroizing<[u8; 32]>, &'static str> {
    let salt = [0u8; 32];
    let mut extract = HmacSha256::new_from_slice(&salt).map_err(|_| "hmac init")?;
    extract.update(ikm);
    let prk = Zeroizing::new(extract.finalize().into_bytes());

    let mut expand = HmacSha256::new_from_slice(prk.as_slice()).map_err(|_| "hmac init")?;
    expand.update(info);
    expand.update(&[1u8]);
    let okm = expand.finalize().into_bytes();
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&okm);
    Ok(out)
}

fn random_b64url_16() -> String {
    let mut buf = [0u8; 16];
    OsRng.fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn sign_grant(key: &[u8; 32], payload: &GrantPayload) -> Result<String, &'static str> {
    let json = payload.canonical_json()?;
    let b64_payload = URL_SAFE_NO_PAD.encode(json.as_bytes());
    let signing_input = format!("{GRANT_PREFIX}{b64_payload}");
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| "hmac init")?;
    mac.update(signing_input.as_bytes());
    let tag = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Ok(format!("{signing_input}.{tag}"))
}

fn verify_grant_stateless(
    key: &[u8; 32],
    token: &str,
    now_ms: i64,
) -> Result<GrantPayload, &'static str> {
    if token.len() > MAX_TOKEN_BYTES || !token.starts_with(GRANT_PREFIX) {
        return Err("grant_invalid");
    }
    let Some((prefix_and_payload, tag_b64)) = token.rsplit_once('.') else {
        return Err("grant_invalid");
    };
    let payload_b64 = prefix_and_payload
        .strip_prefix(GRANT_PREFIX)
        .ok_or("grant_invalid")?;
    if payload_b64.is_empty() || tag_b64.is_empty() {
        return Err("grant_invalid");
    }
    // Constant-time HMAC verification BEFORE parsing JSON.
    let tag_bytes = URL_SAFE_NO_PAD
        .decode(tag_b64)
        .map_err(|_| "grant_invalid")?;
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| "grant_invalid")?;
    mac.update(prefix_and_payload.as_bytes());
    mac.verify_slice(&tag_bytes).map_err(|_| "grant_invalid")?;

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| "grant_invalid")?;
    let payload_str = std::str::from_utf8(&payload_bytes).map_err(|_| "grant_invalid")?;
    let payload: GrantPayload = serde_json::from_str(payload_str).map_err(|_| "grant_invalid")?;
    if payload.v != 1 {
        return Err("grant_invalid");
    }
    let canonical = payload.canonical_json().map_err(|_| "grant_invalid")?;
    if canonical != payload_str {
        return Err("grant_invalid");
    }
    if payload.iat <= 0
        || payload.exp <= payload.iat
        || payload.exp - payload.iat > (MAX_TTL_MINUTES as i64) * 60 * 1000
        || payload.idle <= 0
        || payload.idle > payload.exp - payload.iat
        || payload.max_calls == 0
        || payload.max_calls > MAX_CALLS_PER_GRANT
        || payload.max_bytes == 0
        || payload.max_bytes > MAX_BYTES_PER_GRANT
    {
        return Err("grant_invalid");
    }
    if payload.iat > now_ms + CLOCK_SKEW_MS {
        return Err("grant_invalid");
    }
    if now_ms >= payload.exp {
        return Err("grant_expired");
    }
    Ok(payload)
}

#[derive(Debug, Clone)]
struct GrantRecord {
    gid: String,
    user_id: String,
    role: Role,
    sid: String,
    token_hash: [u8; 32],
    scope: Vec<String>,
    iat_ms: i64,
    exp_ms: i64,
    idle_ms: i64,
    last_used_ms: i64,
    max_calls: u32,
    max_bytes: usize,
    calls_used: u32,
    bytes_used: usize,
    revoked_at_ms: Option<i64>,
    in_flight: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaintedSession {
    sid: String,
    user_id: String,
    tainted_at_ms: i64,
}

/// Metadata-only audit entry — NEVER contains Diary text, entry titles, fact text, or tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub id: String,
    pub ts_utc: String,
    pub user_id: String,
    pub grant_id: Option<String>,
    pub hermes_session_id: Option<String>,
    pub event_type: String,
    pub operation: String,
    pub scope_summary: Option<String>,
    pub entries_returned: u32,
    pub bytes_returned: usize,
    pub model_id: Option<String>,
    pub provider_class: String,
    pub decision: String,
    pub deny_reason: Option<String>,
    pub source_ip: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FactStatus {
    Pending,
    Approved,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactProposal {
    pub id: String,
    pub user_id: String,
    pub grant_id: String,
    pub hermes_session_id: String,
    pub fact: String,
    pub source_scope: String,
    pub status: FactStatus,
    pub created_at_ms: i64,
    pub decided_at_ms: Option<i64>,
}

#[derive(Default)]
struct InnerState {
    grants: HashMap<String, GrantRecord>,
    tainted: HashMap<String, TaintedSession>,
    proposals: HashMap<String, FactProposal>,
    audit: VecDeque<AuditEntry>,
    read_hits_by_grant: HashMap<String, VecDeque<Instant>>,
    read_hits_by_ip: HashMap<String, VecDeque<Instant>>,
    bad_tokens_by_ip: HashMap<String, VecDeque<Instant>>,
}

/// Process-lifetime bridge state (active grants automatically clear on restart per spec §3.1).
pub struct BridgeState {
    inner: Mutex<InnerState>,
}

impl Default for BridgeState {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeState {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(InnerState::default()),
        }
    }
}

/// Whether `path` belongs to either the owner management surface or the internal Hermes bridge.
pub fn owns(path: &str) -> bool {
    path == OWNER_PREFIX
        || path.starts_with(&format!("{OWNER_PREFIX}/"))
        || path == INTERNAL_PREFIX
        || path.starts_with(&format!("{INTERNAL_PREFIX}/"))
}

fn no_store_json(status: StatusCode, body: Value) -> Response<Body> {
    let mut res = reply::json(status, &body, true);
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    res
}

fn load_bridge_key(app: &App) -> Result<Zeroizing<[u8; 32]>, &'static str> {
    let data_dir = app.config.data_dir.as_deref().ok_or("unavailable")?;
    let keys = server_auth::secrets::load_existing(data_dir, None).map_err(|_| "unavailable")?;
    let (derived, _) = keys.derive_with(|ikm| hkdf_sha256_32(ikm, HKDF_INFO));
    derived
}

fn now_utc_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn record_audit(app: &App, entry: AuditEntry) {
    let user_id = entry.user_id.clone();
    let json_line = serde_json::to_string(&entry).ok();
    if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
        guard.audit.push_front(entry);
        while guard.audit.len() > MAX_AUDIT_IN_MEMORY {
            guard.audit.pop_back();
        }
    }
    if let (Some(data_dir), Some(line)) = (app.config.data_dir.as_deref(), json_line) {
        if is_safe_ascii_id(&user_id) && user_id != "unknown" {
            let dir = data_dir.join("users").join(&user_id);
            if std::fs::create_dir_all(&dir).is_ok() {
                let path = dir.join("hermes-diary-audit.jsonl");
                if let Ok(mut f) = open_append_0600(&path) {
                    use std::io::Write as _;
                    let _ = writeln!(f, "{line}");
                }
            }
        }
    }
}

fn open_append_0600(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    }
}

fn persist_approved_facts(data_dir: &Path, user_id: &str, facts: &[FactProposal]) {
    if !is_safe_ascii_id(user_id) {
        return;
    }
    let dir = data_dir.join("users").join(user_id);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("hermes-diary-facts.{}.tmp", random_b64url_16()));
    let dst = dir.join("hermes-diary-approved-facts.json");
    let Ok(bytes) = serde_json::to_vec_pretty(&json!({
        "version": 1,
        "facts": facts,
    })) else {
        return;
    };
    #[cfg(unix)]
    let written = {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| f.write_all(&bytes))
    };
    #[cfg(not(unix))]
    let written = std::fs::write(&tmp, &bytes);
    if written.is_ok() {
        let _ = std::fs::rename(&tmp, &dst);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn merge_approved_facts(
    data_dir: Option<&Path>,
    user_id: &str,
    in_memory: Vec<FactProposal>,
) -> Vec<FactProposal> {
    let mut by_id: HashMap<String, FactProposal> = HashMap::new();
    if let Some(dir) = data_dir {
        for f in load_persisted_approved_facts(dir, user_id) {
            by_id.insert(f.id.clone(), f);
        }
    }
    for f in in_memory {
        if f.user_id == user_id && f.status == FactStatus::Approved {
            by_id.insert(f.id.clone(), f);
        }
    }
    let mut out: Vec<FactProposal> = by_id.into_values().collect();
    out.sort_by_key(|f| f.created_at_ms);
    out
}

fn load_persisted_approved_facts(data_dir: &Path, user_id: &str) -> Vec<FactProposal> {
    if !is_safe_ascii_id(user_id) {
        return Vec::new();
    }
    let path: PathBuf = data_dir
        .join("users")
        .join(user_id)
        .join("hermes-diary-approved-facts.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    let Some(arr) = val.get("facts") else {
        return Vec::new();
    };
    serde_json::from_value::<Vec<FactProposal>>(arr.clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|f| f.user_id == user_id && f.status == FactStatus::Approved)
        .collect()
}

/// Top-level dispatcher invoked by `lib.rs` with the direct socket peer IP (`conn.peer.ip()`).
pub async fn serve(app: &Arc<App>, peer_ip: IpAddr, req: Request<Body>) -> Response<Body> {
    let Some(cfg) = app.config.hermes_diary_bridge.as_ref() else {
        return no_store_json(StatusCode::NOT_FOUND, json!({ "error": "bridge_disabled" }));
    };
    let whatwg = identity::whatwg_pathname_of(req.uri());
    let path = whatwg
        .as_deref()
        .unwrap_or_else(|| req.uri().path())
        .to_owned();

    if path == OWNER_PREFIX || path.starts_with(&format!("{OWNER_PREFIX}/")) {
        return serve_owner(app, peer_ip, &path, req).await;
    }
    if path == INTERNAL_PREFIX || path.starts_with(&format!("{INTERNAL_PREFIX}/")) {
        return serve_internal(app, cfg, peer_ip, &path, req).await;
    }
    no_store_json(StatusCode::NOT_FOUND, json!({ "error": "not_found" }))
}

// =========================================================================
// Surface A — Owner Management & Fact-Approval Routes (Owner Session ONLY)
// =========================================================================

async fn authenticate_owner_session(
    app: &Arc<App>,
    parts: &axum::http::request::Parts,
) -> Result<server_auth::Identity, Box<Response<Body>>> {
    let path = identity::whatwg_pathname(parts).ok_or_else(|| {
        Box::new(no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request" }),
        ))
    })?;
    let creds = identity::creds_of(parts);
    let app_clone = Arc::clone(app);
    let now_ms = identity::now_ms();
    let res = tokio::task::spawn_blocking(move || {
        app_clone.identity.gate_blocking(&creds, &path, now_ms)
    })
    .await;
    let id = match res {
        Ok(Ok(id)) => id,
        Ok(Err(rej)) => return Err(Box::new(rej.into_response())),
        Err(_) => return Err(Box::new(identity::Rejection::Unavailable.into_response())),
    };
    if !matches!(id.credential, Credential::Session { .. })
        || id.user.role != Role::Admin
        || !id.user.diary_enabled
    {
        return Err(Box::new(no_store_json(
            StatusCode::FORBIDDEN,
            json!({ "error": "owner_session_required" }),
        )));
    }
    Ok(id)
}

async fn read_bounded_body(body: Body) -> Result<Bytes, Box<Response<Body>>> {
    axum::body::to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            Box::new(no_store_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": "body_too_large" }),
            ))
        })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UnlockReq {
    hermes_session_id: String,
    confirmed: bool,
    ttl_minutes: Option<u64>,
    scope: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RevokeReq {
    grant_id: Option<String>,
    hermes_session_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FactDecisionReq {
    proposal_id: String,
}

async fn serve_owner(
    app: &Arc<App>,
    peer_ip: IpAddr,
    path: &str,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let owner = match authenticate_owner_session(app, &parts).await {
        Ok(id) => id,
        Err(resp) => return *resp,
    };
    let sub = path.strip_prefix(OWNER_PREFIX).unwrap_or("");
    match (&parts.method, sub) {
        (&Method::POST, "/unlock") => owner_unlock(app, &owner, peer_ip, body).await,
        (&Method::POST, "/revoke") => owner_revoke(app, &owner, peer_ip, body).await,
        (&Method::GET, "/status") => owner_status(app, &owner),
        (&Method::GET, "/audit") => owner_audit(app, &owner),
        (&Method::GET, "/facts") => owner_list_facts(app, &owner),
        (&Method::POST, "/facts/approve") => {
            owner_decide_fact(app, &owner, peer_ip, body, true).await
        }
        (&Method::POST, "/facts/reject") => {
            owner_decide_fact(app, &owner, peer_ip, body, false).await
        }
        (
            _,
            "/unlock" | "/revoke" | "/status" | "/audit" | "/facts" | "/facts/approve"
            | "/facts/reject",
        ) => no_store_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({ "error": "method_not_allowed" }),
        ),
        _ => no_store_json(StatusCode::NOT_FOUND, json!({ "error": "not_found" })),
    }
}

async fn owner_unlock(
    app: &Arc<App>,
    owner: &server_auth::Identity,
    peer_ip: IpAddr,
    body: Body,
) -> Response<Body> {
    let bytes = match read_bounded_body(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let req: UnlockReq = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(_) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_unlock_request" }),
            );
        }
    };
    if !req.confirmed {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "explicit_owner_confirmation_required" }),
        );
    }
    let sid = req.hermes_session_id.trim();
    if !is_safe_session_id(sid) {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_session_id" }),
        );
    }
    let ttl_min = req.ttl_minutes.unwrap_or(DEFAULT_TTL_MINUTES);
    if ttl_min == 0 || ttl_min > MAX_TTL_MINUTES {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "ttl_out_of_range", "maxTtlMinutes": MAX_TTL_MINUTES }),
        );
    }
    let scope = match canonical_scopes(req.scope.as_deref()) {
        Ok(s) => s,
        Err(msg) => return no_store_json(StatusCode::BAD_REQUEST, json!({ "error": msg })),
    };
    let key = match load_bridge_key(app) {
        Ok(k) => k,
        Err(_) => {
            return no_store_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "signing_key_unavailable" }),
            );
        }
    };

    let now_ms = identity::now_ms();
    let ttl_ms = (ttl_min as i64) * 60 * 1000;
    let idle_ms = DEFAULT_IDLE_MS.min(ttl_ms);
    let gid = random_uuid_v4();
    let payload = GrantPayload {
        v: 1,
        gid: gid.clone(),
        uid: owner.user.id.clone(),
        sid: sid.to_owned(),
        scope: scope.clone(),
        iat: now_ms,
        exp: now_ms + ttl_ms,
        idle: idle_ms,
        max_calls: MAX_CALLS_PER_GRANT,
        max_bytes: MAX_BYTES_PER_GRANT,
        nonce: random_b64url_16(),
    };
    let token = match sign_grant(&key, &payload) {
        Ok(t) => t,
        Err(_) => {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "mint_failed" }),
            );
        }
    };
    let token_hash = sha256_bytes(token.as_bytes());
    let record = GrantRecord {
        gid: gid.clone(),
        user_id: owner.user.id.clone(),
        role: owner.user.role,
        sid: sid.to_owned(),
        token_hash,
        scope: scope.clone(),
        iat_ms: now_ms,
        exp_ms: payload.exp,
        idle_ms,
        last_used_ms: now_ms,
        max_calls: MAX_CALLS_PER_GRANT,
        max_bytes: MAX_BYTES_PER_GRANT,
        calls_used: 0,
        bytes_used: 0,
        revoked_at_ms: None,
        in_flight: false,
    };

    if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
        if let Some(existing) = guard.tainted.get(sid) {
            if existing.user_id != owner.user.id {
                return no_store_json(
                    StatusCode::FORBIDDEN,
                    json!({ "error": "cross_tenant_forbidden" }),
                );
            }
        }
        guard.grants.insert(gid.clone(), record);
        guard
            .tainted
            .entry(sid.to_owned())
            .or_insert(TaintedSession {
                sid: sid.to_owned(),
                user_id: owner.user.id.clone(),
                tainted_at_ms: now_ms,
            });
    } else {
        return no_store_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "state_unavailable" }),
        );
    }

    record_audit(
        app,
        AuditEntry {
            id: random_uuid_v4(),
            ts_utc: now_utc_iso(),
            user_id: owner.user.id.clone(),
            grant_id: Some(gid.clone()),
            hermes_session_id: Some(sid.to_owned()),
            event_type: "unlock".to_owned(),
            operation: "unlock".to_owned(),
            scope_summary: Some(scope.join(",")),
            entries_returned: 0,
            bytes_returned: 0,
            model_id: None,
            provider_class: "local".to_owned(),
            decision: "allow".to_owned(),
            deny_reason: None,
            source_ip: peer_ip.to_string(),
        },
    );

    no_store_json(
        StatusCode::OK,
        json!({
            "grantId": gid,
            "grantToken": token,
            "hermesSessionId": sid,
            "scope": scope,
            "iatMs": now_ms,
            "expMs": payload.exp,
            "idleMs": idle_ms,
            "maxCalls": MAX_CALLS_PER_GRANT,
            "maxBytes": MAX_BYTES_PER_GRANT,
            "diaryTainted": true,
        }),
    )
}

async fn owner_revoke(
    app: &Arc<App>,
    owner: &server_auth::Identity,
    peer_ip: IpAddr,
    body: Body,
) -> Response<Body> {
    let bytes = match read_bounded_body(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let req: RevokeReq = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(_) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_revoke_request" }),
            );
        }
    };
    if req.grant_id.is_none() && req.hermes_session_id.is_none() {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "grant_id_or_session_id_required" }),
        );
    }
    let now_ms = identity::now_ms();
    let mut revoked_ids: Vec<(String, String)> = Vec::new();
    let mut cross_tenant = false;

    if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
        if let Some(gid) = req.grant_id.as_deref() {
            if let Some(rec) = guard.grants.get_mut(gid) {
                if rec.user_id != owner.user.id {
                    cross_tenant = true;
                } else if rec.revoked_at_ms.is_none() {
                    rec.revoked_at_ms = Some(now_ms);
                    revoked_ids.push((rec.gid.clone(), rec.sid.clone()));
                }
            }
        }
        if let Some(sid) = req.hermes_session_id.as_deref() {
            for rec in guard.grants.values_mut() {
                if rec.sid == sid && rec.user_id == owner.user.id && rec.revoked_at_ms.is_none() {
                    rec.revoked_at_ms = Some(now_ms);
                    revoked_ids.push((rec.gid.clone(), rec.sid.clone()));
                }
            }
        }
    }
    if cross_tenant {
        return no_store_json(
            StatusCode::FORBIDDEN,
            json!({ "error": "cross_tenant_forbidden" }),
        );
    }
    for (gid, sid) in &revoked_ids {
        record_audit(
            app,
            AuditEntry {
                id: random_uuid_v4(),
                ts_utc: now_utc_iso(),
                user_id: owner.user.id.clone(),
                grant_id: Some(gid.clone()),
                hermes_session_id: Some(sid.clone()),
                event_type: "revoke".to_owned(),
                operation: "revoke".to_owned(),
                scope_summary: None,
                entries_returned: 0,
                bytes_returned: 0,
                model_id: None,
                provider_class: "local".to_owned(),
                decision: "allow".to_owned(),
                deny_reason: None,
                source_ip: peer_ip.to_string(),
            },
        );
    }
    no_store_json(StatusCode::OK, json!({ "revokedCount": revoked_ids.len() }))
}

fn owner_status(app: &Arc<App>, owner: &server_auth::Identity) -> Response<Body> {
    let now_ms = identity::now_ms();
    let Ok(guard) = app.hermes_diary_bridge.inner.lock() else {
        return no_store_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "state_unavailable" }),
        );
    };
    let active_grants: Vec<Value> = guard
        .grants
        .values()
        .filter(|g| {
            g.user_id == owner.user.id
                && g.revoked_at_ms.is_none()
                && now_ms < g.exp_ms
                && now_ms - g.last_used_ms < g.idle_ms
        })
        .map(|g| {
            json!({
                "grantId": g.gid,
                "hermesSessionId": g.sid,
                "scope": g.scope,
                "iatMs": g.iat_ms,
                "expMs": g.exp_ms,
                "callsUsed": g.calls_used,
                "maxCalls": g.max_calls,
                "bytesUsed": g.bytes_used,
                "maxBytes": g.max_bytes,
            })
        })
        .collect();
    let tainted_sessions: Vec<&TaintedSession> = guard
        .tainted
        .values()
        .filter(|t| t.user_id == owner.user.id)
        .collect();
    let pending_facts = guard
        .proposals
        .values()
        .filter(|p| p.user_id == owner.user.id && p.status == FactStatus::Pending)
        .count();

    no_store_json(
        StatusCode::OK,
        json!({
            "enabled": true,
            "activeGrants": active_grants,
            "taintedSessions": tainted_sessions,
            "pendingFacts": pending_facts,
        }),
    )
}

fn owner_audit(app: &Arc<App>, owner: &server_auth::Identity) -> Response<Body> {
    let Ok(guard) = app.hermes_diary_bridge.inner.lock() else {
        return no_store_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "state_unavailable" }),
        );
    };
    let entries: Vec<&AuditEntry> = guard
        .audit
        .iter()
        .filter(|e| e.user_id == owner.user.id)
        .take(100)
        .collect();
    no_store_json(StatusCode::OK, json!({ "entries": entries }))
}

fn owner_list_facts(app: &Arc<App>, owner: &server_auth::Identity) -> Response<Body> {
    let Ok(guard) = app.hermes_diary_bridge.inner.lock() else {
        return no_store_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "state_unavailable" }),
        );
    };
    let mut pending = Vec::new();
    let mut approved = Vec::new();
    let mut rejected = Vec::new();
    for p in guard
        .proposals
        .values()
        .filter(|p| p.user_id == owner.user.id)
    {
        match p.status {
            FactStatus::Pending => pending.push(p.clone()),
            FactStatus::Approved => approved.push(p.clone()),
            FactStatus::Rejected => rejected.push(p.clone()),
        }
    }
    approved = merge_approved_facts(app.config.data_dir.as_deref(), &owner.user.id, approved);
    no_store_json(
        StatusCode::OK,
        json!({
            "pending": pending,
            "approved": approved,
            "rejected": rejected,
        }),
    )
}

async fn owner_decide_fact(
    app: &Arc<App>,
    owner: &server_auth::Identity,
    peer_ip: IpAddr,
    body: Body,
    approve: bool,
) -> Response<Body> {
    let bytes = match read_bounded_body(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let req: FactDecisionReq = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(_) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_fact_decision" }),
            );
        }
    };
    let now_ms = identity::now_ms();
    let (decided, all_approved) = {
        let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "state_unavailable" }),
            );
        };
        let Some(prop) = guard.proposals.get_mut(&req.proposal_id) else {
            return no_store_json(
                StatusCode::NOT_FOUND,
                json!({ "error": "proposal_not_found" }),
            );
        };
        if prop.user_id != owner.user.id {
            return no_store_json(
                StatusCode::FORBIDDEN,
                json!({ "error": "cross_tenant_forbidden" }),
            );
        }
        if prop.status != FactStatus::Pending {
            return no_store_json(
                StatusCode::CONFLICT,
                json!({ "error": "proposal_already_decided" }),
            );
        }
        prop.status = if approve {
            FactStatus::Approved
        } else {
            FactStatus::Rejected
        };
        prop.decided_at_ms = Some(now_ms);
        let decided = prop.clone();
        let all_approved: Vec<FactProposal> = guard
            .proposals
            .values()
            .filter(|p| p.user_id == owner.user.id && p.status == FactStatus::Approved)
            .cloned()
            .collect();
        (decided, all_approved)
    };

    if approve {
        if let Some(data_dir) = app.config.data_dir.as_deref() {
            let merged = merge_approved_facts(Some(data_dir), &owner.user.id, all_approved);
            persist_approved_facts(data_dir, &owner.user.id, &merged);
        }
    }

    record_audit(
        app,
        AuditEntry {
            id: random_uuid_v4(),
            ts_utc: now_utc_iso(),
            user_id: owner.user.id.clone(),
            grant_id: Some(decided.grant_id.clone()),
            hermes_session_id: Some(decided.hermes_session_id.clone()),
            event_type: if approve {
                "fact_approved".to_owned()
            } else {
                "fact_rejected".to_owned()
            },
            operation: if approve {
                "facts_approve".to_owned()
            } else {
                "facts_reject".to_owned()
            },
            scope_summary: Some(decided.source_scope.clone()),
            entries_returned: 0,
            bytes_returned: 0,
            model_id: None,
            provider_class: "local".to_owned(),
            decision: "allow".to_owned(),
            deny_reason: None,
            source_ip: peer_ip.to_string(),
        },
    );

    no_store_json(
        StatusCode::OK,
        json!({
            "proposalId": decided.id,
            "status": decided.status,
            "decidedAtMs": decided.decided_at_ms,
        }),
    )
}

// =========================================================================
// Surface B — Hermes Read-Only Bridge Routes (Private LAN + `ndb1.` Grant)
// =========================================================================

fn check_sliding_limit(
    map: &mut HashMap<String, VecDeque<Instant>>,
    key: &str,
    limit: usize,
    now: Instant,
) -> bool {
    let q = map.entry(key.to_owned()).or_default();
    while q
        .front()
        .is_some_and(|&t| now.saturating_duration_since(t) >= RATE_WINDOW)
    {
        q.pop_front();
    }
    if q.len() >= limit {
        return false;
    }
    q.push_back(now);
    true
}

fn has_query_param(query: &str, key: &str) -> bool {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .any(|pair| pair.split('=').next() == Some(key))
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        if k == key {
            return percent_decode_utf8(v);
        }
    }
    None
}

fn percent_decode_utf8(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = *bytes.get(i)?;
        if b == b'%' {
            let h1 = *bytes.get(i + 1)?;
            let h2 = *bytes.get(i + 2)?;
            let pair = [h1, h2];
            let hex = std::str::from_utf8(&pair).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
        } else if b == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Classify the active Hermes model provider via `provider_egress` op 1 (fail closed).
fn verify_local_provider(headers: &HeaderMap) -> Result<String, (&'static str, &'static str)> {
    let raw = headers
        .get("x-noevia-model-provider")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(("local_model_required", "unknown_refused"))?;

    let provider_val: Value =
        serde_json::from_str(raw).map_err(|_| ("local_model_required", "unknown_refused"))?;
    if !provider_val.is_object() {
        return Err(("local_model_required", "unknown_refused"));
    }
    let mut input = vec![1u8];
    let payload = serde_json::to_vec(&json!([provider_val]))
        .map_err(|_| ("local_model_required", "unknown_refused"))?;
    input.extend_from_slice(&payload);
    let (status, out_bytes) = provider_egress::call(&input);
    if status != 0 {
        return Err(("local_model_required", "unknown_refused"));
    }
    let out: Value = serde_json::from_slice(&out_bytes)
        .map_err(|_| ("local_model_required", "unknown_refused"))?;
    match out.get("external").and_then(Value::as_bool) {
        Some(false) => {
            let model_id = headers
                .get("x-noevia-model-id")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .unwrap_or("local")
                .to_owned();
            Ok(model_id)
        }
        Some(true) => Err(("local_model_required", "external_refused")),
        None => Err(("local_model_required", "unknown_refused")),
    }
}

struct InFlightGuard {
    state: Arc<BridgeState>,
    gid: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.inner.lock() {
            if let Some(rec) = guard.grants.get_mut(&self.gid) {
                rec.in_flight = false;
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProposeFactReq {
    fact: String,
    source_scope: String,
}

fn validate_proposed_fact(fact: &str, source_scope: &str) -> Result<String, &'static str> {
    let trimmed = fact.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_FACT_CHARS {
        return Err("fact_length_invalid");
    }
    if trimmed.contains('\n') || trimmed.contains('\r') || trimmed.chars().any(|c| c.is_control()) {
        return Err("fact_must_be_single_line");
    }
    let lower = trimmed.to_ascii_lowercase();
    for forbidden in [
        "## ",
        "### ",
        "**me:**",
        "**assistant:**",
        "<!-- xid:",
        "```",
    ] {
        if lower.contains(forbidden) {
            return Err("raw_diary_quote_forbidden");
        }
    }
    let scope = source_scope.trim();
    if scope.is_empty()
        || scope.len() > 64
        || !scope
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
    {
        return Err("invalid_source_scope");
    }
    Ok(trimmed.to_owned())
}

/// Strict allowlist for D5 read-only Diary context/memory files.
pub fn is_allowlisted_context_path(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > 128 || raw.contains('\0') || raw.contains('\\') {
        return false;
    }
    if raw.starts_with('/') || raw.contains("..") {
        return false;
    }
    if matches!(raw, "MEMORY.md" | "context.md" | "instructions.md") {
        return true;
    }
    let rest = raw
        .strip_prefix("memory/")
        .or_else(|| raw.strip_prefix("context/"));
    let Some(name) = rest else {
        return false;
    };
    !name.is_empty()
        && !name.contains('/')
        && name.ends_with(".md")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn clip_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s.get(..end).unwrap_or("").to_owned(), true)
}

fn parse_diary_heading_date(line: &str) -> Option<NaiveDate> {
    let rest = line.trim().strip_prefix("## ")?;
    let after_comma = rest.split_once(", ")?.1.trim();
    NaiveDate::parse_from_str(after_comma, "%B %e, %Y")
        .or_else(|_| NaiveDate::parse_from_str(after_comma, "%B %d, %Y"))
        .or_else(|_| NaiveDate::parse_from_str(after_comma, "%Y-%m-%d"))
        .ok()
}

/// Extract entries from a `GET /api/day?month=YYYY-MM` log strictly within `[from..=to]`.
pub fn slice_month_log_by_dates(log: &str, from: NaiveDate, to: NaiveDate) -> (String, u32) {
    let mut out = String::new();
    let mut keeping = false;
    let mut matched_days: u32 = 0;
    for line in log.lines() {
        if line.starts_with("## ") {
            if let Some(d) = parse_diary_heading_date(line) {
                if d >= from && d <= to {
                    keeping = true;
                    matched_days += 1;
                } else {
                    keeping = false;
                }
            } else {
                keeping = false;
            }
        }
        if keeping {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
    }
    (out, matched_days)
}

async fn serve_internal(
    app: &Arc<App>,
    cfg: &BridgeConfig,
    peer_ip: IpAddr,
    path: &str,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let query = parts.uri.query().unwrap_or("");
    let ip_str = peer_ip.to_string();
    let sub = path.strip_prefix(INTERNAL_PREFIX).unwrap_or("");

    let deny = |status: StatusCode,
                user_id: &str,
                grant_id: Option<String>,
                sid: Option<String>,
                operation: &str,
                provider_class: &str,
                reason: &'static str| {
        record_audit(
            app,
            AuditEntry {
                id: random_uuid_v4(),
                ts_utc: now_utc_iso(),
                user_id: user_id.to_owned(),
                grant_id,
                hermes_session_id: sid,
                event_type: "denied".to_owned(),
                operation: operation.to_owned(),
                scope_summary: None,
                entries_returned: 0,
                bytes_returned: 0,
                model_id: None,
                provider_class: provider_class.to_owned(),
                decision: "deny".to_owned(),
                deny_reason: Some(reason.to_owned()),
                source_ip: ip_str.clone(),
            },
        );
        no_store_json(status, json!({ "error": reason }))
    };

    // 1. Direct socket peer IP must be in private LAN allowlist (never trust X-Forwarded-For).
    if !cfg.allows_ip(peer_ip) {
        return deny(
            StatusCode::FORBIDDEN,
            "unknown",
            None,
            None,
            "network_check",
            "unknown_refused",
            "ip_not_allowed",
        );
    }

    // 2. Refuse `?token=` query string.
    if has_query_param(query, "token") {
        return deny(
            StatusCode::BAD_REQUEST,
            "unknown",
            None,
            None,
            "auth",
            "unknown_refused",
            "query_token_forbidden",
        );
    }

    // 3. Structural read-only route & method allowlist (zero write/delete/export endpoints exist).
    #[derive(Clone, Copy)]
    enum Op {
        Months,
        Day,
        Range,
        Context,
        FactsPropose,
        FactsApproved,
        SessionPolicy,
    }
    let (op, required_scope, canonical_tool) = match (&parts.method, sub) {
        (&Method::GET, "/months") => (Op::Months, Some("months"), "noevia_diary_list_months"),
        (&Method::GET, "/day") => (Op::Day, Some("day"), "noevia_diary_read_day"),
        (&Method::GET, "/range") => (Op::Range, Some("range"), "noevia_diary_read_range"),
        (&Method::GET, "/context") => (Op::Context, Some("context"), "noevia_diary_read_context"),
        (&Method::POST, "/facts/propose") => (Op::FactsPropose, None, "noevia_diary_propose_fact"),
        (&Method::GET, "/facts/approved") => (Op::FactsApproved, None, "noevia_diary_read_facts"),
        (&Method::GET, "/session-policy") => (Op::SessionPolicy, None, "noevia_diary_policy"),
        (m, _) if matches!(*m, Method::PUT | Method::DELETE | Method::PATCH) => {
            return deny(
                StatusCode::METHOD_NOT_ALLOWED,
                "unknown",
                None,
                None,
                "write_refused",
                "unknown_refused",
                "route_forbidden",
            );
        }
        _ => {
            return deny(
                StatusCode::FORBIDDEN,
                "unknown",
                None,
                None,
                "unknown",
                "unknown_refused",
                "route_forbidden",
            );
        }
    };
    let op_name = match op {
        Op::Months => "list_months",
        Op::Day => "read_day",
        Op::Range => "read_range",
        Op::Context => "read_context_file",
        Op::FactsPropose => "fact_proposed",
        Op::FactsApproved => "read_approved_facts",
        Op::SessionPolicy => "session_policy",
    };

    let declared_tool = parts
        .headers
        .get("x-hermes-tool-name")
        .and_then(|v| v.to_str().ok())
        .unwrap_or(canonical_tool);
    if !policy_leaves::diary_scope::is_diary_tool(declared_tool) {
        return deny(
            StatusCode::FORBIDDEN,
            "unknown",
            None,
            None,
            op_name,
            "unknown_refused",
            "invalid_diary_tool",
        );
    }

    // 4. Pre-auth bad-token lockout (10 bad tokens / min / IP -> 429).
    let now_inst = Instant::now();
    let bad_token_locked_out = {
        if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
            let q = guard.bad_tokens_by_ip.entry(ip_str.clone()).or_default();
            while q
                .front()
                .is_some_and(|&t| now_inst.saturating_duration_since(t) >= RATE_WINDOW)
            {
                q.pop_front();
            }
            q.len() >= MAX_BAD_TOKENS_PER_MIN
        } else {
            false
        }
    };
    if bad_token_locked_out {
        return deny(
            StatusCode::TOO_MANY_REQUESTS,
            "unknown",
            None,
            None,
            op_name,
            "unknown_refused",
            "rate_limited",
        );
    }

    // 5. Extract & verify `Authorization: Bearer ndb1....`.
    let auth_header = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim);
    let Some(token) = auth_header.filter(|s| !s.is_empty()) else {
        return deny(
            StatusCode::UNAUTHORIZED,
            "unknown",
            None,
            None,
            op_name,
            "unknown_refused",
            "grant_missing",
        );
    };

    let key = match load_bridge_key(app) {
        Ok(k) => k,
        Err(_) => {
            return no_store_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "signing_key_unavailable" }),
            );
        }
    };
    let now_ms = identity::now_ms();
    let payload = match verify_grant_stateless(&key, token, now_ms) {
        Ok(p) => p,
        Err(reason) => {
            if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
                guard
                    .bad_tokens_by_ip
                    .entry(ip_str.clone())
                    .or_default()
                    .push_back(now_inst);
            }
            return deny(
                StatusCode::UNAUTHORIZED,
                "unknown",
                None,
                None,
                op_name,
                "unknown_refused",
                reason,
            );
        }
    };

    // 6. Verify session-id header binding & reject any cross-tenant user override headers/params.
    let hdr_sid = parts
        .headers
        .get("x-hermes-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    if hdr_sid != Some(payload.sid.as_str()) {
        return deny(
            StatusCode::FORBIDDEN,
            &payload.uid,
            Some(payload.gid.clone()),
            hdr_sid.map(str::to_owned),
            op_name,
            "unknown_refused",
            "session_mismatch",
        );
    }
    if let Some(claimed_uid) = parts
        .headers
        .get("x-cowork-user-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if claimed_uid != payload.uid {
            return deny(
                StatusCode::FORBIDDEN,
                &payload.uid,
                Some(payload.gid.clone()),
                Some(payload.sid.clone()),
                op_name,
                "unknown_refused",
                "cross_tenant_forbidden",
            );
        }
    }
    if let Some(q_uid) = query_param(query, "userId") {
        if q_uid != payload.uid {
            return deny(
                StatusCode::FORBIDDEN,
                &payload.uid,
                Some(payload.gid.clone()),
                Some(payload.sid.clone()),
                op_name,
                "unknown_refused",
                "cross_tenant_forbidden",
            );
        }
    }

    // 7. Verify local-only model invariant via `provider_egress` (fail closed on external/unknown).
    let model_id = match verify_local_provider(&parts.headers) {
        Ok(m) => m,
        Err((reason, pclass)) => {
            return deny(
                StatusCode::FORBIDDEN,
                &payload.uid,
                Some(payload.gid.clone()),
                Some(payload.sid.clone()),
                op_name,
                pclass,
                reason,
            );
        }
    };

    // 8. Verify stateful ledger (token hash, revocation, expiry, idle, scope, rate limit, concurrency).
    // IMPORTANT: release `inner` mutex BEFORE calling `deny()` / `record_audit()` to avoid re-entrant lock deadlock.
    let token_hash = sha256_bytes(token.as_bytes());
    let ledger_check: Result<(Role, InFlightGuard), (StatusCode, &'static str)> = {
        let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "state_unavailable" }),
            );
        };
        match guard.grants.get(&payload.gid).cloned() {
            None => Err((StatusCode::UNAUTHORIZED, "grant_invalid")),
            Some(rec)
                if rec.token_hash != token_hash
                    || rec.user_id != payload.uid
                    || rec.sid != payload.sid =>
            {
                Err((StatusCode::UNAUTHORIZED, "grant_invalid"))
            }
            Some(rec) if rec.revoked_at_ms.is_some() => {
                Err((StatusCode::FORBIDDEN, "grant_revoked"))
            }
            Some(rec) if now_ms >= rec.exp_ms || now_ms - rec.last_used_ms >= rec.idle_ms => {
                Err((StatusCode::FORBIDDEN, "grant_expired"))
            }
            Some(rec)
                if required_scope
                    .is_some_and(|req_scope| !rec.scope.iter().any(|s| s == req_scope)) =>
            {
                Err((StatusCode::FORBIDDEN, "route_forbidden"))
            }
            Some(rec) if rec.in_flight => Err((StatusCode::TOO_MANY_REQUESTS, "rate_limited")),
            Some(rec) => {
                let is_diary_read = matches!(op, Op::Months | Op::Day | Op::Range | Op::Context);
                if is_diary_read
                    && (rec.calls_used >= rec.max_calls || rec.bytes_used >= rec.max_bytes)
                {
                    Err((StatusCode::TOO_MANY_REQUESTS, "cap_exceeded"))
                } else if is_diary_read
                    && (!check_sliding_limit(
                        &mut guard.read_hits_by_grant,
                        &rec.gid,
                        MAX_READS_PER_MIN,
                        now_inst,
                    ) || !check_sliding_limit(
                        &mut guard.read_hits_by_ip,
                        &ip_str,
                        MAX_READS_PER_MIN,
                        now_inst,
                    ))
                {
                    Err((StatusCode::TOO_MANY_REQUESTS, "rate_limited"))
                } else {
                    if let Some(slot) = guard.grants.get_mut(&payload.gid) {
                        slot.in_flight = true;
                        slot.last_used_ms = now_ms;
                    }
                    Ok((
                        rec.role,
                        InFlightGuard {
                            state: Arc::clone(&app.hermes_diary_bridge),
                            gid: payload.gid.clone(),
                        },
                    ))
                }
            }
        }
    };
    let (owner_role, _flight_guard) = match ledger_check {
        Ok(ok) => ok,
        Err((status, reason)) => {
            return deny(
                status,
                &payload.uid,
                Some(payload.gid.clone()),
                Some(payload.sid.clone()),
                op_name,
                "local",
                reason,
            );
        }
    };

    match op {
        Op::SessionPolicy => {
            return no_store_json(
                StatusCode::OK,
                json!({
                    "hermesSessionId": payload.sid,
                    "diaryTainted": true,
                    "allowExternalProviders": false,
                    "allowExternalTools": false,
                    "ephemeralTranscript": true,
                    "memoryWriteMode": "owner_approved_proposals_only",
                }),
            );
        }
        Op::FactsApproved => {
            let facts: Vec<FactProposal> = {
                let list = app
                    .hermes_diary_bridge
                    .inner
                    .lock()
                    .map(|g| {
                        g.proposals
                            .values()
                            .filter(|p| {
                                p.user_id == payload.uid && p.status == FactStatus::Approved
                            })
                            .cloned()
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                merge_approved_facts(app.config.data_dir.as_deref(), &payload.uid, list)
            };
            return no_store_json(StatusCode::OK, json!({ "facts": facts }));
        }
        Op::FactsPropose => {
            let bytes = match read_bounded_body(body).await {
                Ok(b) => b,
                Err(r) => return *r,
            };
            let req: ProposeFactReq = match serde_json::from_slice(&bytes) {
                Ok(r) => r,
                Err(_) => {
                    return deny(
                        StatusCode::BAD_REQUEST,
                        &payload.uid,
                        Some(payload.gid.clone()),
                        Some(payload.sid.clone()),
                        op_name,
                        "local",
                        "invalid_fact_proposal",
                    );
                }
            };
            let clean_fact = match validate_proposed_fact(&req.fact, &req.source_scope) {
                Ok(f) => f,
                Err(reason) => {
                    return deny(
                        StatusCode::BAD_REQUEST,
                        &payload.uid,
                        Some(payload.gid.clone()),
                        Some(payload.sid.clone()),
                        op_name,
                        "local",
                        reason,
                    );
                }
            };
            let proposal_id = random_uuid_v4();
            let scope_summary = req.source_scope.trim().to_owned();
            let proposal = FactProposal {
                id: proposal_id.clone(),
                user_id: payload.uid.clone(),
                grant_id: payload.gid.clone(),
                hermes_session_id: payload.sid.clone(),
                fact: clean_fact,
                source_scope: scope_summary.clone(),
                status: FactStatus::Pending,
                created_at_ms: now_ms,
                decided_at_ms: None,
            };
            let cap_exceeded = if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
                let pending_count = guard
                    .proposals
                    .values()
                    .filter(|p| p.user_id == payload.uid && p.status == FactStatus::Pending)
                    .count();
                if pending_count >= MAX_PENDING_PROPOSALS_PER_USER {
                    true
                } else {
                    guard.proposals.insert(proposal_id.clone(), proposal);
                    false
                }
            } else {
                return no_store_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "state_unavailable" }),
                );
            };
            if cap_exceeded {
                return deny(
                    StatusCode::TOO_MANY_REQUESTS,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "cap_exceeded",
                );
            }
            record_audit(
                app,
                AuditEntry {
                    id: random_uuid_v4(),
                    ts_utc: now_utc_iso(),
                    user_id: payload.uid.clone(),
                    grant_id: Some(payload.gid.clone()),
                    hermes_session_id: Some(payload.sid.clone()),
                    event_type: "fact_proposed".to_owned(),
                    operation: op_name.to_owned(),
                    scope_summary: Some(scope_summary),
                    entries_returned: 0,
                    bytes_returned: 0,
                    model_id: Some(model_id),
                    provider_class: "local".to_owned(),
                    decision: "allow".to_owned(),
                    deny_reason: None,
                    source_ip: ip_str,
                },
            );
            return no_store_json(
                StatusCode::ACCEPTED,
                json!({
                    "proposalId": proposal_id,
                    "status": "pending",
                    "saved": false,
                }),
            );
        }
        Op::Months | Op::Day | Op::Range | Op::Context => {}
    }

    // 9. Load owner's Diary Tenant (strictly for `payload.uid`) & Sidecar.
    let Some(diary) = app.diary.as_ref() else {
        return no_store_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "diary_unavailable" }),
        );
    };
    let Some(data_dir) = app.config.data_dir.clone() else {
        return no_store_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "diary_unavailable" }),
        );
    };
    let app_clone = Arc::clone(app);
    let uid_for_load = payload.uid.clone();
    let tenant = match tokio::task::spawn_blocking(move || {
        let store = app_clone.identity.store_blocking().map_err(|_| ())?;
        server_diary::Tenant::load_user(
            &uid_for_load,
            owner_role,
            &store,
            &data_dir,
            &app_clone.config.diary,
        )
        .map_err(|_| ())
    })
    .await
    {
        Ok(Ok(t)) => t,
        _ => {
            return no_store_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "diary_tenant_unavailable" }),
            );
        }
    };

    let remaining_budget = app
        .hermes_diary_bridge
        .inner
        .lock()
        .ok()
        .and_then(|g| {
            g.grants
                .get(&payload.gid)
                .map(|r| r.max_bytes.saturating_sub(r.bytes_used))
        })
        .unwrap_or(0);
    if remaining_budget == 0 {
        return deny(
            StatusCode::TOO_MANY_REQUESTS,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "local",
            "cap_exceeded",
        );
    }

    // 10. Execute strictly read-only upstream `noevia-diary` call(s).
    let sidecar = diary.sidecar();
    let (resp_json, scope_summary, entries_returned, bytes_returned) = match op {
        Op::Months => {
            let reply = match sidecar
                .fetch_json(
                    &tenant,
                    reqwest::Method::GET,
                    "/api/months",
                    None,
                    SIDECAR_TIMEOUT,
                )
                .await
            {
                Ok(r) if r.ok => r,
                _ => {
                    return no_store_json(
                        StatusCode::BAD_GATEWAY,
                        json!({ "error": "diary_upstream_failed" }),
                    );
                }
            };
            let mut months: Vec<String> = Vec::new();
            if let Some(js_json::JValue::Obj(obj)) = reply.body.as_ref() {
                if let Some((_, js_json::JValue::Arr(arr))) =
                    obj.iter().find(|(k, _)| k == "months")
                {
                    for item in arr.iter().take(MAX_MONTHS_LIST) {
                        match item {
                            js_json::JValue::Str(s) => months.push(s.clone()),
                            js_json::JValue::Obj(m) => {
                                if let Some((_, js_json::JValue::Str(v))) =
                                    m.iter().find(|(k, _)| k == "month" || k == "id")
                                {
                                    months.push(v.clone());
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            let cap = MAX_MONTHS_BYTES.min(remaining_budget);
            let mut kept = Vec::new();
            let mut bytes = 0usize;
            for m in months {
                if bytes + m.len() + 3 > cap {
                    break;
                }
                bytes += m.len() + 3;
                kept.push(m);
            }
            let count = kept.len() as u32;
            (json!({ "months": kept }), "months".to_owned(), count, bytes)
        }
        Op::Day => {
            let cap = MAX_DAY_BYTES.min(remaining_budget);
            if let Some(date_s) = query_param(query, "date").filter(|s| !s.is_empty()) {
                let Ok(date) = NaiveDate::parse_from_str(date_s.trim(), "%Y-%m-%d") else {
                    return deny(
                        StatusCode::BAD_REQUEST,
                        &payload.uid,
                        Some(payload.gid.clone()),
                        Some(payload.sid.clone()),
                        op_name,
                        "local",
                        "invalid_date",
                    );
                };
                let month = date.format("%Y-%m").to_string();
                let upstream = format!("/api/day?month={month}");
                let reply = match sidecar
                    .fetch_json(
                        &tenant,
                        reqwest::Method::GET,
                        &upstream,
                        None,
                        SIDECAR_TIMEOUT,
                    )
                    .await
                {
                    Ok(r) if r.ok => r,
                    _ => {
                        return no_store_json(
                            StatusCode::BAD_GATEWAY,
                            json!({ "error": "diary_upstream_failed" }),
                        );
                    }
                };
                let full_log = extract_jstring(&reply.body, "log").unwrap_or_default();
                let (sliced, count) = slice_month_log_by_dates(&full_log, date, date);
                let (text, truncated) = clip_utf8(&sliced, cap);
                let bytes = text.len();
                (
                    json!({ "date": date_s.trim(), "text": text, "truncated": truncated }),
                    date_s.trim().to_owned(),
                    count,
                    bytes,
                )
            } else {
                let tz = query_param(query, "tz").filter(|s| !s.is_empty() && s.len() <= 64);
                let upstream = match tz.as_deref() {
                    Some(t)
                        if t.bytes().all(|b| {
                            b.is_ascii_alphanumeric()
                                || matches!(b, b'/' | b'_' | b'-' | b'+' | b':')
                        }) =>
                    {
                        format!("/api/day?tz={t}")
                    }
                    Some(_) => {
                        return deny(
                            StatusCode::BAD_REQUEST,
                            &payload.uid,
                            Some(payload.gid.clone()),
                            Some(payload.sid.clone()),
                            op_name,
                            "local",
                            "invalid_tz",
                        );
                    }
                    None => "/api/day".to_owned(),
                };
                let reply = match sidecar
                    .fetch_json(
                        &tenant,
                        reqwest::Method::GET,
                        &upstream,
                        None,
                        SIDECAR_TIMEOUT,
                    )
                    .await
                {
                    Ok(r) if r.ok => r,
                    _ => {
                        return no_store_json(
                            StatusCode::BAD_GATEWAY,
                            json!({ "error": "diary_upstream_failed" }),
                        );
                    }
                };
                let day = extract_jstring(&reply.body, "day").unwrap_or_else(|| "today".to_owned());
                let raw_log = extract_jstring(&reply.body, "today_log").unwrap_or_default();
                let (text, truncated) = clip_utf8(&raw_log, cap);
                let bytes = text.len();
                let count = u32::from(!text.is_empty());
                (
                    json!({ "date": day, "text": text, "truncated": truncated }),
                    day,
                    count,
                    bytes,
                )
            }
        }
        Op::Range => {
            let (Some(from_s), Some(to_s)) = (
                query_param(query, "from").filter(|s| !s.is_empty()),
                query_param(query, "to").filter(|s| !s.is_empty()),
            ) else {
                return deny(
                    StatusCode::BAD_REQUEST,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "range_required",
                );
            };
            let (Ok(from), Ok(to)) = (
                NaiveDate::parse_from_str(from_s.trim(), "%Y-%m-%d"),
                NaiveDate::parse_from_str(to_s.trim(), "%Y-%m-%d"),
            ) else {
                return deny(
                    StatusCode::BAD_REQUEST,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "invalid_date",
                );
            };
            let span = (to - from).num_days() + 1;
            if span <= 0 || span > MAX_RANGE_DAYS {
                return deny(
                    StatusCode::BAD_REQUEST,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "range_too_large",
                );
            }
            let m1 = from.format("%Y-%m").to_string();
            let m2 = to.format("%Y-%m").to_string();
            let mut months_to_fetch = vec![m1.clone()];
            if m2 != m1 {
                months_to_fetch.push(m2);
            }
            let mut combined = String::new();
            let mut total_days = 0u32;
            let mut seen_months = HashSet::new();
            for m in months_to_fetch {
                if !seen_months.insert(m.clone()) {
                    continue;
                }
                let upstream = format!("/api/day?month={m}");
                let reply = match sidecar
                    .fetch_json(
                        &tenant,
                        reqwest::Method::GET,
                        &upstream,
                        None,
                        SIDECAR_TIMEOUT,
                    )
                    .await
                {
                    Ok(r) if r.ok => r,
                    _ => {
                        return no_store_json(
                            StatusCode::BAD_GATEWAY,
                            json!({ "error": "diary_upstream_failed" }),
                        );
                    }
                };
                let full_log = extract_jstring(&reply.body, "log").unwrap_or_default();
                let (part, count) = slice_month_log_by_dates(&full_log, from, to);
                if !part.is_empty() {
                    if !combined.is_empty() {
                        combined.push_str("\n\n");
                    }
                    combined.push_str(&part);
                    total_days += count;
                }
            }
            let cap = MAX_RANGE_BYTES.min(remaining_budget);
            let (text, truncated) = clip_utf8(&combined, cap);
            let bytes = text.len();
            let scope_summary = format!("{}..{}", from_s.trim(), to_s.trim());
            (
                json!({
                    "from": from_s.trim(),
                    "to": to_s.trim(),
                    "entries": total_days,
                    "text": text,
                    "truncated": truncated,
                }),
                scope_summary,
                total_days,
                bytes,
            )
        }
        Op::Context => {
            let Some(rel_path) = query_param(query, "path") else {
                return deny(
                    StatusCode::BAD_REQUEST,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "path_required",
                );
            };
            if !is_allowlisted_context_path(&rel_path) {
                return deny(
                    StatusCode::FORBIDDEN,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "path_forbidden",
                );
            }
            let req_body =
                Bytes::from(serde_json::to_vec(&json!({ "path": rel_path })).unwrap_or_default());
            let reply = match sidecar
                .fetch_json(
                    &tenant,
                    reqwest::Method::POST,
                    "/api/file",
                    Some(req_body),
                    SIDECAR_TIMEOUT,
                )
                .await
            {
                Ok(r) if r.ok => r,
                Ok(r) if r.status == 404 => {
                    return no_store_json(
                        StatusCode::NOT_FOUND,
                        json!({ "error": "context_file_not_found" }),
                    );
                }
                _ => {
                    return no_store_json(
                        StatusCode::BAD_GATEWAY,
                        json!({ "error": "diary_upstream_failed" }),
                    );
                }
            };
            let raw_content = extract_jstring(&reply.body, "content").unwrap_or_default();
            let cap = MAX_CONTEXT_BYTES.min(remaining_budget);
            let (text, truncated) = clip_utf8(&raw_content, cap);
            let bytes = text.len();
            (
                json!({ "path": rel_path, "text": text, "truncated": truncated }),
                rel_path,
                u32::from(!text.is_empty()),
                bytes,
            )
        }
        Op::FactsPropose | Op::FactsApproved | Op::SessionPolicy => {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "unexpected_op" }),
            );
        }
    };

    // 11. Atomically account call & byte usage and record metadata-only audit entry.
    if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
        if let Some(rec) = guard.grants.get_mut(&payload.gid) {
            rec.calls_used = rec.calls_used.saturating_add(1);
            rec.bytes_used = rec.bytes_used.saturating_add(bytes_returned);
            rec.last_used_ms = identity::now_ms();
        }
    }
    record_audit(
        app,
        AuditEntry {
            id: random_uuid_v4(),
            ts_utc: now_utc_iso(),
            user_id: payload.uid,
            grant_id: Some(payload.gid),
            hermes_session_id: Some(payload.sid),
            event_type: "read".to_owned(),
            operation: op_name.to_owned(),
            scope_summary: Some(scope_summary),
            entries_returned,
            bytes_returned,
            model_id: Some(model_id),
            provider_class: "local".to_owned(),
            decision: "allow".to_owned(),
            deny_reason: None,
            source_ip: ip_str,
        },
    );

    no_store_json(StatusCode::OK, resp_json)
}

fn extract_jstring(body: &Option<js_json::JValue>, field: &str) -> Option<String> {
    let js_json::JValue::Obj(obj) = body.as_ref()? else {
        return None;
    };
    obj.iter()
        .find(|(k, _)| k == field)
        .and_then(|(_, v)| match v {
            js_json::JValue::Str(s) => Some(s.clone()),
            _ => None,
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn private_cidr_accepts_lan_and_loopback_and_refuses_public_or_wildcard() {
        assert!(PrivateCidr::parse_private("127.0.0.1/32").is_ok());
        assert!(PrivateCidr::parse_private("10.0.0.0/24").is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("192.168.1.5").is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("172.16.0.10/32").is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("::1/128").is_ok());
        assert!(PrivateCidr::parse_private("fd00::1/128").is_ok()); // host-hygiene: allow link-local-ula -- synthetic ULA IPv6 CIDR test

        for bad in [
            "",
            "0.0.0.0/0",
            "::/0",
            "8.8.8.8/32",
            "1.1.1.1",
            "10.0.0.0/7", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 boundary test
            "172.16.0.0/11", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 boundary test
            "2001:db8::1/128",
        ] {
            assert!(
                PrivateCidr::parse_private(bad).is_err(),
                "should refuse {bad}"
            );
        }
    }

    #[test]
    fn config_fails_closed_by_default_in_ci_on_bad_switch_or_missing_ips() {
        let off = BridgeConfig::from_lookup(|_| None).unwrap();
        assert!(off.is_none());
        assert!(
            BridgeConfig::from_lookup(|k| (k == SWITCH_ENV).then(|| "0".into()))
                .unwrap()
                .is_none()
        );
        assert!(BridgeConfig::from_lookup(|k| (k == SWITCH_ENV).then(|| "true".into())).is_err());
        assert!(BridgeConfig::from_lookup(|k| (k == SWITCH_ENV).then(|| "1".into())).is_err());
        assert!(BridgeConfig::from_lookup(|k| match k {
            SWITCH_ENV => Some("1".into()),
            ALLOWED_IPS_ENV => Some("127.0.0.1/32".into()),
            "CI" => Some("true".into()),
            _ => None,
        })
        .is_err());
        let ok = BridgeConfig::from_lookup(|k| match k {
            SWITCH_ENV => Some("1".into()),
            ALLOWED_IPS_ENV => Some("127.0.0.1/32, 10.20.0.0/24".into()), // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 config test
            _ => None,
        })
        .unwrap()
        .unwrap();
        assert!(ok.allows_ip("127.0.0.1".parse().unwrap()));
        assert!(ok.allows_ip("10.20.0.42".parse().unwrap())); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 config test
        assert!(!ok.allows_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn grant_sign_verify_and_tamper_refusal() {
        let key = hkdf_sha256_32(&[7u8; 32], HKDF_INFO).unwrap();
        let now = 1_800_000_000_000i64;
        let payload = GrantPayload {
            v: 1,
            gid: random_uuid_v4(),
            uid: "00000000-0000-4000-8000-000000000001".into(),
            sid: "hermes-sess-1".into(),
            scope: vec!["months".into(), "day".into()],
            iat: now,
            exp: now + 900_000,
            idle: 300_000,
            max_calls: 20,
            max_bytes: 131_072,
            nonce: random_b64url_16(),
        };
        let tok = sign_grant(&key, &payload).unwrap();
        assert_eq!(
            verify_grant_stateless(&key, &tok, now + 1000).unwrap(),
            payload
        );
        assert_eq!(
            verify_grant_stateless(&key, &tok, now + 900_000),
            Err("grant_expired")
        );
        let mut bad = tok.clone();
        bad.push('x');
        assert_eq!(
            verify_grant_stateless(&key, &bad, now + 1000),
            Err("grant_invalid")
        );
    }

    #[test]
    fn context_path_allowlist_refuses_traversal_and_entries() {
        assert!(is_allowlisted_context_path("MEMORY.md"));
        assert!(is_allowlisted_context_path("context.md"));
        assert!(is_allowlisted_context_path("instructions.md"));
        assert!(is_allowlisted_context_path("memory/preferences.md"));
        assert!(is_allowlisted_context_path("context/work-style.md"));
        for bad in [
            "../secrets.key",
            "/etc/passwd",
            "memory/../Entries/2026.md",
            "Entries/2026/December/December 18, 2026.md",
            "index.db",
            "memory/sub/file.md",
            "memory/notes.txt",
        ] {
            assert!(!is_allowlisted_context_path(bad), "should refuse {bad}");
        }
    }

    #[test]
    fn fact_proposal_rejects_raw_diary_quotes_and_multiline() {
        assert!(validate_proposed_fact("Prefers concise bullet summaries.", "2026-12-18").is_ok());
        assert!(validate_proposed_fact("## Saturday, December 18, 2026", "2026-12-18").is_err());
        assert!(validate_proposed_fact("**Me:** private entry text", "2026-12-18").is_err());
        assert!(validate_proposed_fact("line1\nline2", "2026-12-18").is_err());
        assert!(validate_proposed_fact(&"a".repeat(281), "2026-12-18").is_err());
    }

    #[test]
    fn month_log_date_slicing_keeps_only_requested_window() {
        let log = "## Wednesday, December 16, 2026\n### 09:00 — A\nalpha\n## Thursday, December 17, 2026\n### 10:00 — B\nbeta\n## Friday, December 18, 2026\n### 11:00 — C\ngamma\n";
        let d17 = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let (sliced, count) = slice_month_log_by_dates(log, d17, d17);
        assert_eq!(count, 1);
        assert!(sliced.contains("beta"));
        assert!(!sliced.contains("alpha"));
        assert!(!sliced.contains("gamma"));
    }
}
