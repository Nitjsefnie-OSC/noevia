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
//!   requires `Authorization: Bearer ndb1.<payload>.<hmac>` AND the caller's live `inference`
//!   service credential (`X-Noevia-Service-Token: nvs_...`), verifies the server's active upstream
//!   under BOTH `provider_egress` op 1 (`external_row`) AND op 7 (`diary_external`) (never trusts
//!   client model/provider headers), re-checks live account status (`users.disabled_at`,
//!   `role='admin'`, `user_features.diary_enabled`, `legacy_pending`) on every call, enforces a
//!   persistent TENANT-WIDE taint across restarts (refusing external upstreams & web egress for
//!   EVERY credential of that owner — all `nvs_` scopes, `nva_` device tokens, and browser sessions
//!   — failing closed on corrupt store) until explicit owner reset on Surface A
//!   (`POST /api/diary/hermes-bridge/taint/clear`, hard 24h minimum after last read, no auto-expiry),
//!   requires `NOEVIA_GATEWAY=1` + local gate on Surface B (`503` fail-closed), enforces read-only
//!   operations/scopes/bounds/caps/rate-limits, and writes
//!   strictly metadata-only per-tenant audit logs.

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
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

type HmacSha256 = Hmac<Sha256>;

/// Environment switch (held OFF in release-kit). Exact `^1$` only (no trim).
pub const SWITCH_ENV: &str = "NOEVIA_HERMES_DIARY_BRIDGE";
/// Per-token Diary taint scope switch (default `account`, exact `token` enables Option B; held OFF).
///
/// Flag behaviour summary:
/// - Unset / `""` / `"account"` (default): preserves the existing 24 h whole-account lock on v3
///   (and folds any active v4 token/lineage taint back to whole-account on rollback).
/// - Exact `"token"` (opt-in): isolates taint per 32-hex `service_token_id` plus additive-only
///   `sessionLineages` (SHA-256 of `hermes_session_id`), requires single-scope `inference:local`
///   at unlock, keeps explicit owner clear after `NOEVIA_DIARY_TAINT_MIN_CLEAR_HOURS` (1..=168,
///   default 24, no silent auto-expiry), and leaves unrelated tokens and browser sessions usable.
/// - Any other value refuses startup.
pub const TAINT_SCOPE_ENV: &str = "NOEVIA_DIARY_TAINT_SCOPE";
/// Optional cooldown floor in hours (`24..=168`, default `24`).
pub const TAINT_MIN_CLEAR_HOURS_ENV: &str = "NOEVIA_DIARY_TAINT_MIN_CLEAR_HOURS";
/// Jobs without a caller while a token is tainted: `proven` (default) or `block`.
pub const BACKGROUND_JOBS_ENV: &str = "NOEVIA_DIARY_BACKGROUND_JOBS";
/// Optional client header carrying the Hermes session identifier for additive lineage matching.
pub const HERMES_SESSION_ID_HEADER: &str = "x-hermes-session-id";
/// Private-LAN IP/CIDR allowlist required when `NOEVIA_HERMES_DIARY_BRIDGE=1`.
pub const ALLOWED_IPS_ENV: &str = "NOEVIA_HERMES_DIARY_ALLOWED_IPS";
/// Dedicated unpublished internal bind address for Surface B (e.g. `<private-ip>:8097`).
pub const BIND_ENV: &str = "NOEVIA_HERMES_DIARY_BIND";
/// Explicit operator opt-in (`^1$` only) to allow loopback/Docker-bridge CIDRs or loopback bind.
pub const ALLOW_LOOPBACK_ENV: &str = "NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK";

mod chat_record;
pub(crate) use chat_record::start_records;
pub use chat_record::{chats_never_read_diary, MAX_RECORDED_CHATS};
mod novie_switch;
pub(crate) use novie_switch::{chats_open, note_chat_read};
pub use novie_switch::{
    pickup_message, proof_message, proof_message_v2, CALLER_HEADER, CHAT_ID_HEADER, PROOF_HEADER,
    PROOF_WINDOW_MS, SWITCH_SESSION_ID,
};

pub const OWNER_PREFIX: &str = "/api/diary/hermes-bridge";
pub const INTERNAL_PREFIX: &str = "/api/internal/hermes-diary/v1";

const GRANT_PREFIX: &str = "ndb1.";
const HKDF_GRANT_INFO: &[u8] = b"noevia:hermes-diary-bridge-grant";
/// Required Hermes service credential header on Surface B (`nvs_...`).
pub const SERVICE_TOKEN_HEADER: &str = "x-noevia-service-token";

/// D2 defaults & hard caps.
pub const DEFAULT_TTL_MINUTES: u64 = 15;
pub const MAX_TTL_MINUTES: u64 = 60;
pub const IDLE_TIMEOUT_MS: i64 = 5 * 60 * 1000;
const CLOCK_SKEW_MS: i64 = 15_000;
/// Hard minimum wait (24 hours) after the last Diary read before the owner may explicitly clear
/// Diary taint on Surface A (`POST /api/diary/hermes-bridge/taint/clear`). Taint never
/// auto-expires before an explicit owner-confirmed reset.
pub const MIN_TAINT_CLEAR_WAIT_MS: i64 = 24 * 60 * 60 * 1000;
/// Default minimum clear wait in hours.
pub const DEFAULT_MIN_CLEAR_HOURS: u64 = 24;
/// Maximum allowed minimum clear wait in hours (7 days).
pub const MAX_MIN_CLEAR_HOURS: u64 = 168;
/// Maximum size of persisted `hermes-diary-tainted.json` (fail closed above this).
pub const MAX_TAINT_FILE_BYTES: usize = 128 * 1024;
/// Hard cap on `tokens` map entries in v4 taint store (fail closed `507`, never evict active taint).
pub const MAX_TAINTED_TOKENS: usize = 64;
/// Hard cap on `sessionLineages` map entries in v4 taint store (fail closed `507`, never evict).
pub const MAX_SESSION_LINEAGES: usize = 256;
/// Rate limit for `taint_refused_*` audit records per key per minute.
const MAX_REFUSAL_AUDIT_PER_MIN: usize = 10;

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
    // Default docker0 bridge subnet (octet 172.17) is always a container bridge network.
    if o1[0] == 172 && o1[1] == 17 {
        return true;
    }
    // Any RFC 1918 class-B (Docker default pool) range that either:
    //   (a) contains a `.1` bridge gateway (single host `.1/32` or subnet covering `.1`), OR
    //   (b) spans more than one host (`o1 != o2`, i.e. prefix < 32: admits sibling containers).
    if o1[0] == 172 && (16..=31).contains(&o1[1]) {
        if o1 != o2 {
            return true;
        }
        if o1[3] == 1 {
            return true;
        }
    }
    // Also refuse any private IPv4 subnet whose range contains a `.1` gateway unless ALLOW_LOOPBACK=1.
    if o1 != o2 && ((o1[2] != o2[2]) || (o1[3] <= 1 && o2[3] >= 1)) {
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

const AUTO_DEFAULT_ROUTE_PREFIX: &str = "auto:default-route:";
const RTF_UP: u32 = 0x0001;
const RTF_GATEWAY: u32 = 0x0002;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcRouteEntry {
    iface: String,
    dest: Ipv4Addr,
    gateway: Ipv4Addr,
    flags: u32,
    mask: Ipv4Addr,
}

fn parse_proc_route_hex_v4(hex: &str) -> Result<Ipv4Addr, String> {
    if hex.len() != 8 {
        return Err(format!(
            "{BIND_ENV} auto:default-route encountered invalid IPv4 hex field in /proc/net/route"
        ));
    }
    let raw = u32::from_str_radix(hex, 16).map_err(|_| {
        format!("{BIND_ENV} auto:default-route encountered non-hex IPv4 field in /proc/net/route")
    })?;
    Ok(Ipv4Addr::from(raw.to_ne_bytes()))
}

fn parse_proc_net_route(contents: &str) -> Result<Vec<ProcRouteEntry>, String> {
    let mut lines = contents.lines();
    let Some(header) = lines.next() else {
        return Err(format!(
            "{BIND_ENV} auto:default-route: /proc/net/route is empty"
        ));
    };
    if !header.trim_start().starts_with("Iface") {
        return Err(format!(
            "{BIND_ENV} auto:default-route: unexpected /proc/net/route header"
        ));
    }
    let mut entries = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut cols = trimmed.split_whitespace();
        let (
            Some(iface),
            Some(dest_hex),
            Some(gw_hex),
            Some(flags_hex),
            Some(_refcnt),
            Some(_use),
            Some(_metric),
            Some(mask_hex),
        ) = (
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
        )
        else {
            return Err(format!(
                "{BIND_ENV} auto:default-route: malformed row in /proc/net/route"
            ));
        };
        let flags = u32::from_str_radix(flags_hex, 16).map_err(|_| {
            format!("{BIND_ENV} auto:default-route: invalid route flags in /proc/net/route")
        })?;
        entries.push(ProcRouteEntry {
            iface: iface.to_string(),
            dest: parse_proc_route_hex_v4(dest_hex)?,
            gateway: parse_proc_route_hex_v4(gw_hex)?,
            flags,
            mask: parse_proc_route_hex_v4(mask_hex)?,
        });
    }
    Ok(entries)
}

fn ipv4_in_subnet(ip: Ipv4Addr, dest: Ipv4Addr, mask: Ipv4Addr) -> bool {
    let m = u32::from(mask);
    (u32::from(ip) & m) == (u32::from(dest) & m)
}

fn resolve_default_route_v4_with(
    proc_route: &str,
    allow_loopback: bool,
    probe_local_ip: impl FnOnce(Ipv4Addr) -> Result<Ipv4Addr, String>,
) -> Result<Ipv4Addr, String> {
    let entries = parse_proc_net_route(proc_route)?;
    let defaults: Vec<&ProcRouteEntry> = entries
        .iter()
        .filter(|e| {
            (e.flags & RTF_UP) != 0
                && e.dest == Ipv4Addr::UNSPECIFIED
                && e.mask == Ipv4Addr::UNSPECIFIED
        })
        .collect();
    if defaults.is_empty() {
        return Err(format!(
            "{BIND_ENV} auto:default-route: no active default route in /proc/net/route"
        ));
    }
    if defaults.len() > 1 {
        return Err(format!(
            "{BIND_ENV} auto:default-route: multiple active default routes in /proc/net/route"
        ));
    }
    let Some(default_route) = defaults.first().copied() else {
        return Err(format!(
            "{BIND_ENV} auto:default-route: no active default route in /proc/net/route"
        ));
    };
    if (default_route.flags & RTF_GATEWAY) == 0 || default_route.gateway.is_unspecified() {
        return Err(format!(
            "{BIND_ENV} auto:default-route: default route has no IPv4 gateway"
        ));
    }

    // Confirm the longest-prefix non-default route matching the gateway belongs to default_route.iface.
    let best_gw_prefix = entries
        .iter()
        .filter(|e| {
            (e.flags & RTF_UP) != 0
                && !(e.dest == Ipv4Addr::UNSPECIFIED && e.mask == Ipv4Addr::UNSPECIFIED)
                && ipv4_in_subnet(default_route.gateway, e.dest, e.mask)
        })
        .map(|e| u32::from(e.mask).count_ones())
        .max();
    if let Some(max_bits) = best_gw_prefix {
        let matches_default_iface = entries.iter().any(|e| {
            (e.flags & RTF_UP) != 0
                && !(e.dest == Ipv4Addr::UNSPECIFIED && e.mask == Ipv4Addr::UNSPECIFIED)
                && u32::from(e.mask).count_ones() == max_bits
                && ipv4_in_subnet(default_route.gateway, e.dest, e.mask)
                && e.iface == default_route.iface
        });
        if !matches_default_iface {
            return Err(format!(
                "{BIND_ENV} auto:default-route: default gateway resolves to unexpected interface"
            ));
        }
    }

    let local_ip = probe_local_ip(default_route.gateway)?;
    if local_ip.is_unspecified() {
        return Err(format!("{BIND_ENV} must not bind a wildcard address"));
    }
    if !is_allowed_private_v4(local_ip, allow_loopback) {
        return Err(format!(
            "{BIND_ENV} auto:default-route resolved non-private IPv4 (loopback requires {ALLOW_LOOPBACK_ENV}=1)"
        ));
    }
    let on_default_iface = entries.iter().any(|e| {
        e.iface == default_route.iface
            && (e.flags & RTF_UP) != 0
            && (e.flags & RTF_GATEWAY) == 0
            && !(e.dest == Ipv4Addr::UNSPECIFIED && e.mask == Ipv4Addr::UNSPECIFIED)
            && ipv4_in_subnet(local_ip, e.dest, e.mask)
    });
    if !on_default_iface {
        return Err(format!(
            "{BIND_ENV} auto:default-route: resolved IPv4 is not on the default-route interface subnet"
        ));
    }
    Ok(local_ip)
}

#[cfg(target_os = "linux")]
fn probe_udp_local_v4(gateway: Ipv4Addr) -> Result<Ipv4Addr, String> {
    let sock = std::net::UdpSocket::bind(std::net::SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|e| format!("{BIND_ENV} auto:default-route probe socket bind failed: {e}"))?;
    sock.connect(std::net::SocketAddrV4::new(gateway, 9))
        .map_err(|e| format!("{BIND_ENV} auto:default-route probe connect failed: {e}"))?;
    match sock
        .local_addr()
        .map_err(|e| format!("{BIND_ENV} auto:default-route probe local_addr failed: {e}"))?
    {
        SocketAddr::V4(v4) => Ok(*v4.ip()),
        SocketAddr::V6(_) => Err(format!(
            "{BIND_ENV} auto:default-route expected IPv4 local address"
        )),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn resolve_default_route_v4_live(allow_loopback: bool) -> Result<Ipv4Addr, String> {
    let proc_route = std::fs::read_to_string("/proc/net/route").map_err(|e| {
        format!("{BIND_ENV} auto:default-route failed to read /proc/net/route: {e}")
    })?;
    resolve_default_route_v4_with(&proc_route, allow_loopback, probe_udp_local_v4)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn resolve_default_route_v4_live(_allow_loopback: bool) -> Result<Ipv4Addr, String> {
    Err(format!(
        "{BIND_ENV} auto:default-route:<port> is only supported on Linux (/proc/net/route)"
    ))
}

fn parse_auto_default_route_port(port_str: &str) -> Result<u16, String> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "{BIND_ENV} auto:default-route:<port> requires a numeric port 1..=65535"
        ));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        format!("{BIND_ENV} auto:default-route:<port> requires a valid port 1..=65535")
    })?;
    if port == 0 {
        return Err(format!(
            "{BIND_ENV} auto:default-route:<port> requires a non-zero port"
        ));
    }
    Ok(port)
}

fn parse_bind_addr(raw: &str, allow_loopback: bool) -> Result<SocketAddr, String> {
    let trimmed = raw.trim();
    if let Some(port_str) = trimmed.strip_prefix(AUTO_DEFAULT_ROUTE_PREFIX) {
        let port = parse_auto_default_route_port(port_str)?;
        let ip = resolve_default_route_v4_live(allow_loopback)?;
        return Ok(SocketAddr::new(IpAddr::V4(ip), port));
    }
    let addr: SocketAddr = trimmed.parse().map_err(|_| {
        format!("{BIND_ENV} must be <private-ip>:<port> or auto:default-route:<port>")
    })?;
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

/// Diary taint scoping mode parsed strictly from `NOEVIA_DIARY_TAINT_SCOPE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaintScopeMode {
    /// Default whole-account locking (exact legacy v3 semantics; instant fail-closed rollback).
    #[default]
    Account,
    /// Opt-in per-token (`device_grants.id`) + additive `sessionLineages` locking (v4 store).
    Token,
}

impl TaintScopeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Token => "token",
        }
    }
}

/// Strictly parses `NOEVIA_DIARY_TAINT_SCOPE` (no trim, case-sensitive, fail closed).
/// - Unset, `""`, or `"account"` -> `Ok(TaintScopeMode::Account)`
/// - Exact `"token"` -> `Ok(TaintScopeMode::Token)`
/// - Anything else (including `" token "`, `"TOKEN"`, `"1"`, `"true"`, `"off"`) -> `Err(...)`
pub fn parse_taint_scope_mode(raw: Option<&str>) -> Result<TaintScopeMode, String> {
    match raw {
        None | Some("") | Some("account") => Ok(TaintScopeMode::Account),
        Some("token") => Ok(TaintScopeMode::Token),
        Some(_) => Err(format!(
            "{TAINT_SCOPE_ENV} must be unset, empty, exact 'account', or exact 'token' (no whitespace)"
        )),
    }
}

/// What server jobs without a caller may do while a service token is Diary-tainted
/// (`NOEVIA_DIARY_BACKGROUND_JOBS`, per-token mode only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundJobsPolicy {
    /// The jobs named in [`crate::egress::BackgroundJob`] keep working (proven to send no Diary text,
    /// plus the owner's own backup); every other one is refused.
    #[default]
    Proven,
    /// Every job without a caller is refused.
    Block,
}

/// Strictly parses `NOEVIA_DIARY_BACKGROUND_JOBS`: unset, `""` or `proven`, or `block`.
pub fn parse_background_jobs(raw: Option<&str>) -> Result<BackgroundJobsPolicy, String> {
    match raw {
        None | Some("") | Some("proven") => Ok(BackgroundJobsPolicy::Proven),
        Some("block") => Ok(BackgroundJobsPolicy::Block),
        Some(_) => Err(format!(
            "{BACKGROUND_JOBS_ENV} must be unset, empty, 'proven' or 'block' (no whitespace)"
        )),
    }
}

/// Strictly parses `NOEVIA_DIARY_TAINT_MIN_CLEAR_HOURS` (`24..=168`, default `24`).
pub fn parse_min_clear_hours(raw: Option<&str>) -> Result<u64, String> {
    match raw {
        None | Some("") => Ok(DEFAULT_MIN_CLEAR_HOURS),
        Some(v) => {
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!(
                    "{TAINT_MIN_CLEAR_HOURS_ENV} must be an integer from {DEFAULT_MIN_CLEAR_HOURS} to {MAX_MIN_CLEAR_HOURS}"
                ));
            }
            let hours = v.parse::<u64>().map_err(|_| {
                format!(
                    "{TAINT_MIN_CLEAR_HOURS_ENV} must be an integer from {DEFAULT_MIN_CLEAR_HOURS} to {MAX_MIN_CLEAR_HOURS}"
                )
            })?;
            if !(DEFAULT_MIN_CLEAR_HOURS..=MAX_MIN_CLEAR_HOURS).contains(&hours) {
                return Err(format!(
                    "{TAINT_MIN_CLEAR_HOURS_ENV} must be an integer from {DEFAULT_MIN_CLEAR_HOURS} to {MAX_MIN_CLEAR_HOURS}"
                ));
            }
            Ok(hours)
        }
    }
}

/// Parsed state of the optional `X-Hermes-Session-Id` request header.
/// Used strictly as an *additive* taint selector — omitting or spoofing it never exempts a tainted token.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LineageHeader {
    #[default]
    Absent,
    /// Validated safe ASCII ID hashed with SHA-256 (64 lowercase hex chars).
    Valid(String),
    /// Non-UTF8, conflicting multiple values, or unsafe/oversized ID -> fail closed when any taint exists.
    Malformed,
}

/// Returns `true` iff `s` is exact `len` lowercase ASCII hex characters (`[0-9a-f]`).
pub fn is_lower_hex_len(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Lowercase hex SHA-256 digest of a validated Hermes session ID.
pub fn hash_session_lineage(sid: &str) -> String {
    hex_encode(&sha256_bytes(sid.as_bytes()))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Sanitizes a service-token label snapshot for display-only metadata (`[a-z0-9-]{1,32}`).
fn sanitize_label_snapshot(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(32)
        .collect();
    if filtered.is_empty() {
        "unknown".to_owned()
    } else {
        filtered
    }
}

fn is_valid_label_snapshot(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Short display prefix (max 12 chars of `[A-Za-z0-9._:-]`) for `sessionLineages`.
fn session_id_prefix(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '.' | '_' | ':' | '-'))
        .take(12)
        .collect()
}

fn is_valid_session_id_prefix(s: &str) -> bool {
    s.len() <= 12
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Extracts and validates `X-Hermes-Session-Id` from request headers (never logs the raw value).
pub fn extract_lineage_header(headers: &HeaderMap) -> LineageHeader {
    let mut vals = headers.get_all(HERMES_SESSION_ID_HEADER).iter();
    let Some(first) = vals.next() else {
        return LineageHeader::Absent;
    };
    if vals.next().is_some() {
        return LineageHeader::Malformed;
    }
    let Ok(s) = first.to_str() else {
        return LineageHeader::Malformed;
    };
    if !is_safe_ascii_id(s) {
        return LineageHeader::Malformed;
    }
    LineageHeader::Valid(hash_session_lineage(s))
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
    fn persistent(&self) -> bool {
        self.v == 2
    }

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

/// Validates an ASCII identifier (session IDs, grant IDs, user IDs).
pub fn is_safe_ascii_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// [`is_safe_ascii_id`] for a value used as one path component.
fn is_safe_dir_id(s: &str) -> bool {
    is_safe_ascii_id(s) && !matches!(s, "." | "..")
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
    let timing_valid = match payload.v {
        1 => {
            payload.exp > payload.iat
                && payload.iat > 0
                && payload.exp - payload.iat <= (MAX_TTL_MINUTES as i64) * 60 * 1000
                && (1..=payload.exp - payload.iat).contains(&payload.idle)
        }
        2 => payload.exp == 0 && payload.idle == 0,
        _ => false,
    };
    let canonical = payload.canonical_json().map_err(|_| "grant_invalid")?;
    if canonical != payload_str {
        return Err("grant_invalid");
    }
    if payload.iat <= 0
        || !timing_valid
        || !is_safe_ascii_id(&payload.uid)
        || !is_safe_ascii_id(&payload.gid)
        || !is_safe_ascii_id(&payload.sid)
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
    if !payload.persistent() && now_ms >= payload.exp {
        return Err("grant_expired");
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

/// Sanitises a model identifier before storing it in an audit row (N5).
/// Accepts only plain ASCII `[A-Za-z0-9._:/-]` up to 64 bytes; everything else returns `None`.
pub fn sanitise_audit_model_id(raw: Option<&str>) -> Option<String> {
    let v = raw?.trim();
    if v.is_empty() || v.len() > 64 {
        return None;
    }
    if v.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
    {
        Some(v.to_owned())
    } else {
        None
    }
}

/// Classifies a server-resolved provider row using **BOTH**:
///   1. `provider_egress` **op 1** (`chat_provider::external_row` on the real `baseUrl`) AND
///      `provider_deployment::base_url_is_external(baseUrl)`, AND
///   2. `provider_egress` **op 7** (`diary_external`, `verify_server_provider_local_op7`).
///
/// Refuses (`Err("local_model_required")`) if **EITHER** op 1 or op 7 classifies the row as external.
pub fn verify_upstream_row_local(
    raw: &js_json::JValue,
    default_provider_id: &str,
) -> Result<(), &'static str> {
    let base_url = raw.get("baseUrl").as_str().unwrap_or("");
    // 1. op 1 (`external_row` / `provider_egress::external_strict`) + strict baseUrl locality check.
    let op1_external = crate::chat_provider::external_row(raw)
        || crate::provider_deployment::base_url_is_external(base_url);
    if op1_external {
        return Err("local_model_required");
    }
    // 2. op 7 (`diary_external`) on exact 3-key projection, propagating computed `external`.
    let id_val = raw
        .get("id")
        .as_str()
        .map(|s| Value::String(s.to_owned()))
        .unwrap_or(Value::Null);
    let external = matches!(raw.get("external"), js_json::JValue::Bool(true)) || op1_external;
    let machine_id_val = raw
        .get("machineId")
        .as_str()
        .map(|s| Value::String(s.to_owned()))
        .unwrap_or(Value::Null);
    let diary_row = json!({
        "id": id_val,
        "external": external,
        "machineId": machine_id_val,
    });
    verify_server_provider_local_op7(Some(&diary_row), default_provider_id)
}

/// Classifies a resolved upstream URL (e.g. `gate.base()` or embedding target `base_url`) under
/// BOTH `provider_egress` op 1 (`external_row`) AND op 7 (`diary_external`).
pub fn verify_upstream_url_local(
    base_url: &str,
    default_provider_id: &str,
) -> Result<(), &'static str> {
    let external = crate::provider_deployment::base_url_is_external(base_url);
    let row = js_json::JValue::obj([
        ("id", js_json::JValue::Str(default_provider_id.to_owned())),
        ("baseUrl", js_json::JValue::Str(base_url.to_owned())),
        ("external", js_json::JValue::Bool(external)),
    ]);
    verify_upstream_row_local(&row, default_provider_id)
}

/// Verifies that the server's active default deployment row and inference gate (if configured)
/// are strictly local under BOTH op 1 and op 7.
pub fn verify_app_default_upstream_local(app: &App) -> Result<(), &'static str> {
    let (ref def_id, ref def_row) = app.config.default_provider_row;
    verify_upstream_row_local(def_row, def_id)?;
    if let Some(gate) = app.config.maint.gate.as_ref() {
        verify_upstream_url_local(gate.base(), def_id)?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct GrantRecord {
    gid: String,
    user_id: String,
    sid: String,
    /// Service credential (`nvs_` token id) bound to this grant and tainted upon any Surface B read.
    service_token_id: Option<String>,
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

/// Persistent tenant-wide Diary egress taint record (`users/<uid>/hermes-diary-tainted.json`, v3).
/// Once `tainted == true`, EVERY credential of `user_id` (`nvs_*`, `nva_*`, browser sessions) is
/// refused for any external dispatch until the owner explicitly clears taint on Surface A after
/// `min_clear_at_ms` (`last_read_at_ms + 24h`). Never auto-expires.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TenantTaintRecord {
    pub tainted: bool,
    pub first_tainted_at_ms: i64,
    pub last_read_at_ms: i64,
    pub min_clear_at_ms: i64,
    pub last_grant_id: Option<String>,
    pub last_token_id: Option<String>,
    pub cleared_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistedTenantTaintFile {
    version: u32,
    taint: TenantTaintRecord,
}

/// Whole-account taint section inside v4 `hermes-diary-tainted.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountTaintRecord {
    pub tainted: bool,
    pub first_tainted_at_ms: i64,
    pub last_read_at_ms: i64,
    pub min_clear_at_ms: i64,
    pub last_grant_id: Option<String>,
    pub last_token_id: Option<String>,
    pub cleared_at_ms: Option<i64>,
    pub migrated_from_v3: bool,
}

/// Per-service-token taint entry inside v4 `hermes-diary-tainted.json`.
/// Keyed by immutable 32-lowercase-hex `device_grants.id`, never by label.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenTaintRecord {
    pub token_id: String,
    pub label_snapshot: String,
    pub tainted: bool,
    pub first_tainted_at_ms: i64,
    pub last_read_at_ms: i64,
    pub min_clear_at_ms: i64,
    pub last_grant_id: Option<String>,
    pub read_count: u64,
    pub cleared_at_ms: Option<i64>,
    /// Set when the owner turned the Novie switch off: this lock still holds for the token itself,
    /// but no longer pauses jobs that have no caller. The next read takes it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs_released_at_ms: Option<i64>,
}

/// Additive session-lineage taint entry inside v4 `hermes-diary-tainted.json`.
/// Keyed by lowercase hex SHA-256 of `hermes_session_id` (raw session ID is never persisted).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionLineageRecord {
    pub lineage_hash: String,
    pub session_id_prefix: String,
    pub token_ids: Vec<String>,
    pub tainted: bool,
    pub first_tainted_at_ms: i64,
    pub last_read_at_ms: i64,
    pub min_clear_at_ms: i64,
    pub cleared_at_ms: Option<i64>,
    /// As [`TokenTaintRecord::jobs_released_at_ms`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs_released_at_ms: Option<i64>,
}

/// Persisted v4 taint store (`users/<uid>/hermes-diary-tainted.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersistedTaintFileV4 {
    pub version: u32,
    pub account_taint: AccountTaintRecord,
    pub tokens: BTreeMap<String, TokenTaintRecord>,
    pub session_lineages: BTreeMap<String, SessionLineageRecord>,
}

/// In-memory representation of a validated v3 or v4 taint store on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LoadedTaintStore {
    account_taint: AccountTaintRecord,
    tokens: BTreeMap<String, TokenTaintRecord>,
    session_lineages: BTreeMap<String, SessionLineageRecord>,
    /// `Some(3)` when loaded from a legacy v3 file (triggers one-way upgrade on next write).
    source_version: Option<u32>,
}

impl LoadedTaintStore {
    fn empty() -> Self {
        Self {
            account_taint: AccountTaintRecord::default(),
            tokens: BTreeMap::new(),
            session_lineages: BTreeMap::new(),
            source_version: None,
        }
    }

    /// The last Diary read this file knows of, cleared entries included; 0 if none.
    fn last_read_at_ms(&self) -> i64 {
        let tokens = self.tokens.values().map(|t| t.last_read_at_ms);
        let lineages = self.session_lineages.values().map(|l| l.last_read_at_ms);
        tokens
            .chain(lineages)
            .fold(self.account_taint.last_read_at_ms, i64::max)
    }

    fn has_any_active_taint(&self) -> bool {
        self.account_taint.tainted
            || self.tokens.values().any(|t| t.tainted)
            || self.session_lineages.values().any(|s| s.tainted)
    }

    /// Whether jobs without a caller are paused: any lock the owner has not released them from.
    fn pauses_jobs(&self) -> bool {
        self.account_taint.tainted
            || self
                .tokens
                .values()
                .any(|t| t.tainted && t.jobs_released_at_ms.is_none())
            || self
                .session_lineages
                .values()
                .any(|l| l.tainted && l.jobs_released_at_ms.is_none())
    }

    /// The owner ended `token_id`'s access: jobs without a caller go on. Every lock itself stays.
    fn release_jobs(&mut self, token_id: &str, now_ms: i64) {
        if let Some(token) = self.tokens.get_mut(token_id) {
            token.jobs_released_at_ms = Some(now_ms);
        }
        let tokens = &self.tokens;
        let still_pausing = |id: &String| {
            tokens
                .get(id)
                .is_some_and(|t| t.tainted && t.jobs_released_at_ms.is_none())
        };
        for lineage in self.session_lineages.values_mut() {
            if lineage.token_ids.iter().any(|id| id == token_id)
                && !lineage.token_ids.iter().any(still_pausing)
            {
                lineage.jobs_released_at_ms = Some(now_ms);
            }
        }
    }

    fn summary_record(&self) -> TenantTaintRecord {
        let mut last_read = self.account_taint.last_read_at_ms;
        let mut first_taint = self.account_taint.first_tainted_at_ms;
        let mut min_clear = self.account_taint.min_clear_at_ms;
        let mut last_grant = self.account_taint.last_grant_id.clone();
        let mut last_tok = self.account_taint.last_token_id.clone();
        let mut latest_tok_read = if self.account_taint.tainted {
            self.account_taint.last_read_at_ms
        } else {
            -1
        };
        for tok in self.tokens.values() {
            if tok.tainted {
                if first_taint == 0
                    || (tok.first_tainted_at_ms > 0 && tok.first_tainted_at_ms < first_taint)
                {
                    first_taint = tok.first_tainted_at_ms;
                }
                if tok.last_read_at_ms >= latest_tok_read {
                    latest_tok_read = tok.last_read_at_ms;
                    last_grant = tok.last_grant_id.clone();
                    last_tok = Some(tok.token_id.clone());
                }
                last_read = last_read.max(tok.last_read_at_ms);
                min_clear = min_clear.max(tok.min_clear_at_ms);
            }
        }
        for lin in self.session_lineages.values() {
            if lin.tainted {
                last_read = last_read.max(lin.last_read_at_ms);
                min_clear = min_clear.max(lin.min_clear_at_ms);
            }
        }
        let tainted = self.has_any_active_taint();
        TenantTaintRecord {
            tainted,
            first_tainted_at_ms: first_taint,
            last_read_at_ms: last_read,
            min_clear_at_ms: min_clear,
            last_grant_id: last_grant,
            last_token_id: last_tok,
            cleared_at_ms: if tainted {
                None
            } else {
                self.account_taint.cleared_at_ms
            },
        }
    }

    /// Drops the entry the owner cleared longest ago (a session lineage before a token). Never one
    /// that still taints; `false` when only those are left.
    fn drop_oldest_cleared(&mut self, lineages: bool, tokens: bool) -> bool {
        let lineage = self
            .session_lineages
            .iter()
            .filter(|(_, l)| lineages && !l.tainted)
            .min_by_key(|(_, l)| l.cleared_at_ms.unwrap_or(l.last_read_at_ms))
            .map(|(k, _)| k.clone());
        if let Some(key) = lineage {
            return self.session_lineages.remove(&key).is_some();
        }
        let token = self
            .tokens
            .iter()
            .filter(|(_, t)| tokens && !t.tainted)
            .min_by_key(|(_, t)| t.cleared_at_ms.unwrap_or(t.last_read_at_ms))
            .map(|(k, _)| k.clone());
        token.is_some_and(|key| self.tokens.remove(&key).is_some())
    }

    /// Makes room for one more read by `token_id` in session `lineage`, dropping cleared entries at
    /// the caps. `false`: every entry still taints, so nothing may be dropped.
    fn make_room_for(&mut self, token_id: &str, lineage: &str) -> bool {
        while !self.tokens.contains_key(token_id) && self.tokens.len() >= MAX_TAINTED_TOKENS {
            if !self.drop_oldest_cleared(false, true) {
                return false;
            }
        }
        while !self.session_lineages.contains_key(lineage)
            && self.session_lineages.len() >= MAX_SESSION_LINEAGES
        {
            if !self.drop_oldest_cleared(true, false) {
                return false;
            }
        }
        true
    }

    /// Ends the whole-account lock while `granted` tokens keep a grant: those stay locked, one by one.
    fn narrow_account_taint(&mut self, granted: &HashSet<String>, now_ms: i64, floor: i64) -> bool {
        let (first, last, grant) = (
            self.account_taint.first_tainted_at_ms,
            self.account_taint.last_read_at_ms,
            self.account_taint.last_grant_id.clone(),
        );
        for id in granted {
            if self.tokens.get(id).is_some_and(|t| t.tainted) {
                continue;
            }
            if !is_lower_hex_len(id, 32) {
                return false;
            }
            while !self.tokens.contains_key(id) && self.tokens.len() >= MAX_TAINTED_TOKENS {
                if !self.drop_oldest_cleared(false, true) {
                    return false;
                }
            }
            self.tokens.insert(
                id.clone(),
                TokenTaintRecord {
                    token_id: id.clone(),
                    label_snapshot: "unknown".to_owned(),
                    tainted: true,
                    first_tainted_at_ms: first,
                    last_read_at_ms: last,
                    min_clear_at_ms: floor,
                    last_grant_id: grant.clone(),
                    read_count: 1,
                    cleared_at_ms: None,
                    jobs_released_at_ms: None,
                },
            );
        }
        self.account_taint.tainted = false;
        self.account_taint.min_clear_at_ms = floor;
        self.account_taint.cleared_at_ms = Some(now_ms);
        true
    }

    /// The file to write and its summary. Never more than the reader accepts: cleared entries are
    /// dropped, oldest first, until it fits.
    fn file_bytes(
        &mut self,
        v4: bool,
    ) -> Result<(TenantTaintRecord, Vec<u8>), (StatusCode, &'static str)> {
        let failed = |_| (StatusCode::INTERNAL_SERVER_ERROR, "taint_persist_failed");
        if !v4 {
            let summary = self.summary_record();
            let bytes = serde_json::to_vec_pretty(&PersistedTenantTaintFile {
                version: 3,
                taint: summary.clone(),
            })
            .map_err(failed)?;
            return Ok((summary, bytes));
        }
        self.source_version = Some(4);
        loop {
            let bytes = serde_json::to_vec_pretty(&self.to_v4_file()).map_err(failed)?;
            if bytes.len() <= MAX_TAINT_FILE_BYTES {
                return Ok((self.summary_record(), bytes));
            }
            if !self.drop_oldest_cleared(true, true) {
                return Err((StatusCode::INSUFFICIENT_STORAGE, "taint_store_full"));
            }
        }
    }

    fn to_v4_file(&self) -> PersistedTaintFileV4 {
        PersistedTaintFileV4 {
            version: 4,
            account_taint: self.account_taint.clone(),
            tokens: self.tokens.clone(),
            session_lineages: self.session_lineages.clone(),
        }
    }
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
    /// Optional 32-hex service token grant ID (never the `nvs_` secret).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    /// Optional 12-hex prefix of SHA-256(`hermes_session_id`) (never raw session ID).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_hash_prefix: Option<String>,
    /// Who asked on the client machine, as its bridge reported it (a label, not a credential).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// Optional active taint scope mode (`"account"` or `"token"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taint_scope_mode: Option<String>,
    /// On a Diary read: whether it came with a signed chat number. Never the number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_number_came: Option<bool>,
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
    persistent_in_flight: HashSet<String>,
    /// Request proofs already used, per grant, for as long as their time would still be accepted.
    proof_nonces: HashMap<String, VecDeque<(i64, String)>>,
    /// Per-tenant persistent taint summary cache: `user_id -> TenantTaintRecord` (O(1) per tenant,
    /// mirrored atomically on disk before RAM commit).
    tainted_tenants: HashMap<String, TenantTaintRecord>,
    /// Per-tenant full validated v3/v4 store cache for lock-only RAM checks (redirect hops).
    tainted_stores: HashMap<String, LoadedTaintStore>,
    /// Set to `true` if the startup preload observes a corrupt/legacy/unreadable taint file so
    /// lock-only RAM checks fail closed. In per-token mode only for one that names no account.
    corrupt_on_disk: bool,
    /// Per-token mode: accounts whose own taint file could not be read at startup. Only they fail
    /// closed; everyone else keeps working.
    corrupt_tenants: HashSet<String>,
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
    refusal_audit_hits: HashMap<String, VecDeque<Instant>>,
}

/// Process-lifetime bridge state (active grants automatically clear on restart per spec §3.1;
/// credential taint records and owner-approved facts persist on disk under `users/<uid>/`).
pub struct BridgeState {
    inner: Mutex<InnerState>,
    /// Serializes per-user read-modify-write persistence of approved facts & credential taint store.
    io_lock: Mutex<()>,
    /// Startup-configured taint scope mode (`Account` default; `Token` opt-in).
    scope_mode: TaintScopeMode,
    /// Startup-configured minimum clear cooldown in milliseconds (`24h..=168h`, default `24h`).
    min_clear_wait_ms: i64,
    /// Startup-configured answer for jobs without a caller ([`BackgroundJobsPolicy`]).
    background_jobs: BackgroundJobsPolicy,
}

impl Default for BridgeState {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeState {
    pub fn new() -> Self {
        Self::new_with_policy(TaintScopeMode::Account, DEFAULT_MIN_CLEAR_HOURS)
    }

    pub fn new_with_policy(scope_mode: TaintScopeMode, min_clear_hours: u64) -> Self {
        let clamped_hours = min_clear_hours.clamp(DEFAULT_MIN_CLEAR_HOURS, MAX_MIN_CLEAR_HOURS);
        let min_clear_wait_ms = (clamped_hours as i64).saturating_mul(60 * 60 * 1000);
        Self {
            inner: Mutex::new(InnerState::default()),
            io_lock: Mutex::new(()),
            scope_mode,
            min_clear_wait_ms,
            background_jobs: BackgroundJobsPolicy::default(),
        }
    }

    /// Sets what jobs without a caller may do while a token is tainted.
    #[must_use]
    pub fn with_background_jobs(mut self, policy: BackgroundJobsPolicy) -> Self {
        self.background_jobs = policy;
        self
    }

    pub fn scope_mode(&self) -> TaintScopeMode {
        self.scope_mode
    }

    pub fn min_clear_wait_ms(&self) -> i64 {
        self.min_clear_wait_ms
    }

    pub fn min_clear_hours(&self) -> u64 {
        (self.min_clear_wait_ms / (60 * 60 * 1000)).max(1) as u64
    }

    fn evaluate_store_for_request(
        &self,
        store: &LoadedTaintStore,
        cred: &crate::egress::CredentialScope,
        lineage: &LineageHeader,
    ) -> bool {
        if store.account_taint.tainted {
            return true;
        }
        if self.scope_mode == TaintScopeMode::Account {
            // Instant fail-closed rollback: in `account` mode, ANY active v4 token or lineage
            // taint widens back to whole-account locking.
            return store.has_any_active_taint();
        }
        let any_active = store.has_any_active_taint();
        match cred {
            crate::egress::CredentialScope::Legacy => return any_active,
            crate::egress::CredentialScope::Unbound => return store.pauses_jobs(),
            crate::egress::CredentialScope::Background { .. } => {
                if self.background_jobs == BackgroundJobsPolicy::Block {
                    return store.pauses_jobs();
                }
            }
            crate::egress::CredentialScope::ServiceToken { token_id } => {
                if !is_lower_hex_len(token_id, 32) {
                    return any_active;
                }
                if store.tokens.get(token_id).is_some_and(|t| t.tainted) {
                    return true;
                }
            }
            crate::egress::CredentialScope::BrowserSession
            | crate::egress::CredentialScope::DeviceToken { .. } => {}
        }
        // Additive session-lineage check: never exempts a tainted token; may only add taint.
        match lineage {
            LineageHeader::Absent => false,
            LineageHeader::Malformed => any_active,
            LineageHeader::Valid(hash) => {
                store.session_lineages.get(hash).is_some_and(|s| s.tainted)
            }
        }
    }

    /// Context-aware blocking taint check used across all 6 enforcement layers.
    /// Fails closed on unsafe `user_id`, poisoned lock, corrupt/legacy/symlink/hardlink/bad-mode
    /// taint file, `accountTaint`, `Unbound`/`Legacy` callers, or malformed lineage header.
    pub fn is_request_tainted_blocking(
        &self,
        data_dir: Option<&Path>,
        user_id: &str,
        cred: &crate::egress::CredentialScope,
        lineage: &LineageHeader,
    ) -> bool {
        if !is_safe_ascii_id(user_id) {
            return true;
        }
        // A file that was unreadable at startup is read again below, so a repaired one counts at once
        // and a broken one stops its own account only.
        let ram_store = match self.inner.lock() {
            Ok(guard) => guard.tainted_stores.get(user_id).cloned(),
            Err(_) => return true, // Poisoned lock -> fail closed
        };
        if let Some(ref s) = ram_store {
            if self.evaluate_store_for_request(s, cred, lineage) {
                return true;
            }
        }
        if let Some(dir) = data_dir {
            match load_persisted_taint_store(dir, user_id, self.scope_mode) {
                Err(()) => return true, // Corrupt/unreadable/bad-mode/symlink/hardlink -> FAIL CLOSED
                Ok(Some(disk_store)) => {
                    if self.evaluate_store_for_request(&disk_store, cred, lineage) {
                        return true;
                    }
                }
                Ok(None) => {}
            }
        }
        false
    }

    /// Lock-only RAM context-aware taint check (zero disk I/O — safe for redirect hop callbacks).
    pub fn is_request_tainted_ram_only(
        &self,
        user_id: &str,
        cred: &crate::egress::CredentialScope,
        lineage: &LineageHeader,
    ) -> bool {
        if !is_safe_ascii_id(user_id) {
            return true;
        }
        match self.inner.lock() {
            Ok(guard) => {
                if guard.corrupt_on_disk || guard.corrupt_tenants.contains(user_id) {
                    return true;
                }
                if let Some(store) = guard.tainted_stores.get(user_id) {
                    return self.evaluate_store_for_request(store, cred, lineage);
                }
                guard
                    .tainted_tenants
                    .get(user_id)
                    .is_some_and(|rec| rec.tainted)
            }
            Err(_) => true,
        }
    }

    /// Async wrapper for [`Self::is_request_tainted_blocking`] via `spawn_blocking`.
    pub async fn is_request_tainted_async(
        self: &Arc<Self>,
        data_dir: Option<PathBuf>,
        user_id: String,
        cred: crate::egress::CredentialScope,
        lineage: LineageHeader,
    ) -> bool {
        let state = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            state.is_request_tainted_blocking(data_dir.as_deref(), &user_id, &cred, &lineage)
        })
        .await
        .unwrap_or(true)
    }

    /// Blocking tenant-wide taint check (shared by `identity::service_scope_check` and
    /// [`diary_egress_tainted`]): returns `true` if `user_id` has ANY active Diary bridge taint
    /// (account, token, or lineage) in RAM or on disk (`users/<uid>/hermes-diary-tainted.json`),
    /// OR if the taint file is corrupt / unreadable / wrong version / symlink / hardlink / bad mode,
    /// OR if the lock is poisoned (**FAIL CLOSED**).
    /// Taint NEVER auto-expires — it stays `true` until explicit owner clear after the cooldown floor.
    pub fn is_tenant_tainted_blocking(&self, data_dir: Option<&Path>, user_id: &str) -> bool {
        if !is_safe_ascii_id(user_id) {
            return true;
        }
        match self.inner.lock() {
            Ok(guard) => {
                if guard
                    .tainted_tenants
                    .get(user_id)
                    .is_some_and(|rec| rec.tainted)
                    || guard
                        .tainted_stores
                        .get(user_id)
                        .is_some_and(LoadedTaintStore::has_any_active_taint)
                {
                    return true;
                }
            }
            Err(_) => return true, // Poisoned lock -> fail closed
        }
        if let Some(dir) = data_dir {
            match load_persisted_taint_store(dir, user_id, self.scope_mode) {
                Err(()) => return true, // Corrupt or unreadable taint file -> FAIL CLOSED
                Ok(Some(store)) if store.has_any_active_taint() => return true,
                Ok(_) => {}
            }
        }
        false
    }

    /// Preloads persisted tenant taint files from disk into RAM at startup so synchronous
    /// redirect callbacks can check taint with a lock-only RAM read (R5-7).
    pub fn preload_from_disk(&self, data_dir: &Path) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        if taint_path_present(&data_dir.join(TAINT_FILE), self.scope_mode) {
            guard.corrupt_on_disk = true;
        }
        let users_dir = data_dir.join("users");
        let entries = match std::fs::read_dir(&users_dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {
                guard.corrupt_on_disk = true;
                return;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                guard.corrupt_on_disk = true;
                continue;
            };
            let path = entry.path().join(TAINT_FILE);
            if !taint_path_present(&path, self.scope_mode) {
                continue;
            }
            let Some(uid) = entry.file_name().to_str().map(str::to_owned) else {
                guard.corrupt_on_disk = true;
                continue;
            };
            match load_persisted_taint_store(data_dir, &uid, self.scope_mode) {
                Ok(Some(store)) => {
                    guard
                        .tainted_tenants
                        .insert(uid.clone(), store.summary_record());
                    guard.tainted_stores.insert(uid, store);
                }
                Ok(None) => {}
                Err(()) if self.scope_mode == TaintScopeMode::Token => {
                    guard.corrupt_tenants.insert(uid);
                }
                Err(()) => {
                    guard.corrupt_on_disk = true;
                }
            }
        }
    }

    /// Lock-only RAM tenant taint check (zero disk I/O — safe for sync callbacks on async workers).
    pub fn is_tenant_tainted_ram_only(&self, user_id: &str) -> bool {
        if !is_safe_ascii_id(user_id) {
            return true;
        }
        match self.inner.lock() {
            Ok(guard) => {
                guard.corrupt_on_disk
                    || guard.corrupt_tenants.contains(user_id)
                    || guard
                        .tainted_tenants
                        .get(user_id)
                        .is_some_and(|rec| rec.tainted)
                    || guard
                        .tainted_stores
                        .get(user_id)
                        .is_some_and(LoadedTaintStore::has_any_active_taint)
            }
            Err(_) => true,
        }
    }

    /// Lock-only RAM instance-wide taint check (zero disk I/O — fail closed on poisoned/corrupt).
    pub fn is_any_tenant_tainted_ram_only(&self) -> bool {
        self.is_any_tenant_request_tainted_ram_only(&crate::egress::CredentialScope::Unbound)
    }

    /// [`Self::is_any_tenant_tainted_ram_only`] for a caller that names no account.
    pub fn is_any_tenant_request_tainted_ram_only(
        &self,
        cred: &crate::egress::CredentialScope,
    ) -> bool {
        match self.inner.lock() {
            Ok(guard) => {
                guard.corrupt_on_disk
                    || !guard.corrupt_tenants.is_empty()
                    || self.any_store_taints(&guard, cred)
            }
            Err(_) => true,
        }
    }

    fn any_store_taints(&self, guard: &InnerState, cred: &crate::egress::CredentialScope) -> bool {
        guard
            .tainted_stores
            .values()
            .any(|s| self.evaluate_store_for_request(s, cred, &LineageHeader::Absent))
            || guard
                .tainted_tenants
                .iter()
                .any(|(uid, rec)| rec.tainted && !guard.tainted_stores.contains_key(uid))
    }

    /// Async wrapper for [`Self::is_any_tenant_tainted_blocking`] via `spawn_blocking` (R5-7).
    pub async fn is_any_tenant_tainted_async(self: &Arc<Self>, data_dir: Option<PathBuf>) -> bool {
        self.is_any_tenant_request_tainted_async(data_dir, crate::egress::CredentialScope::Unbound)
            .await
    }

    /// Async wrapper for [`Self::is_any_tenant_request_tainted_blocking`].
    pub async fn is_any_tenant_request_tainted_async(
        self: &Arc<Self>,
        data_dir: Option<PathBuf>,
        cred: crate::egress::CredentialScope,
    ) -> bool {
        let state = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            state.is_any_tenant_request_tainted_blocking(data_dir.as_deref(), &cred)
        })
        .await
        .unwrap_or(true)
    }

    /// Async wrapper for [`Self::is_tenant_tainted_blocking`] that runs disk I/O off the async
    /// worker thread via `spawn_blocking`. Fails closed (`true`) on join error.
    pub async fn diary_egress_tainted(
        self: &Arc<Self>,
        data_dir: Option<PathBuf>,
        user_id: String,
    ) -> bool {
        let state = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            state.is_tenant_tainted_blocking(data_dir.as_deref(), &user_id)
        })
        .await
        .unwrap_or(true)
    }

    /// Blocking fail-closed check used by [`crate::egress`] when an outbound external call has
    /// NO tenant context: returns `true` if ANY tenant in RAM or on disk
    /// (`users/*/hermes-diary-tainted.json`) is Diary-tainted, OR if any taint file is corrupt,
    /// unreadable, oversized, symlinked, hardlinked, bad-mode, or legacy.
    pub fn is_any_tenant_tainted_blocking(&self, data_dir: Option<&Path>) -> bool {
        self.is_any_tenant_request_tainted_blocking(
            data_dir,
            &crate::egress::CredentialScope::Unbound,
        )
    }

    /// [`Self::is_any_tenant_tainted_blocking`] for a caller that names no account: for everything
    /// but a proven background job the answer is "any taint at all".
    pub fn is_any_tenant_request_tainted_blocking(
        &self,
        data_dir: Option<&Path>,
        cred: &crate::egress::CredentialScope,
    ) -> bool {
        let ram_any = match self.inner.lock() {
            Ok(guard) => self.any_store_taints(&guard, cred),
            Err(_) => return true,
        };
        if ram_any {
            return true;
        }
        let Some(dir) = data_dir else {
            return false;
        };
        if taint_path_present(&dir.join(TAINT_FILE), self.scope_mode) {
            return true;
        }
        let users_dir = dir.join("users");
        let entries = match std::fs::read_dir(&users_dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => return true,
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return true;
            };
            let path = entry.path().join(TAINT_FILE);
            if !taint_path_present(&path, self.scope_mode) {
                continue;
            }
            let Some(uid) = entry.file_name().to_str().map(str::to_owned) else {
                return true;
            };
            match load_persisted_taint_store(dir, &uid, self.scope_mode) {
                Ok(Some(store))
                    if self.evaluate_store_for_request(&store, cred, &LineageHeader::Absent) =>
                {
                    return true
                }
                Ok(_) => {}
                Err(()) => return true,
            }
        }
        false
    }

    /// Test-only helper to adjust a tenant's persisted + RAM `last_read_at_ms` / `min_clear_at_ms`
    /// for deterministic 24h-floor and no-auto-expiry testing without sleeping 24 hours.
    #[doc(hidden)]
    pub fn test_set_tenant_taint_times_for_verification(
        &self,
        data_dir: &Path,
        user_id: &str,
        last_read_at_ms: i64,
        min_clear_at_ms: i64,
    ) {
        let Ok(_io) = self.io_lock.lock() else {
            return;
        };
        let mut store = match load_persisted_taint_store(data_dir, user_id, self.scope_mode) {
            Ok(Some(existing)) => existing,
            _ => LoadedTaintStore {
                account_taint: AccountTaintRecord {
                    tainted: true,
                    first_tainted_at_ms: last_read_at_ms,
                    last_read_at_ms,
                    min_clear_at_ms,
                    last_grant_id: Some("qa-grant".into()),
                    last_token_id: Some("qa-tok".into()),
                    cleared_at_ms: None,
                    migrated_from_v3: false,
                },
                tokens: BTreeMap::new(),
                session_lineages: BTreeMap::new(),
                source_version: Some(3),
            },
        };
        if store.account_taint.tainted || store.tokens.is_empty() {
            store.account_taint.first_tainted_at_ms =
                store.account_taint.first_tainted_at_ms.min(last_read_at_ms);
            if store.account_taint.first_tainted_at_ms <= 0 {
                store.account_taint.first_tainted_at_ms = last_read_at_ms;
            }
            store.account_taint.last_read_at_ms = last_read_at_ms;
            store.account_taint.min_clear_at_ms = min_clear_at_ms;
        }
        for tok in store.tokens.values_mut() {
            if tok.tainted {
                tok.first_tainted_at_ms = tok.first_tainted_at_ms.min(last_read_at_ms);
                if tok.first_tainted_at_ms <= 0 {
                    tok.first_tainted_at_ms = last_read_at_ms;
                }
                tok.last_read_at_ms = last_read_at_ms;
                tok.min_clear_at_ms = min_clear_at_ms;
            }
        }
        for lin in store.session_lineages.values_mut() {
            if lin.tainted {
                lin.first_tainted_at_ms = lin.first_tainted_at_ms.min(last_read_at_ms);
                if lin.first_tainted_at_ms <= 0 {
                    lin.first_tainted_at_ms = last_read_at_ms;
                }
                lin.last_read_at_ms = last_read_at_ms;
                lin.min_clear_at_ms = min_clear_at_ms;
            }
        }
        let dir = data_dir.join("users").join(user_id);
        let _ = std::fs::create_dir_all(&dir);
        let summary = store.summary_record();
        let bytes = if store.source_version == Some(4)
            || !store.tokens.is_empty()
            || !store.session_lineages.is_empty()
        {
            serde_json::to_vec_pretty(&store.to_v4_file())
        } else {
            serde_json::to_vec_pretty(&PersistedTenantTaintFile {
                version: 3,
                taint: summary.clone(),
            })
        };
        if let Ok(b) = bytes {
            let _ = atomic_write_0600(&dir, "hermes-diary-tainted.json", &b);
        }
        if let Ok(mut guard) = self.inner.lock() {
            guard.tainted_tenants.insert(user_id.to_owned(), summary);
            guard.tainted_stores.insert(user_id.to_owned(), store);
        }
    }

    /// Test-only helper to adjust one token's timestamps inside a v4 store.
    #[doc(hidden)]
    pub fn test_set_token_taint_times_for_verification(
        &self,
        data_dir: &Path,
        user_id: &str,
        token_id: &str,
        last_read_at_ms: i64,
        min_clear_at_ms: i64,
    ) {
        let Ok(_io) = self.io_lock.lock() else {
            return;
        };
        let Ok(Some(mut store)) = load_persisted_taint_store(data_dir, user_id, self.scope_mode)
        else {
            return;
        };
        if let Some(tok) = store.tokens.get_mut(token_id) {
            tok.first_tainted_at_ms = tok.first_tainted_at_ms.min(last_read_at_ms);
            if tok.first_tainted_at_ms <= 0 {
                tok.first_tainted_at_ms = last_read_at_ms;
            }
            tok.last_read_at_ms = last_read_at_ms;
            tok.min_clear_at_ms = min_clear_at_ms;
        }
        for lin in store.session_lineages.values_mut() {
            if lin.token_ids.iter().any(|t| t == token_id) {
                lin.first_tainted_at_ms = lin.first_tainted_at_ms.min(last_read_at_ms);
                if lin.first_tainted_at_ms <= 0 {
                    lin.first_tainted_at_ms = last_read_at_ms;
                }
                lin.last_read_at_ms = last_read_at_ms;
                lin.min_clear_at_ms = min_clear_at_ms;
            }
        }
        let summary = store.summary_record();
        if let Ok(bytes) = serde_json::to_vec_pretty(&store.to_v4_file()) {
            let _ = atomic_write_user_file(data_dir, user_id, TAINT_FILE, &bytes);
        }
        if let Ok(mut guard) = self.inner.lock() {
            guard.tainted_tenants.insert(user_id.to_owned(), summary);
            guard.tainted_stores.insert(user_id.to_owned(), store);
        }
    }

    /// Test-only helper for deterministic idle-timeout / TTL / cap testing without sleeping.
    #[doc(hidden)]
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

/// Shared tenant-wide egress taint check called by EVERY external dispatch route (`gateway::serve`,
/// `gateway_embed`, `web_search_routes`, `chat_turn`, `agents_routes`, `cli_provider_routes`,
/// `browser_routes`, `research_routes`, `missions_routes`). Fails closed (`true`) on corrupt taint
/// store, poisoned lock, or task error.
pub async fn diary_egress_tainted(app: &Arc<App>, user_id: &str) -> bool {
    app.hermes_diary_bridge
        .diary_egress_tainted(app.config.data_dir.clone(), user_id.to_owned())
        .await
}

/// Context-aware egress taint check reading [`crate::egress::CredentialScope`] and
/// [`LineageHeader`] from the active task-local [`crate::egress::EgressContext`].
/// Defaults to `Unbound` (fail closed whenever ANY taint exists) when called outside a context.
pub async fn diary_egress_tainted_for_ctx(app: &Arc<App>, user_id: &str) -> bool {
    let (cred, lineage) = match crate::egress::current_context() {
        Some(ctx) => (ctx.credential_scope(), ctx.lineage()),
        None => (
            crate::egress::CredentialScope::Unbound,
            LineageHeader::Absent,
        ),
    };
    let tainted = app
        .hermes_diary_bridge
        .is_request_tainted_async(
            app.config.data_dir.clone(),
            user_id.to_owned(),
            cred.clone(),
            lineage.clone(),
        )
        .await;
    if tainted {
        record_refusal_audit(app, user_id, &cred, &lineage, "egress_check");
    }
    tainted
}

/// Service-token-specific egress taint check for handlers that already verified `nvs_*` bearer
/// credentials (`gateway.rs`, `web_search_routes.rs`). Preserves any `X-Hermes-Session-Id` lineage
/// header present in the task-local context.
pub async fn diary_egress_tainted_for_token(app: &Arc<App>, user_id: &str, token_id: &str) -> bool {
    let cred = crate::egress::CredentialScope::ServiceToken {
        token_id: token_id.to_owned(),
    };
    let lineage = crate::egress::current_context()
        .map(|c| c.lineage())
        .unwrap_or(LineageHeader::Absent);
    let tainted = app
        .hermes_diary_bridge
        .is_request_tainted_async(
            app.config.data_dir.clone(),
            user_id.to_owned(),
            cred.clone(),
            lineage.clone(),
        )
        .await;
    if tainted {
        record_refusal_audit(app, user_id, &cred, &lineage, "token_egress_check");
    }
    tainted
}

/// Rate-limited metadata-only audit event for Diary taint refusals (zero content/secrets/raw SIDs).
pub fn record_refusal_audit(
    app: &App,
    user_id: &str,
    cred: &crate::egress::CredentialScope,
    lineage: &LineageHeader,
    operation: &str,
) {
    let mode = app.hermes_diary_bridge.scope_mode();
    // Whole-account mode never wrote these rows; they exist to tell per-token refusals apart.
    if mode == TaintScopeMode::Account {
        return;
    }
    let (event_type, token_id) = match (mode, cred) {
        (_, crate::egress::CredentialScope::ServiceToken { token_id }) => {
            ("taint_refused_token", Some(token_id.clone()))
        }
        (
            _,
            crate::egress::CredentialScope::Unbound
            | crate::egress::CredentialScope::Legacy
            | crate::egress::CredentialScope::Background { .. },
        ) => ("taint_refused_unbound", None),
        _ => match lineage {
            LineageHeader::Valid(_) | LineageHeader::Malformed => ("taint_refused_lineage", None),
            LineageHeader::Absent => ("taint_refused_account", None),
        },
    };
    let lineage_hash_prefix = match lineage {
        LineageHeader::Valid(h) => Some(h.chars().take(12).collect()),
        LineageHeader::Absent | LineageHeader::Malformed => None,
    };
    let rate_key = format!(
        "{user_id}:{event_type}:{}",
        token_id.as_deref().unwrap_or("-")
    );
    let allowed = match app.hermes_diary_bridge.inner.lock() {
        Ok(mut guard) => check_sliding_limit(
            &mut guard.refusal_audit_hits,
            &rate_key,
            MAX_REFUSAL_AUDIT_PER_MIN,
            Instant::now(),
        ),
        Err(_) => false,
    };
    if !allowed {
        return;
    }
    record_audit(
        app,
        AuditEntry {
            id: random_uuid_v4(),
            ts_utc: now_utc_iso(),
            user_id: if is_safe_ascii_id(user_id) {
                user_id.to_owned()
            } else {
                "unknown".to_owned()
            },
            grant_id: None,
            hermes_session_id: None,
            event_type: event_type.to_owned(),
            operation: operation.to_owned(),
            scope_summary: None,
            entries_returned: 0,
            bytes_returned: 0,
            model_id: None,
            provider_class: "local".to_owned(),
            decision: "deny".to_owned(),
            deny_reason: Some("diary_tainted_external_refused".to_owned()),
            source_ip: "internal".to_owned(),
            token_id,
            lineage_hash_prefix,
            caller: None,
            taint_scope_mode: Some(mode.as_str().to_owned()),
            chat_number_came: None,
        },
    );
}

/// Standard `403` refusal response for external dispatch blocked by active tenant-wide Diary taint.
pub fn diary_tainted_refused_response() -> Response<Body> {
    no_store_json(
        StatusCode::FORBIDDEN,
        json!({
            "error": "diary_tainted_external_refused",
            "code": "diary_tainted_external_refused",
        }),
    )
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

fn now_utc_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn record_audit(app: &App, entry: AuditEntry) {
    let _ = audit(app, entry, false);
}

/// [`record_audit`] for a reader that gives nothing out without its row: whether it is in the account's file. If it
/// isn't, nothing was read, and the owner's list doesn't show it either.
fn audit_written(app: &App, entry: AuditEntry) -> bool {
    audit(app, entry, true)
}

/// Writes the row to the account's file, then into memory: always, or only when it was written.
fn audit(app: &App, mut entry: AuditEntry, only_written: bool) -> bool {
    entry.model_id = sanitise_audit_model_id(entry.model_id.as_deref());
    if app.hermes_diary_bridge.scope_mode() == TaintScopeMode::Account
        && !app.config.diary_persistent_grant
    {
        // With both switches off a row looks exactly as it did before they existed.
        entry.token_id = None;
        entry.lineage_hash_prefix = None;
        entry.taint_scope_mode = None;
        entry.caller = None;
        entry.chat_number_came = None;
    }
    let user_id = entry.user_id.clone();
    let source_ip = entry.source_ip.clone();
    let json_line = serde_json::to_string(&entry).ok();

    if user_id == "unknown" || !is_safe_ascii_id(&user_id) {
        if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
            if check_sliding_limit(
                &mut guard.unknown_audit_by_ip,
                &source_ip,
                MAX_UNKNOWN_AUDIT_PER_IP_PER_MIN,
                Instant::now(),
            ) {
                guard.unknown_audit.push_front(entry);
                while guard.unknown_audit.len() > MAX_UNKNOWN_AUDIT {
                    guard.unknown_audit.pop_back();
                }
            }
        }
        return false;
    }

    let written = match (app.config.data_dir.as_deref(), json_line) {
        (Some(data_dir), Some(line)) => {
            use std::io::Write as _;
            let dir = data_dir.join("users").join(&user_id);
            std::fs::create_dir_all(&dir)
                .and_then(|()| open_append_0600(&dir.join("hermes-diary-audit.jsonl")))
                .and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()))
                .is_ok()
        }
        _ => false,
    };
    if written || !only_written {
        if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
            let q = guard.audit_by_user.entry(user_id).or_default();
            q.push_front(entry);
            while q.len() > MAX_AUDIT_PER_USER {
                q.pop_back();
            }
        }
    }
    written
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

fn fsync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use nix::fcntl::{open, OFlag};
        use nix::sys::stat::Mode;
        let fd = open(
            dir,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| std::io::Error::from_raw_os_error(e as i32))?;
        let file = std::fs::File::from(fd);
        file.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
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
    // Crash durability: the renamed entry should survive a power loss. The file is in place either
    // way, so a directory that cannot be synced (reached through a link) is not a failed write.
    let _ = fsync_dir(dir);
    Ok(())
}

#[cfg(unix)]
fn atomic_write_user_file(
    data_dir: &Path,
    uid: &str,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    use rustix::fs::{mkdirat, open, openat, renameat, unlinkat, AtFlags, Mode, OFlags};
    use std::io::Write as _;

    if !is_safe_dir_id(uid) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let dirs = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let root = open(data_dir, dirs, Mode::empty())?;
    let mut dir = root;
    for component in ["users", uid] {
        let child = match openat(&dir, component, dirs | OFlags::NOFOLLOW, Mode::empty()) {
            Err(rustix::io::Errno::NOENT) => {
                match mkdirat(&dir, component, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
                std::fs::File::from(dir.try_clone()?).sync_all()?;
                openat(&dir, component, dirs | OFlags::NOFOLLOW, Mode::empty())?
            }
            result => result?,
        };
        dir = child;
    }

    let tmp = format!(".{name}.{}.tmp", random_b64url_16());
    let fd = openat(
        &dir,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    let result = (|| {
        let mut file = std::fs::File::from(fd);
        file.write_all(bytes)?;
        file.sync_all()?;
        renameat(&dir, tmp.as_str(), &dir, name)?;
        Ok::<_, std::io::Error>(())
    })();
    if result.is_err() {
        let _ = unlinkat(&dir, tmp.as_str(), AtFlags::empty());
    }
    result?;
    std::fs::File::from(dir).sync_all()
}

#[cfg(not(unix))]
fn atomic_write_user_file(
    data_dir: &Path,
    uid: &str,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    if !is_safe_dir_id(uid) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut dir = data_dir.to_owned();
    for component in ["users", uid] {
        dir.push(component);
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        if !std::fs::symlink_metadata(&dir)?.is_dir() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
    }
    atomic_write_0600(&dir, name, bytes)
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

/// Parses JSON while rejecting duplicate object keys at ANY nesting depth and any trailing bytes.
fn parse_json_no_dup_keys(bytes: &[u8]) -> Result<Value, ()> {
    struct StrictValue;

    impl<'de> serde::de::DeserializeSeed<'de> for StrictValue {
        type Value = Value;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
            d.deserialize_any(StrictVisitor)
        }
    }

    struct StrictVisitor;

    impl<'de> serde::de::Visitor<'de> for StrictVisitor {
        type Value = Value;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("strict JSON value with no duplicate keys")
        }
        fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
            Ok(Value::Bool(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
            Ok(Value::Number(v.into()))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
            Ok(Value::Number(v.into()))
        }
        fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Value, E> {
            serde_json::Number::from_f64(v)
                .map(Value::Number)
                .ok_or_else(|| E::custom("non-finite float"))
        }
        fn visit_str<E>(self, v: &str) -> Result<Value, E> {
            Ok(Value::String(v.to_owned()))
        }
        fn visit_string<E>(self, v: String) -> Result<Value, E> {
            Ok(Value::String(v))
        }
        fn visit_none<E>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_unit<E>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
            let mut out = Vec::new();
            while let Some(elem) = seq.next_element_seed(StrictValue)? {
                out.push(elem);
            }
            Ok(Value::Array(out))
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
            let mut out = serde_json::Map::new();
            let mut seen: HashSet<String> = HashSet::new();
            while let Some(key) = map.next_key::<String>()? {
                if !seen.insert(key.clone()) {
                    return Err(serde::de::Error::custom("duplicate JSON key"));
                }
                let val = map.next_value_seed(StrictValue)?;
                out.insert(key, val);
            }
            Ok(Value::Object(out))
        }
    }

    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value = serde::de::DeserializeSeed::deserialize(StrictValue, &mut de).map_err(|_| ())?;
    de.end().map_err(|_| ())?;
    Ok(value)
}

/// A user directory the no-follow reader will not enter (a symlink): with no such file behind it
/// there is nothing to refuse, so an account that never read the Diary is not locked by its layout.
#[cfg(unix)]
fn absent_or_refused(data_dir: &Path, user_id: &str, name: &str) -> Result<Option<Vec<u8>>, ()> {
    match std::fs::symlink_metadata(data_dir.join("users").join(user_id).join(name)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(()),
    }
}

/// The whole-account mode's reader, unchanged from before per-token mode existed: it follows links
/// and does not look at the file's mode, owner or link count.
fn read_taint_file_plain(data_dir: &Path, user_id: &str) -> Result<Option<Vec<u8>>, ()> {
    if !is_safe_ascii_id(user_id) {
        return Err(());
    }
    let path = data_dir.join("users").join(user_id).join(TAINT_FILE);
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if !meta.is_file() || meta.len() as usize > MAX_TAINT_FILE_BYTES {
        return Err(());
    }
    let bytes = std::fs::read(&path).map_err(|_| ())?;
    if bytes.len() > MAX_TAINT_FILE_BYTES {
        return Err(());
    }
    Ok(Some(bytes))
}

/// Whether a taint file is there at all, as the mode's own reader would see it.
fn taint_path_present(path: &Path, mode: TaintScopeMode) -> bool {
    match mode {
        TaintScopeMode::Account => path.exists(),
        TaintScopeMode::Token => std::fs::symlink_metadata(path).is_ok(),
    }
}

/// Writes the taint file: the whole-account mode as it always did, the per-token mode without
/// following any link under `users/`.
fn write_taint_file(
    data_dir: &Path,
    user_id: &str,
    mode: TaintScopeMode,
    bytes: &[u8],
) -> std::io::Result<()> {
    match mode {
        TaintScopeMode::Account => {
            atomic_write_0600(&data_dir.join("users").join(user_id), TAINT_FILE, bytes)
        }
        TaintScopeMode::Token => atomic_write_user_file(data_dir, user_id, TAINT_FILE, bytes),
    }
}

/// Reads `users/<uid>/hermes-diary-tainted.json` using a single file descriptor opened with
/// `O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK`, checking `S_IFREG`, `st_nlink == 1`, mode `0o600`,
/// owner UID match, and size cap on Unix.
fn read_user_file_sealed(
    data_dir: &Path,
    user_id: &str,
    name: &str,
) -> Result<Option<Vec<u8>>, ()> {
    if !is_safe_dir_id(user_id) {
        return Err(());
    }
    #[cfg(unix)]
    {
        use nix::errno::Errno;
        use nix::fcntl::{open, openat, OFlag};
        use nix::sys::stat::{fstat, Mode, SFlag};
        use std::io::Read as _;

        // Open data_dir without O_NOFOLLOW on its ancestors (e.g. macOS /var -> /private/var),
        // then step strictly via O_NOFOLLOW | O_DIRECTORY on `users`, `<user_id>`, and the file.
        let root_fd = match open(
            data_dir,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::ENOENT) => return Ok(None),
            Err(_) => return Err(()),
        };
        let users_fd = match openat(
            &root_fd,
            "users",
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::ENOENT) => return Ok(None),
            Err(_) => return absent_or_refused(data_dir, user_id, name),
        };
        let user_fd = match openat(
            &users_fd,
            user_id,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::ENOENT) => return Ok(None),
            Err(_) => return absent_or_refused(data_dir, user_id, name),
        };
        let file_fd = match openat(
            &user_fd,
            name,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::ENOENT) => return Ok(None),
            Err(_) => return Err(()),
        };
        let st = fstat(&file_fd).map_err(|_| ())?;
        if (SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT) != SFlag::S_IFREG {
            return Err(());
        }
        if st.st_nlink != 1 {
            return Err(());
        }
        if (st.st_mode & 0o777) != 0o600 {
            return Err(());
        }
        let euid = rustix::process::geteuid().as_raw();
        if st.st_uid != euid {
            return Err(());
        }
        let size = usize::try_from(st.st_size).map_err(|_| ())?;
        if size > MAX_TAINT_FILE_BYTES {
            return Err(());
        }
        let mut bytes = Vec::with_capacity(size.min(4096));
        let mut limited = std::fs::File::from(file_fd).take((MAX_TAINT_FILE_BYTES as u64) + 1);
        limited.read_to_end(&mut bytes).map_err(|_| ())?;
        if bytes.len() > MAX_TAINT_FILE_BYTES {
            return Err(());
        }
        Ok(Some(bytes))
    }
    #[cfg(not(unix))]
    {
        let path = data_dir.join("users").join(user_id).join(name);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(()),
        };
        if !meta.is_file() || meta.len() as usize > MAX_TAINT_FILE_BYTES {
            return Err(());
        }
        let bytes = std::fs::read(&path).map_err(|_| ())?;
        if bytes.len() > MAX_TAINT_FILE_BYTES {
            return Err(());
        }
        Ok(Some(bytes))
    }
}

fn validate_v3_record(rec: TenantTaintRecord) -> Result<LoadedTaintStore, ()> {
    if rec.first_tainted_at_ms <= 0
        || rec.last_read_at_ms <= 0
        || rec.min_clear_at_ms < rec.last_read_at_ms
    {
        return Err(());
    }
    if let Some(ref gid) = rec.last_grant_id {
        if !is_safe_ascii_id(gid) {
            return Err(());
        }
    }
    if let Some(ref tid) = rec.last_token_id {
        if !is_safe_ascii_id(tid) {
            return Err(());
        }
    }
    // One-way migration mapping: an active v3 lock is ALWAYS mapped to `account_taint.tainted`
    // (NEVER narrowed to `last_token_id`).
    let active = rec.tainted;
    Ok(LoadedTaintStore {
        account_taint: AccountTaintRecord {
            tainted: active,
            first_tainted_at_ms: rec.first_tainted_at_ms,
            last_read_at_ms: rec.last_read_at_ms,
            min_clear_at_ms: rec.min_clear_at_ms,
            last_grant_id: rec.last_grant_id,
            last_token_id: rec.last_token_id,
            cleared_at_ms: rec.cleared_at_ms,
            migrated_from_v3: active,
        },
        tokens: BTreeMap::new(),
        session_lineages: BTreeMap::new(),
        source_version: Some(3),
    })
}

fn validate_v4_file(file: PersistedTaintFileV4) -> Result<LoadedTaintStore, ()> {
    if file.version != 4 {
        return Err(());
    }
    if file.tokens.len() > MAX_TAINTED_TOKENS || file.session_lineages.len() > MAX_SESSION_LINEAGES
    {
        return Err(());
    }
    let acct = &file.account_taint;
    if acct.tainted {
        if acct.first_tainted_at_ms <= 0
            || acct.last_read_at_ms < acct.first_tainted_at_ms
            || acct.min_clear_at_ms < acct.last_read_at_ms
            || acct.cleared_at_ms.is_some()
        {
            return Err(());
        }
    } else if acct.first_tainted_at_ms < 0
        || acct.last_read_at_ms < acct.first_tainted_at_ms
        || acct.min_clear_at_ms < acct.last_read_at_ms
    {
        return Err(());
    }
    if let Some(ref gid) = acct.last_grant_id {
        if !is_safe_ascii_id(gid) {
            return Err(());
        }
    }
    if let Some(ref tid) = acct.last_token_id {
        if !is_safe_ascii_id(tid) {
            return Err(());
        }
    }
    for (k, tok) in &file.tokens {
        if k != &tok.token_id || !is_lower_hex_len(k, 32) {
            return Err(());
        }
        if !is_valid_label_snapshot(&tok.label_snapshot) {
            return Err(());
        }
        if let Some(ref gid) = tok.last_grant_id {
            if !is_safe_ascii_id(gid) {
                return Err(());
            }
        }
        if tok.tainted {
            if tok.first_tainted_at_ms <= 0
                || tok.last_read_at_ms < tok.first_tainted_at_ms
                || tok.min_clear_at_ms < tok.last_read_at_ms
                || tok.read_count < 1
                || tok.cleared_at_ms.is_some()
            {
                return Err(());
            }
        } else if tok.first_tainted_at_ms < 0
            || tok.last_read_at_ms < tok.first_tainted_at_ms
            || tok.min_clear_at_ms < tok.last_read_at_ms
        {
            return Err(());
        }
    }
    for (k, lin) in &file.session_lineages {
        if k != &lin.lineage_hash || !is_lower_hex_len(k, 64) {
            return Err(());
        }
        if !is_valid_session_id_prefix(&lin.session_id_prefix) {
            return Err(());
        }
        if lin.token_ids.len() > MAX_TAINTED_TOKENS
            || lin.token_ids.iter().any(|t| !is_lower_hex_len(t, 32))
        {
            return Err(());
        }
        if lin.tainted {
            if lin.first_tainted_at_ms <= 0
                || lin.last_read_at_ms < lin.first_tainted_at_ms
                || lin.min_clear_at_ms < lin.last_read_at_ms
                || lin.cleared_at_ms.is_some()
            {
                return Err(());
            }
        } else if lin.first_tainted_at_ms < 0
            || lin.last_read_at_ms < lin.first_tainted_at_ms
            || lin.min_clear_at_ms < lin.last_read_at_ms
        {
            return Err(());
        }
    }
    Ok(LoadedTaintStore {
        account_taint: file.account_taint,
        tokens: file.tokens,
        session_lineages: file.session_lineages,
        source_version: Some(4),
    })
}

const PERSISTENT_GRANTS_FILE: &str = "hermes-diary-owner-grants.json";
const TAINT_FILE: &str = "hermes-diary-tainted.json";

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistentGrant {
    grant_id: String,
    session_id: String,
    token_id: String,
    token_hash: [u8; 32],
    scope: Vec<String>,
    issued_at_ms: i64,
    /// The P-256 public key that must sign every request made with this grant (base64url), for a
    /// grant collected through the Novie switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_key: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PersistentGrants {
    version: u8,
    grants: Vec<PersistentGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    novie_switch: Option<novie_switch::NovieSwitch>,
}

fn check_grant_service_token(
    app: &App,
    user_id: &str,
    token_id: &str,
    strict: bool,
) -> Result<Result<(), &'static str>, ()> {
    use server_auth::service::{parse_client_name, Scope, REAL_GRANT_SQL};
    if strict && !is_lower_hex_len(token_id, 32) {
        return Ok(Err("invalid_service_token"));
    }
    let store = app.identity.store_blocking().map_err(|_| ())?;
    let sql = format!(
        "SELECT device_grants.client_name, device_grants.expires_at FROM device_grants
         WHERE device_grants.id=?1 AND device_grants.user_id=?2 AND {REAL_GRANT_SQL}"
    );
    let row = store
        .read(|r| {
            r.row(&sql, [token_id, user_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<f64>>(1)?))
            })
        })
        .map_err(|_| ())?;
    let Some((name, expiry)) = row else {
        return Ok(Err("invalid_service_token"));
    };
    if expiry.is_some_and(|e| e <= identity::now_ms() as f64) {
        return Ok(Err("invalid_service_token"));
    }
    let Some(parsed) = parse_client_name(&name) else {
        return Ok(Err("invalid_service_token"));
    };
    if strict {
        if parsed.scopes != [Scope::InferenceLocal] || !name.ends_with(":inference:local") {
            return Ok(Err("diary_token_not_single_scope"));
        }
    } else if !parsed.scopes.contains(&Scope::Inference)
        && !parsed.scopes.contains(&Scope::InferenceLocal)
    {
        return Ok(Err("invalid_service_token"));
    }
    Ok(Ok(()))
}

fn load_persistent_grants(app: &App, uid: &str) -> Result<PersistentGrants, &'static str> {
    let dir = app.config.data_dir.as_deref().ok_or("diary_unavailable")?;
    let Some(bytes) = read_user_file_sealed(dir, uid, PERSISTENT_GRANTS_FILE)
        .map_err(|_| "persistent_grant_store_corrupt")?
    else {
        return Ok(PersistentGrants {
            version: 1,
            grants: Vec::new(),
            novie_switch: None,
        });
    };
    let file: PersistentGrants =
        serde_json::from_slice(&bytes).map_err(|_| "persistent_grant_store_corrupt")?;
    let mut ids = HashSet::new();
    let mut tokens = HashSet::new();
    if file.version != 1
        || file.grants.len() > MAX_TAINTED_TOKENS
        || file.grants.iter().any(|g| {
            !is_safe_ascii_id(&g.grant_id)
                || !is_safe_ascii_id(&g.session_id)
                || !is_lower_hex_len(&g.token_id, 32)
                || g.issued_at_ms <= 0
                || validate_scopes(Some(&g.scope)).ok().as_ref() != Some(&g.scope)
                || !ids.insert(&g.grant_id)
                || !tokens.insert(&g.token_id)
                || g.device_key
                    .as_deref()
                    .is_some_and(|k| !novie_switch::is_device_key(k))
        })
        || file.novie_switch.as_ref().is_some_and(|s| !s.is_valid())
    {
        return Err("persistent_grant_store_corrupt");
    }
    Ok(file)
}

fn store_persistent_grants(
    app: &App,
    uid: &str,
    file: &PersistentGrants,
) -> Result<(), &'static str> {
    let dir = app.config.data_dir.as_deref().ok_or("diary_unavailable")?;
    let bytes = serde_json::to_vec(file).map_err(|_| "persistent_grant_write_failed")?;
    atomic_write_user_file(dir, uid, PERSISTENT_GRANTS_FILE, &bytes)
        .map_err(|_| "persistent_grant_write_failed")
}

fn live_persistent_grants(app: &App, uid: &str) -> Result<PersistentGrants, &'static str> {
    let mut file = load_persistent_grants(app, uid)?;
    let mut live = Vec::with_capacity(file.grants.len());
    for grant in file.grants {
        if check_grant_service_token(app, uid, &grant.token_id, true)
            .map_err(|_| "auth_store_unavailable")?
            .is_ok()
        {
            live.push(grant);
        }
    }
    file.grants = live;
    // The switch ends with the token it was turned on for.
    if let Some(switch) = file.novie_switch.take() {
        if check_grant_service_token(app, uid, &switch.token_id, true)
            .map_err(|()| "auth_store_unavailable")?
            .is_ok()
        {
            file.novie_switch = Some(switch);
        }
    }
    Ok(file)
}

// Callers serialize all updates with the bridge's I/O lock.
/// Returns the id of the grant this one replaced: a token has at most one.
fn insert_persistent_grant(
    app: &App,
    record: &GrantRecord,
) -> Result<Option<String>, &'static str> {
    let token_id = record
        .service_token_id
        .as_deref()
        .ok_or("invalid_service_token")?;
    check_grant_service_token(app, &record.user_id, token_id, true)
        .map_err(|_| "auth_store_unavailable")??;
    let mut file = live_persistent_grants(app, &record.user_id)?;
    let replaced = file
        .grants
        .iter()
        .find(|g| g.token_id == token_id)
        .map(|g| g.grant_id.clone());
    file.grants.retain(|g| g.token_id != token_id);
    if file
        .novie_switch
        .as_ref()
        .is_some_and(|s| replaced.is_some() && s.grant_id == replaced)
    {
        file.novie_switch = None;
    }
    if file.grants.len() >= MAX_TAINTED_TOKENS {
        return Err("persistent_grant_store_full");
    }
    file.grants.push(PersistentGrant {
        grant_id: record.gid.clone(),
        session_id: record.sid.clone(),
        token_id: token_id.to_owned(),
        token_hash: record.token_hash,
        scope: record.scope.clone(),
        issued_at_ms: record.iat_ms,
        device_key: None,
    });
    store_persistent_grants(app, &record.user_id, &file)?;
    Ok(replaced)
}

fn get_persistent_grant(
    app: &App,
    payload: &GrantPayload,
    token_hash: [u8; 32],
) -> Result<Option<PersistentGrant>, &'static str> {
    Ok(load_persistent_grants(app, &payload.uid)?
        .grants
        .into_iter()
        .find(|g| {
            g.grant_id == payload.gid
                && g.session_id == payload.sid
                && g.token_hash == token_hash
                && g.issued_at_ms == payload.iat
                && g.scope == payload.scope
        }))
}

/// A timed unlock the owner ended while its read was running gives no content either. With both
/// deployment switches off that read still answers, as it did before they existed.
fn check_timed_grant_current(app: &App, gid: &str) -> Result<(), (StatusCode, &'static str)> {
    if app.hermes_diary_bridge.scope_mode() == TaintScopeMode::Account
        && !app.config.diary_persistent_grant
    {
        return Ok(());
    }
    let guard = app
        .hermes_diary_bridge
        .inner
        .lock()
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "state_unavailable"))?;
    match guard.grants.get(gid) {
        Some(g) if g.revoked_at_ms.is_none() => Ok(()),
        _ => Err((StatusCode::FORBIDDEN, "grant_revoked")),
    }
}

/// Whether the grant behind a request still stands, asked again right before anything is returned.
async fn check_persistent_grant_current(
    app: &Arc<App>,
    payload: &GrantPayload,
    token_hash: [u8; 32],
) -> Result<(), (StatusCode, &'static str)> {
    if !payload.persistent() {
        return check_timed_grant_current(app, &payload.gid);
    }
    let app = Arc::clone(app);
    let payload = payload.clone();
    tokio::task::spawn_blocking(move || {
        let _lock = app
            .hermes_diary_bridge
            .io_lock
            .lock()
            .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "state_unavailable"))?;
        grant_stands(&app, &payload, token_hash)
    })
    .await
    .unwrap_or(Err((StatusCode::SERVICE_UNAVAILABLE, "state_unavailable")))
}

/// Whether the grant behind a request, lasting or timed, still stands. Callers hold the bridge's I/O
/// lock, under which every grant ends.
fn grant_stands(
    app: &App,
    payload: &GrantPayload,
    token_hash: [u8; 32],
) -> Result<(), (StatusCode, &'static str)> {
    if !payload.persistent() {
        return check_timed_grant_current(app, &payload.gid);
    }
    let unavailable = |code| (StatusCode::SERVICE_UNAVAILABLE, code);
    let grant = get_persistent_grant(app, payload, token_hash)
        .map_err(unavailable)?
        .ok_or((StatusCode::FORBIDDEN, "grant_revoked"))?;
    check_grant_service_token(app, &payload.uid, &grant.token_id, true)
        .map_err(|()| unavailable("auth_store_unavailable"))?
        .map_err(|_| (StatusCode::FORBIDDEN, "service_token_invalid"))
}

/// Loads and strictly validates `users/<uid>/hermes-diary-tainted.json` (schema v3 or v4):
/// duplicate JSON keys, unknown fields, trailing bytes, oversized files and v1/v2/v5+ are refused.
/// Per-token mode also refuses symlinks (`O_NOFOLLOW`), hardlinks (`st_nlink != 1`), non-`0600`
/// modes and another owner; whole-account mode reads the file as it did before that mode existed.
fn load_persisted_taint_store(
    data_dir: &Path,
    user_id: &str,
    mode: TaintScopeMode,
) -> Result<Option<LoadedTaintStore>, ()> {
    let found = match mode {
        TaintScopeMode::Account => read_taint_file_plain(data_dir, user_id)?,
        TaintScopeMode::Token => read_user_file_sealed(data_dir, user_id, TAINT_FILE)?,
    };
    let Some(bytes) = found else {
        return Ok(None);
    };
    let val = parse_json_no_dup_keys(&bytes)?;
    let version = val.get("version").and_then(Value::as_u64).ok_or(())?;
    match version {
        3 => {
            let parsed: PersistedTenantTaintFile = serde_json::from_value(val).map_err(|_| ())?;
            validate_v3_record(parsed.taint).map(Some)
        }
        4 => {
            let parsed: PersistedTaintFileV4 = serde_json::from_value(val).map_err(|_| ())?;
            validate_v4_file(parsed).map(Some)
        }
        _ => Err(()),
    }
}

/// Atomically persists Diary taint BEFORE updating RAM or returning any Diary bytes.
/// - In `Account` mode: writes v3 (byte-identical to legacy) unless a v4 file already exists
///   (in which case stays v4 and sets `accountTaint.tainted = true` so nothing is downgraded).
/// - In `Token` mode: always writes v4 atomically (one-way migration), keyed by 32-hex `token_id`
///   plus additive SHA-256 `sessionLineages`, failing closed (`507 taint_store_full`) if full.
///
/// The record of chats that read ([`chat_record`]) is written after it, under the same lock.
///
/// Never overwrites a corrupt taint file (`500 taint_store_corrupt`), and records nothing for a grant
/// that ended while its read was running: that read returns nothing, and its lock would pause the
/// owner's jobs again after they turned the switch off.
async fn record_tenant_taint(
    app: &Arc<App>,
    payload: &GrantPayload,
    token_hash: [u8; 32],
    token_id: String,
    label_snapshot: String,
    chat_id: Option<String>,
    now_ms: i64,
) -> Result<(), (StatusCode, &'static str)> {
    let data_dir = app
        .config
        .data_dir
        .clone()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, "diary_unavailable"))?;
    let (app_io, payload) = (Arc::clone(app), payload.clone());
    let (user_id, grant_id, hermes_session_id) = (
        payload.uid.clone(),
        payload.gid.clone(),
        payload.sid.clone(),
    );
    let state = Arc::clone(&app.hermes_diary_bridge);
    let mode = state.scope_mode();
    let min_wait_ms = state.min_clear_wait_ms();
    let res: Result<(Option<AuditEntry>, bool), (StatusCode, &'static str)> =
        tokio::task::spawn_blocking(move || {
            if !is_safe_ascii_id(&user_id) || !is_safe_ascii_id(&token_id) {
                return Err((StatusCode::BAD_REQUEST, "invalid_credential"));
            }
            if mode == TaintScopeMode::Token && !is_lower_hex_len(&token_id, 32) {
                return Err((StatusCode::BAD_REQUEST, "invalid_credential"));
            }
            let _io_guard = state
                .io_lock
                .lock()
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "taint_persist_failed"))?;
            grant_stands(&app_io, &payload, token_hash)?;

            // 1. Read existing disk store; fail closed on corruption (never silently overwrite).
            let existing_disk = match load_persisted_taint_store(&data_dir, &user_id, mode) {
                Ok(opt) => opt,
                Err(()) => return Err((StatusCode::INTERNAL_SERVER_ERROR, "taint_store_corrupt")),
            };
            let migrated_from_v3 = mode == TaintScopeMode::Token
                && existing_disk
                    .as_ref()
                    .is_some_and(|s| s.source_version == Some(3));
            let existing_ram = {
                let guard = state
                    .inner
                    .lock()
                    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "state_unavailable"))?;
                guard.tainted_stores.get(&user_id).cloned()
            };
            let read_before_ms = existing_disk.as_ref().map_or(0, |s| s.last_read_at_ms());
            let mut store = existing_disk
                .or(existing_ram)
                .unwrap_or_else(LoadedTaintStore::empty);
            let floor_ms = now_ms.saturating_add(min_wait_ms);
            let write_v4 = mode == TaintScopeMode::Token || store.source_version == Some(4);

            if mode == TaintScopeMode::Account {
                let acct = &mut store.account_taint;
                acct.first_tainted_at_ms = if acct.tainted && acct.first_tainted_at_ms > 0 {
                    acct.first_tainted_at_ms
                } else {
                    now_ms
                };
                acct.last_read_at_ms = acct.last_read_at_ms.max(now_ms);
                acct.min_clear_at_ms = if acct.tainted {
                    acct.min_clear_at_ms.max(floor_ms)
                } else {
                    floor_ms
                };
                acct.tainted = true;
                acct.last_grant_id = Some(grant_id.clone());
                acct.last_token_id = Some(token_id.clone());
                acct.cleared_at_ms = None;
            }

            let lineage_hash = if write_v4 && is_lower_hex_len(&token_id, 32) {
                let lhash = hash_session_lineage(&hermes_session_id);
                if !store.make_room_for(&token_id, &lhash) {
                    return Err((StatusCode::INSUFFICIENT_STORAGE, "taint_store_full"));
                }
                let label_clean = sanitize_label_snapshot(&label_snapshot);
                let tok_entry =
                    store
                        .tokens
                        .entry(token_id.clone())
                        .or_insert_with(|| TokenTaintRecord {
                            token_id: token_id.clone(),
                            label_snapshot: label_clean.clone(),
                            tainted: false,
                            first_tainted_at_ms: now_ms,
                            last_read_at_ms: now_ms,
                            min_clear_at_ms: floor_ms,
                            last_grant_id: None,
                            read_count: 0,
                            cleared_at_ms: None,
                            jobs_released_at_ms: None,
                        });
                tok_entry.label_snapshot = label_clean;
                tok_entry.first_tainted_at_ms =
                    if tok_entry.tainted && tok_entry.first_tainted_at_ms > 0 {
                        tok_entry.first_tainted_at_ms
                    } else {
                        now_ms
                    };
                tok_entry.last_read_at_ms = tok_entry.last_read_at_ms.max(now_ms);
                tok_entry.min_clear_at_ms = if tok_entry.tainted {
                    tok_entry.min_clear_at_ms.max(floor_ms)
                } else {
                    floor_ms
                };
                tok_entry.last_grant_id = Some(grant_id.clone());
                tok_entry.read_count = tok_entry.read_count.saturating_add(1);
                tok_entry.tainted = true;
                tok_entry.cleared_at_ms = None;
                tok_entry.jobs_released_at_ms = None;

                let lin_prefix = session_id_prefix(&hermes_session_id);
                let lin_entry = store
                    .session_lineages
                    .entry(lhash.clone())
                    .or_insert_with(|| SessionLineageRecord {
                        lineage_hash: lhash.clone(),
                        session_id_prefix: lin_prefix.clone(),
                        token_ids: Vec::new(),
                        tainted: false,
                        first_tainted_at_ms: now_ms,
                        last_read_at_ms: now_ms,
                        min_clear_at_ms: floor_ms,
                        cleared_at_ms: None,
                        jobs_released_at_ms: None,
                    });
                if !lin_entry.token_ids.iter().any(|t| t == &token_id) {
                    if lin_entry.token_ids.len() >= MAX_TAINTED_TOKENS {
                        return Err((StatusCode::INSUFFICIENT_STORAGE, "taint_store_full"));
                    }
                    lin_entry.token_ids.push(token_id.clone());
                }
                lin_entry.session_id_prefix = lin_prefix;
                lin_entry.first_tainted_at_ms =
                    if lin_entry.tainted && lin_entry.first_tainted_at_ms > 0 {
                        lin_entry.first_tainted_at_ms
                    } else {
                        now_ms
                    };
                lin_entry.last_read_at_ms = lin_entry.last_read_at_ms.max(now_ms);
                lin_entry.min_clear_at_ms = if lin_entry.tainted {
                    lin_entry.min_clear_at_ms.max(floor_ms)
                } else {
                    floor_ms
                };
                lin_entry.tainted = true;
                lin_entry.cleared_at_ms = None;
                lin_entry.jobs_released_at_ms = None;
                Some(lhash)
            } else {
                None
            };

            let (summary, bytes) = store.file_bytes(write_v4)?;

            // 2. Persist atomically (0600 + file fsync + rename + parent-dir fsync) BEFORE RAM update.
            write_taint_file(&data_dir, &user_id, mode, &bytes)
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "taint_persist_failed"))?;

            let chat_recorded = chat_record::record_read(
                &data_dir,
                &user_id,
                mode,
                chat_id.as_deref(),
                read_before_ms,
                store.last_read_at_ms(),
            )
            .is_ok();

            // 3. Commit to RAM only after durable disk write succeeded.
            let mut guard = state
                .inner
                .lock()
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "state_unavailable"))?;
            guard.tainted_tenants.insert(user_id.clone(), summary);
            guard.tainted_stores.insert(user_id.clone(), store);
            guard.corrupt_tenants.remove(&user_id);

            let migration_audit = migrated_from_v3.then(|| AuditEntry {
                id: random_uuid_v4(),
                ts_utc: now_utc_iso(),
                user_id,
                grant_id: Some(grant_id),
                hermes_session_id: None,
                event_type: "taint_migrated_v3_to_v4".to_owned(),
                operation: "taint_migrate".to_owned(),
                scope_summary: None,
                entries_returned: 0,
                bytes_returned: 0,
                model_id: None,
                provider_class: "local".to_owned(),
                decision: "allow".to_owned(),
                deny_reason: None,
                source_ip: "internal".to_owned(),
                token_id: Some(token_id),
                lineage_hash_prefix: lineage_hash.map(|h| h.chars().take(12).collect()),
                caller: None,
                taint_scope_mode: Some(mode.as_str().to_owned()),
                chat_number_came: None,
            });
            Ok((migration_audit, chat_recorded))
        })
        .await
        .unwrap_or(Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "taint_persist_failed",
        )));
    match res {
        Ok((migration_audit, chat_recorded)) => {
            if let Some(entry) = migration_audit {
                record_audit(app, entry);
            }
            if chat_recorded {
                Ok(())
            } else {
                Err((StatusCode::INTERNAL_SERVER_ERROR, "chat_record_failed"))
            }
        }
        Err(e) => Err(e),
    }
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
        if let Ok(mut entry) = serde_json::from_str::<AuditEntry>(line) {
            if entry.user_id == user_id {
                entry.model_id = sanitise_audit_model_id(entry.model_id.as_deref());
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

/// Top-level dispatcher invoked by the public `:8021` listener (`lib.rs`).
///
/// Serves Surface A (`/api/diary/hermes-bridge/*`) for authenticated owner sessions, and
/// UNCONDITIONALLY REFUSES Surface B (`/api/internal/hermes-diary/v1/*`) on `:8021`
/// (`404 surface_b_disabled` when `NOEVIA_HERMES_DIARY_BIND` is empty; `403 internal_listener_required`
/// when set, regardless of `TRUST_PROXY`).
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
        if cfg.bind_addr.is_none() {
            return no_store_json(
                StatusCode::NOT_FOUND,
                json!({ "error": "surface_b_disabled" }),
            );
        }
        return no_store_json(
            StatusCode::FORBIDDEN,
            json!({ "error": "internal_listener_required" }),
        );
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
    #[serde(default)]
    persistent: bool,
    scope: Option<Vec<String>>,
    /// Required Hermes `nvs_` service token grant ID pinned at unlock time (R3-1).
    service_token_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClearTaintReq {
    confirmed: bool,
    /// Optional in `token` mode: clear only this 32-hex service token (and any lineage whose
    /// ONLY remaining tainted token is this token). Omit to clear whole-account / all tainted entries.
    token_id: Option<String>,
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
        (&Method::GET, "/status") => owner_status(app, &owner).await,
        (&Method::GET, "/audit") => owner_audit(app, &owner).await,
        (&Method::GET, "/facts") => owner_list_facts(app, &owner),
        (&Method::POST, "/facts/approve") => {
            owner_decide_fact(app, &owner, peer_ip, body, true).await
        }
        (&Method::POST, "/facts/reject") => {
            owner_decide_fact(app, &owner, peer_ip, body, false).await
        }
        (&Method::GET, "/novie-switch") => novie_switch::status(app, &owner.user.id, peer_ip).await,
        (&Method::POST, "/novie-switch/enable") => {
            novie_switch::enable(app, &owner.user.id, peer_ip, body).await
        }
        (&Method::POST, "/novie-switch/disable") => {
            novie_switch::disable(app, &owner.user.id, peer_ip, body).await
        }
        (&Method::POST, "/taint/clear") => owner_clear_taint(app, &owner, peer_ip, body).await,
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
    let persistent = req.persistent;
    if persistent && !app.config.diary_persistent_grant {
        return no_store_json(
            StatusCode::FORBIDDEN,
            json!({"error": "persistent_grant_disabled"}),
        );
    }
    if persistent && req.ttl_minutes.is_some() {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "persistent_grant_with_ttl"}),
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
    let idle_ms = if persistent {
        0
    } else {
        IDLE_TIMEOUT_MS.min(ttl_ms)
    };
    let gid = random_uuid_v4();
    let payload = GrantPayload {
        v: if persistent { 2 } else { 1 },
        gid: gid.clone(),
        uid: owner.user.id.clone(),
        sid: sid.to_owned(),
        scope: scope.clone(),
        iat: now_ms,
        exp: if persistent { 0 } else { now_ms + ttl_ms },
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
    // R3-1: serviceTokenId is REQUIRED at unlock and MUST name a live, non-expired `nvs_`
    // service grant belonging to this owner with `Scope::Inference` or `Scope::InferenceLocal`.
    let pinned_svc_id = match req.service_token_id.as_deref().map(str::trim) {
        None | Some("") => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "service_token_id_required" }),
            );
        }
        Some(tid) if is_safe_ascii_id(tid) => tid.to_owned(),
        Some(_) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_service_token_id" }),
            );
        }
    };
    let app_for_tok = Arc::clone(app);
    let tok_uid = owner.user.id.clone();
    let tok_id_check = pinned_svc_id.clone();
    let scope_mode = app.hermes_diary_bridge.scope_mode();
    let strict = persistent || scope_mode == TaintScopeMode::Token;
    let tok_valid = tokio::task::spawn_blocking(move || {
        check_grant_service_token(&app_for_tok, &tok_uid, &tok_id_check, strict)
    })
    .await;
    match tok_valid {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(code))) => {
            return no_store_json(StatusCode::BAD_REQUEST, json!({ "error": code }));
        }
        _ => {
            return no_store_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "auth_store_unavailable" }),
            );
        }
    }
    let unlock_token_id_audit = pinned_svc_id.clone();
    let pinned_svc_id = Some(pinned_svc_id);
    let record = GrantRecord {
        gid: gid.clone(),
        user_id: owner.user.id.clone(),
        sid: sid.to_owned(),
        service_token_id: pinned_svc_id,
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

    let app_unlock = Arc::clone(app);
    let state_unlock = Arc::clone(&app.hermes_diary_bridge);
    let sid_owned = sid.to_owned();
    let uid_owned = owner.user.id.clone();
    let gid_owned = gid.clone();
    let inserted = tokio::task::spawn_blocking(move || {
        let _io_guard = state_unlock
            .io_lock
            .lock()
            .map_err(|_| "state_unavailable")?;
        if persistent {
            // The write below drops a switch whose token is gone; its jobs must not stay paused.
            novie_switch::end_without_token(&app_unlock, &record.user_id);
            return insert_persistent_grant(&app_unlock, &record).map(|replaced| (true, replaced));
        }
        let mut guard = state_unlock.inner.lock().map_err(|_| "state_unavailable")?;
        if guard
            .grants
            .values()
            .any(|g| g.sid == sid_owned && g.user_id != uid_owned)
        {
            return Ok((false, None));
        }
        guard.grants.insert(gid_owned, record);
        Ok((true, None))
    })
    .await
    .unwrap_or(Err("state_unavailable"));
    let replaced = match inserted {
        Ok((true, replaced)) => replaced,
        Ok((false, _)) => {
            return no_store_json(
                StatusCode::FORBIDDEN,
                json!({ "error": "cross_tenant_forbidden" }),
            );
        }
        Err(code) => {
            return no_store_json(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": code }))
        }
    };

    if let Some(old) = replaced {
        // The replaced grant's end, under its own id: its bearer stops working here.
        record_audit(
            app,
            AuditEntry {
                id: random_uuid_v4(),
                ts_utc: now_utc_iso(),
                user_id: owner.user.id.clone(),
                grant_id: Some(old),
                hermes_session_id: None,
                event_type: "persistent_replaced".to_owned(),
                operation: "unlock".to_owned(),
                scope_summary: None,
                entries_returned: 0,
                bytes_returned: 0,
                model_id: None,
                provider_class: "local".to_owned(),
                decision: "allow".to_owned(),
                deny_reason: None,
                source_ip: peer_ip.to_string(),
                token_id: Some(unlock_token_id_audit.clone()),
                lineage_hash_prefix: None,
                caller: None,
                taint_scope_mode: Some(scope_mode.as_str().to_owned()),
                chat_number_came: None,
            },
        );
    }

    record_audit(
        app,
        AuditEntry {
            id: random_uuid_v4(),
            ts_utc: now_utc_iso(),
            user_id: owner.user.id.clone(),
            grant_id: Some(gid.clone()),
            hermes_session_id: (!persistent).then(|| sid.to_owned()),
            event_type: if persistent {
                "persistent_unlock"
            } else {
                "unlock"
            }
            .to_owned(),
            operation: "unlock".to_owned(),
            scope_summary: Some(scope.join(",")),
            entries_returned: 0,
            bytes_returned: 0,
            model_id: None,
            provider_class: "local".to_owned(),
            decision: "allow".to_owned(),
            deny_reason: None,
            source_ip: peer_ip.to_string(),
            token_id: Some(unlock_token_id_audit),
            lineage_hash_prefix: Some(hash_session_lineage(sid).chars().take(12).collect()),
            caller: None,
            taint_scope_mode: Some(scope_mode.as_str().to_owned()),
            chat_number_came: None,
        },
    );

    let mut response = json!({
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
    });
    if let Some(fields) = response.as_object_mut().filter(|_| persistent) {
        fields.insert("persistent".into(), json!(true));
        for key in ["expMs", "idleMs", "maxCalls"] {
            fields.insert(key.into(), Value::Null);
        }
    }
    no_store_json(StatusCode::OK, response)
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
    let app_revoke = Arc::clone(app);
    let uid = owner.user.id.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let unavailable = |code| (StatusCode::SERVICE_UNAVAILABLE, code);
        let state = &app_revoke.hermes_diary_bridge;
        let _lock = state
            .io_lock
            .lock()
            .map_err(|_| unavailable("state_unavailable"))?;
        let matches = |gid: &str, sid: &str| {
            req.grant_id.as_deref() == Some(gid) || req.hermes_session_id.as_deref() == Some(sid)
        };
        let mut revoked = Vec::new();
        {
            let mut guard = state
                .inner
                .lock()
                .map_err(|_| unavailable("state_unavailable"))?;
            // Refuse a cross-tenant selector BEFORE any mutation (F10).
            if guard
                .grants
                .values()
                .any(|g| matches(&g.gid, &g.sid) && g.user_id != uid)
            {
                return Err((StatusCode::FORBIDDEN, "cross_tenant_forbidden"));
            }
            // In-memory grants first: a broken durable ledger must never keep a TTL grant alive.
            let now_ms = identity::now_ms();
            for g in guard.grants.values_mut() {
                if matches(&g.gid, &g.sid) && g.revoked_at_ms.is_none() {
                    g.revoked_at_ms = Some(now_ms);
                    revoked.push((g.gid.clone(), g.sid.clone(), None));
                }
            }
        }
        // Stored grants are removed even while the flag is off, so re-enabling cannot revive a
        // grant the owner revoked.
        let durable = load_persistent_grants(&app_revoke, &uid).and_then(|mut file| {
            let mut removed = Vec::new();
            file.grants.retain(|g| {
                let hit = matches(&g.grant_id, &g.session_id);
                if hit {
                    removed.push((
                        g.grant_id.clone(),
                        g.session_id.clone(),
                        Some(g.token_id.clone()),
                    ));
                }
                !hit
            });
            let _ = file.novie_switch.take_if(|s| {
                removed
                    .iter()
                    .any(|(gid, _, _)| s.grant_id.as_ref() == Some(gid))
            });
            if !removed.is_empty() {
                store_persistent_grants(&app_revoke, &uid, &file)?;
            }
            for token in removed.iter().filter_map(|(_, _, token)| token.as_deref()) {
                novie_switch::release_jobs(&app_revoke, &uid, token);
            }
            Ok(removed)
        });
        let failure = match durable {
            Ok(removed) => {
                revoked.extend(removed);
                None
            }
            // With the flag off nothing in the ledger is usable, so it cannot fail a TTL revoke.
            Err(code) => app_revoke.config.diary_persistent_grant.then_some(code),
        };
        Ok((revoked, failure))
    })
    .await
    .unwrap_or(Err((StatusCode::SERVICE_UNAVAILABLE, "state_unavailable")));
    let (revoked_ids, durable_failure) = match outcome {
        Ok(parts) => parts,
        Err((status, error)) => return no_store_json(status, json!({ "error": error })),
    };

    for (gid, sid, token_id) in &revoked_ids {
        record_audit(
            app,
            AuditEntry {
                id: random_uuid_v4(),
                ts_utc: now_utc_iso(),
                user_id: owner.user.id.clone(),
                grant_id: Some(gid.clone()),
                hermes_session_id: token_id.is_none().then(|| sid.clone()),
                event_type: if token_id.is_some() {
                    "persistent_revoke"
                } else {
                    "revoke"
                }
                .to_owned(),
                operation: "revoke".to_owned(),
                scope_summary: None,
                entries_returned: 0,
                bytes_returned: 0,
                model_id: None,
                provider_class: "local".to_owned(),
                decision: "allow".to_owned(),
                deny_reason: None,
                source_ip: peer_ip.to_string(),
                token_id: token_id.clone(),
                lineage_hash_prefix: Some(hash_session_lineage(sid).chars().take(12).collect()),
                caller: None,
                taint_scope_mode: None,
                chat_number_came: None,
            },
        );
    }
    if let Some(error) = durable_failure {
        return no_store_json(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": error }));
    }
    no_store_json(StatusCode::OK, json!({ "revokedCount": revoked_ids.len() }))
}

async fn owner_status(app: &Arc<App>, owner: &server_auth::Identity) -> Response<Body> {
    let now_ms = identity::now_ms();
    let (mut active_grants, mut active_grant_token_ids, mem_store, mem_taint, pending_facts) = {
        let Ok(guard) = app.hermes_diary_bridge.inner.lock() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "state_unavailable" }),
            );
        };
        let mut active_grant_token_ids: HashSet<String> = HashSet::new();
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
                if let Some(ref tid) = g.service_token_id {
                    active_grant_token_ids.insert(tid.clone());
                }
                json!({
                    "grantId": g.gid,
                    "hermesSessionId": g.sid,
                    "serviceTokenId": g.service_token_id,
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
        let mem_store = guard.tainted_stores.get(&owner.user.id).cloned();
        let mem_taint = guard.tainted_tenants.get(&owner.user.id).cloned();
        let pending_facts = guard
            .proposals
            .values()
            .filter(|p| p.user_id == owner.user.id && p.status == FactStatus::Pending)
            .count();
        (
            active_grants,
            active_grant_token_ids,
            mem_store,
            mem_taint,
            pending_facts,
        )
    };

    if app.config.diary_persistent_grant {
        let status_app = Arc::clone(app);
        let uid = owner.user.id.clone();
        let file = tokio::task::spawn_blocking(move || live_persistent_grants(&status_app, &uid))
            .await
            .unwrap_or(Err("state_unavailable"));
        let file = match file {
            Ok(file) => file,
            Err(code) => {
                return no_store_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error": code}))
            }
        };
        for g in file.grants {
            active_grant_token_ids.insert(g.token_id.clone());
            active_grants.push(json!({
                "grantId": g.grant_id, "hermesSessionId": g.session_id, "serviceTokenId": g.token_id,
                "scope": g.scope, "iatMs": g.issued_at_ms, "persistent": true, "expMs": null,
                "idleMs": null, "maxCalls": null, "maxBytes": MAX_BYTES_PER_GRANT,
            }));
        }
    }

    let (store_opt, taint_store_corrupt) = if let Some(dir) = app.config.data_dir.clone() {
        let uid = owner.user.id.clone();
        let mode = app.hermes_diary_bridge.scope_mode();
        match tokio::task::spawn_blocking(move || load_persisted_taint_store(&dir, &uid, mode))
            .await
        {
            Ok(Ok(disk_opt)) => (disk_opt.or(mem_store), false),
            _ => (mem_store, true),
        }
    } else {
        (mem_store, false)
    };
    let taint_rec = store_opt
        .as_ref()
        .map(LoadedTaintStore::summary_record)
        .or(mem_taint);
    let mode = app.hermes_diary_bridge.scope_mode();
    let min_clear_wait_ms = app.hermes_diary_bridge.min_clear_wait_ms();
    let min_clear_hours = app.hermes_diary_bridge.min_clear_hours();
    let account_tainted = match store_opt.as_ref() {
        Some(s) if mode == TaintScopeMode::Account => s.has_any_active_taint(),
        Some(s) => s.account_taint.tainted,
        None => taint_rec.as_ref().is_some_and(|r| r.tainted),
    };
    let diary_tainted = taint_store_corrupt
        || store_opt
            .as_ref()
            .is_some_and(LoadedTaintStore::has_any_active_taint)
        || taint_rec.as_ref().is_some_and(|r| r.tainted);
    let tainted_lineage_count = store_opt
        .as_ref()
        .map(|s| s.session_lineages.values().filter(|l| l.tainted).count())
        .unwrap_or(0);

    // Resolve live service token labels from `device_grants` (metadata only; never returns secrets).
    let live_labels: HashMap<String, String> = if store_opt
        .as_ref()
        .is_some_and(|s| s.tokens.values().any(|t| t.tainted))
    {
        let app_clone = Arc::clone(app);
        let uid = owner.user.id.clone();
        tokio::task::spawn_blocking(move || {
            let Ok(store) = app_clone.identity.store_blocking() else {
                return HashMap::new();
            };
            let sql = format!(
                "SELECT device_grants.id, device_grants.client_name FROM device_grants WHERE device_grants.user_id=?1 AND {}",
                server_auth::service::REAL_GRANT_SQL
            );
            store
                .read(|r| {
                    r.rows(&sql, [&uid], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })
                })
                .ok()
                .map(|rows| {
                    rows.into_iter()
                        .filter_map(|(id, cname)| {
                            server_auth::service::parse_client_name(&cname).map(|p| (id, p.label))
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    } else {
        HashMap::new()
    };

    let tainted_tokens: Vec<Value> = store_opt
        .as_ref()
        .map(|s| {
            s.tokens
                .values()
                .filter(|t| t.tainted)
                .map(|t| {
                    let live = live_labels.get(&t.token_id);
                    let has_active_grant = active_grant_token_ids.contains(&t.token_id);
                    let floor = t
                        .last_read_at_ms
                        .saturating_add(min_clear_wait_ms)
                        .max(t.min_clear_at_ms);
                    let can_clear_now = !taint_store_corrupt
                        && !account_tainted
                        && !has_active_grant
                        && now_ms >= floor;
                    json!({
                        "tokenId": t.token_id,
                        "label": live.cloned().unwrap_or_else(|| t.label_snapshot.clone()),
                        "tokenPresent": live.is_some(),
                        "tainted": t.tainted,
                        "firstTaintedAtMs": t.first_tainted_at_ms,
                        "lastReadAtMs": t.last_read_at_ms,
                        "minClearAtMs": floor,
                        "readCount": t.read_count,
                        "canClearNow": can_clear_now,
                        "hasActiveGrant": has_active_grant,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    no_store_json(
        StatusCode::OK,
        json!({
            "enabled": true,
            "surfaceBEnabled": app
                .config
                .hermes_diary_bridge
                .as_ref()
                .is_some_and(|c| c.bind_addr.is_some()),
            "activeGrants": active_grants,
            "persistentGrantEnabled": app.config.diary_persistent_grant,
            "diaryTainted": diary_tainted,
            "taintLastReadAtMs": taint_rec.as_ref().map(|r| r.last_read_at_ms),
            "taintMinClearAtMs": taint_rec.as_ref().map(|r| r.min_clear_at_ms),
            "lastTokenId": taint_rec.as_ref().and_then(|r| r.last_token_id.clone()),
            "taintStoreCorrupt": taint_store_corrupt,
            "pendingFacts": pending_facts,
            "taintScopeMode": mode.as_str(),
            "accountTainted": account_tainted,
            "taintMinClearHours": min_clear_hours,
            "taintedTokens": tainted_tokens,
            "taintedLineageCount": tainted_lineage_count,
        }),
    )
}

/// Explicit owner taint clear (`POST /api/diary/hermes-bridge/taint/clear`, R3-2 + Option B).
/// Requires authenticated owner session + `{"confirmed": true}` (plus optional `tokenId`),
/// refuses while matching active grant(s) exist (`409 active_grants_present`), enforces the hard
/// cooldown floor after `last_read_at_ms` (`409 taint_clear_too_early`), refuses without overwriting
/// corrupt disk files (`500 taint_store_corrupt`), persists atomically before updating RAM, and
/// writes a metadata-only audit entry.
async fn owner_clear_taint(
    app: &Arc<App>,
    owner: &server_auth::Identity,
    peer_ip: IpAddr,
    body: Body,
) -> Response<Body> {
    let bytes = match read_bounded_body(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let req: ClearTaintReq = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(_) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_taint_clear_request" }),
            );
        }
    };
    if !req.confirmed {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "owner_confirmation_required" }),
        );
    }
    let target_token_id = match req.token_id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(tid) if is_lower_hex_len(tid, 32) => Some(tid.to_owned()),
        Some(_) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_service_token_id" }),
            );
        }
    };
    let Some(data_dir) = app.config.data_dir.clone() else {
        return no_store_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "diary_unavailable" }),
        );
    };
    let now_ms = identity::now_ms();
    let uid = owner.user.id.clone();
    let state = Arc::clone(&app.hermes_diary_bridge);
    let mode = state.scope_mode();
    let min_wait_ms = state.min_clear_wait_ms();

    let has_active_grant = {
        let Ok(guard) = state.inner.lock() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "state_unavailable" }),
            );
        };
        guard.grants.values().any(|g| {
            g.user_id == uid
                && g.revoked_at_ms.is_none()
                && now_ms < g.exp_ms
                && now_ms - g.last_used_ms < g.idle_ms
                && match target_token_id.as_deref() {
                    Some(tid) => g.service_token_id.as_deref() == Some(tid),
                    None => true,
                }
        })
    };
    // Per-token mode: a whole-account lock (from before the switch-over) can still be cleared while
    // a grant is active; the locked part below decides.
    if has_active_grant && (mode == TaintScopeMode::Account || target_token_id.is_some()) {
        record_audit(
            app,
            AuditEntry {
                id: random_uuid_v4(),
                ts_utc: now_utc_iso(),
                user_id: uid,
                grant_id: None,
                hermes_session_id: None,
                event_type: "taint_clear_denied".into(),
                operation: "taint_clear".into(),
                scope_summary: None,
                entries_returned: 0,
                bytes_returned: 0,
                model_id: None,
                provider_class: "owner".into(),
                decision: "deny".into(),
                deny_reason: Some("active_grants_present".into()),
                source_ip: peer_ip.to_string(),
                token_id: target_token_id,
                lineage_hash_prefix: None,
                caller: None,
                taint_scope_mode: Some(mode.as_str().to_owned()),
                chat_number_came: None,
            },
        );
        return no_store_json(
            StatusCode::CONFLICT,
            json!({ "error": "active_grants_present" }),
        );
    }

    let uid_io = uid.clone();
    let tok_io = target_token_id.clone();
    let clear_app = Arc::clone(app);
    let outcome = tokio::task::spawn_blocking(move || {
        let _io_guard = state.io_lock.lock().map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "taint_persist_failed",
                None,
            )
        })?;
        let mut granted: HashSet<String> = HashSet::new();
        if clear_app.config.diary_persistent_grant {
            granted.extend(
                live_persistent_grants(&clear_app, &uid_io)
                    .map_err(|err| (StatusCode::SERVICE_UNAVAILABLE, err, None))?
                    .grants
                    .into_iter()
                    .map(|g| g.token_id)
                    .filter(|id| tok_io.as_ref().is_none_or(|want| want == id)),
            );
        }
        let disk_opt = match load_persisted_taint_store(&data_dir, &uid_io, mode) {
            Ok(opt) => opt,
            Err(()) => {
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "taint_store_corrupt",
                    None,
                ))
            }
        };
        let ram_opt = {
            let guard = state
                .inner
                .lock()
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "state_unavailable", None))?;
            // R4-8: Re-check active grants INSIDE `io_lock` (serialized with `owner_unlock`) so a
            // concurrent unlock cannot land between the preliminary check and writing `tainted: false`.
            granted.extend(
                guard
                    .grants
                    .values()
                    .filter(|g| {
                        g.user_id == uid_io
                            && g.revoked_at_ms.is_none()
                            && now_ms < g.exp_ms
                            && now_ms - g.last_used_ms < g.idle_ms
                            && match tok_io.as_deref() {
                                Some(tid) => g.service_token_id.as_deref() == Some(tid),
                                None => true,
                            }
                    })
                    .map(|g| g.service_token_id.clone().unwrap_or_default()),
            );
            if !granted.is_empty() && (mode == TaintScopeMode::Account || tok_io.is_some()) {
                return Err((StatusCode::CONFLICT, "active_grants_present", None));
            }
            guard.tainted_stores.get(&uid_io).cloned()
        };
        let Some(mut store) = disk_opt.or(ram_opt) else {
            return Ok(false);
        };
        if !store.has_any_active_taint() {
            return Ok(false);
        }

        if !granted.is_empty() {
            // Only the whole-account lock goes; each token that still has a grant takes the lock
            // over for itself.
            if !store.account_taint.tainted {
                return Err((StatusCode::CONFLICT, "active_grants_present", None));
            }
            let floor = store
                .account_taint
                .last_read_at_ms
                .saturating_add(min_wait_ms)
                .max(store.account_taint.min_clear_at_ms);
            if now_ms < floor {
                return Err((StatusCode::CONFLICT, "taint_clear_too_early", Some(floor)));
            }
            if !store.narrow_account_taint(&granted, now_ms, floor) {
                return Err((StatusCode::INSUFFICIENT_STORAGE, "taint_store_full", None));
            }
        } else if let Some(ref tid) = tok_io {
            // Cannot clear token-by-token while a whole-account lock (e.g. migrated v3) is active.
            if store.account_taint.tainted {
                return Err((StatusCode::CONFLICT, "account_taint_active", None));
            }
            let Some(tok_entry) = store.tokens.get(tid) else {
                return Ok(false);
            };
            if !tok_entry.tainted {
                return Ok(false);
            }
            let hard_floor = tok_entry
                .last_read_at_ms
                .saturating_add(min_wait_ms)
                .max(tok_entry.min_clear_at_ms);
            if now_ms < hard_floor {
                return Err((
                    StatusCode::CONFLICT,
                    "taint_clear_too_early",
                    Some(hard_floor),
                ));
            }
            if let Some(tok_mut) = store.tokens.get_mut(tid) {
                tok_mut.tainted = false;
                tok_mut.min_clear_at_ms = hard_floor;
                tok_mut.cleared_at_ms = Some(now_ms);
            }
            // Clear a lineage ONLY if NO other still-tainted token remains in its `token_ids`
            // AND its own cooldown floor has elapsed.
            let still_tainted: HashSet<String> = store
                .tokens
                .iter()
                .filter(|(_, t)| t.tainted)
                .map(|(k, _)| k.clone())
                .collect();
            for lin in store.session_lineages.values_mut() {
                if !lin.tainted || !lin.token_ids.iter().any(|t| t == tid) {
                    continue;
                }
                let has_other_tainted = lin.token_ids.iter().any(|t| still_tainted.contains(t));
                let lin_floor = lin
                    .last_read_at_ms
                    .saturating_add(min_wait_ms)
                    .max(lin.min_clear_at_ms);
                if !has_other_tainted && now_ms >= lin_floor {
                    lin.tainted = false;
                    lin.min_clear_at_ms = lin_floor;
                    lin.cleared_at_ms = Some(now_ms);
                }
            }
        } else {
            // Whole-account clear: EVERY active floor (account, all tokens, all lineages) must have elapsed.
            let mut max_floor: i64 = 0;
            if store.account_taint.tainted {
                let f = store
                    .account_taint
                    .last_read_at_ms
                    .saturating_add(min_wait_ms)
                    .max(store.account_taint.min_clear_at_ms);
                max_floor = max_floor.max(f);
            }
            for t in store.tokens.values() {
                if t.tainted {
                    let f = t
                        .last_read_at_ms
                        .saturating_add(min_wait_ms)
                        .max(t.min_clear_at_ms);
                    max_floor = max_floor.max(f);
                }
            }
            for l in store.session_lineages.values() {
                if l.tainted {
                    let f = l
                        .last_read_at_ms
                        .saturating_add(min_wait_ms)
                        .max(l.min_clear_at_ms);
                    max_floor = max_floor.max(f);
                }
            }
            if now_ms < max_floor {
                return Err((
                    StatusCode::CONFLICT,
                    "taint_clear_too_early",
                    Some(max_floor),
                ));
            }
            if store.account_taint.tainted {
                store.account_taint.tainted = false;
                store.account_taint.min_clear_at_ms = max_floor;
                store.account_taint.cleared_at_ms = Some(now_ms);
            }
            for t in store.tokens.values_mut() {
                if t.tainted {
                    t.tainted = false;
                    t.cleared_at_ms = Some(now_ms);
                }
            }
            for l in store.session_lineages.values_mut() {
                if l.tainted {
                    l.tainted = false;
                    l.cleared_at_ms = Some(now_ms);
                }
            }
        }

        let write_v4 = mode == TaintScopeMode::Token
            || store.source_version == Some(4)
            || !store.tokens.is_empty()
            || !store.session_lineages.is_empty();
        let (summary, bytes) = store
            .file_bytes(write_v4)
            .map_err(|(status, code)| (status, code, None))?;
        write_taint_file(&data_dir, &uid_io, mode, &bytes).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "taint_persist_failed",
                None,
            )
        })?;
        let mut guard = state
            .inner
            .lock()
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "state_unavailable", None))?;
        guard.tainted_tenants.insert(uid_io.clone(), summary);
        guard.corrupt_tenants.remove(&uid_io);
        guard.tainted_stores.insert(uid_io, store);
        Ok(true)
    })
    .await
    .unwrap_or(Err((
        StatusCode::INTERNAL_SERVER_ERROR,
        "taint_persist_failed",
        None,
    )));

    match outcome {
        Ok(was_tainted) => {
            record_audit(
                app,
                AuditEntry {
                    id: random_uuid_v4(),
                    ts_utc: now_utc_iso(),
                    user_id: uid,
                    grant_id: None,
                    hermes_session_id: None,
                    event_type: "taint_cleared".into(),
                    operation: "taint_clear".into(),
                    scope_summary: None,
                    entries_returned: 0,
                    bytes_returned: 0,
                    model_id: None,
                    provider_class: "owner".into(),
                    decision: "allow".into(),
                    deny_reason: None,
                    source_ip: peer_ip.to_string(),
                    token_id: target_token_id.clone(),
                    lineage_hash_prefix: None,
                    caller: None,
                    taint_scope_mode: Some(mode.as_str().to_owned()),
                    chat_number_came: None,
                },
            );
            no_store_json(
                StatusCode::OK,
                json!({
                    "cleared": true,
                    "wasTainted": was_tainted,
                    "clearedAtMs": now_ms,
                    "tokenId": target_token_id,
                }),
            )
        }
        Err((status, code, floor_opt)) => {
            record_audit(
                app,
                AuditEntry {
                    id: random_uuid_v4(),
                    ts_utc: now_utc_iso(),
                    user_id: uid,
                    grant_id: None,
                    hermes_session_id: None,
                    event_type: "taint_clear_denied".into(),
                    operation: "taint_clear".into(),
                    scope_summary: None,
                    entries_returned: 0,
                    bytes_returned: 0,
                    model_id: None,
                    provider_class: "owner".into(),
                    decision: "deny".into(),
                    deny_reason: Some(code.into()),
                    source_ip: peer_ip.to_string(),
                    token_id: target_token_id.clone(),
                    lineage_hash_prefix: None,
                    caller: None,
                    taint_scope_mode: Some(mode.as_str().to_owned()),
                    chat_number_came: None,
                },
            );
            if let Some(min_clear_at_ms) = floor_opt {
                no_store_json(
                    status,
                    json!({
                        "error": code,
                        "minClearAtMs": min_clear_at_ms,
                        "retryAfterMs": min_clear_at_ms.saturating_sub(now_ms),
                        "tokenId": target_token_id,
                    }),
                )
            } else {
                no_store_json(status, json!({ "error": code }))
            }
        }
    }
}

async fn owner_audit(app: &Arc<App>, owner: &server_auth::Identity) -> Response<Body> {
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
    let mut entries = mem_entries;
    // N5: Always backfill from persisted disk JSONL when RAM has < 100 entries (deduplicated by id)
    // so a single post-restart event never hides historical audit entries.
    if entries.len() < 100 {
        if let Some(dir) = app.config.data_dir.clone() {
            let uid = owner.user.id.clone();
            let disk_entries =
                tokio::task::spawn_blocking(move || load_persisted_audit_tail(&dir, &uid, 100))
                    .await
                    .unwrap_or_default();
            let mut seen: std::collections::HashSet<String> =
                entries.iter().map(|e| e.id.clone()).collect();
            for e in disk_entries {
                if entries.len() >= 100 {
                    break;
                }
                if seen.insert(e.id.clone()) {
                    entries.push(e);
                }
            }
        }
    }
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
            token_id: None,
            lineage_hash_prefix: None,
            caller: None,
            taint_scope_mode: None,
            chat_number_came: None,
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
    persistent: bool,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.inner.lock() {
            if self.persistent {
                guard.persistent_in_flight.remove(&self.gid);
            } else if let Some(rec) = guard.grants.get_mut(&self.gid) {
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
    let (parts, mut body) = req.into_parts();
    let query = parts.uri.query().unwrap_or("");
    let caller = novie_switch::caller_label(&parts.headers);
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
                    token_id: None,
                    lineage_hash_prefix: None,
                    caller: caller.clone(),
                    taint_scope_mode: None,
                    chat_number_came: None,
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

    // The Mac's bridge collects the grant of the owner's Novie switch (novie_switch.rs).
    if parts.method == Method::POST && sub == "/switch/pickup" {
        return novie_switch::pickup(app, peer_ip, &parts.headers, body).await;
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
    let mut chat_id: Option<String> = None;
    let persistent_grant = if payload.persistent() {
        let refuse = |reason: &'static str| {
            deny(
                StatusCode::FORBIDDEN,
                &payload.uid,
                Some(payload.gid.clone()),
                None,
                op_name,
                "unknown_refused",
                reason,
            )
        };
        if !app.config.diary_persistent_grant {
            return refuse("persistent_grant_disabled");
        }
        let auth_app = Arc::clone(app);
        let auth_payload = payload.clone();
        let grant = tokio::task::spawn_blocking(move || {
            get_persistent_grant(&auth_app, &auth_payload, token_hash)
        })
        .await
        .unwrap_or(Err("state_unavailable"));
        match grant {
            Ok(Some(grant)) => {
                if grant.device_key.is_some() {
                    let bytes = match read_bounded_body(body).await {
                        Ok(b) => b,
                        Err(r) => return *r,
                    };
                    match novie_switch::check_proof(app, &grant, &parts, &bytes, token, now_ms) {
                        Ok(signed) => chat_id = signed,
                        Err(reason) => {
                            return novie_switch::with_server_time(refuse(reason));
                        }
                    }
                    body = Body::from(bytes);
                }
                Some(grant)
            }
            Ok(None) => return refuse("grant_revoked"),
            Err(code) => {
                return no_store_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error": code}))
            }
        }
    } else {
        None
    };
    let ledger_check: Result<InFlightGuard, (StatusCode, &'static str)> = {
        let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "state_unavailable" }),
            );
        };
        if let Some(ref grant) = persistent_grant {
            if required_scope.is_some_and(|scope| !grant.scope.iter().any(|s| s == scope)) {
                Err((StatusCode::FORBIDDEN, "route_forbidden"))
            } else if guard.persistent_in_flight.contains(&grant.token_id)
                // No limit for a grant of the owner's Novie switch (owner, 2026-12-22): neither on
                // reads nor on the policy check her bridge makes before each of them.
                || (grant.device_key.is_none() && if is_quota_op {
                    !check_sliding_limit(
                        &mut guard.read_hits_by_grant,
                        &grant.token_id,
                        MAX_READS_PER_MIN,
                        now_inst,
                    ) || !check_sliding_limit(
                        &mut guard.read_hits_by_ip,
                        &ip_str,
                        MAX_READS_PER_MIN,
                        now_inst,
                    )
                } else {
                    !check_sliding_limit(
                        &mut guard.policy_hits_by_grant,
                        &grant.token_id,
                        MAX_POLICY_PER_MIN,
                        now_inst,
                    )
                })
            {
                Err((StatusCode::TOO_MANY_REQUESTS, "rate_limited"))
            } else {
                guard.persistent_in_flight.insert(grant.token_id.clone());
                Ok(InFlightGuard {
                    state: Arc::clone(&app.hermes_diary_bridge),
                    gid: grant.token_id.clone(),
                    persistent: true,
                })
            }
        } else {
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
                                persistent: false,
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
                            persistent: false,
                        })
                    }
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
    let strict_lineage =
        payload.persistent() || app.hermes_diary_bridge.scope_mode() == TaintScopeMode::Token;
    if hdr_sid != Some(payload.sid.as_str())
        || (strict_lineage
            && extract_lineage_header(&parts.headers)
                != LineageHeader::Valid(hash_session_lineage(&payload.sid)))
    {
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

    // 9. Verify Hermes service credential (`X-Noevia-Service-Token: nvs_...`), bind to grant,
    //    and classify the server's active default upstream via BOTH op 1 and op 7.
    let Some(svc_bearer) = parts
        .headers
        .get(SERVICE_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
    else {
        return deny(
            StatusCode::UNAUTHORIZED,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "unknown_refused",
            "service_token_required",
        );
    };
    let app_for_svc = Arc::clone(app);
    let svc_verify = tokio::task::spawn_blocking(move || {
        let store = app_for_svc
            .identity
            .store_blocking()
            .map_err(|_| server_auth::service::ServiceTokenDenied::Unavailable)?;
        let writer = app_for_svc
            .writes
            .writer()
            .map_err(|_| server_auth::service::ServiceTokenDenied::Unavailable)?;
        server_auth::service::verify_service_bearer(
            &store,
            &writer,
            &svc_bearer,
            server_auth::service::Scope::Inference,
            now_ms,
        )
    })
    .await
    .unwrap_or(Err(server_auth::service::ServiceTokenDenied::Unavailable));
    let svc_info = match svc_verify {
        Ok(info) => info,
        Err(why) => {
            let status = match why {
                server_auth::service::ServiceTokenDenied::Unavailable => {
                    StatusCode::SERVICE_UNAVAILABLE
                }
                server_auth::service::ServiceTokenDenied::WrongScope
                | server_auth::service::ServiceTokenDenied::Expired => StatusCode::FORBIDDEN,
                _ => StatusCode::UNAUTHORIZED,
            };
            return deny(
                status,
                &payload.uid,
                Some(payload.gid.clone()),
                Some(payload.sid.clone()),
                op_name,
                "unknown_refused",
                "service_token_invalid",
            );
        }
    };
    if svc_info.user_id != payload.uid {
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
    if svc_info.account_role != server_auth::Role::Admin {
        return deny(
            StatusCode::FORBIDDEN,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "unknown_refused",
            "account_not_eligible",
        );
    }
    let pinned_token_id = if let Some(ref grant) = persistent_grant {
        Some(grant.token_id.clone())
    } else {
        let Ok(guard) = app.hermes_diary_bridge.inner.lock() else {
            return no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "state_unavailable"}),
            );
        };
        guard
            .grants
            .get(&payload.gid)
            .and_then(|slot| slot.service_token_id.clone())
    };
    if pinned_token_id.as_deref() != Some(svc_info.token_id.as_str()) {
        return deny(
            StatusCode::FORBIDDEN,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "unknown_refused",
            "credential_mismatch",
        );
    }
    if (payload.persistent() || app.hermes_diary_bridge.scope_mode() == TaintScopeMode::Token)
        && svc_info.scopes != [server_auth::service::Scope::InferenceLocal]
    {
        return deny(
            StatusCode::FORBIDDEN,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "unknown_refused",
            "diary_token_not_single_scope",
        );
    }
    if let Err((status, code)) = check_persistent_grant_current(app, &payload, token_hash).await {
        return no_store_json(status, json!({"error": code}));
    }
    let Some(data_dir) = app.config.data_dir.clone() else {
        return no_store_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "diary_unavailable" }),
        );
    };
    // R3-3: Surface B requires NOEVIA_GATEWAY=1 AND a configured local inference gate; fail closed 503.
    if !app.config.gateway || app.config.maint.gate.is_none() {
        return deny(
            StatusCode::SERVICE_UNAVAILABLE,
            &payload.uid,
            Some(payload.gid.clone()),
            Some(payload.sid.clone()),
            op_name,
            "unknown_refused",
            "local_gateway_required",
        );
    }
    // Verify the server's active default upstream row & gate are strictly local (BOTH op 1 + op 7).
    if verify_app_default_upstream_local(app).is_err() {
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
    let model_id = format!("local:{}", app.config.default_provider_row.0);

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
            if let Err((status, code)) =
                check_persistent_grant_current(app, &payload, token_hash).await
            {
                return no_store_json(status, json!({"error": code}));
            }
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
                    token_id: None,
                    lineage_hash_prefix: None,
                    caller: caller.clone(),
                    taint_scope_mode: None,
                    chat_number_came: None,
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
            let remaining_budget = if payload.persistent() {
                MAX_BYTES_PER_GRANT
            } else {
                app.hermes_diary_bridge
                    .inner
                    .lock()
                    .ok()
                    .and_then(|g| {
                        g.grants
                            .get(&payload.gid)
                            .map(|r| r.max_bytes.saturating_sub(r.bytes_used))
                    })
                    .unwrap_or(0)
            };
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
            if let Err((st, code)) = record_tenant_taint(
                app,
                &payload,
                token_hash,
                svc_info.token_id.clone(),
                svc_info.name.clone(),
                chat_id.clone(),
                now_ms,
            )
            .await
            {
                return no_store_json(st, json!({ "error": code }));
            }
            if let Err((status, code)) =
                check_persistent_grant_current(app, &payload, token_hash).await
            {
                return no_store_json(status, json!({"error": code}));
            }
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
                    token_id: Some(svc_info.token_id.clone()),
                    lineage_hash_prefix: Some(
                        hash_session_lineage(&payload.sid)
                            .chars()
                            .take(12)
                            .collect(),
                    ),
                    caller: caller.clone(),
                    taint_scope_mode: Some(
                        app.hermes_diary_bridge.scope_mode().as_str().to_owned(),
                    ),
                    chat_number_came: Some(chat_id.is_some()),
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
            if let Err((status, code)) =
                check_persistent_grant_current(app, &payload, token_hash).await
            {
                return no_store_json(status, json!({"error": code}));
            }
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
                    token_id: None,
                    lineage_hash_prefix: None,
                    caller: caller.clone(),
                    taint_scope_mode: None,
                    chat_number_came: None,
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

    let remaining_budget = if payload.persistent() {
        MAX_BYTES_PER_GRANT
    } else {
        app.hermes_diary_bridge
            .inner
            .lock()
            .ok()
            .and_then(|g| {
                g.grants
                    .get(&payload.gid)
                    .map(|r| r.max_bytes.saturating_sub(r.bytes_used))
            })
            .unwrap_or(0)
    };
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
                    .and_then(|b| b.get("day").as_str().or_else(|| b.get("today").as_str()))
                    .unwrap_or("today")
                    .to_owned();
                let log = reply
                    .body
                    .as_ref()
                    .and_then(|b| {
                        b.get("today_log")
                            .as_str()
                            .or_else(|| b.get("log").as_str())
                    })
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

    // 13. Persist Diary taint BEFORE returning a single byte of Diary content!
    if let Err((st, code)) = record_tenant_taint(
        app,
        &payload,
        token_hash,
        svc_info.token_id.clone(),
        svc_info.name,
        chat_id.clone(),
        now_ms,
    )
    .await
    {
        return no_store_json(st, json!({ "error": code }));
    }

    // 14. Charge budget & refresh idle timer ONLY on succeeded read, then record metadata-only audit.
    if let Err((status, code)) = check_persistent_grant_current(app, &payload, token_hash).await {
        return no_store_json(status, json!({"error": code}));
    }
    charge_grant(bytes_returned);
    let read_lineage_prefix = hash_session_lineage(&payload.sid)
        .chars()
        .take(12)
        .collect();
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
            token_id: Some(svc_info.token_id),
            lineage_hash_prefix: Some(read_lineage_prefix),
            caller: caller.clone(),
            taint_scope_mode: Some(app.hermes_diary_bridge.scope_mode().as_str().to_owned()),
            chat_number_came: Some(chat_id.is_some()),
        },
    );

    no_store_json(StatusCode::OK, resp_json)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn private_cidr_enforces_narrow_canonical_private_lan_and_docker_subnet_refusal() {
        // Accepted canonical RFC 1918 / ULA single hosts & non-gateway subnets
        assert!(PrivateCidr::parse_private("10.0.0.5/32", false).is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("192.168.1.5", false).is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("172.16.0.10/32", false).is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
        assert!(PrivateCidr::parse_private("fd00::/64", false).is_ok()); // host-hygiene: allow link-local-ula -- synthetic ULA IPv6 CIDR test
        assert!(PrivateCidr::parse_private("fd00::1/128", false).is_ok()); // host-hygiene: allow link-local-ula -- synthetic ULA IPv6 CIDR test

        // Loopback, Docker bridges, bridge subnets, and subnets containing `.1` gateways refused by default
        for docker_or_loop in [
            "127.0.0.1/32",
            "::1/128",
            "172.17.0.1/32", // host-hygiene: allow private-ipv4 -- synthetic Docker gateway test
            "172.17.0.2/32", // host-hygiene: allow private-ipv4 -- synthetic Docker bridge host test
            "172.18.0.1/32", // host-hygiene: allow private-ipv4 -- synthetic Docker gateway test
            "172.18.0.0/24", // host-hygiene: allow private-ipv4 -- synthetic Docker bridge subnet test
            "172.18.0.0/30", // host-hygiene: allow private-ipv4 -- synthetic Docker bridge subnet test
            "172.18.0.128/25", // host-hygiene: allow private-ipv4 -- synthetic sibling container subnet test
            "10.0.0.0/24", // host-hygiene: allow private-ipv4 -- synthetic gateway-containing subnet test
        ] {
            assert!(
                PrivateCidr::parse_private(docker_or_loop, false).is_err(),
                "expected refusal without ALLOW_LOOPBACK=1 for {docker_or_loop}"
            );
            assert!(
                PrivateCidr::parse_private(docker_or_loop, true).is_ok(),
                "expected opt-in acceptance with ALLOW_LOOPBACK=1 for {docker_or_loop}"
            );
        }

        // Refused even with ALLOW_LOOPBACK=1: non-zero host bits, wide blocks, public IPs, wildcards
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

        for bad_sw in ["true", "yes", "2", " 1 ", "1 "] {
            let err = BridgeConfig::from_lookup(&|k| match k {
                SWITCH_ENV => Some(bad_sw.into()),
                ALLOWED_IPS_ENV => Some("10.0.0.5/32".into()), // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 test IP
                _ => None,
            });
            assert!(err.is_err(), "expected strict refusal for {bad_sw:?}");
        }

        for (env_k, env_v) in [
            ("CI", "true"),
            ("CI", "1"),
            ("CI", "yes"),
            ("GITHUB_ACTIONS", "true"),
            ("NODE_ENV", "development"),
        ] {
            let err = BridgeConfig::from_lookup(&|k| match k {
                SWITCH_ENV => Some("1".into()),
                ALLOWED_IPS_ENV => Some("10.0.0.5/32".into()), // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 test IP
                k if k == env_k => Some(env_v.into()),
                _ => None,
            });
            assert!(err.is_err(), "expected refusal when {env_k}={env_v}");
        }

        let no_ips = BridgeConfig::from_lookup(&|k| match k {
            SWITCH_ENV => Some("1".into()),
            _ => None,
        });
        assert!(no_ips.is_err());

        for bad_bind in [
            "0.0.0.0:8097",
            "[::]:8097",
            "8.8.8.8:8097",
            "127.0.0.1:8097",
        ] {
            let err = BridgeConfig::from_lookup(&|k| match k {
                SWITCH_ENV => Some("1".into()),
                ALLOWED_IPS_ENV => Some("10.0.0.5/32".into()), // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 test IP
                BIND_ENV => Some(bad_bind.into()),
                _ => None,
            });
            assert!(err.is_err(), "expected bind refusal for {bad_bind}");
        }
        for bad_auto in [
            "auto:default-route:",
            "auto:default-route:0",
            "auto:default-route:65536",
            "auto:default-route:abc",
            "auto:default-route: 8097",
            "auto:default-route:+8097",
            "auto:other:8097",
        ] {
            let err = BridgeConfig::from_lookup(&|k| match k {
                SWITCH_ENV => Some("1".into()),
                ALLOWED_IPS_ENV => Some("10.0.0.5/32".into()), // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 test IP
                BIND_ENV => Some(bad_auto.into()),
                _ => None,
            });
            assert!(err.is_err(), "expected auto bind refusal for {bad_auto}");
        }
    }

    fn v4_proc_hex(ip: Ipv4Addr) -> String {
        format!("{:08X}", u32::from_ne_bytes(ip.octets()))
    }

    fn proc_route_table(rows: &[(&str, Ipv4Addr, Ipv4Addr, u32, Ipv4Addr)]) -> String {
        let mut out = String::from(
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n",
        );
        for (iface, dest, gw, flags, mask) in rows {
            out.push_str(&format!(
                "{iface}\t{}\t{}\t{flags:04X}\t0\t0\t0\t{}\t0\t0\t0\n",
                v4_proc_hex(*dest),
                v4_proc_hex(*gw),
                v4_proc_hex(*mask),
            ));
        }
        out
    }

    #[test]
    fn auto_default_route_bind_resolves_unique_private_ipv4_and_fails_closed() {
        let gw = Ipv4Addr::new(172, 22, 0, 1); // host-hygiene: allow private-ipv4 -- synthetic Docker bridge gateway test IP
        let local = Ipv4Addr::new(172, 22, 0, 6); // host-hygiene: allow private-ipv4 -- synthetic container test IP
        let net = Ipv4Addr::new(172, 22, 0, 0); // host-hygiene: allow private-ipv4 -- synthetic Docker bridge subnet test IP
        let mask16 = Ipv4Addr::new(255, 255, 0, 0);
        let code_net = Ipv4Addr::new(172, 28, 0, 0); // host-hygiene: allow private-ipv4 -- synthetic secondary internal subnet test IP
        let code_ip = Ipv4Addr::new(172, 28, 0, 5); // host-hygiene: allow private-ipv4 -- synthetic secondary interface test IP

        let single_default = proc_route_table(&[
            (
                "eth4",
                Ipv4Addr::UNSPECIFIED,
                gw,
                RTF_UP | RTF_GATEWAY,
                Ipv4Addr::UNSPECIFIED,
            ),
            ("eth4", net, Ipv4Addr::UNSPECIFIED, RTF_UP, mask16),
            ("eth5", code_net, Ipv4Addr::UNSPECIFIED, RTF_UP, mask16),
        ]);

        // Happy path: unique default route on eth4 resolves to eth4 RFC 1918 IP.
        let resolved = resolve_default_route_v4_with(&single_default, false, |probed_gw| {
            assert_eq!(probed_gw, gw);
            Ok(local)
        });
        assert_eq!(resolved, Ok(local));

        // Happy path with a /32 host route to the gateway (as seen on Linux hosts).
        let with_gw_host_route = proc_route_table(&[
            (
                "eth4",
                Ipv4Addr::UNSPECIFIED,
                gw,
                RTF_UP | RTF_GATEWAY,
                Ipv4Addr::UNSPECIFIED,
            ),
            ("eth4", net, Ipv4Addr::UNSPECIFIED, RTF_UP, mask16),
            (
                "eth4",
                gw,
                Ipv4Addr::UNSPECIFIED,
                RTF_UP | 0x0004,
                Ipv4Addr::BROADCAST,
            ),
        ]);
        assert_eq!(
            resolve_default_route_v4_with(&with_gw_host_route, false, |_| Ok(local)),
            Ok(local)
        );

        // Fail closed: 0 default routes.
        let no_default = proc_route_table(&[("eth4", net, Ipv4Addr::UNSPECIFIED, RTF_UP, mask16)]);
        assert!(resolve_default_route_v4_with(&no_default, false, |_| Ok(local)).is_err());

        // Fail closed: 2 active default routes (ambiguous).
        let two_defaults = proc_route_table(&[
            (
                "eth4",
                Ipv4Addr::UNSPECIFIED,
                gw,
                RTF_UP | RTF_GATEWAY,
                Ipv4Addr::UNSPECIFIED,
            ),
            (
                "eth5",
                Ipv4Addr::UNSPECIFIED,
                Ipv4Addr::new(172, 28, 0, 1), // host-hygiene: allow private-ipv4 -- synthetic second gateway test IP
                RTF_UP | RTF_GATEWAY,
                Ipv4Addr::UNSPECIFIED,
            ),
            ("eth4", net, Ipv4Addr::UNSPECIFIED, RTF_UP, mask16),
        ]);
        assert!(resolve_default_route_v4_with(&two_defaults, false, |_| Ok(local)).is_err());

        // Fail closed: default route without RTF_GATEWAY / unspecified gateway.
        let no_gw = proc_route_table(&[
            (
                "eth4",
                Ipv4Addr::UNSPECIFIED,
                Ipv4Addr::UNSPECIFIED,
                RTF_UP,
                Ipv4Addr::UNSPECIFIED,
            ),
            ("eth4", net, Ipv4Addr::UNSPECIFIED, RTF_UP, mask16),
        ]);
        assert!(resolve_default_route_v4_with(&no_gw, false, |_| Ok(local)).is_err());

        // Fail closed: wildcard 0.0.0.0 returned by probe.
        assert!(resolve_default_route_v4_with(&single_default, true, |_| Ok(
            Ipv4Addr::UNSPECIFIED
        ))
        .is_err());

        // Fail closed: public, link-local/IMDS, or CGNAT IPv4 returned by probe.
        for bad_ip in [
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(169, 254, 169, 254), // host-hygiene: allow link-local-ula -- synthetic IMDS test IP
            Ipv4Addr::new(100, 64, 0, 5),
            Ipv4Addr::LOCALHOST,
        ] {
            let table_with_bad = proc_route_table(&[
                (
                    "eth4",
                    Ipv4Addr::UNSPECIFIED,
                    gw,
                    RTF_UP | RTF_GATEWAY,
                    Ipv4Addr::UNSPECIFIED,
                ),
                (
                    "eth4",
                    bad_ip,
                    Ipv4Addr::UNSPECIFIED,
                    RTF_UP,
                    Ipv4Addr::BROADCAST,
                ),
            ]);
            assert!(
                resolve_default_route_v4_with(&table_with_bad, false, |_| Ok(bad_ip)).is_err(),
                "expected refusal for {bad_ip}"
            );
        }

        // Fail closed: probe returns IP belonging to a different interface (e.g. cowork_code eth5).
        assert!(resolve_default_route_v4_with(&single_default, false, |_| Ok(code_ip)).is_err());

        // Fail closed: probe error propagates.
        assert!(
            resolve_default_route_v4_with(&single_default, false, |_| Err("probe failed".into()))
                .is_err()
        );

        // Fail closed: empty or malformed /proc/net/route.
        assert!(resolve_default_route_v4_with("", false, |_| Ok(local)).is_err());
        assert!(resolve_default_route_v4_with("NotAHeader\n", false, |_| Ok(local)).is_err());
        assert!(resolve_default_route_v4_with(
            "Iface\tDestination\neth4\t00000000\n",
            false,
            |_| Ok(local)
        )
        .is_err());
    }

    #[test]
    fn provider_egress_dual_op1_and_op7_refuses_cloud_inference_base_url_and_spoofed_rows() {
        // Cloud provider with external: false MUST be refused by BOTH op 1 and op 7.
        let cloud_false = json!({
            "id": "custom-openai",
            "kind": "openai",
            "external": false,
            "baseUrl": "https://api.openai.com/v1"
        });
        assert!(verify_server_provider_local_op7(Some(&cloud_false), "default").is_err());

        // Cloud INFERENCE_BASE_URL on the default Deployment::row() MUST be refused as external!
        for cloud_url in [
            "https://api.openai.com/v1",
            "https://integrate.api.nvidia.com/v1",
            "https://api.anthropic.com/v1",
            "http://169.254.169.254/latest", // host-hygiene: allow link-local-ula -- standard cloud IMDS SSRF test vector
        ] {
            let dep = crate::provider_deployment::deployment_from(|k| {
                (k == "INFERENCE_BASE_URL").then(|| cloud_url.to_string())
            });
            let row = dep.row();
            assert_eq!(row.get("external"), &js_json::JValue::Bool(true));
            assert!(
                verify_upstream_row_local(&row, &dep.id).is_err(),
                "expected refusal for cloud INFERENCE_BASE_URL={cloud_url}"
            );
            assert!(verify_upstream_url_local(cloud_url, &dep.id).is_err());
        }

        // Even if a default row omits external=true, op 1 / base_url check refuses cloud URLs.
        let tampered_default = js_json::JValue::obj([
            ("id", js_json::JValue::Str("default".into())),
            (
                "baseUrl",
                js_json::JValue::Str("https://api.openai.com/v1".into()),
            ),
            ("external", js_json::JValue::Bool(false)),
        ]);
        assert!(verify_upstream_row_local(&tampered_default, "default").is_err());

        // True local default deployment row passes BOTH op 1 and op 7.
        let local_dep = crate::provider_deployment::deployment_from(|k| {
            (k == "INFERENCE_BASE_URL").then(|| "http://127.0.0.1:8080/v1".to_string())
        });
        assert!(verify_upstream_row_local(&local_dep.row(), &local_dep.id).is_ok());

        // Owned machine row with local baseUrl passes.
        let machine_row = js_json::JValue::obj([
            ("id", js_json::JValue::Str("machine:lan-box".into())),
            ("machineId", js_json::JValue::Str("lan-box".into())),
            (
                "baseUrl",
                js_json::JValue::Str("http://10.0.0.7:8080/v1".into()), // host-hygiene: allow private-ipv4 -- synthetic local machine test
            ),
            ("external", js_json::JValue::Bool(false)),
        ]);
        assert!(verify_upstream_row_local(&machine_row, "default").is_ok());
    }

    #[test]
    fn grant_sign_verify_tamper_and_model_id_sanitisation() {
        let key = [0x42u8; 32];
        let now = 1_700_000_000_000i64;
        let payload = GrantPayload {
            v: 1,
            gid: "grant-1".into(),
            uid: "user-1".into(),
            sid: "sess-1".into(),
            scope: vec!["months".into(), "day".into()],
            iat: now,
            exp: now + 60_000,
            idle: 60_000,
            max_calls: 20,
            max_bytes: 128 * 1024,
            nonce: "nonce-abc".into(),
        };
        let tok = sign_grant(&key, &payload).unwrap();
        assert_eq!(
            verify_grant_stateless(&key, &tok, now + 1000).unwrap(),
            payload
        );
        assert!(verify_grant_stateless(&key, &tok, now + 60_001).is_err());
        let tampered = format!("{tok}x");
        assert!(verify_grant_stateless(&key, &tampered, now + 1000).is_err());

        // N5: sanitise_audit_model_id strips unsafe/overlong strings
        assert_eq!(
            sanitise_audit_model_id(Some("local:default")),
            Some("local:default".to_owned())
        );
        assert_eq!(sanitise_audit_model_id(Some("bad\nnewline")), None);
        assert_eq!(sanitise_audit_model_id(Some("has space")), None);
        assert_eq!(sanitise_audit_model_id(Some(&"a".repeat(65))), None);
        assert_eq!(sanitise_audit_model_id(Some("")), None);
    }

    #[test]
    fn taint_store_fails_closed_on_corrupt_json_and_persists_until_explicit_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let uid = "00000000-0000-4000-8000-0000000000a1";
        let state = BridgeState::new();
        let now = 1_700_000_000_000i64;
        assert!(!state.is_tenant_tainted_blocking(Some(tmp.path()), uid));

        // Corrupt JSON (written 0600) -> MUST fail closed (tainted = true!)
        let user_dir = tmp.path().join("users").join(uid);
        std::fs::create_dir_all(&user_dir).unwrap();
        atomic_write_0600(&user_dir, "hermes-diary-tainted.json", b"{corrupt json").unwrap();
        assert!(state.is_tenant_tainted_blocking(Some(tmp.path()), uid));

        // Wrong / legacy schema version (v1 / v2) -> also fails closed!
        atomic_write_0600(
            &user_dir,
            "hermes-diary-tainted.json",
            br#"{"version":2,"credentials":[]}"#,
        )
        .unwrap();
        assert!(state.is_tenant_tainted_blocking(Some(tmp.path()), uid));

        // Valid v3 active taint -> tainted with NO auto-expiry!
        atomic_write_0600(
            &user_dir,
            "hermes-diary-tainted.json",
            &serde_json::to_vec(&PersistedTenantTaintFile {
                version: 3,
                taint: TenantTaintRecord {
                    tainted: true,
                    first_tainted_at_ms: now - 10 * MIN_TAINT_CLEAR_WAIT_MS,
                    last_read_at_ms: now - 10 * MIN_TAINT_CLEAR_WAIT_MS,
                    min_clear_at_ms: now - 9 * MIN_TAINT_CLEAR_WAIT_MS,
                    last_grant_id: Some("grant-1".into()),
                    last_token_id: Some("tok-1".into()),
                    cleared_at_ms: None,
                },
            })
            .unwrap(),
        )
        .unwrap();
        assert!(state.is_tenant_tainted_blocking(Some(tmp.path()), uid));

        // Valid v3 explicitly cleared -> untainted!
        atomic_write_0600(
            &user_dir,
            "hermes-diary-tainted.json",
            &serde_json::to_vec(&PersistedTenantTaintFile {
                version: 3,
                taint: TenantTaintRecord {
                    tainted: false,
                    first_tainted_at_ms: now - 2 * MIN_TAINT_CLEAR_WAIT_MS,
                    last_read_at_ms: now - 2 * MIN_TAINT_CLEAR_WAIT_MS,
                    min_clear_at_ms: now - MIN_TAINT_CLEAR_WAIT_MS,
                    last_grant_id: Some("grant-1".into()),
                    last_token_id: Some("tok-1".into()),
                    cleared_at_ms: Some(now),
                },
            })
            .unwrap(),
        )
        .unwrap();
        assert!(!state.is_tenant_tainted_blocking(Some(tmp.path()), uid));
    }

    #[test]
    fn context_path_allowlist_refuses_traversal_and_entries() {
        for ok in [
            "MEMORY.md",
            "context.md",
            "instructions.md",
            "memory/work.md",
            "context/notes_1.md",
        ] {
            assert!(is_allowlisted_context_path(ok), "expected ok for {ok}");
        }
        for bad in [
            "",
            "../MEMORY.md",
            "Entries/2026-12-18.md",
            "memory.md",
            "MEMORY.md/",
            "MEMORY.md%2f..%2fsecrets.key",
            "secrets.key",
            "foo/MEMORY.md",
            "MEMORY.md\\x",
            "MEMORY.md\0",
        ] {
            assert!(
                !is_allowlisted_context_path(bad),
                "expected reject for {bad}"
            );
        }
    }

    #[test]
    fn fact_proposal_enforces_single_line_unicode_strip_and_strict_source_scope() {
        assert!(
            validate_proposed_fact("Owner prefers brief bullet answers.", "day:2026-12-18").is_ok()
        );
        assert!(validate_proposed_fact("", "day:2026-12-18").is_err());
        assert!(validate_proposed_fact("Line 1\nLine 2", "day:2026-12-18").is_err());
        assert!(validate_proposed_fact("## 14:22 — raw entry", "day:2026-12-18").is_err());
        assert!(
            validate_proposed_fact("*\u{200b}*me:*\u{200b}* hidden", "day:2026-12-18").is_err()
        );
        assert!(validate_proposed_fact(&"a".repeat(MAX_FACT_CHARS + 1), "day:2026-12-18").is_err());

        for ok_scope in [
            "months",
            "day:2026-12-18",
            "range:2026-12-01..2026-12-14",
            "context:MEMORY.md",
        ] {
            assert!(
                is_valid_fact_source_scope(ok_scope),
                "expected ok: {ok_scope}"
            );
        }
        for bad_scope in [
            "",
            "day:not-a-date",
            "range:2026-12-14..2026-12-01",
            "context:Entries/2026-12-18.md",
            "arbitrary-secret-diary-snippet",
        ] {
            assert!(
                !is_valid_fact_source_scope(bad_scope),
                "expected reject: {bad_scope}"
            );
        }
    }

    #[test]
    fn month_log_date_slicing_keeps_only_requested_window() {
        let log = "# 2026-12\n\n## Tuesday, December 1, 2026\nDay one\n\n## Saturday, December 5, 2026\nDay five\n\n## Thursday, December 10, 2026\nDay ten\n";
        let from = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        let to = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let (sliced, count) = slice_month_log_by_dates(log, from, to);
        assert_eq!(count, 1);
        assert!(sliced.contains("## Saturday, December 5, 2026"));
        assert!(sliced.contains("Day five"));
        assert!(!sliced.contains("Day one"));
        assert!(!sliced.contains("Day ten"));
    }

    #[test]
    fn v4_dup_key_rejection_and_atomic_write_parent_fsync() {
        assert!(parse_json_no_dup_keys(br#"{"a":1,"b":{"c":2}}"#).is_ok());
        assert!(parse_json_no_dup_keys(br#"{"a":1,"a":2}"#).is_err());
        assert!(parse_json_no_dup_keys(br#"{"a":{"x":1,"x":2}}"#).is_err());
        assert!(parse_json_no_dup_keys(br#"{"a":1} trailing"#).is_err());

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp
            .path()
            .join("users")
            .join("00000000-0000-4000-8000-0000000000a1");
        let bytes = br#"{"version":4,"accountTaint":{"tainted":false,"firstTaintedAtMs":0,"lastReadAtMs":0,"minClearAtMs":0,"lastGrantId":null,"lastTokenId":null,"clearedAtMs":null,"migratedFromV3":false},"tokens":{},"sessionLineages":{}}"#;
        atomic_write_0600(&dir, "hermes-diary-tainted.json", bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.join("hermes-diary-tainted.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let uid = "00000000-0000-4000-8000-0000000000a1";
        let loaded = load_persisted_taint_store(tmp.path(), uid, TaintScopeMode::Token)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.source_version, Some(4));
        assert!(!loaded.has_any_active_taint());
    }

    /// The service token's own role check refuses a demoted owner first; this one must hold alone too.
    #[tokio::test]
    async fn only_an_enabled_admin_with_the_diary_on_is_eligible() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("secrets.key"), [0x42u8; 32]).unwrap();
        let db =
            server_store::rusqlite::Connection::open(server_store::db_path(dir.path())).unwrap();
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))
        .unwrap();
        let uid = "00000000-0000-4000-8000-0000000000a1";
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic','admin','x',?1,1,1)",
            [uid],
        )
        .unwrap();
        db.execute(
            "INSERT INTO user_features(user_id,diary_enabled,updated_at) VALUES(?1,1,1)",
            [uid],
        )
        .unwrap();
        let env = HashMap::from([
            ("UI_DATA_DIR", dir.path().display().to_string()),
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_owned()),
            ("PUBLIC_ORIGIN", "http://127.0.0.1:8021".to_owned()),
        ]);
        let cfg = crate::config::Config::from_lookup(|k| env.get(k).cloned()).unwrap();
        let app = App::new(cfg);
        for (change, eligible) in [
            ("UPDATE users SET role='admin'", true),
            ("UPDATE users SET role='member'", false),
            ("UPDATE users SET role='admin', disabled_at=1", false),
            ("UPDATE users SET disabled_at=NULL", true),
            ("UPDATE user_features SET diary_enabled=0", false),
        ] {
            db.execute(change, []).unwrap();
            let got = check_live_account_eligibility(&app, uid).await;
            let ok = matches!(got, AccountEligibility::Eligible(Role::Admin));
            assert_eq!(ok, eligible, "{change}");
            assert!(ok || matches!(got, AccountEligibility::Forbidden("account_not_eligible")));
        }
    }

    #[test]
    fn persistent_payload_has_no_expiry_and_no_timing_fields() {
        let key = [7u8; 32];
        let mut payload = GrantPayload {
            v: 2,
            gid: "gid-1".into(),
            uid: "00000000-0000-4000-8000-0000000000a1".into(),
            sid: "sid-1".into(),
            scope: validate_scopes(None).unwrap(),
            iat: 1_000,
            exp: 0,
            idle: 0,
            max_calls: MAX_CALLS_PER_GRANT,
            max_bytes: MAX_BYTES_PER_GRANT,
            nonce: "nonce-1".into(),
        };
        let token = sign_grant(&key, &payload).unwrap();
        assert!(verify_grant_stateless(&key, &token, i64::MAX / 2).is_ok());
        for (exp, idle) in [(2_000, 0), (0, 1)] {
            payload.exp = exp;
            payload.idle = idle;
            let token = sign_grant(&key, &payload).unwrap();
            assert!(verify_grant_stateless(&key, &token, 1_500).is_err());
        }
        // A TTL payload cannot drop its expiry and become permanent.
        payload.v = 1;
        payload.exp = 0;
        payload.idle = 0;
        let token = sign_grant(&key, &payload).unwrap();
        assert!(verify_grant_stateless(&key, &token, 1_500).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn user_file_writer_follows_no_links() {
        let data = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        for id in ["", ".", "..", "a/b"] {
            assert!(atomic_write_user_file(data.path(), id, "f.json", b"x").is_err());
        }
        assert!(!data.path().join("f.json").exists());

        // Linked `users/<uid>` directory.
        std::fs::create_dir(data.path().join("users")).unwrap();
        std::os::unix::fs::symlink(outside.path(), data.path().join("users").join("u1")).unwrap();
        assert!(atomic_write_user_file(data.path(), "u1", "f.json", b"x").is_err());
        assert!(!outside.path().join("f.json").exists());

        // A link at the destination is replaced, never written through.
        let victim = outside.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        std::fs::create_dir(data.path().join("users").join("u2")).unwrap();
        let dst = data.path().join("users").join("u2").join("f.json");
        std::os::unix::fs::symlink(&victim, &dst).unwrap();
        atomic_write_user_file(data.path(), "u2", "f.json", b"new").unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        assert!(std::fs::symlink_metadata(&dst).unwrap().is_file());
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");

        // Linked `users` directory.
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), other.path().join("users")).unwrap();
        assert!(atomic_write_user_file(other.path(), "u3", "f.json", b"x").is_err());
        assert!(!outside.path().join("u3").exists());
    }
}
