//! Owner-explicit, local-only, read-only Hermes Diary bridge (`docs/spec-hermes-diary-bridge.md`).
//!
//! All 10 owner decisions (D1–D10, approved 2026-12-18 09:35 UTC) enforced:
//! - Default OFF behind held switch `NOEVIA_HERMES_DIARY_BRIDGE` (`^1$` exact, no trim).
//! - Refuses startup in CI (`CI`, `GITHUB_ACTIONS`) or `NODE_ENV=development`.
//! - Surface A (`/api/diary/hermes-bridge/*`): owner browser session (`Credential::Session` +
//!   `Role::Admin` + `diary_enabled`) ONLY; manages session unlocks, instant revokes, status,
//!   metadata-only audit log, and explicit owner Approve/Reject of D6 proposed short facts.
//! - Surface B (`/api/internal/hermes-diary/v1/*`): served on a dedicated unpublished internal
//!   listener (`NOEVIA_HERMES_DIARY_BIND`, never exposed on a proxy-fronted public `:8021`),
//!   refuses ALL forwarding headers (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`, `CF-Connecting-IP`,
//!   etc.), enforces strict narrow private LAN CIDRs (`/24..=/32` v4, `/64..=/128` v6, zero host bits,
//!   loopback/Docker-gateway refused unless explicitly opted in via `NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK=1`),
//!   requires `Authorization: Bearer ndb1.<payload>.<hmac>` AND a server-issued local-turn lease
//!   `X-Noevia-Turn-Lease: ndl1.<payload>.<hmac>` minted by Noevia's gateway after `provider_egress`
//!   op 7 (`diary_external`) verification (never trusts client `X-Noevia-Model-Provider` or
//!   `X-Noevia-Model-Id`), re-checks live account status (`users.disabled_at`, `role='admin'`,
//!   `user_features.diary_enabled`, `legacy_pending`) on every call, enforces persistent
//!   `diary_tainted` session lock across restarts, enforces read-only operations/scopes/bounds/caps/
//!   rate-limits, and writes strictly metadata-only per-tenant audit logs.

use crate::{identity, reply, serve as http_serve, App};
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{NaiveDate, Utc};
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use server_auth::{Credential, Role};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

type HmacSha256 = Hmac<Sha256>;

/// Environment switch (held OFF in release-kit). Exact `^1$` only (no trim).
pub const SWITCH_ENV: &str = "NOEVIA_HERMES_DIARY_BRIDGE";
/// Private-LAN IP/CIDR allowlist required when `NOEVIA_HERMES_DIARY_BRIDGE=1`.
pub const ALLOWED_IPS_ENV: &str = "NOEVIA_HERMES_DIARY_ALLOWED_IPS";
/// Dedicated unpublished internal bind address for Surface B (e.g. `<private-ip>:8097`).
pub const BIND_ENV: &str = "NOEVIA_HERMES_DIARY_BIND";
/// Explicit operator opt-in (`^1$` only) to allow loopback/Docker-bridge CIDRs or loopback bind.
pub const ALLOW_LOOPBACK_ENV: &str = "NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK";

pub const OWNER_PREFIX: &str = "/api/diary/hermes-bridge";
pub const INTERNAL_PREFIX: &str = "/api/internal/hermes-diary/v1";

const GRANT_PREFIX: &str = "ndb1.";
const LEASE_PREFIX: &str = "ndl1.";
const HKDF_GRANT_INFO: &[u8] = b"noevia:hermes-diary-bridge-grant";
const HKDF_LEASE_INFO: &[u8] = b"noevia:hermes-diary-bridge-lease";

/// D2 defaults & hard caps.
pub const DEFAULT_TTL_MINUTES: u64 = 15;
pub const MAX_TTL_MINUTES: u64 = 60;
pub const IDLE_TIMEOUT_MS: i64 = 5 * 60 * 1000;
const CLOCK_SKEW_MS: i64 = 15_000;
/// Short-lived server-issued gateway turn lease TTL (60s).
pub const TURN_LEASE_TTL_MS: i64 = 60_000;

/// Spec §4.2 hard volume & rate limits.
pub const MAX_CALLS_PER_GRANT: u32 = 20;
pub const MAX_BYTES_PER_GRANT: usize = 128 * 1024;
pub const MAX_MONTHS_COUNT: usize = 240;
pub const MAX_MONTHS_BYTES: usize = 8 * 1024;
pub const MAX_DAY_BYTES: usize = 16 * 1024;
pub const MAX_RANGE_DAYS: i64 = 14;
pub const MAX_RANGE_BYTES: usize = 32 * 1024;
pub const MAX_CONTEXT_BYTES: usize = 32 * 1024;
pub const MAX_APPROVED_FACTS_BYTES: usize = 32 * 1024;
pub const MAX_READS_PER_MIN: usize = 6;
pub const MAX_POLICY_PER_MIN: usize = 12;
pub const MAX_BAD_TOKENS_PER_MIN: usize = 10;
pub const MAX_DENIALS_PER_GRANT_PER_MIN: usize = 20;
pub const MAX_UNKNOWN_AUDIT_PER_IP_PER_MIN: usize = 10;
pub const MAX_BODY_BYTES: usize = 8 * 1024;
pub const MAX_TOKEN_BYTES: usize = 1024;
pub const MAX_FACT_CHARS: usize = 280;
pub const MAX_PENDING_PROPOSALS_PER_USER: usize = 50;
const MAX_AUDIT_PER_USER: usize = 500;
const MAX_UNKNOWN_AUDIT: usize = 100;
const RATE_WINDOW: Duration = Duration::from_secs(60);

/// Allowed read-only bridge scopes (explicit allowlist; no write/delete/export).
const ALLOWED_SCOPES: &[&str] = &["months", "day", "range", "context", "facts"];

/// Headers that indicate a request traversed an HTTP reverse proxy or tunnel.
const FORWARDING_HEADERS: &[&str] = &[
    "x-forwarded-for",
    "forwarded",
    "x-real-ip",
    "cf-connecting-ip",
    "true-client-ip",
    "x-forwarded-host",
    "x-forwarded-proto",
];

/// Strictly private, narrow, canonical CIDR block (no host bits set).
/// IPv4 prefixes MUST be `/24..=/32`; IPv6 prefixes MUST be `/64..=/128`.
/// Loopback (`127.0.0.0/8`, `::1/128`) and Docker bridge gateways (default docker0 / compose `.1` gateways)
/// are refused unless `allow_loopback` is explicitly opted in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivateCidr {
    V4 { network: u32, mask: u32 },
    V6 { network: u128, mask: u128 },
}

impl PrivateCidr {
    pub fn parse_private(raw: &str, allow_loopback: bool) -> Result<Self, String> {
        let s = raw.trim();
        if s.is_empty() {
            return Err("empty CIDR entry".into());
        }
        let (ip_str, prefix_opt) = match s.split_once('/') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (s, None),
        };
        let ip: IpAddr = ip_str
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
                if !(24..=32).contains(&prefix) {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV}: IPv4 prefix must be /24..=/32 (refusing wide block)"
                    ));
                }
                let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
                let raw_u32 = u32::from(v4);
                if (raw_u32 & !mask) != 0 {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV}: IPv4 CIDR has non-zero host bits"
                    ));
                }
                let net_ip = Ipv4Addr::from(raw_u32);
                let end_ip = Ipv4Addr::from(raw_u32 | !mask);
                if !is_allowed_private_v4(net_ip, allow_loopback)
                    || !is_allowed_private_v4(end_ip, allow_loopback)
                {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV}: IPv4 CIDR must be RFC 1918 private LAN (loopback/Docker gateway requires {ALLOW_LOOPBACK_ENV}=1)"
                    ));
                }
                if !allow_loopback && is_docker_bridge_gateway_v4(net_ip, end_ip) {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV}: Docker bridge gateway/subnet requires explicit {ALLOW_LOOPBACK_ENV}=1"
                    ));
                }
                Ok(PrivateCidr::V4 {
                    network: raw_u32,
                    mask,
                })
            }
            IpAddr::V6(v6) => {
                let prefix: u32 = match prefix_opt {
                    Some(p) => p
                        .parse()
                        .map_err(|_| format!("invalid IPv6 prefix in {ALLOWED_IPS_ENV}"))?,
                    None => 128,
                };
                if !(64..=128).contains(&prefix) {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV}: IPv6 prefix must be /64..=/128 (refusing wide block)"
                    ));
                }
                let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
                let raw_u128 = u128::from(v6);
                if (raw_u128 & !mask) != 0 {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV}: IPv6 CIDR has non-zero host bits"
                    ));
                }
                let net_ip = Ipv6Addr::from(raw_u128);
                let end_ip = Ipv6Addr::from(raw_u128 | !mask);
                if !is_allowed_private_v6(net_ip, allow_loopback)
                    || !is_allowed_private_v6(end_ip, allow_loopback)
                {
                    return Err(format!(
                        "{ALLOWED_IPS_ENV}: IPv6 CIDR must be RFC 4193 ULA (::1 requires {ALLOW_LOOPBACK_ENV}=1)"
                    ));
                }
                Ok(PrivateCidr::V6 {
                    network: raw_u128,
                    mask,
                })
            }
        }
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let normalized = match ip {
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            },
            IpAddr::V4(v4) => IpAddr::V4(v4),
        };
        match (self, normalized) {
            (PrivateCidr::V4 { network, mask }, IpAddr::V4(v4)) => {
                (u32::from(v4) & *mask) == *network
            }
            (PrivateCidr::V6 { network, mask }, IpAddr::V6(v6)) => {
                (u128::from(v6) & *mask) == *network
            }
            _ => false,
        }
    }
}

fn is_rfc1918_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
}

fn is_allowed_private_v4(ip: Ipv4Addr, allow_loopback: bool) -> bool {
    if ip.is_loopback() {
        return allow_loopback;
    }
    is_rfc1918_v4(ip)
}

fn is_docker_bridge_gateway_v4(net_ip: Ipv4Addr, end_ip: Ipv4Addr) -> bool {
    let o1 = net_ip.octets();
    let o2 = end_ip.octets();
    // Default docker0 bridge subnet (octet 172.17) or any Docker Compose RFC 1918 class-B `.1` gateway.
    if o1[0] == 172 && o1[1] == 17 {
        return true;
    }
    if o1 == o2 && o1[0] == 172 && (16..=31).contains(&o1[1]) && o1[3] == 1 {
        return true;
    }
    false
}

fn is_allowed_private_v6(ip: Ipv6Addr, allow_loopback: bool) -> bool {
    if ip.is_loopback() {
        return allow_loopback;
    }
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

fn parse_bind_addr(raw: &str, allow_loopback: bool) -> Result<SocketAddr, String> {
    let addr: SocketAddr = raw
        .trim()
        .parse()
        .map_err(|_| format!("{BIND_ENV} must be <private-ip>:<port>"))?;
    let ip = addr.ip();
    if ip.is_unspecified() {
        return Err(format!("{BIND_ENV} must not bind a wildcard address"));
    }
    let ok = match ip {
        IpAddr::V4(v4) => is_allowed_private_v4(v4, allow_loopback),
        IpAddr::V6(v6) => is_allowed_private_v6(v6, allow_loopback),
    };
    if !ok {
        return Err(format!(
            "{BIND_ENV} must bind a private LAN IP (loopback requires {ALLOW_LOOPBACK_ENV}=1)"
        ));
    }
    Ok(addr)
}

fn env_is_truthy_block(val: Option<&str>) -> bool {
    match val {
        None => false,
        Some(v) => {
            let low = v.trim().to_ascii_lowercase();
            !low.is_empty() && low != "0" && low != "false"
        }
    }
}

/// Validated bridge configuration parsed at startup (`Config::from_lookup`).
#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub allowed_ips: Vec<PrivateCidr>,
    pub bind_addr: Option<SocketAddr>,
    pub allow_loopback: bool,
}

impl BridgeConfig {
    /// Parses `NOEVIA_HERMES_DIARY_BRIDGE` & companion env vars fail-closed.
    ///
    /// - Unset / `""` / `"0"` (exact, no trim) -> `Ok(None)` (OFF & inert).
    /// - Exact `"1"` -> requires non-CI (`CI`, `GITHUB_ACTIONS`), non-`NODE_ENV=development`,
    ///   and valid narrow private LAN `NOEVIA_HERMES_DIARY_ALLOWED_IPS`.
    /// - Any other value (including `" 1 "` or `"true"`) -> startup error.
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let raw_switch = get(SWITCH_ENV);
        match raw_switch.as_deref() {
            None | Some("") | Some("0") => return Ok(None),
            Some("1") => {}
            Some(_) => {
                return Err(format!(
                    "{SWITCH_ENV} must be unset, empty, 0, or exact 1 (no whitespace)"
                ));
            }
        }

        if env_is_truthy_block(get("CI").as_deref())
            || env_is_truthy_block(get("GITHUB_ACTIONS").as_deref())
        {
            return Err(format!("{SWITCH_ENV}=1 is refused in CI environments"));
        }
        if get("NODE_ENV")
            .as_deref()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("development"))
        {
            return Err(format!(
                "{SWITCH_ENV}=1 is refused when NODE_ENV=development"
            ));
        }

        let allow_loopback = match get(ALLOW_LOOPBACK_ENV).as_deref() {
            None | Some("") | Some("0") => false,
            Some("1") => true,
            Some(_) => {
                return Err(format!(
                    "{ALLOW_LOOPBACK_ENV} must be unset, empty, 0, or exact 1"
                ));
            }
        };

        let raw_ips = get(ALLOWED_IPS_ENV).unwrap_or_default();
        let mut allowed_ips = Vec::new();
        for part in raw_ips.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            allowed_ips.push(PrivateCidr::parse_private(trimmed, allow_loopback)?);
        }
        if allowed_ips.is_empty() {
            return Err(format!(
                "{SWITCH_ENV}=1 requires private LAN CIDR(s) in {ALLOWED_IPS_ENV}"
            ));
        }

        let bind_addr = match get(BIND_ENV).as_deref().map(str::trim) {
            None | Some("") => None,
            Some(raw) => Some(parse_bind_addr(raw, allow_loopback)?),
        };

        Ok(Some(Self {
            allowed_ips,
            bind_addr,
            allow_loopback,
        }))
    }

    pub fn allows_ip(&self, ip: IpAddr) -> bool {
        self.allowed_ips.iter().any(|cidr| cidr.contains(ip))
    }
}

/// Canonical wire payload for `ndb1.<b64url(json)>.<b64url(hmac)>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GrantPayload {
    v: u8,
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
        let mut parts = Vec::with_capacity(self.scope.len());
        for s in &self.scope {
            let q = serde_json::to_string(s).map_err(|_| "serialize scope")?;
            parts.push(q);
        }
        let scope_json = format!("[{}]", parts.join(","));
        let gid_q = serde_json::to_string(&self.gid).map_err(|_| "serialize gid")?;
        let uid_q = serde_json::to_string(&self.uid).map_err(|_| "serialize uid")?;
        let sid_q = serde_json::to_string(&self.sid).map_err(|_| "serialize sid")?;
        let nonce_q = serde_json::to_string(&self.nonce).map_err(|_| "serialize nonce")?;
        Ok(format!(
            "{{\"exp\":{},\"gid\":{},\"iat\":{},\"idle\":{},\"max_bytes\":{},\"max_calls\":{},\"nonce\":{},\"scope\":{},\"sid\":{},\"uid\":{},\"v\":{}}}",
            self.exp,
            gid_q,
            self.iat,
            self.idle,
            self.max_bytes,
            self.max_calls,
            nonce_q,
            scope_json,
            sid_q,
            uid_q,
            self.v,
        ))
    }
}

/// Canonical wire payload for server-issued local-turn gateway lease `ndl1.<b64url(json)>.<b64url(hmac)>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnLeasePayload {
    pub v: u8,
    pub lid: String,
    pub uid: String,
    pub sid: String,
    pub model: String,
    pub provider_id: String,
    pub iat: i64,
    pub exp: i64,
    pub nonce: String,
}

impl TurnLeasePayload {
    fn canonical_json(&self) -> Result<String, &'static str> {
        let lid_q = serde_json::to_string(&self.lid).map_err(|_| "serialize lid")?;
        let uid_q = serde_json::to_string(&self.uid).map_err(|_| "serialize uid")?;
        let sid_q = serde_json::to_string(&self.sid).map_err(|_| "serialize sid")?;
        let model_q = serde_json::to_string(&self.model).map_err(|_| "serialize model")?;
        let pid_q = serde_json::to_string(&self.provider_id).map_err(|_| "serialize pid")?;
        let nonce_q = serde_json::to_string(&self.nonce).map_err(|_| "serialize nonce")?;
        Ok(format!(
            "{{\"exp\":{},\"iat\":{},\"lid\":{},\"model\":{},\"nonce\":{},\"provider_id\":{},\"sid\":{},\"uid\":{},\"v\":{}}}",
            self.exp, self.iat, lid_q, model_q, nonce_q, pid_q, sid_q, uid_q, self.v,
        ))
    }
}

/// Validates an ASCII identifier (session IDs, grant IDs, user IDs).
pub fn is_safe_ascii_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// Validates a server-resolved model ID before storing in a lease or audit log.
pub fn is_safe_model_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
}

fn validate_scopes(input: Option<&[String]>) -> Result<Vec<String>, &'static str> {
    let raw: Vec<String> = match input {
        None => ALLOWED_SCOPES.iter().map(|s| (*s).to_owned()).collect(),
        Some([]) => return Err("scope_empty"),
        Some(list) => list.to_vec(),
    };
    let mut out = Vec::new();
    for s in raw {
        let trimmed = s.trim();
        if !ALLOWED_SCOPES.contains(&trimmed) {
            return Err("invalid_scope");
        }
        if !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out.sort();
    Ok(out)
}

/// RFC 5869 HKDF-SHA256 (32-byte key) with domain-separated info.
fn hkdf_sha256_32(ikm: &[u8], info: &[u8]) -> Result<Zeroizing<[u8; 32]>, &'static str> {
    let zero_salt = [0u8; 32];
    let mut prk_mac = HmacSha256::new_from_slice(&zero_salt).map_err(|_| "hkdf extract")?;
    prk_mac.update(ikm);
    let prk = prk_mac.finalize().into_bytes();

    let mut okm_mac = HmacSha256::new_from_slice(&prk).map_err(|_| "hkdf expand")?;
    okm_mac.update(info);
    okm_mac.update(&[1u8]);
    let okm = okm_mac.finalize().into_bytes();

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

fn sign_token(key: &[u8; 32], prefix: &str, canonical_json: &str) -> Result<String, &'static str> {
    let b64_payload = URL_SAFE_NO_PAD.encode(canonical_json.as_bytes());
    let signing_input = format!("{prefix}{b64_payload}");
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| "hmac init")?;
    mac.update(signing_input.as_bytes());
    let tag = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Ok(format!("{signing_input}.{tag}"))
}

fn verify_hmac_and_decode(
    key: &[u8; 32],
    prefix: &str,
    token: &str,
    err_code: &'static str,
) -> Result<String, &'static str> {
    if token.len() > MAX_TOKEN_BYTES || !token.starts_with(prefix) {
        return Err(err_code);
    }
    let Some((prefix_and_payload, tag_b64)) = token.rsplit_once('.') else {
        return Err(err_code);
    };
    let payload_b64 = prefix_and_payload.strip_prefix(prefix).ok_or(err_code)?;
    if payload_b64.is_empty() || tag_b64.is_empty() {
        return Err(err_code);
    }
    // Constant-time HMAC verification BEFORE parsing JSON.
    let tag_bytes = URL_SAFE_NO_PAD.decode(tag_b64).map_err(|_| err_code)?;
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| err_code)?;
    mac.update(prefix_and_payload.as_bytes());
    mac.verify_slice(&tag_bytes).map_err(|_| err_code)?;

    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).map_err(|_| err_code)?;
    let payload_str = std::str::from_utf8(&payload_bytes).map_err(|_| err_code)?;
    Ok(payload_str.to_owned())
}

fn sign_grant(key: &[u8; 32], payload: &GrantPayload) -> Result<String, &'static str> {
    let json = payload.canonical_json()?;
    sign_token(key, GRANT_PREFIX, &json)
}

fn verify_grant_stateless(
    key: &[u8; 32],
    token: &str,
    now_ms: i64,
) -> Result<GrantPayload, &'static str> {
    let payload_str = verify_hmac_and_decode(key, GRANT_PREFIX, token, "grant_invalid")?;
    let payload: GrantPayload = serde_json::from_str(&payload_str).map_err(|_| "grant_invalid")?;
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

fn sign_turn_lease(key: &[u8; 32], payload: &TurnLeasePayload) -> Result<String, &'static str> {
    let json = payload.canonical_json()?;
    sign_token(key, LEASE_PREFIX, &json)
}

fn verify_turn_lease_stateless(
    key: &[u8; 32],
    token: &str,
    now_ms: i64,
) -> Result<TurnLeasePayload, &'static str> {
    let payload_str = verify_hmac_and_decode(key, LEASE_PREFIX, token, "local_model_required")?;
    let payload: TurnLeasePayload =
        serde_json::from_str(&payload_str).map_err(|_| "local_model_required")?;
    if payload.v != 1
        || !is_safe_ascii_id(&payload.lid)
        || !is_safe_ascii_id(&payload.uid)
        || !is_safe_ascii_id(&payload.sid)
        || !is_safe_model_id(&payload.model)
        || payload.provider_id.is_empty()
        || payload.provider_id.len() > 64
    {
        return Err("local_model_required");
    }
    let canonical = payload
        .canonical_json()
        .map_err(|_| "local_model_required")?;
    if canonical != payload_str {
        return Err("local_model_required");
    }
    if payload.iat <= 0
        || payload.exp <= payload.iat
        || payload.exp - payload.iat > TURN_LEASE_TTL_MS
        || payload.iat > now_ms + CLOCK_SKEW_MS
        || now_ms >= payload.exp
    {
        return Err("local_model_required");
    }
    Ok(payload)
}

/// Classifies a server-side provider row via `provider_egress` op 7 (`diary_external`, #4176/#4216).
///
/// Fails closed (`Err`) on `None`, malformed JSON, or any external/custom/cloud row — even if the
/// row carries `"external": false`. Only the server's `default_provider_id` or a server-owned
/// `machine:<machineId>` row with `external: false` passes (`Ok(())`).
pub fn verify_server_provider_local_op7(
    row: Option<&Value>,
    default_provider_id: &str,
) -> Result<(), &'static str> {
    let Some(row_obj) = row.and_then(Value::as_object) else {
        return Err("local_model_required");
    };
    if default_provider_id.trim().is_empty() {
        return Err("local_model_required");
    }
    let id_val = row_obj
        .get("id")
        .and_then(Value::as_str)
        .map(|s| Value::String(s.to_owned()))
        .unwrap_or(Value::Null);
    let external_val = match row_obj.get("external").and_then(Value::as_bool) {
        Some(b) => Value::Bool(b),
        None => return Err("local_model_required"),
    };
    let machine_id_val = row_obj
        .get("machineId")
        .and_then(Value::as_str)
        .map(|s| Value::String(s.to_owned()))
        .unwrap_or(Value::Null);
    let exact_row = json!({
        "id": id_val,
        "external": external_val,
        "machineId": machine_id_val,
    });
    let mut input = vec![7u8];
    let payload = serde_json::to_vec(&json!([exact_row, default_provider_id]))
        .map_err(|_| "local_model_required")?;
    input.extend_from_slice(&payload);
    let (status, out_bytes) = provider_egress::call(&input);
    if status != 0 {
        return Err("local_model_required");
    }
    let out: Value = serde_json::from_slice(&out_bytes).map_err(|_| "local_model_required")?;
    match out.get("external").and_then(Value::as_bool) {
        Some(false) => Ok(()),
        _ => Err("local_model_required"),
    }
}

/// Converts a server `js_json::JValue` provider row into the minimal `DiaryRow` JSON accepted by
/// `provider_egress` op 7 (`{id, external, machineId}`).
fn diary_row_from_jvalue(raw: &js_json::JValue) -> Value {
    let id = raw.get("id").as_str().map(str::to_owned);
    let external = matches!(raw.get("external"), js_json::JValue::Bool(true));
    let machine_id = raw.get("machineId").as_str().map(str::to_owned);
    json!({
        "id": id,
        "external": external,
        "machineId": machine_id,
    })
}

/// Resolves and verifies a server-side provider row for `(data_dir, user_id, requested_provider_id)`
/// using `provider_routes::deployment()` + `provider_routes::view(...)` + `provider_egress` op 7.
pub fn resolve_and_verify_local_provider_row(
    data_dir: &Path,
    user_id: &str,
    requested_provider_id: Option<&str>,
) -> Result<String, &'static str> {
    let dep = crate::provider_routes::deployment();
    let target_id = requested_provider_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(dep.id.as_str());
    let rows = crate::provider_routes::view(data_dir, user_id, None, &dep);
    let matched = rows
        .iter()
        .find(|r| r.raw.get("id").as_str() == Some(target_id))
        .ok_or("local_model_required")?;
    let diary_row = diary_row_from_jvalue(&matched.raw);
    verify_server_provider_local_op7(Some(&diary_row), &dep.id)?;
    Ok(target_id.to_owned())
}

#[derive(Debug, Clone)]
struct GrantRecord {
    gid: String,
    user_id: String,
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

#[derive(Debug, Clone)]
struct LeaseRecord {
    user_id: String,
    sid: String,
    model: String,
    provider_id: String,
    token_hash: [u8; 32],
    exp_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaintedSession {
    sid: String,
    user_id: String,
    tainted_at_ms: i64,
}

/// Metadata-only audit entry — NEVER contains Diary text, fact text, or grant/lease tokens.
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
#[serde(rename_all = "snake_case")]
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
    leases: HashMap<String, LeaseRecord>,
    tainted: HashMap<String, TaintedSession>,
    /// Per-tenant bounded audit buffers so unauthenticated/other-tenant calls can NEVER evict an owner's entries.
    audit_by_user: HashMap<String, VecDeque<AuditEntry>>,
    unknown_audit: VecDeque<AuditEntry>,
    proposals: HashMap<String, FactProposal>,
    read_hits_by_grant: HashMap<String, VecDeque<Instant>>,
    read_hits_by_ip: HashMap<String, VecDeque<Instant>>,
    policy_hits_by_grant: HashMap<String, VecDeque<Instant>>,
    bad_tokens_by_ip: HashMap<String, VecDeque<Instant>>,
    denials_by_grant: HashMap<String, VecDeque<Instant>>,
    unknown_audit_by_ip: HashMap<String, VecDeque<Instant>>,
}

/// Process-lifetime bridge state (active grants automatically clear on restart per spec §3.1;
/// tainted session locks and owner-approved facts persist on disk under `users/<uid>/`).
pub struct BridgeState {
    inner: Mutex<InnerState>,
    /// Serializes per-user read-modify-write persistence of approved facts & tainted sessions.
    io_lock: Mutex<()>,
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
            io_lock: Mutex::new(()),
        }
    }

    /// Returns true if `sid` is Diary-tainted for `user_id` (checks RAM + persisted disk marker
    /// so taint survives process restarts per F1).
    pub fn is_session_tainted(&self, data_dir: Option<&Path>, user_id: &str, sid: &str) -> bool {
        if !is_safe_ascii_id(user_id) || !is_safe_ascii_id(sid) {
            return false;
        }
        if let Ok(guard) = self.inner.lock() {
            if guard.tainted.get(sid).is_some_and(|t| t.user_id == user_id) {
                return true;
            }
        }
        if let Some(dir) = data_dir {
            let persisted = load_persisted_tainted_sessions(dir, user_id);
            if persisted.iter().any(|t| t.sid == sid) {
                return true;
            }
        }
        false
    }

    /// Test-only helper for deterministic idle-timeout / TTL / cap testing without sleeping.
    pub fn test_mutate_grant_for_verification(
        &self,
        gid: &str,
        exp_ms: Option<i64>,
        last_used_ms: Option<i64>,
        calls_used: Option<u32>,
        bytes_used: Option<usize>,
        in_flight: Option<bool>,
    ) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let Some(rec) = guard.grants.get_mut(gid) else {
            return false;
        };
        if let Some(v) = exp_ms {
            rec.exp_ms = v;
        }
        if let Some(v) = last_used_ms {
            rec.last_used_ms = v;
        }
        if let Some(v) = calls_used {
            rec.calls_used = v;
        }
        if let Some(v) = bytes_used {
            rec.bytes_used = v;
        }
        if let Some(v) = in_flight {
            rec.in_flight = v;
        }
        true
    }

    /// Test-only helper to verify non-read endpoints (e.g. `/session-policy`) do NOT refresh `last_used_ms`.
    pub fn test_grant_last_used_ms(&self, gid: &str) -> Option<i64> {
        self.inner
            .lock()
            .ok()?
            .grants
            .get(gid)
            .map(|r| r.last_used_ms)
    }
}

/// Whether `path` belongs to either Surface A or Surface B.
pub fn owns(path: &str) -> bool {
    owns_owner(path) || owns_internal(path)
}

pub fn owns_owner(path: &str) -> bool {
    path == OWNER_PREFIX || path.starts_with(&format!("{OWNER_PREFIX}/"))
}

pub fn owns_internal(path: &str) -> bool {
    path == INTERNAL_PREFIX || path.starts_with(&format!("{INTERNAL_PREFIX}/"))
}

fn no_store_json(status: StatusCode, body: Value) -> Response<Body> {
    let mut res = reply::json(status, &body, true);
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    res
}

fn load_derived_key(app: &App, info: &[u8]) -> Result<Zeroizing<[u8; 32]>, &'static str> {
    let data_dir = app.config.data_dir.as_deref().ok_or("unavailable")?;
    let keys = server_auth::secrets::load_existing(data_dir, None).map_err(|_| "unavailable")?;
    let (derived, _) = keys.derive_with(|ikm| hkdf_sha256_32(ikm, info));
    derived
}

fn load_grant_key(app: &App) -> Result<Zeroizing<[u8; 32]>, &'static str> {
    load_derived_key(app, HKDF_GRANT_INFO)
}

fn load_lease_key(app: &App) -> Result<Zeroizing<[u8; 32]>, &'static str> {
    load_derived_key(app, HKDF_LEASE_INFO)
}

fn now_utc_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn record_audit(app: &App, entry: AuditEntry) {
    let user_id = entry.user_id.clone();
    let source_ip = entry.source_ip.clone();
    let json_line = serde_json::to_string(&entry).ok();

    if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
        if user_id == "unknown" || !is_safe_ascii_id(&user_id) {
            if !check_sliding_limit(
                &mut guard.unknown_audit_by_ip,
                &source_ip,
                MAX_UNKNOWN_AUDIT_PER_IP_PER_MIN,
                Instant::now(),
            ) {
                return;
            }
            guard.unknown_audit.push_front(entry);
            while guard.unknown_audit.len() > MAX_UNKNOWN_AUDIT {
                guard.unknown_audit.pop_back();
            }
            return;
        }
        let q = guard.audit_by_user.entry(user_id.clone()).or_default();
        q.push_front(entry);
        while q.len() > MAX_AUDIT_PER_USER {
            q.pop_back();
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

fn atomic_write_0600(dir: &Path, dst_name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{dst_name}.{}.tmp", random_b64url_16()));
    let dst = dir.join(dst_name);
    let write_res: std::io::Result<()> = {
        use std::io::Write as _;
        #[cfg(unix)]
        let mut f = {
            use std::os::unix::fs::OpenOptionsExt as _;
            std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    };
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, &dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn persist_approved_facts(
    data_dir: &Path,
    user_id: &str,
    facts: &[FactProposal],
) -> std::io::Result<()> {
    if !is_safe_ascii_id(user_id) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid user_id",
        ));
    }
    let dir = data_dir.join("users").join(user_id);
    let bytes = serde_json::to_vec_pretty(&json!({
        "version": 1,
        "facts": facts,
    }))
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    atomic_write_0600(&dir, "hermes-diary-approved-facts.json", &bytes)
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

fn load_persisted_tainted_sessions(data_dir: &Path, user_id: &str) -> Vec<TaintedSession> {
    if !is_safe_ascii_id(user_id) {
        return Vec::new();
    }
    let path = data_dir
        .join("users")
        .join(user_id)
        .join("hermes-diary-tainted.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    let Some(arr) = val.get("sessions") else {
        return Vec::new();
    };
    serde_json::from_value::<Vec<TaintedSession>>(arr.clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.user_id == user_id && is_safe_ascii_id(&t.sid))
        .collect()
}

fn persist_tainted_session(app: &App, session: &TaintedSession) -> std::io::Result<()> {
    let Some(data_dir) = app.config.data_dir.as_deref() else {
        return Ok(());
    };
    let _io_guard = app
        .hermes_diary_bridge
        .io_lock
        .lock()
        .map_err(|_| std::io::Error::other("io lock poisoned"))?;
    let mut existing = load_persisted_tainted_sessions(data_dir, &session.user_id);
    if !existing.iter().any(|t| t.sid == session.sid) {
        existing.push(session.clone());
    }
    let dir = data_dir.join("users").join(&session.user_id);
    let bytes = serde_json::to_vec_pretty(&json!({
        "version": 1,
        "sessions": existing,
    }))
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    atomic_write_0600(&dir, "hermes-diary-tainted.json", &bytes)
}

fn load_persisted_audit_tail(
    data_dir: &Path,
    user_id: &str,
    max_entries: usize,
) -> Vec<AuditEntry> {
    if !is_safe_ascii_id(user_id) {
        return Vec::new();
    }
    let path = data_dir
        .join("users")
        .join(user_id)
        .join("hermes-diary-audit.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines().rev() {
        if out.len() >= max_entries {
            break;
        }
        if let Ok(entry) = serde_json::from_str::<AuditEntry>(line) {
            if entry.user_id == user_id {
                out.push(entry);
            }
        }
    }
    out
}

fn has_forwarding_headers(headers: &HeaderMap) -> bool {
    FORWARDING_HEADERS
        .iter()
        .any(|name| headers.contains_key(*name))
}

/// Mints a short-lived server-issued gateway local-turn lease (`ndl1.`) bound to `(uid, sid, model, provider_id)`.
/// Called ONLY from `gateway.rs` AFTER server-side model resolution and `provider_egress` op 7 check.
pub fn mint_gateway_turn_lease(
    app: &App,
    user_id: &str,
    sid: &str,
    model_id: &str,
    provider_id: &str,
) -> Result<Value, &'static str> {
    if !is_safe_ascii_id(user_id)
        || !is_safe_ascii_id(sid)
        || !is_safe_model_id(model_id)
        || provider_id.is_empty()
        || provider_id.len() > 64
    {
        return Err("invalid_lease_request");
    }
    let key = load_lease_key(app)?;
    let now_ms = identity::now_ms();
    let lid = random_uuid_v4();
    let payload = TurnLeasePayload {
        v: 1,
        lid: lid.clone(),
        uid: user_id.to_owned(),
        sid: sid.to_owned(),
        model: model_id.to_owned(),
        provider_id: provider_id.to_owned(),
        iat: now_ms,
        exp: now_ms + TURN_LEASE_TTL_MS,
        nonce: random_b64url_16(),
    };
    let token = sign_turn_lease(&key, &payload)?;
    let token_hash = sha256_bytes(token.as_bytes());
    let rec = LeaseRecord {
        user_id: user_id.to_owned(),
        sid: sid.to_owned(),
        model: model_id.to_owned(),
        provider_id: provider_id.to_owned(),
        token_hash,
        exp_ms: payload.exp,
    };
    let tainted_entry = TaintedSession {
        sid: sid.to_owned(),
        user_id: user_id.to_owned(),
        tainted_at_ms: now_ms,
    };
    {
        let mut guard = app
            .hermes_diary_bridge
            .inner
            .lock()
            .map_err(|_| "state_unavailable")?;
        if let Some(existing) = guard.tainted.get(sid) {
            if existing.user_id != user_id {
                return Err("cross_tenant_forbidden");
            }
        }
        // Sweep expired leases opportunistically to bound memory.
        guard.leases.retain(|_, l| l.exp_ms > now_ms);
        guard.leases.insert(lid.clone(), rec);
        guard
            .tainted
            .entry(sid.to_owned())
            .or_insert_with(|| tainted_entry.clone());
    }
    if persist_tainted_session(app, &tainted_entry).is_err() {
        return Err("taint_persist_failed");
    }
    Ok(json!({
        "leaseId": lid,
        "leaseToken": token,
        "hermesSessionId": sid,
        "modelId": model_id,
        "providerId": provider_id,
        "iatMs": now_ms,
        "expMs": payload.exp,
        "diaryTainted": true,
    }))
}

/// Top-level dispatcher invoked by the public `:8021` listener (`lib.rs`).
///
/// Serves Surface A (`/api/diary/hermes-bridge/*`) for authenticated owner sessions, and
/// REFUSES Surface B (`/api/internal/hermes-diary/v1/*`) on `:8021` whenever `NOEVIA_HERMES_DIARY_BIND`
/// is configured OR `TRUST_PROXY=true` (forcing Surface B onto the dedicated unpublished internal listener).
pub async fn serve_public(app: &Arc<App>, peer_ip: IpAddr, req: Request<Body>) -> Response<Body> {
    let Some(cfg) = app.config.hermes_diary_bridge.as_ref() else {
        return no_store_json(StatusCode::NOT_FOUND, json!({ "error": "bridge_disabled" }));
    };
    let whatwg = identity::whatwg_pathname_of(req.uri());
    let path = whatwg
        .as_deref()
        .unwrap_or_else(|| req.uri().path())
        .to_owned();

    if owns_owner(&path) {
        return serve_owner(app, peer_ip, &path, req).await;
    }
    if owns_internal(&path) {
        if cfg.bind_addr.is_some() || app.config.trust_proxy {
            return no_store_json(
                StatusCode::FORBIDDEN,
                json!({ "error": "internal_listener_required" }),
            );
        }
        return serve_internal(app, cfg, peer_ip, &path, req).await;
    }
    no_store_json(StatusCode::NOT_FOUND, json!({ "error": "not_found" }))
}

/// Router for the dedicated unpublished internal Surface B listener (`NOEVIA_HERMES_DIARY_BIND`).
/// Answers ONLY `/api/internal/hermes-diary/v1/*`; rejects everything else with 404.
pub fn internal_router(app: Arc<App>) -> Router {
    Router::new().fallback(
        move |ConnectInfo(conn): ConnectInfo<http_serve::Conn>, req: Request<Body>| {
            let app = Arc::clone(&app);
            async move {
                let Some(cfg) = app.config.hermes_diary_bridge.as_ref() else {
                    return no_store_json(
                        StatusCode::NOT_FOUND,
                        json!({ "error": "bridge_disabled" }),
                    );
                };
                let whatwg = identity::whatwg_pathname_of(req.uri());
                let path = whatwg
                    .as_deref()
                    .unwrap_or_else(|| req.uri().path())
                    .to_owned();
                if !owns_internal(&path) {
                    return no_store_json(StatusCode::NOT_FOUND, json!({ "error": "not_found" }));
                }
                serve_internal(&app, cfg, conn.peer.ip(), &path, req).await
            }
        },
    )
}

/// Spawns the dedicated unpublished internal listener when `NOEVIA_HERMES_DIARY_BIND` is configured.
pub async fn start_internal(
    app: &Arc<App>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    let Some(cfg) = app.config.hermes_diary_bridge.as_ref() else {
        return Ok(None);
    };
    let Some(bind_addr) = cfg.bind_addr else {
        return Ok(None);
    };
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .map_err(|e| format!("cannot listen on {bind_addr} for Hermes Diary bridge: {e}"))?;
    println!("noevia-server: Hermes Diary bridge internal listener on {bind_addr}");
    let router = internal_router(Arc::clone(app));
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<http_serve::Conn>(),
        )
        .with_graceful_shutdown(async move {
            let _ = stop.changed().await;
        })
        .await;
    });
    Ok(Some(handle))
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
    if parts.method == Method::HEAD {
        return no_store_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({ "error": "method_not_allowed" }),
        );
    }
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
        _ => no_store_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({ "error": "method_not_allowed" }),
        ),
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
            json!({ "error": "owner_confirmation_required" }),
        );
    }
    let sid = req.hermes_session_id.trim();
    if !is_safe_ascii_id(sid) {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_session_id" }),
        );
    }
    let ttl_min = req.ttl_minutes.unwrap_or(DEFAULT_TTL_MINUTES);
    if ttl_min == 0 || ttl_min > MAX_TTL_MINUTES {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "ttl_out_of_range" }),
        );
    }
    let scope = match validate_scopes(req.scope.as_deref()) {
        Ok(s) => s,
        Err(code) => return no_store_json(StatusCode::BAD_REQUEST, json!({ "error": code })),
    };

    let key = match load_grant_key(app) {
        Ok(k) => k,
        Err(_) => {
            return no_store_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "bridge_key_unavailable" }),
            );
        }
    };

    let now_ms = identity::now_ms();
    let ttl_ms = (ttl_min as i64) * 60 * 1000;
    let idle_ms = IDLE_TIMEOUT_MS.min(ttl_ms);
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
                json!({ "error": "grant_sign_failed" }),
            );
        }
    };
    let token_hash = sha256_bytes(token.as_bytes());
    let record = GrantRecord {
        gid: gid.clone(),
        user_id: owner.user.id.clone(),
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
    let tainted_entry = TaintedSession {
        sid: sid.to_owned(),
        user_id: owner.user.id.clone(),
        tainted_at_ms: now_ms,
    };

    // Reject cross-tenant session collision BEFORE touching disk.
    if let Ok(guard) = app.hermes_diary_bridge.inner.lock() {
        if let Some(existing) = guard.tainted.get(sid) {
            if existing.user_id != owner.user.id {
                return no_store_json(
                    StatusCode::FORBIDDEN,
                    json!({ "error": "cross_tenant_forbidden" }),
                );
            }
        }
    } else {
        return no_store_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "state_unavailable" }),
        );
    }

    // Persist taint marker BEFORE activating grant so restart never clears taint.
    if persist_tainted_session(app, &tainted_entry).is_err() {
        return no_store_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "taint_persist_failed" }),
        );
    }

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
        guard.tainted.entry(sid.to_owned()).or_insert(tainted_entry);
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

    // Atomic validation pass BEFORE any mutation (F10): reject cross-tenant grantId without
    // touching any other grant or skipping audit rows.
    if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
        if let Some(gid) = req.grant_id.as_deref() {
            if let Some(rec) = guard.grants.get(gid) {
                if rec.user_id != owner.user.id {
                    return no_store_json(
                        StatusCode::FORBIDDEN,
                        json!({ "error": "cross_tenant_forbidden" }),
                    );
                }
            }
        }
        if let Some(sid) = req.hermes_session_id.as_deref() {
            if let Some(t) = guard.tainted.get(sid) {
                if t.user_id != owner.user.id {
                    return no_store_json(
                        StatusCode::FORBIDDEN,
                        json!({ "error": "cross_tenant_forbidden" }),
                    );
                }
            }
        }
        if let Some(gid) = req.grant_id.as_deref() {
            if let Some(rec) = guard.grants.get_mut(gid) {
                if rec.user_id == owner.user.id && rec.revoked_at_ms.is_none() {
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
    } else {
        return no_store_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "state_unavailable" }),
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
    let mut tainted_by_sid: HashMap<String, TaintedSession> = HashMap::new();
    if let Some(dir) = app.config.data_dir.as_deref() {
        for t in load_persisted_tainted_sessions(dir, &owner.user.id) {
            tainted_by_sid.insert(t.sid.clone(), t);
        }
    }
    for t in guard
        .tainted
        .values()
        .filter(|t| t.user_id == owner.user.id)
    {
        tainted_by_sid.insert(t.sid.clone(), t.clone());
    }
    let tainted_sessions: Vec<TaintedSession> = tainted_by_sid.into_values().collect();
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
    let mem_entries: Vec<AuditEntry> = {
        let Ok(guard) = app.hermes_diary_bridge.inner.lock() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "state_unavailable" }),
            );
        };
        guard
            .audit_by_user
            .get(&owner.user.id)
            .map(|q| q.iter().take(100).cloned().collect())
            .unwrap_or_default()
    };
    let entries = if !mem_entries.is_empty() {
        mem_entries
    } else if let Some(dir) = app.config.data_dir.as_deref() {
        load_persisted_audit_tail(dir, &owner.user.id, 100)
    } else {
        Vec::new()
    };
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
    drop(guard);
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

    // Serialize read-modify-write disk persistence under `io_lock` (F8). Never mark approved in
    // memory if atomic disk persistence fails — fail loudly with 500 instead.
    let _io_guard = match app.hermes_diary_bridge.io_lock.lock() {
        Ok(g) => g,
        Err(_) => {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "state_unavailable" }),
            );
        }
    };

    let (candidate, in_mem_approved) = {
        let Ok(guard) = app.hermes_diary_bridge.inner.lock() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "state_unavailable" }),
            );
        };
        let Some(prop) = guard.proposals.get(&req.proposal_id) else {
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
        let mut updated = prop.clone();
        updated.status = if approve {
            FactStatus::Approved
        } else {
            FactStatus::Rejected
        };
        updated.decided_at_ms = Some(now_ms);
        let mut approved_list: Vec<FactProposal> = guard
            .proposals
            .values()
            .filter(|p| p.user_id == owner.user.id && p.status == FactStatus::Approved)
            .cloned()
            .collect();
        if approve {
            approved_list.push(updated.clone());
        }
        (updated, approved_list)
    };

    if approve {
        let Some(data_dir) = app.config.data_dir.as_deref() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "fact_persist_failed" }),
            );
        };
        let merged = merge_approved_facts(Some(data_dir), &owner.user.id, in_mem_approved);
        if persist_approved_facts(data_dir, &owner.user.id, &merged).is_err() {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "fact_persist_failed" }),
            );
        }
    }

    // Commit in-memory status only after durable disk write succeeded.
    if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
        if let Some(prop) = guard.proposals.get_mut(&req.proposal_id) {
            if prop.status != FactStatus::Pending {
                return no_store_json(
                    StatusCode::CONFLICT,
                    json!({ "error": "proposal_already_decided" }),
                );
            }
            prop.status = candidate.status;
            prop.decided_at_ms = candidate.decided_at_ms;
        }
    }
    drop(_io_guard);

    record_audit(
        app,
        AuditEntry {
            id: random_uuid_v4(),
            ts_utc: now_utc_iso(),
            user_id: owner.user.id.clone(),
            grant_id: Some(candidate.grant_id.clone()),
            hermes_session_id: Some(candidate.hermes_session_id.clone()),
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
            scope_summary: Some(candidate.source_scope.clone()),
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
            "proposalId": candidate.id,
            "status": candidate.status,
            "decidedAtMs": candidate.decided_at_ms,
        }),
    )
}

// =========================================================================
// Surface B — Hermes Read-Only Bridge Routes (Internal Listener + Grant + Lease)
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

/// Validates `source_scope` strictly against known bridge read scopes so free-form text cannot
/// sneak into audit logs (F8).
pub fn is_valid_fact_source_scope(raw: &str) -> bool {
    let s = raw.trim();
    if s == "months" {
        return true;
    }
    if let Some(d) = s.strip_prefix("day:") {
        return d.len() == 10 && NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok();
    }
    if let Some(rest) = s.strip_prefix("range:") {
        let Some((from_s, to_s)) = rest.split_once("..") else {
            return false;
        };
        if from_s.len() != 10 || to_s.len() != 10 {
            return false;
        }
        if let (Ok(from), Ok(to)) = (
            NaiveDate::parse_from_str(from_s, "%Y-%m-%d"),
            NaiveDate::parse_from_str(to_s, "%Y-%m-%d"),
        ) {
            let span = (to - from).num_days() + 1;
            return from <= to && (1..=MAX_RANGE_DAYS).contains(&span);
        }
        return false;
    }
    if let Some(p) = s.strip_prefix("context:") {
        return is_allowlisted_context_path(p);
    }
    false
}

fn validate_proposed_fact(
    fact: &str,
    source_scope: &str,
) -> Result<(String, String), &'static str> {
    let trimmed = fact.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_FACT_CHARS {
        return Err("fact_length_invalid");
    }
    if trimmed.contains('\n') || trimmed.contains('\r') || trimmed.chars().any(|c| c.is_control()) {
        return Err("fact_must_be_single_line");
    }
    // Strip all 4,174 Unicode Default_Ignorable_Code_Point chars and fold fullwidth/case via
    // policy_leaves::diary_scope::normalise before checking raw-Diary markers (F8).
    let norm = policy_leaves::diary_scope::normalise(trimmed);
    for forbidden in [
        "## ",
        "### ",
        "**me:**",
        "**assistant:**",
        "<!-- xid:",
        "```",
    ] {
        if norm.contains(forbidden) {
            return Err("raw_diary_quote_forbidden");
        }
    }
    let scope = source_scope.trim();
    if !is_valid_fact_source_scope(scope) {
        return Err("invalid_source_scope");
    }
    Ok((trimmed.to_owned(), scope.to_owned()))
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

/// Live DB eligibility check on EVERY Surface B call (F5): user must still exist, be enabled,
/// remain `admin`, have `diary_enabled = 1`, and have `legacy_pending = false`.
enum AccountEligibility {
    Eligible(Role),
    Forbidden(&'static str),
    SetupPending,
    Unavailable,
}

async fn check_live_account_eligibility(app: &Arc<App>, user_id: &str) -> AccountEligibility {
    let Some(data_dir) = app.config.data_dir.clone() else {
        return AccountEligibility::Unavailable;
    };
    let app_clone = Arc::clone(app);
    let uid = user_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let Ok(store) = app_clone.identity.store_blocking() else {
            return AccountEligibility::Unavailable;
        };
        let row_res = store.read(|r| {
            let user_row = r.row(
                "SELECT role, disabled_at FROM users WHERE id=?1",
                [&uid],
                |row| {
                    let role: String = row.get(0)?;
                    let disabled: Option<server_store::rusqlite::types::Value> = row.get(1)?;
                    Ok((role, disabled))
                },
            )?;
            let diary_row = r.row(
                "SELECT diary_enabled FROM user_features WHERE user_id=?1",
                [&uid],
                |row| row.get::<_, i64>(0),
            )?;
            Ok((user_row, diary_row))
        });
        let Ok((Some((role_str, disabled_val)), diary_enabled)) = row_res else {
            return AccountEligibility::Forbidden("account_not_eligible");
        };
        let is_disabled = match disabled_val {
            None | Some(server_store::rusqlite::types::Value::Null) => false,
            Some(server_store::rusqlite::types::Value::Integer(0)) => false,
            Some(server_store::rusqlite::types::Value::Text(ref s)) if s.is_empty() => false,
            _ => true,
        };
        if is_disabled || role_str != "admin" || diary_enabled != Some(1) {
            return AccountEligibility::Forbidden("account_not_eligible");
        }
        match server_projects::store::legacy_pending(&data_dir, &uid) {
            Ok(false) => AccountEligibility::Eligible(Role::Admin),
            Ok(true) => AccountEligibility::SetupPending,
            Err(_) => AccountEligibility::Unavailable,
        }
    })
    .await
    .unwrap_or(AccountEligibility::Unavailable)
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
        // Rate-limit per-grant user-attributed denials so even a revoked/unexpired grant cannot
        // flood disk JSONL (F3).
        let allow_audit = if let Some(gid) = grant_id.as_deref() {
            app.hermes_diary_bridge
                .inner
                .lock()
                .map(|mut g| {
                    check_sliding_limit(
                        &mut g.denials_by_grant,
                        gid,
                        MAX_DENIALS_PER_GRANT_PER_MIN,
                        Instant::now(),
                    )
                })
                .unwrap_or(false)
        } else {
            true
        };
        if allow_audit {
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
        }
        no_store_json(status, json!({ "error": reason }))
    };

    // 1. Refuse ANY forwarding/proxy header on Surface B (F2).
    if has_forwarding_headers(&parts.headers) {
        return deny(
            StatusCode::FORBIDDEN,
            "unknown",
            None,
            None,
            "network_check",
            "unknown_refused",
            "proxy_headers_forbidden",
        );
    }

    // 2. Direct socket peer IP must be in narrow private LAN allowlist (never trust headers).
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

    // 3. Refuse `?token=` query string.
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

    // 4. Structural read-only route & method allowlist (zero write/delete/export/HEAD endpoints).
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
        (&Method::POST, "/facts/propose") => {
            (Op::FactsPropose, Some("facts"), "noevia_diary_read_context")
        }
        (&Method::GET, "/facts/approved") => (
            Op::FactsApproved,
            Some("facts"),
            "noevia_diary_read_context",
        ),
        (&Method::GET, "/session-policy") => (Op::SessionPolicy, None, "noevia_diary_list_months"),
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
        Op::FactsPropose => "facts_propose",
        Op::FactsApproved => "facts_approved",
        Op::SessionPolicy => "session_policy",
    };

    // Verify tool name via shared `policy_leaves::diary_scope::is_diary_tool` (fail closed on
    // non-UTF-8 headers too — F10).
    let tool_to_check = match parts.headers.get("x-hermes-tool-name") {
        None => canonical_tool,
        Some(v) => match v.to_str() {
            Ok(s) => s,
            Err(_) => {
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
        },
    };
    if !policy_leaves::diary_scope::is_diary_tool(tool_to_check) {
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

    // 5. Pre-auth bad-token lockout (10 bad tokens / min / IP -> 429).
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

    // 6. Extract & verify `Authorization: Bearer ndb1....`.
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
    let grant_key = match load_grant_key(app) {
        Ok(k) => k,
        Err(_) => {
            return no_store_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "bridge_key_unavailable" }),
            );
        }
    };
    let now_ms = identity::now_ms();
    let payload = match verify_grant_stateless(&grant_key, token, now_ms) {
        Ok(p) => p,
        Err(reason) => {
            if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
                guard
                    .bad_tokens_by_ip
                    .entry(ip_str.clone())
                    .or_default()
                    .push_back(now_inst);
            }
            let st = if reason == "grant_expired" {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::UNAUTHORIZED
            };
            return deny(
                st,
                "unknown",
                None,
                None,
                op_name,
                "unknown_refused",
                reason,
            );
        }
    };

    // 7. Stateful ledger check (token hash, revocation, expiry, idle, scope, concurrency, rate limit)
    // FIRST — BEFORE session_mismatch / lease checks so revoked grants are immediately refused (F3).
    let token_hash = sha256_bytes(token.as_bytes());
    let is_quota_op = !matches!(op, Op::SessionPolicy);
    let ledger_check: Result<InFlightGuard, (StatusCode, &'static str)> = {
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
                if is_quota_op {
                    if rec.calls_used >= rec.max_calls || rec.bytes_used >= rec.max_bytes {
                        Err((StatusCode::TOO_MANY_REQUESTS, "cap_exceeded"))
                    } else if !check_sliding_limit(
                        &mut guard.read_hits_by_grant,
                        &rec.gid,
                        MAX_READS_PER_MIN,
                        now_inst,
                    ) || !check_sliding_limit(
                        &mut guard.read_hits_by_ip,
                        &ip_str,
                        MAX_READS_PER_MIN,
                        now_inst,
                    ) {
                        Err((StatusCode::TOO_MANY_REQUESTS, "rate_limited"))
                    } else {
                        if let Some(slot) = guard.grants.get_mut(&payload.gid) {
                            slot.in_flight = true;
                        }
                        Ok(InFlightGuard {
                            state: Arc::clone(&app.hermes_diary_bridge),
                            gid: payload.gid.clone(),
                        })
                    }
                } else if !check_sliding_limit(
                    &mut guard.policy_hits_by_grant,
                    &rec.gid,
                    MAX_POLICY_PER_MIN,
                    now_inst,
                ) {
                    Err((StatusCode::TOO_MANY_REQUESTS, "rate_limited"))
                } else {
                    if let Some(slot) = guard.grants.get_mut(&payload.gid) {
                        slot.in_flight = true;
                    }
                    Ok(InFlightGuard {
                        state: Arc::clone(&app.hermes_diary_bridge),
                        gid: payload.gid.clone(),
                    })
                }
            }
        }
    };
    let _flight_guard = match ledger_check {
        Ok(g) => g,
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

    // 8. Validate bound `X-Hermes-Session-Id` (never log raw untrusted header — F3) and refuse
    // cross-tenant override headers/query params (`X-Cowork-User-ID`, `X-Noevia-User-Id`, `?userId=`).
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
            Some(payload.sid.clone()),
            op_name,
            "unknown_refused",
            "session_mismatch",
        );
    }
    for hdr_name in ["x-cowork-user-id", "x-noevia-user-id"] {
        if let Some(raw_uid) = parts.headers.get(hdr_name) {
            if raw_uid.to_str().ok().map(str::trim) != Some(payload.uid.as_str()) {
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

    // 9. Verify SERVER-ISSUED local-turn gateway lease (`X-Noevia-Turn-Lease: ndl1....`) +
    // re-classify server provider row via `provider_egress` op 7 (`diary_external`) (F1).
    // NEVER trusts client `X-Noevia-Model-Provider` or `X-Noevia-Model-Id`!
    let lease_token = parts
        .headers
        .get("x-noevia-turn-lease")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(lease_token) = lease_token else {
        return deny(
            StatusCode::FORBIDDEN,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "unknown_refused",
            "local_model_required",
        );
    };
    let lease_key = match load_lease_key(app) {
        Ok(k) => k,
        Err(_) => {
            return no_store_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "bridge_key_unavailable" }),
            );
        }
    };
    let lease_payload = match verify_turn_lease_stateless(&lease_key, lease_token, now_ms) {
        Ok(lp) => lp,
        Err(reason) => {
            return deny(
                StatusCode::FORBIDDEN,
                &payload.uid,
                Some(payload.gid.clone()),
                Some(payload.sid.clone()),
                op_name,
                "unknown_refused",
                reason,
            );
        }
    };
    let lease_hash = sha256_bytes(lease_token.as_bytes());
    let lease_ledger_ok = app
        .hermes_diary_bridge
        .inner
        .lock()
        .ok()
        .and_then(|g| g.leases.get(&lease_payload.lid).cloned())
        .is_some_and(|rec| {
            rec.token_hash == lease_hash
                && rec.user_id == payload.uid
                && rec.sid == payload.sid
                && rec.model == lease_payload.model
                && rec.provider_id == lease_payload.provider_id
                && now_ms < rec.exp_ms
        });
    if !lease_ledger_ok {
        return deny(
            StatusCode::FORBIDDEN,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "unknown_refused",
            "local_model_required",
        );
    }
    // Re-verify the lease's server-side provider row via `provider_egress` op 7 right now.
    let Some(data_dir) = app.config.data_dir.clone() else {
        return no_store_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "diary_unavailable" }),
        );
    };
    let pid_for_check = lease_payload.provider_id.clone();
    let uid_for_check = payload.uid.clone();
    let dir_for_check = data_dir.clone();
    let provider_still_local = tokio::task::spawn_blocking(move || {
        resolve_and_verify_local_provider_row(&dir_for_check, &uid_for_check, Some(&pid_for_check))
    })
    .await
    .unwrap_or(Err("local_model_required"));
    if provider_still_local.is_err() {
        return deny(
            StatusCode::FORBIDDEN,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "external_refused",
            "local_model_required",
        );
    }
    let model_id = lease_payload.model.clone();

    // 10. Live DB account eligibility re-check on EVERY Surface B call (F5).
    let owner_role = match check_live_account_eligibility(app, &payload.uid).await {
        AccountEligibility::Eligible(role) => role,
        AccountEligibility::Forbidden(reason) => {
            return deny(
                StatusCode::FORBIDDEN,
                &payload.uid,
                Some(payload.gid.clone()),
                Some(payload.sid.clone()),
                op_name,
                "local",
                reason,
            );
        }
        AccountEligibility::SetupPending => {
            return deny(
                StatusCode::SERVICE_UNAVAILABLE,
                &payload.uid,
                Some(payload.gid.clone()),
                Some(payload.sid.clone()),
                op_name,
                "local",
                "account_setup_pending",
            );
        }
        AccountEligibility::Unavailable => {
            return no_store_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "diary_unavailable" }),
            );
        }
    };

    // Helper: update grant budget & refresh `last_used_ms` ONLY after a validated, succeeded quota op (F6).
    let charge_grant = |bytes_added: usize| {
        if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
            if let Some(slot) = guard.grants.get_mut(&payload.gid) {
                slot.calls_used = slot.calls_used.saturating_add(1);
                slot.bytes_used = slot.bytes_used.saturating_add(bytes_added);
                slot.last_used_ms = now_ms;
            }
        }
    };

    match op {
        Op::SessionPolicy => {
            // Audited, rate-limited, and NEVER refreshes `last_used_ms` (F6).
            record_audit(
                app,
                AuditEntry {
                    id: random_uuid_v4(),
                    ts_utc: now_utc_iso(),
                    user_id: payload.uid.clone(),
                    grant_id: Some(payload.gid.clone()),
                    hermes_session_id: Some(payload.sid.clone()),
                    event_type: "policy_read".to_owned(),
                    operation: op_name.to_owned(),
                    scope_summary: None,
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
            let in_mem = app
                .hermes_diary_bridge
                .inner
                .lock()
                .map(|g| {
                    g.proposals
                        .values()
                        .filter(|p| p.user_id == payload.uid && p.status == FactStatus::Approved)
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let all_facts = merge_approved_facts(Some(&data_dir), &payload.uid, in_mem);
            let max_bytes = MAX_APPROVED_FACTS_BYTES.min(remaining_budget);
            let mut bounded = Vec::new();
            let mut used_bytes: usize = 2;
            let mut truncated = false;
            for f in all_facts {
                let sz = serde_json::to_vec(&f).map(|v| v.len() + 1).unwrap_or(0);
                if used_bytes + sz > max_bytes {
                    truncated = true;
                    break;
                }
                used_bytes += sz;
                bounded.push(f);
            }
            let count = u32::try_from(bounded.len()).unwrap_or(u32::MAX);
            charge_grant(used_bytes);
            record_audit(
                app,
                AuditEntry {
                    id: random_uuid_v4(),
                    ts_utc: now_utc_iso(),
                    user_id: payload.uid.clone(),
                    grant_id: Some(payload.gid.clone()),
                    hermes_session_id: Some(payload.sid.clone()),
                    event_type: "facts_read".to_owned(),
                    operation: op_name.to_owned(),
                    scope_summary: Some("approved_facts".to_owned()),
                    entries_returned: count,
                    bytes_returned: used_bytes,
                    model_id: Some(model_id),
                    provider_class: "local".to_owned(),
                    decision: "allow".to_owned(),
                    deny_reason: None,
                    source_ip: ip_str,
                },
            );
            return no_store_json(
                StatusCode::OK,
                json!({ "facts": bounded, "truncated": truncated }),
            );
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
            let (clean_fact, scope_summary) =
                match validate_proposed_fact(&req.fact, &req.source_scope) {
                    Ok(v) => v,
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
            charge_grant(0);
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

    // 11. Load owner's Diary Tenant (strictly for `payload.uid`) & Sidecar.
    let Some(diary) = app.diary.as_ref() else {
        return no_store_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "diary_unavailable" }),
        );
    };
    let app_clone = Arc::clone(app);
    let uid_for_load = payload.uid.clone();
    let dir_for_load = data_dir.clone();
    let tenant = match tokio::task::spawn_blocking(move || {
        let store = app_clone.identity.store_blocking().map_err(|_| ())?;
        server_diary::Tenant::load_user(
            &uid_for_load,
            owner_role,
            &store,
            &dir_for_load,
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

    // 12. Execute strictly read-only upstream `noevia-diary` call(s).
    let sidecar = diary.sidecar();
    let (resp_json, scope_summary, entries_returned, bytes_returned) = match op {
        Op::Months => {
            let reply = match sidecar
                .fetch_json(
                    &tenant,
                    reqwest::Method::GET,
                    "/api/months",
                    None,
                    Duration::from_secs(10),
                )
                .await
            {
                Ok(r) if r.status == 200 => r,
                _ => {
                    return no_store_json(
                        StatusCode::BAD_GATEWAY,
                        json!({ "error": "diary_upstream_error" }),
                    );
                }
            };
            let mut months: Vec<String> = reply
                .body
                .as_ref()
                .and_then(|b| match b.get("months") {
                    js_json::JValue::Arr(a) => Some(a.as_slice()),
                    _ => None,
                })
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .filter(|m| {
                            m.len() == 7
                                && m.as_bytes().get(4) == Some(&b'-')
                                && m.bytes()
                                    .enumerate()
                                    .all(|(i, b)| i == 4 || b.is_ascii_digit())
                        })
                        .collect()
                })
                .unwrap_or_default();
            let truncated = months.len() > MAX_MONTHS_COUNT;
            months.truncate(MAX_MONTHS_COUNT);
            let serialized = serde_json::to_string(&months).unwrap_or_else(|_| "[]".into());
            let byte_len = serialized.len().min(MAX_MONTHS_BYTES).min(remaining_budget);
            let count = u32::try_from(months.len()).unwrap_or(u32::MAX);
            (
                json!({ "months": months, "truncated": truncated }),
                "months".to_owned(),
                count,
                byte_len,
            )
        }
        Op::Day => {
            if let Some(date_str) = query_param(query, "date") {
                let Ok(date) = NaiveDate::parse_from_str(&date_str, "%Y-%m-%d") else {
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
                if date_str.len() != 10 {
                    return deny(
                        StatusCode::BAD_REQUEST,
                        &payload.uid,
                        Some(payload.gid.clone()),
                        Some(payload.sid.clone()),
                        op_name,
                        "local",
                        "invalid_date",
                    );
                }
                let month = date.format("%Y-%m").to_string();
                let target = format!("/api/day?month={month}");
                let reply = match sidecar
                    .fetch_json(
                        &tenant,
                        reqwest::Method::GET,
                        &target,
                        None,
                        Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(r) if r.status == 200 => r,
                    _ => {
                        return no_store_json(
                            StatusCode::BAD_GATEWAY,
                            json!({ "error": "diary_upstream_error" }),
                        );
                    }
                };
                let log = reply
                    .body
                    .as_ref()
                    .and_then(|b| b.get("log").as_str())
                    .unwrap_or("");
                let (sliced, days) = slice_month_log_by_dates(log, date, date);
                let cap = MAX_DAY_BYTES.min(remaining_budget);
                let (text, truncated) = clip_utf8(&sliced, cap);
                let blen = text.len();
                (
                    json!({ "date": date_str, "content": text, "truncated": truncated }),
                    date_str,
                    days,
                    blen,
                )
            } else {
                // Fail closed on invalid or overlong `?tz=` (F10).
                let tz = match query_param(query, "tz") {
                    None => None,
                    Some(ref t) if t.is_empty() => None,
                    Some(t) => {
                        if t.len() > 64 || t.parse::<chrono_tz::Tz>().is_err() {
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
                        Some(t)
                    }
                };
                let target = match tz.as_deref() {
                    Some(t) => format!("/api/day?tz={t}"),
                    None => "/api/day".to_owned(),
                };
                let reply = match sidecar
                    .fetch_json(
                        &tenant,
                        reqwest::Method::GET,
                        &target,
                        None,
                        Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(r) if r.status == 200 => r,
                    _ => {
                        return no_store_json(
                            StatusCode::BAD_GATEWAY,
                            json!({ "error": "diary_upstream_error" }),
                        );
                    }
                };
                let today_str = reply
                    .body
                    .as_ref()
                    .and_then(|b| b.get("today").as_str())
                    .unwrap_or("today")
                    .to_owned();
                let log = reply
                    .body
                    .as_ref()
                    .and_then(|b| b.get("log").as_str())
                    .unwrap_or("");
                let cap = MAX_DAY_BYTES.min(remaining_budget);
                let (text, truncated) = clip_utf8(log, cap);
                let blen = text.len();
                let entries = u32::from(!text.is_empty());
                (
                    json!({ "date": today_str, "content": text, "truncated": truncated }),
                    today_str,
                    entries,
                    blen,
                )
            }
        }
        Op::Range => {
            let (Some(from_s), Some(to_s)) = (query_param(query, "from"), query_param(query, "to"))
            else {
                return deny(
                    StatusCode::BAD_REQUEST,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "range_missing",
                );
            };
            let (Ok(from), Ok(to)) = (
                NaiveDate::parse_from_str(&from_s, "%Y-%m-%d"),
                NaiveDate::parse_from_str(&to_s, "%Y-%m-%d"),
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
            if from_s.len() != 10 || to_s.len() != 10 || from > to {
                return deny(
                    StatusCode::BAD_REQUEST,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "invalid_date",
                );
            }
            let span_days = (to - from).num_days() + 1;
            if span_days > MAX_RANGE_DAYS {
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
            let months_to_fetch: Vec<String> = if m1 == m2 { vec![m1] } else { vec![m1, m2] };

            let mut combined = String::new();
            let mut total_days: u32 = 0;
            for m in &months_to_fetch {
                let target = format!("/api/day?month={m}");
                let reply = match sidecar
                    .fetch_json(
                        &tenant,
                        reqwest::Method::GET,
                        &target,
                        None,
                        Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(r) if r.status == 200 => r,
                    _ => {
                        return no_store_json(
                            StatusCode::BAD_GATEWAY,
                            json!({ "error": "diary_upstream_error" }),
                        );
                    }
                };
                let log = reply
                    .body
                    .as_ref()
                    .and_then(|b| b.get("log").as_str())
                    .unwrap_or("");
                let (sliced, days) = slice_month_log_by_dates(log, from, to);
                if !sliced.is_empty() {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(&sliced);
                }
                total_days = total_days.saturating_add(days);
            }
            let cap = MAX_RANGE_BYTES.min(remaining_budget);
            let (text, truncated) = clip_utf8(&combined, cap);
            let blen = text.len();
            let summary = format!("{from_s}..{to_s}");
            (
                json!({
                    "from": from_s,
                    "to": to_s,
                    "content": text,
                    "daysMatched": total_days,
                    "truncated": truncated,
                }),
                summary,
                total_days,
                blen,
            )
        }
        Op::Context => {
            let Some(file_path) = query_param(query, "path") else {
                return deny(
                    StatusCode::BAD_REQUEST,
                    &payload.uid,
                    Some(payload.gid.clone()),
                    Some(payload.sid.clone()),
                    op_name,
                    "local",
                    "path_missing",
                );
            };
            if !is_allowlisted_context_path(&file_path) {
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
            let req_body = json!({ "path": file_path }).to_string();
            let reply = match sidecar
                .fetch_json(
                    &tenant,
                    reqwest::Method::POST,
                    "/api/file",
                    Some(Bytes::from(req_body)),
                    Duration::from_secs(10),
                )
                .await
            {
                Ok(r) if r.status == 200 => r,
                Ok(r) if r.status == 404 => {
                    return no_store_json(
                        StatusCode::NOT_FOUND,
                        json!({ "error": "context_file_not_found" }),
                    );
                }
                _ => {
                    return no_store_json(
                        StatusCode::BAD_GATEWAY,
                        json!({ "error": "diary_upstream_error" }),
                    );
                }
            };
            let content = reply
                .body
                .as_ref()
                .and_then(|b| b.get("content").as_str())
                .unwrap_or("");
            let cap = MAX_CONTEXT_BYTES.min(remaining_budget);
            let (text, truncated) = clip_utf8(content, cap);
            let blen = text.len();
            let entries = u32::from(!text.is_empty());
            (
                json!({
                    "path": file_path,
                    "content": text,
                    "truncated": truncated,
                }),
                file_path,
                entries,
                blen,
            )
        }
        Op::FactsPropose | Op::FactsApproved | Op::SessionPolicy => {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "unexpected_op" }),
            );
        }
    };

    // 13. Charge budget & refresh idle timer ONLY on succeeded read, then record metadata-only audit.
    charge_grant(bytes_returned);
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn private_cidr_enforces_narrow_canonical_private_lan_and_loopback_opt_in() {
        // Accepted canonical RFC 1918 / ULA (/24..=/32 v4, /64..=/128 v6)
        assert!(PrivateCidr::parse_private("10.0.0.0/24", false).is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("192.168.1.5", false).is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("172.16.0.10/32", false).is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("fd00::/64", false).is_ok()); // host-hygiene: allow link-local-ula -- synthetic ULA IPv6 CIDR test
        assert!(PrivateCidr::parse_private("fd00::1/128", false).is_ok()); // host-hygiene: allow link-local-ula -- synthetic ULA IPv6 CIDR test

        // Loopback & Docker gateways refused by default, allowed only with opt-in
        assert!(PrivateCidr::parse_private("127.0.0.1/32", false).is_err());
        assert!(PrivateCidr::parse_private("::1/128", false).is_err());
        assert!(PrivateCidr::parse_private("172.17.0.1/32", false).is_err()); // host-hygiene: allow private-ipv4 -- synthetic Docker gateway test
        assert!(PrivateCidr::parse_private("172.18.0.1/32", false).is_err()); // host-hygiene: allow private-ipv4 -- synthetic Docker gateway test
        assert!(PrivateCidr::parse_private("127.0.0.1/32", true).is_ok());
        assert!(PrivateCidr::parse_private("::1/128", true).is_ok());

        // Refused: non-zero host bits, wide blocks, public IPs, wildcards
        for bad in [
            "0.0.0.0/0",
            "::/0",
            "8.8.8.8/32",
            "1.1.1.1",
            "2001:4860:4860::8888/128",
            "10.0.0.0/8", // host-hygiene: allow private-ipv4 -- synthetic wide-block refusal test
            "10.0.0.0/23", // host-hygiene: allow private-ipv4 -- synthetic wide-block refusal test
            "10.0.0.5/24", // host-hygiene: allow private-ipv4 -- synthetic non-zero host-bits refusal test
            "172.16.0.0/12", // host-hygiene: allow private-ipv4 -- synthetic wide-block refusal test
            "192.168.0.0/16", // host-hygiene: allow private-ipv4 -- synthetic wide-block refusal test
            "fd00::/7", // host-hygiene: allow link-local-ula -- synthetic wide-block refusal test
            "fd00::/63", // host-hygiene: allow link-local-ula -- synthetic wide-block refusal test
            "fd00::1/64", // host-hygiene: allow link-local-ula -- synthetic non-zero host-bits refusal test
            "not-an-ip",
        ] {
            assert!(
                PrivateCidr::parse_private(bad, true).is_err(),
                "expected refusal for {bad}"
            );
        }
    }

    #[test]
    fn config_fails_closed_by_default_in_ci_dev_bad_switch_or_missing_ips() {
        let none = BridgeConfig::from_lookup(&|_| None).unwrap();
        assert!(none.is_none());

        let zero = BridgeConfig::from_lookup(&|k| match k {
            SWITCH_ENV => Some("0".into()),
            _ => None,
        })
        .unwrap();
        assert!(zero.is_none());

        // Exact ^1$ — whitespace or `true` must fail closed (F7).
        for bad_sw in ["true", " 1 ", " 0 ", "1\n", "yes"] {
            assert!(
                BridgeConfig::from_lookup(&|k| match k {
                    SWITCH_ENV => Some(bad_sw.into()),
                    ALLOWED_IPS_ENV => Some("10.20.0.0/24".into()), // host-hygiene: allow private-ipv4 -- synthetic config test
                    _ => None,
                })
                .is_err(),
                "expected failure for switch={bad_sw:?}"
            );
        }

        // CI, GITHUB_ACTIONS, and NODE_ENV=development must all fail closed (F7).
        for (env_k, env_v) in [
            ("CI", "true"),
            ("CI", "1"),
            ("CI", "yes"),
            ("GITHUB_ACTIONS", "true"),
            ("GITHUB_ACTIONS", "1"),
            ("NODE_ENV", "development"),
        ] {
            assert!(
                BridgeConfig::from_lookup(&|k| match k {
                    SWITCH_ENV => Some("1".into()),
                    ALLOWED_IPS_ENV => Some("10.20.0.0/24".into()), // host-hygiene: allow private-ipv4 -- synthetic config test
                    x if x == env_k => Some(env_v.into()),
                    _ => None,
                })
                .is_err(),
                "expected failure for {env_k}={env_v}"
            );
        }

        // Missing allowed IPs must fail closed.
        assert!(BridgeConfig::from_lookup(&|k| match k {
            SWITCH_ENV => Some("1".into()),
            _ => None,
        })
        .is_err());

        // Wildcard bind address refused.
        assert!(BridgeConfig::from_lookup(&|k| match k {
            SWITCH_ENV => Some("1".into()),
            ALLOWED_IPS_ENV => Some("10.20.0.0/24".into()), // host-hygiene: allow private-ipv4 -- synthetic config test
            BIND_ENV => Some("0.0.0.0:8097".into()),
            _ => None,
        })
        .is_err());

        // Valid private LAN config passes.
        let ok = BridgeConfig::from_lookup(&|k| match k {
            SWITCH_ENV => Some("1".into()),
            ALLOWED_IPS_ENV => Some("10.20.0.0/24".into()), // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 config test
            BIND_ENV => Some("10.20.0.10:8097".into()), // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 bind test
            _ => None,
        })
        .unwrap()
        .unwrap();
        assert!(ok.allows_ip("10.20.0.42".parse().unwrap())); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 config test
        assert!(!ok.allows_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn provider_egress_op7_refuses_cloud_even_when_labelled_external_false() {
        // Built-in default provider row (local) passes op 7.
        let default_row = json!({ "id": "default", "external": false });
        assert!(verify_server_provider_local_op7(Some(&default_row), "default").is_ok());

        // Owner's local inference machine row passes op 7.
        let machine_row =
            json!({ "id": "machine:lan-box", "external": false, "machineId": "lan-box" });
        assert!(verify_server_provider_local_op7(Some(&machine_row), "default").is_ok());

        // Cloud provider with external: false MUST be refused by op 7 (F1 regression test)!
        let cloud_spoof = json!({
            "id": "custom-openai",
            "kind": "openai",
            "external": false,
            "baseUrl": "https://api.openai.com/v1"
        });
        assert!(verify_server_provider_local_op7(Some(&cloud_spoof), "default").is_err());

        // External=true default row refused; None row refused.
        let ext_default = json!({ "id": "default", "external": true });
        assert!(verify_server_provider_local_op7(Some(&ext_default), "default").is_err());
        assert!(verify_server_provider_local_op7(None, "default").is_err());
    }

    #[test]
    fn grant_and_lease_sign_verify_and_tamper_refusal() {
        let grant_key = hkdf_sha256_32(&[0x42u8; 32], HKDF_GRANT_INFO).unwrap();
        let lease_key = hkdf_sha256_32(&[0x42u8; 32], HKDF_LEASE_INFO).unwrap();
        assert_ne!(&*grant_key, &*lease_key, "domain separation required");

        let now = 1_700_000_000_000i64;
        let payload = GrantPayload {
            v: 1,
            gid: "gid-1".into(),
            uid: "user-1".into(),
            sid: "sess-1".into(),
            scope: vec!["day".into(), "months".into()],
            iat: now,
            exp: now + 900_000,
            idle: 300_000,
            max_calls: 20,
            max_bytes: 131_072,
            nonce: "abc123".into(),
        };
        let tok = sign_grant(&grant_key, &payload).unwrap();
        assert_eq!(
            verify_grant_stateless(&grant_key, &tok, now + 1000),
            Ok(payload.clone())
        );
        assert_eq!(
            verify_grant_stateless(&grant_key, &tok, now + 900_001),
            Err("grant_expired")
        );
        // Grant token cannot verify as a lease token (domain separation).
        assert!(verify_turn_lease_stateless(&lease_key, &tok, now + 1000).is_err());

        // Tamper signature.
        let mut tampered = tok.clone();
        tampered.pop();
        tampered.push(if tok.ends_with('A') { 'B' } else { 'A' });
        assert_eq!(
            verify_grant_stateless(&grant_key, &tampered, now + 1000),
            Err("grant_invalid")
        );
    }

    #[test]
    fn context_path_allowlist_refuses_traversal_and_entries() {
        for ok in [
            "MEMORY.md",
            "context.md",
            "instructions.md",
            "memory/prefs.md",
            "context/work.md",
        ] {
            assert!(is_allowlisted_context_path(ok), "should allow {ok}");
        }
        for bad in [
            "../MEMORY.md",
            "memory/../secret.md",
            "Entries/2026-12.md",
            "memory/sub/file.md",
            "/etc/passwd",
            "memory/file.txt",
            "memory\\prefs.md",
            "",
        ] {
            assert!(!is_allowlisted_context_path(bad), "should refuse {bad}");
        }
    }

    #[test]
    fn fact_proposal_enforces_single_line_unicode_strip_and_strict_source_scope() {
        assert!(validate_proposed_fact(
            "Owner prefers dark roast coffee in the morning.",
            "day:2026-12-18"
        )
        .is_ok());
        assert!(validate_proposed_fact("Fact from range.", "range:2026-12-01..2026-12-14").is_ok());
        assert!(validate_proposed_fact("Fact from memory.", "context:MEMORY.md").is_ok());
        assert!(validate_proposed_fact("Fact from months.", "months").is_ok());

        // Raw Diary quotes & invisible-char obfuscated quotes refused (F8).
        assert!(validate_proposed_fact("Line 1\nLine 2", "day:2026-12-18").is_err());
        assert!(validate_proposed_fact("## Friday, December 18, 2026", "day:2026-12-18").is_err());
        assert!(validate_proposed_fact("**Me:** raw quote", "day:2026-12-18").is_err());
        assert!(validate_proposed_fact("**\u{200B}Me:** hidden quote", "day:2026-12-18").is_err());
        assert!(validate_proposed_fact(&"a".repeat(281), "day:2026-12-18").is_err());

        // Free-form sourceScope strings refused (F8).
        assert!(validate_proposed_fact("Valid fact.", "freeform-diary-text-leak").is_err());
        assert!(validate_proposed_fact("Valid fact.", "range:2026-12-01..2026-12-25").is_err());
        assert!(validate_proposed_fact("Valid fact.", "context:Entries/2026-12.md").is_err());
    }

    #[test]
    fn month_log_date_slicing_keeps_only_requested_window() {
        let log = "## Tuesday, December 1, 2026\nEntry 1\n## Thursday, December 10, 2026\nEntry 10\n## Friday, December 18, 2026\nEntry 18\n";
        let from = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let to = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let (sliced, days) = slice_month_log_by_dates(log, from, to);
        assert_eq!(days, 1);
        assert!(sliced.contains("Entry 10"));
        assert!(!sliced.contains("Entry 1\n"));
        assert!(!sliced.contains("Entry 18"));
    }
}
