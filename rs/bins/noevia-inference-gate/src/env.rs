//! The gate's configuration from `GATE_*` / `INFERENCE_GATE_*` environment variables. Every value
//! is bounded; an invalid one is an error naming the variable (never its value, which may be a
//! secret).
//!
//! The peer EOF/RST watcher flag (`INFERENCE_GATE_EOF_WATCH_MS`) accepts only exact `"0"`, `""`,
//! or unset (OFF), or an exact ASCII integer in `50..=500` ms (ON) with no whitespace, sign, or
//! leading zeros; any other value fails closed with exit code 2 before listening.
//!
//! The four strict persistence/prefix boolean flags (`INFERENCE_GATE_EMIT_NO_PERSIST`,
//! `INFERENCE_GATE_LANE_SLOT_AFFINITY`, `INFERENCE_GATE_RESERVE_USER_SLOT`,
//! `INFERENCE_GATE_LOG_CACHE_STATS`) accept only exact `"1"` (ON), or unset/`""`/`"0"` (OFF), and so
//! does `INFERENCE_GATE_LIVE_STATUS`.
//! Any other value — including whitespace, legacy truthy/falsy words, or non-UTF-8 bytes — is a
//! startup error naming the flag, fixed reason enum, and byte length (exit code 2 before
//! listening).

use crate::GateConfig;
use inference_admission::{Config, Priority, QueuePolicy};
use std::ffi::{OsStr, OsString};
use std::net::SocketAddr;
use std::time::Duration;

const MIB: u64 = 1024 * 1024;

/// Content-free startup notice written when `INFERENCE_GATE_LANE_SLOT_MAP` is configured while
/// `INFERENCE_GATE_LANE_SLOT_AFFINITY` is OFF.
pub const LANE_SLOT_MAP_IGNORED_LINE: &str =
    "noevia-inference-gate: lane_slot_map_ignored_affinity_off";

/// Fixed reason enum emitted when a strict persistence/prefix boolean env flag is rejected.
/// Only this enum and the byte length are emitted — never the raw env value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrictBoolRejectReason {
    /// Value has leading or trailing whitespace (including whitespace-only strings).
    Whitespace,
    /// Legacy truthy word (`true`, `yes`, `on`, ASCII case-insensitive).
    LegacyTruthy,
    /// Legacy falsy word (`false`, `no`, `off`, ASCII case-insensitive).
    LegacyFalsy,
    /// Any other non-empty unrecognized UTF-8 value.
    Invalid,
    /// Value contains non-UTF-8 bytes.
    NonUtf8,
}

impl StrictBoolRejectReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Whitespace => "whitespace",
            Self::LegacyTruthy => "legacy_truthy",
            Self::LegacyFalsy => "legacy_falsy",
            Self::Invalid => "invalid",
            Self::NonUtf8 => "non_utf8",
        }
    }
}

/// Content-free startup error returned when a strict boolean env flag has an invalid value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StrictBoolRejection {
    pub flag: &'static str,
    pub reason: StrictBoolRejectReason,
    pub value_len: usize,
}

impl StrictBoolRejection {
    /// Formats a content-free error message containing only the flag name, fixed reason enum, and
    /// byte length (never the raw env value).
    pub fn error_message(&self) -> String {
        format!(
            "flag_invalid flag={} reason={} len={}",
            self.flag,
            self.reason.as_str(),
            self.value_len
        )
    }
}

impl std::fmt::Display for StrictBoolRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error_message())
    }
}

impl std::error::Error for StrictBoolRejection {}

/// Parses a strict persistence/prefix boolean environment variable without trimming.
///
/// Exactly `"1"` enables (`Ok(true)`). Unset, `""`, and `"0"` disable silently (`Ok(false)`).
/// Every other value (including `"true"`, `"yes"`, `"on"`, `" 1"`, `"1 "`) returns a content-free
/// [`StrictBoolRejection`] error so a typo can never silently downgrade a safety flag.
pub fn parse_strict_bool_env(
    name: &'static str,
    raw: Option<&str>,
) -> Result<bool, StrictBoolRejection> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(other) => {
            let reason = if other.trim() != other {
                StrictBoolRejectReason::Whitespace
            } else if other.eq_ignore_ascii_case("true")
                || other.eq_ignore_ascii_case("yes")
                || other.eq_ignore_ascii_case("on")
            {
                StrictBoolRejectReason::LegacyTruthy
            } else if other.eq_ignore_ascii_case("false")
                || other.eq_ignore_ascii_case("no")
                || other.eq_ignore_ascii_case("off")
            {
                StrictBoolRejectReason::LegacyFalsy
            } else {
                StrictBoolRejectReason::Invalid
            };
            Err(StrictBoolRejection {
                flag: name,
                reason,
                value_len: other.len(),
            })
        }
    }
}

/// Parses a strict persistence/prefix boolean environment variable from an [`OsStr`] without
/// trimming. Non-UTF-8 byte sequences return [`StrictBoolRejectReason::NonUtf8`] with the raw
/// encoded byte length and never expose the bytes.
pub fn parse_strict_bool_env_os(
    name: &'static str,
    raw: Option<&OsStr>,
) -> Result<bool, StrictBoolRejection> {
    match raw {
        None => Ok(false),
        Some(os) => match os.to_str() {
            Some(s) => parse_strict_bool_env(name, Some(s)),
            None => Err(StrictBoolRejection {
                flag: name,
                reason: StrictBoolRejectReason::NonUtf8,
                value_len: os.as_encoded_bytes().len(),
            }),
        },
    }
}

/// Strict env flag name controlling the peer EOF/RST watcher poll interval (ms). `0` = disabled.
pub const EOF_WATCH_MS_FLAG: &str = "INFERENCE_GATE_EOF_WATCH_MS";
/// Optional pinned brain model ID (A97 G1/G3). Empty/unset = disabled (0 behavior change).
pub const PINNED_MODEL_ENV: &str = "INFERENCE_GATE_PINNED_MODEL";
/// Minimum enabled poll interval in milliseconds for [`EOF_WATCH_MS_FLAG`].
pub const EOF_WATCH_MIN_MS: u64 = 50;
/// Maximum enabled poll interval in milliseconds for [`EOF_WATCH_MS_FLAG`].
pub const EOF_WATCH_MAX_MS: u64 = 500;

/// Fixed reason enum emitted when a strict bounded unsigned-integer env flag is rejected.
/// Only this enum and the byte length are emitted — never the raw env value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrictUintRejectReason {
    /// Value has leading or trailing whitespace (including whitespace-only strings).
    Whitespace,
    /// Value is not an exact canonical unsigned ASCII integer (signs, leading zeros, non-digits,
    /// overflow).
    Invalid,
    /// Value is an integer outside the allowed range (`0` or `min..=max`).
    OutOfRange,
    /// Value contains non-UTF-8 bytes.
    NonUtf8,
}

impl StrictUintRejectReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Whitespace => "whitespace",
            Self::Invalid => "invalid",
            Self::OutOfRange => "out_of_range",
            Self::NonUtf8 => "non_utf8",
        }
    }
}

/// Content-free startup error returned when a strict bounded unsigned-integer env flag is invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StrictUintRejection {
    pub flag: &'static str,
    pub reason: StrictUintRejectReason,
    pub value_len: usize,
}

impl StrictUintRejection {
    /// Formats a content-free error message containing only the flag name, fixed reason enum, and
    /// byte length (never the raw env value).
    pub fn error_message(&self) -> String {
        format!(
            "flag_invalid flag={} reason={} len={}",
            self.flag,
            self.reason.as_str(),
            self.value_len
        )
    }
}

impl std::fmt::Display for StrictUintRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error_message())
    }
}

impl std::error::Error for StrictUintRejection {}

/// Parses a strict optional unsigned-integer env flag without trimming.
///
/// Unset, `""`, and `"0"` disable (`Ok(0)`). Any other value must consist strictly of ASCII digits
/// with no leading zero, no sign, and no whitespace, and fall within `min..=max`.
pub fn parse_strict_bounded_u64_env(
    name: &'static str,
    raw: Option<&str>,
    min: u64,
    max: u64,
) -> Result<u64, StrictUintRejection> {
    match raw {
        None | Some("") | Some("0") => Ok(0),
        Some(other) => {
            let reason = if other.trim() != other {
                StrictUintRejectReason::Whitespace
            } else if !other.bytes().all(|b| b.is_ascii_digit()) || other.starts_with('0') {
                StrictUintRejectReason::Invalid
            } else {
                match other.parse::<u64>() {
                    Ok(n) if (min..=max).contains(&n) => return Ok(n),
                    Ok(_) => StrictUintRejectReason::OutOfRange,
                    Err(_) => StrictUintRejectReason::Invalid,
                }
            };
            Err(StrictUintRejection {
                flag: name,
                reason,
                value_len: other.len(),
            })
        }
    }
}

/// Parses a strict optional unsigned-integer env flag from an [`OsStr`] without trimming.
pub fn parse_strict_bounded_u64_env_os(
    name: &'static str,
    raw: Option<&OsStr>,
    min: u64,
    max: u64,
) -> Result<u64, StrictUintRejection> {
    match raw {
        None => Ok(0),
        Some(os) => match os.to_str() {
            Some(s) => parse_strict_bounded_u64_env(name, Some(s), min, max),
            None => Err(StrictUintRejection {
                flag: name,
                reason: StrictUintRejectReason::NonUtf8,
                value_len: os.as_encoded_bytes().len(),
            }),
        },
    }
}

/// Reads the configuration through `get` (UTF-8 convenience wrapper over [`from_env_os`]).
pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<GateConfig, String> {
    from_env_os(|key| get(key).map(OsString::from))
}

/// Reads the configuration through `get` (the process environment via [`std::env::var_os`] in
/// production), writing any content-free startup notice to `stderr`.
pub fn from_env_os(get: impl Fn(&str) -> Option<OsString>) -> Result<GateConfig, String> {
    from_env_os_with_writer(get, &mut std::io::stderr())
}

/// Reads the configuration through `get`, writing any content-free startup notice (such as
/// [`LANE_SLOT_MAP_IGNORED_LINE`]) to `err_out`.
pub fn from_env_os_with_writer(
    get: impl Fn(&str) -> Option<OsString>,
    err_out: &mut impl std::io::Write,
) -> Result<GateConfig, String> {
    let strict_bool = |name: &'static str| -> Result<bool, String> {
        let raw = get(name);
        parse_strict_bool_env_os(name, raw.as_deref()).map_err(|rej| rej.error_message())
    };
    let read = |key: &str| {
        get(key)
            .and_then(|v| v.into_string().ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let listen: SocketAddr = read("GATE_LISTEN")
        .unwrap_or_else(|| "0.0.0.0:8080".into())
        .parse()
        .map_err(|_| "GATE_LISTEN must be an address:port".to_owned())?;
    let upstream =
        read("GATE_UPSTREAM").ok_or("GATE_UPSTREAM is required (the router's base URL)")?;
    let upstream = crate::upstream_base(&upstream)
        .ok_or("GATE_UPSTREAM must be http://host:port with no path, query or credentials")?;
    let admin_token = match read("GATE_ADMIN_TOKEN") {
        None => None,
        Some(token) => {
            if token.len() < 16
                || token.len() > 256
                || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
            {
                return Err("GATE_ADMIN_TOKEN must be 16 to 256 printable characters".into());
            }
            Some(token)
        }
    };
    let identity_key = match read("INFERENCE_GATE_IDENTITY_KEY_FILE") {
        None => None,
        Some(path) => {
            let ok = path.len() <= 4096
                && std::path::Path::new(&path).is_absolute()
                && !path.bytes().any(|b| b < 0x20 || b == 0x7f);
            if !ok {
                return Err(
                    "INFERENCE_GATE_IDENTITY_KEY_FILE must be an absolute file path".into(),
                );
            }
            let key = crate::identity::IdentityKey::from_file(std::path::Path::new(&path))
                .map_err(|why| format!("INFERENCE_GATE_IDENTITY_KEY_FILE: {why}"))?;
            Some(std::sync::Arc::new(key))
        }
    };
    let agent_status_file = match read("GATE_AGENT_STATUS_FILE") {
        None => None,
        Some(path) => {
            let ok = path.len() <= 4096
                && std::path::Path::new(&path).is_absolute()
                && !path.bytes().any(|b| b < 0x20 || b == 0x7f);
            if !ok {
                return Err("GATE_AGENT_STATUS_FILE must be an absolute file path".into());
            }
            Some(std::path::PathBuf::from(path))
        }
    };
    let scheduled_wake = {
        let token = read("INFERENCE_GATE_SCHEDULED_WAKE_TOKEN");
        let model = read("INFERENCE_GATE_SCHEDULED_WAKE_MODEL");
        let claims = read("INFERENCE_GATE_SCHEDULED_WAKE_CLAIMS_FILE");
        match (token, model, claims) {
            (None, None, None) => None,
            (Some(token), Some(model), Some(claims)) => {
                if !(16..=256).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic())
                {
                    return Err("INFERENCE_GATE_SCHEDULED_WAKE_TOKEN must be 16 to 256 printable characters".into());
                }
                for other in [
                    "GATE_ADMIN_TOKEN",
                    "INFERENCE_GATE_USER_TOKEN",
                    "INFERENCE_GATE_AGENT_TOKEN",
                    "INFERENCE_GATE_HERMES_AGENT_TOKEN",
                ] {
                    if read(other).as_deref() == Some(token.as_str()) {
                        return Err(format!(
                            "INFERENCE_GATE_SCHEDULED_WAKE_TOKEN must differ from {other}"
                        ));
                    }
                }
                if !inference_admission::config::valid_model_id(&model) {
                    return Err("INFERENCE_GATE_SCHEDULED_WAKE_MODEL must be a model name".into());
                }
                if claims.len() > 4096
                    || !std::path::Path::new(&claims).is_absolute()
                    || claims.bytes().any(|b| b < 0x20 || b == 0x7f)
                {
                    return Err("INFERENCE_GATE_SCHEDULED_WAKE_CLAIMS_FILE must be an absolute file path".into());
                }
                Some(crate::scheduled_wake::ScheduledWake {
                    token,
                    model,
                    claims_file: claims.into(),
                    timeout: Duration::from_secs(300),
                    last_round: crate::scheduled_wake::LastRound::default(),
                    clear: crate::clear_kept::ClearKept::default(),
                })
            }
            _ => return Err("INFERENCE_GATE_SCHEDULED_WAKE_TOKEN, INFERENCE_GATE_SCHEDULED_WAKE_MODEL and INFERENCE_GATE_SCHEDULED_WAKE_CLAIMS_FILE go together".into()),
        }
    };
    if let Some(slots) = read("GATE_CHAT_SLOTS") {
        if slots != "1" {
            return Err("GATE_CHAT_SLOTS: only one chat slot is supported".into());
        }
    }
    let seconds = |key: &str, default: u64, max: u64| -> Result<u64, String> {
        match read(key) {
            None => Ok(default),
            Some(v) => match v.parse::<u64>() {
                Ok(n) if n >= 1 && n <= max => Ok(n),
                _ => Err(format!("{key} must be a whole number from 1 to {max}")),
            },
        }
    };
    let count = |key: &str, default: u64, max: u64| seconds(key, default, max);
    let models = |key: &str| -> std::collections::BTreeSet<String> {
        read(key)
            .map(|v| {
                v.split(',')
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let exempt = models("GATE_EXEMPT_MODELS");
    let not_chat = models("INFERENCE_GATE_NON_CHAT_MODELS");
    let pinned_model = match get(PINNED_MODEL_ENV) {
        None => None,
        Some(os) => {
            let Some(s) = os.to_str() else {
                return Err("INFERENCE_GATE_PINNED_MODEL must be valid UTF-8".into());
            };
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else if !inference_admission::config::valid_model_id(trimmed) {
                return Err("INFERENCE_GATE_PINNED_MODEL must be a valid model name".into());
            } else if not_chat.contains(trimmed) || exempt.contains(trimmed) {
                return Err(
                    "INFERENCE_GATE_PINNED_MODEL must not be listed in GATE_EXEMPT_MODELS or INFERENCE_GATE_NON_CHAT_MODELS"
                        .into(),
                );
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    let grace = match read("GATE_RESIDENCY_GRACE_SECONDS") {
        None => 20,
        Some(v) => v
            .parse::<u64>()
            .ok()
            .filter(|n| *n <= 3600)
            .ok_or("GATE_RESIDENCY_GRACE_SECONDS must be a whole number from 0 to 3600")?,
    };
    let owner_hold = match read("GATE_OWNER_HOLD_SECONDS") {
        None => 120,
        Some(v) => v
            .parse::<u64>()
            .ok()
            .filter(|n| *n <= 3600)
            .ok_or("GATE_OWNER_HOLD_SECONDS must be a whole number from 0 to 3600")?,
    };
    let mut hold_exempt_clients: Vec<String> = Vec::new();
    for name in read("GATE_OWNER_HOLD_EXEMPT_CLIENTS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        // `relay` is what the gate calls a client that gives no name.
        if !crate::valid_client_label(name) || name == "relay" || hold_exempt_clients.len() >= 16 {
            return Err(
                "GATE_OWNER_HOLD_EXEMPT_CLIENTS must be at most 16 client names of 1 to 24 characters a-z, 0-9 or -, and not relay"
                    .into(),
            );
        }
        if !hold_exempt_clients.iter().any(|n| n == name) {
            hold_exempt_clients.push(name.to_owned());
        }
    }
    let session_hold_ms = seconds("GATE_SESSION_HOLD_SECONDS", 120, 3600)? * 1000;
    // A detached generation counts for its slot while its hold lives; the lookup that ends the
    // hold runs every SESSION_CHECK_SECONDS, so a shorter hold could run out under a generation
    // that still runs.
    if session_hold_ms < 2 * crate::SESSION_CHECK_SECONDS * 1000 {
        return Err(format!(
            "GATE_SESSION_HOLD_SECONDS must be at least {} (twice the {} s session lookup)",
            2 * crate::SESSION_CHECK_SECONDS,
            crate::SESSION_CHECK_SECONDS
        ));
    }
    let admission = Config {
        exempt,
        not_chat: not_chat.clone(),
        pinned_model,
        max_waiters: usize::try_from(count("GATE_MAX_WAITERS", 64, 10_000)?).unwrap_or(64),
        max_leases: usize::try_from(count("GATE_MAX_LEASES", 64, 10_000)?).unwrap_or(64),
        max_wait_ms: seconds("GATE_MAX_WAIT_SECONDS", 600, 3600)? * 1000,
        fair_hold_ms: seconds("GATE_FAIR_HOLD_SECONDS", 60, 3600)? * 1000,
        residency_grace_ms: grace * 1000,
        lease_idle_ms: seconds("GATE_LEASE_IDLE_SECONDS", 30, 3600)? * 1000,
        lease_hard_ms: seconds("GATE_LEASE_HARD_SECONDS", 1800, 86_400)? * 1000,
        unload_timeout_ms: seconds("GATE_UNLOAD_TIMEOUT_SECONDS", 45, 3600)? * 1000,
        router_down_grace_ms: seconds("GATE_ROUTER_DOWN_GRACE_SECONDS", 30, 3600)? * 1000,
        session_hold_ms,
        owner_hold_ms: owner_hold * 1000,
    };
    admission
        .validate()
        .map_err(|e| format!("gate limits: {e}"))?;
    let max_body_bytes = count("GATE_MAX_BODY_BYTES", 64 * MIB, 1024 * MIB)?;
    let max_buffered_bytes = count("GATE_MAX_BUFFERED_BYTES", 256 * MIB, 8 * 1024 * MIB)?;
    // Waiting requests may hold at most half of the buffer (counted in KiB, each body rounded up;
    // lib.rs admit_request): below twice the body limit, a body near the limit could never queue
    // and would always be refused as gate_busy (noevia#2133 item 5).
    if max_buffered_bytes.div_ceil(1024) / 2 < max_body_bytes.div_ceil(1024) {
        return Err(
            "GATE_MAX_BUFFERED_BYTES must be at least twice GATE_MAX_BODY_BYTES (waiting requests may hold half of it)"
                .into(),
        );
    }
    let default_class = match read("INFERENCE_GATE_DEFAULT_CLASS") {
        None => Priority::Background,
        Some(word) => Priority::parse(&word)
            .ok_or("INFERENCE_GATE_DEFAULT_CLASS must be exactly user, agent or background")?,
    };
    let lane_token = |name: &str| -> Result<Option<String>, String> {
        match read(name) {
            None => Ok(None),
            Some(token) => {
                if token.len() < 16
                    || token.len() > 256
                    || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
                {
                    return Err(format!("{name} must be 16 to 256 printable characters"));
                }
                Ok(Some(token))
            }
        }
    };
    let user_token = lane_token("INFERENCE_GATE_USER_TOKEN")?;
    let agent_token = lane_token("INFERENCE_GATE_AGENT_TOKEN")?;
    let hermes_agent_token = lane_token("INFERENCE_GATE_HERMES_AGENT_TOKEN")?;
    let require_token = match read("INFERENCE_GATE_REQUIRE_TOKEN") {
        None => false,
        Some(v) => match v.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => return Err("INFERENCE_GATE_REQUIRE_TOKEN must be 1/true or 0/false".into()),
        },
    };
    // Every credential is its own secret. One value for two of them would let the holder of one
    // use the other: an agent the user lane, any lane the admin surface (sent as the admin
    // header); and the Hermes instance could no longer be revoked, or told apart, alone. The
    // error names the variables, never the value.
    let secrets = [
        ("GATE_ADMIN_TOKEN", admin_token.as_deref()),
        ("INFERENCE_GATE_USER_TOKEN", user_token.as_deref()),
        ("INFERENCE_GATE_AGENT_TOKEN", agent_token.as_deref()),
        (
            "INFERENCE_GATE_HERMES_AGENT_TOKEN",
            hermes_agent_token.as_deref(),
        ),
    ];
    for (i, (a, x)) in secrets.iter().enumerate() {
        for (b, y) in secrets.iter().skip(i + 1) {
            if x.is_some() && x == y {
                return Err(format!("{a} and {b} must be different secrets"));
            }
        }
    }
    let slots = match read("INFERENCE_GATE_SLOTS") {
        None => 0,
        Some(v) => v
            .parse::<usize>()
            .ok()
            .filter(|n| *n <= 64)
            .ok_or("INFERENCE_GATE_SLOTS must be a whole number from 0 (no limit) to 64")?,
    };
    // A waiter is promoted one class per this long, so background reaches the user class after
    // twice it: that must come before the wait limit ends it, or background could starve forever.
    // Worked out in milliseconds, so a 2 s wait limit gives 500 ms, not zero.
    let max_background_wait_ms = match read("INFERENCE_GATE_MAX_BACKGROUND_WAIT_S") {
        None => (admission.max_wait_ms / 4).max(1),
        Some(_) => seconds("INFERENCE_GATE_MAX_BACKGROUND_WAIT_S", 1, 86_400)? * 1000,
    };
    if max_background_wait_ms.saturating_mul(2) >= admission.max_wait_ms {
        return Err(
            "INFERENCE_GATE_MAX_BACKGROUND_WAIT_S must be less than half of GATE_MAX_WAIT_SECONDS"
                .into(),
        );
    }
    let parse_bool_env = |name: &str, default: bool| -> Result<bool, String> {
        match read(name) {
            None => Ok(default),
            Some(v) => match v.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Ok(true),
                "0" | "false" | "no" | "off" => Ok(false),
                _ => Err(format!("{name} must be a boolean (0/1/true/false)")),
            },
        }
    };
    // Opt-in (default false): reserve 1 slot for `Priority::User` when active model total_slots >= 2.
    let reserve_user_slot = strict_bool("INFERENCE_GATE_RESERVE_USER_SLOT")?;
    let policy = QueuePolicy {
        slots,
        max_background_wait_ms,
        reserve_user_slot,
    };
    // Explicit opt-in default (false) so existing deployments without lane tokens wired on every
    // user-facing caller are not broken on upgrade.
    let automated_no_load = parse_bool_env("INFERENCE_GATE_AUTOMATED_NO_LOAD", false)?;
    let active_model_alias = match read("INFERENCE_GATE_ACTIVE_MODEL_ALIAS") {
        None => None,
        Some(v) if v.trim().is_empty() => None,
        Some(v) if inference_admission::config::valid_model_id(v.trim()) => {
            let alias = v.trim().to_owned();
            // An embedding model in the listing often looks just like a chat model, so the alias
            // needs to be told which ones to leave out.
            if not_chat.is_empty() {
                return Err(
                    "INFERENCE_GATE_ACTIVE_MODEL_ALIAS needs INFERENCE_GATE_NON_CHAT_MODELS (the embedding and reranking models)"
                        .into(),
                );
            }
            if not_chat.contains(&alias) || admission.exempt.contains(&alias) {
                return Err(
                    "INFERENCE_GATE_ACTIVE_MODEL_ALIAS must not be the name of a real model".into(),
                );
            }
            if admission.pinned_model.as_deref() == Some(alias.as_str()) {
                return Err(
                    "INFERENCE_GATE_PINNED_MODEL must not equal INFERENCE_GATE_ACTIVE_MODEL_ALIAS"
                        .into(),
                );
            }
            Some(alias)
        }
        Some(_) => return Err("INFERENCE_GATE_ACTIVE_MODEL_ALIAS must be a model name".into()),
    };
    let low_reasoning_budget_tokens = match read("GATE_LOW_REASONING_BUDGET_TOKENS") {
        None => None,
        Some(v) => match v.parse::<u32>() {
            Ok(0) => None,
            Ok(n) if (1..=8192).contains(&n) => Some(n),
            _ => {
                return Err(
                    "GATE_LOW_REASONING_BUDGET_TOKENS must be a whole number from 0 to 8192".into(),
                )
            }
        },
    };
    let low_reasoning_budget_models: std::collections::HashSet<String> =
        match read("GATE_LOW_REASONING_BUDGET_MODELS") {
            None => std::collections::HashSet::new(),
            Some(v) => {
                let mut set = std::collections::HashSet::new();
                for item in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    if !inference_admission::config::valid_model_id(item) {
                        return Err(format!(
                            "GATE_LOW_REASONING_BUDGET_MODELS contains invalid model id {item:?}"
                        ));
                    }
                    set.insert(item.to_owned());
                }
                set
            }
        };
    let hermes_preserve_reasoning = parse_bool_env("GATE_HERMES_PRESERVE_REASONING", true)?;
    let bounded_u64 = |key: &str, default: u64, min: u64, max: u64| -> Result<u64, String> {
        match read(key) {
            None => Ok(default),
            Some(v) => match v.parse::<u64>() {
                Ok(n) if n >= min && n <= max => Ok(n),
                _ => Err(format!("{key} must be a whole number from {min} to {max}")),
            },
        }
    };
    // Default-OFF (0 = disabled): only active when explicitly opted in.
    let user_queued_decode_budget_secs =
        bounded_u64("INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_SECS", 0, 0, 3600)?;
    let user_queued_decode_budget_tokens = bounded_u64(
        "INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_TOKENS",
        128,
        1,
        65_536,
    )?;
    let user_queued_tool_grace_secs =
        bounded_u64("INFERENCE_GATE_USER_QUEUED_TOOL_GRACE_SECS", 3, 0, 60)?;
    let lane_slot_affinity = strict_bool("INFERENCE_GATE_LANE_SLOT_AFFINITY")?;
    let mut lane_slot_map_ignored = false;
    let lane_slot_map = if lane_slot_affinity {
        let map = match read("INFERENCE_GATE_LANE_SLOT_MAP") {
            None => crate::prefill_policy::LaneSlotMap::default_map(),
            Some(raw) => crate::prefill_policy::LaneSlotMap::parse(&raw, slots)?,
        };
        if reserve_user_slot {
            map.validate_no_reserved_collision()?;
        }
        map
    } else {
        if let Some(raw_map) = get("INFERENCE_GATE_LANE_SLOT_MAP") {
            let configured = match raw_map.to_str() {
                Some(s) => !s.trim().is_empty(),
                None => !raw_map.as_encoded_bytes().is_empty(),
            };
            if configured {
                lane_slot_map_ignored = true;
            }
        }
        crate::prefill_policy::LaneSlotMap::default_map()
    };
    let log_cache_stats = strict_bool("INFERENCE_GATE_LOG_CACHE_STATS")?;
    let emit_no_persist = strict_bool("INFERENCE_GATE_EMIT_NO_PERSIST")?;
    let live_status = strict_bool("INFERENCE_GATE_LIVE_STATUS")?.then(Default::default);
    let eof_watch_ms = {
        let raw = get(EOF_WATCH_MS_FLAG);
        parse_strict_bounded_u64_env_os(
            EOF_WATCH_MS_FLAG,
            raw.as_deref(),
            EOF_WATCH_MIN_MS,
            EOF_WATCH_MAX_MS,
        )
        .map_err(|rej| rej.error_message())?
    };
    let cfg = GateConfig {
        listen,
        upstream,
        admin_token,
        agent_status_file,
        scheduled_wake,
        live_status,
        identity_key,
        admission,
        max_body_bytes: usize::try_from(max_body_bytes)
            .map_err(|_| "GATE_MAX_BODY_BYTES is too large")?,
        max_buffered_bytes: usize::try_from(max_buffered_bytes)
            .map_err(|_| "GATE_MAX_BUFFERED_BYTES is too large")?,
        body_timeout: Duration::from_secs(seconds("GATE_BODY_TIMEOUT_SECONDS", 60, 3600)?),
        header_timeout: Duration::from_secs(seconds(
            "GATE_UPSTREAM_HEADER_TIMEOUT_SECONDS",
            900,
            3600,
        )?),
        header_read_timeout: Duration::from_secs(seconds(
            "GATE_HEADER_READ_TIMEOUT_SECONDS",
            30,
            3600,
        )?),
        max_connections: usize::try_from(count("GATE_MAX_CONNECTIONS", 512, 100_000)?)
            .unwrap_or(512),
        default_class,
        user_token,
        agent_token,
        hermes_agent_token,
        require_token,
        automated_no_load,
        active_model_alias,
        low_reasoning_budget_tokens,
        low_reasoning_budget_models,
        hermes_preserve_reasoning,
        user_queued_decode_budget_secs,
        user_queued_decode_budget_tokens,
        user_queued_tool_grace_secs,
        lane_slot_affinity,
        lane_slot_map,
        log_cache_stats,
        emit_no_persist,
        hold_exempt_clients,
        eof_watch_ms,
        policy,
        ..GateConfig::defaults(listen, String::new())
    };
    if lane_slot_map_ignored {
        let _ = writeln!(err_out, "{LANE_SLOT_MAP_IGNORED_LINE}");
    }
    Ok(cfg)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn defaults_and_required_upstream() {
        assert!(from_env(env(&[])).is_err());
        let c = from_env(env(&[("GATE_UPSTREAM", "http://router:8080")])).unwrap();
        assert_eq!(c.upstream, "http://router:8080");
        assert_eq!(c.admission.max_wait_ms, 600_000);
        assert_eq!(c.admission.owner_hold_ms, 120_000);
        assert_eq!(c.admission.fair_hold_ms, 60_000);
        assert_eq!(c.max_body_bytes, 64 * 1024 * 1024);
        assert!(c.admin_token.is_none());
        assert_eq!(c.admission.session_hold_ms, 120_000);
        assert_eq!(c.max_connections, 512);
        assert_eq!(c.header_read_timeout, Duration::from_secs(30));
    }

    #[test]
    fn queue_settings_default_to_the_old_behaviour() {
        let c = from_env(env(&[("GATE_UPSTREAM", "http://router:8080")])).unwrap();
        assert_eq!(c.default_class, Priority::Background);
        assert!(c.user_token.is_none() && c.agent_token.is_none());
        assert_eq!(c.policy.slots, 0, "no slot limit: as before");
        assert!(
            !c.policy.reserve_user_slot,
            "reserved user slot defaults OFF"
        );
        assert_eq!(
            c.policy.max_background_wait_ms, 150_000,
            "a quarter of the 600 s wait limit"
        );
    }

    #[test]
    fn a_short_wait_limit_still_starts_with_a_proportionate_aging_limit() {
        let c = from_env(env(&[
            ("GATE_UPSTREAM", "http://router:8080"),
            ("GATE_MAX_WAIT_SECONDS", "2"),
        ]))
        .unwrap();
        assert_eq!(c.policy.max_background_wait_ms, 500);
        assert!(c.policy.max_background_wait_ms * 2 < c.admission.max_wait_ms);
    }

    #[test]
    fn a_session_hold_must_outlast_two_lookups() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let err = from_env(env(&[base, ("GATE_SESSION_HOLD_SECONDS", "9")])).unwrap_err();
        assert!(err.contains("GATE_SESSION_HOLD_SECONDS"), "{err}");
        let ok = from_env(env(&[base, ("GATE_SESSION_HOLD_SECONDS", "10")])).unwrap();
        assert_eq!(ok.admission.session_hold_ms, 10_000);
    }

    #[test]
    fn the_two_lane_tokens_must_differ() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let err = from_env(env(&[
            base,
            ("INFERENCE_GATE_USER_TOKEN", "same-synthetic-secret"),
            ("INFERENCE_GATE_AGENT_TOKEN", "same-synthetic-secret"),
        ]))
        .unwrap_err();
        assert!(err.contains("different"), "{err}");
        assert!(!err.contains("same-synthetic-secret"), "{err}");
    }

    #[test]
    #[allow(clippy::indexing_slicing)]
    fn no_two_credentials_share_a_secret() {
        // Each pair of admin, user, agent and Hermes agent, set to one value: refused, naming
        // both variables and never the value. The other two stay distinct and set.
        let names = [
            "GATE_ADMIN_TOKEN",
            "INFERENCE_GATE_USER_TOKEN",
            "INFERENCE_GATE_AGENT_TOKEN",
            "INFERENCE_GATE_HERMES_AGENT_TOKEN",
        ];
        let own = [
            "synthetic-admin-secret-0123",
            "synthetic-user-secret-0123",
            "synthetic-agent-secret-0123",
            "synthetic-hermes-secret-0123",
        ];
        let shared = "synthetic-shared-secret-0123";
        for i in 0..names.len() {
            for j in i + 1..names.len() {
                let mut pairs = vec![("GATE_UPSTREAM", "http://router:8080")];
                for (k, name) in names.iter().enumerate() {
                    pairs.push((name, if k == i || k == j { shared } else { own[k] }));
                }
                let err = from_env(env(&pairs)).unwrap_err();
                assert!(
                    err.contains(names[i]) && err.contains(names[j]),
                    "{} = {}: {err}",
                    names[i],
                    names[j]
                );
                assert!(!err.contains(shared), "{err}");
            }
        }
        let mut pairs = vec![("GATE_UPSTREAM", "http://router:8080")];
        pairs.extend(names.iter().copied().zip(own));
        assert!(from_env(env(&pairs)).is_ok(), "four distinct secrets");
    }

    #[test]
    fn identity_key_file_loads_valid_seed_and_rejects_bad_paths_without_leaking() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        assert!(from_env(env(&[base])).unwrap().identity_key.is_none());
        let err = from_env(env(&[
            base,
            ("INFERENCE_GATE_IDENTITY_KEY_FILE", "rel/key"),
        ]))
        .unwrap_err();
        assert!(err.contains("INFERENCE_GATE_IDENTITY_KEY_FILE"), "{err}");

        let path =
            std::env::temp_dir().join(format!("noevia-gate-id-test-{}.hex", std::process::id()));
        let seed = "42".repeat(32);
        std::fs::write(&path, format!("{seed}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Group/world-readable key file must be refused.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let err = from_env(env(&[
                base,
                ("INFERENCE_GATE_IDENTITY_KEY_FILE", path.to_str().unwrap()),
            ]))
            .unwrap_err();
            assert!(err.contains("group or others"), "{err}");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let cfg = from_env(env(&[
            base,
            ("INFERENCE_GATE_IDENTITY_KEY_FILE", path.to_str().unwrap()),
        ]))
        .unwrap();
        assert!(cfg.identity_key.is_some());

        #[cfg(unix)]
        {
            let link_path = std::env::temp_dir()
                .join(format!("noevia-gate-id-link-{}.hex", std::process::id()));
            let _ = std::fs::remove_file(&link_path);
            std::os::unix::fs::symlink(&path, &link_path).unwrap();
            let err = from_env(env(&[
                base,
                (
                    "INFERENCE_GATE_IDENTITY_KEY_FILE",
                    link_path.to_str().unwrap(),
                ),
            ]))
            .unwrap_err();
            let _ = std::fs::remove_file(&link_path);
            assert!(err.contains("regular file"), "{err}");
        }

        // Oversized key file must be refused before reading unbounded content.
        std::fs::write(&path, "a".repeat(300)).unwrap();
        let err = from_env(env(&[
            base,
            ("INFERENCE_GATE_IDENTITY_KEY_FILE", path.to_str().unwrap()),
        ]))
        .unwrap_err();
        assert!(err.contains("unexpectedly large"), "{err}");

        std::fs::write(&path, "not-a-valid-seed-secret").unwrap();
        let err = from_env(env(&[
            base,
            ("INFERENCE_GATE_IDENTITY_KEY_FILE", path.to_str().unwrap()),
        ]))
        .unwrap_err();
        let _ = std::fs::remove_file(&path);
        assert!(err.contains("INFERENCE_GATE_IDENTITY_KEY_FILE"), "{err}");
        assert!(!err.contains("not-a-valid-seed-secret"), "{err}");
    }

    #[test]
    fn lane_tokens_are_at_least_16_characters() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        for name in [
            "INFERENCE_GATE_USER_TOKEN",
            "INFERENCE_GATE_AGENT_TOKEN",
            "INFERENCE_GATE_HERMES_AGENT_TOKEN",
        ] {
            let err = from_env(env(&[base, (name, "fifteen-chars-x")])).unwrap_err();
            assert!(err.contains(name) && err.contains("16"), "{err}");
            assert!(!err.contains("fifteen-chars-x"), "{err}");
            assert!(from_env(env(&[base, (name, "sixteen-chars-xy")])).is_ok());
        }
    }

    #[test]
    fn an_empty_or_blank_hermes_agent_token_is_unset() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        for blank in ["", "   "] {
            let c = from_env(env(&[base, ("INFERENCE_GATE_HERMES_AGENT_TOKEN", blank)])).unwrap();
            assert_eq!(c.hermes_agent_token, None, "{blank:?}");
        }
    }

    #[test]
    fn the_hermes_agent_token_is_its_own_secret() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        assert!(
            from_env(env(&[base])).unwrap().hermes_agent_token.is_none(),
            "unset: revoked"
        );
        let c = from_env(env(&[
            base,
            ("INFERENCE_GATE_USER_TOKEN", "a-synthetic-user-secret"),
            ("INFERENCE_GATE_AGENT_TOKEN", "an-synthetic-agent-secret"),
            ("INFERENCE_GATE_HERMES_AGENT_TOKEN", "a-hermes-agent-secret"),
        ]))
        .unwrap();
        assert_eq!(
            c.hermes_agent_token.as_deref(),
            Some("a-hermes-agent-secret")
        );
        for other in ["INFERENCE_GATE_USER_TOKEN", "INFERENCE_GATE_AGENT_TOKEN"] {
            let err = from_env(env(&[
                base,
                (other, "shared-synthetic-secret"),
                (
                    "INFERENCE_GATE_HERMES_AGENT_TOKEN",
                    "shared-synthetic-secret",
                ),
            ]))
            .unwrap_err();
            assert!(
                err.contains("INFERENCE_GATE_HERMES_AGENT_TOKEN"),
                "{other}: {err}"
            );
            assert!(!err.contains("shared-synthetic-secret"), "{other}: {err}");
        }
        let err = from_env(env(&[
            base,
            ("INFERENCE_GATE_HERMES_AGENT_TOKEN", "has space"),
        ]))
        .unwrap_err();
        assert!(err.contains("INFERENCE_GATE_HERMES_AGENT_TOKEN"), "{err}");
    }

    #[test]
    fn the_agent_status_file_is_an_absolute_path_or_unset() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        assert_eq!(from_env(env(&[base])).unwrap().agent_status_file, None);
        let c = from_env(env(&[
            base,
            ("GATE_AGENT_STATUS_FILE", "/status/status.json"),
        ]))
        .unwrap();
        assert_eq!(
            c.agent_status_file.as_deref(),
            Some(std::path::Path::new("/status/status.json"))
        );
        for bad in ["status.json", "../status.json", "/status/a\u{1}b.json"] {
            let err = from_env(env(&[base, ("GATE_AGENT_STATUS_FILE", bad)])).unwrap_err();
            assert!(err.contains("GATE_AGENT_STATUS_FILE"), "{bad}: {err}");
        }
    }

    #[test]
    fn the_live_status_is_off_unless_it_is_exactly_one() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let key = "INFERENCE_GATE_LIVE_STATUS";
        assert!(from_env(env(&[base])).unwrap().live_status.is_none());
        for off in ["", "0"] {
            let cfg = from_env(env(&[base, (key, off)])).unwrap();
            assert!(cfg.live_status.is_none());
        }
        assert!(from_env(env(&[base, (key, "1")]))
            .unwrap()
            .live_status
            .is_some());
        for bad in ["true", "2", "1 ", "on"] {
            assert!(from_env(env(&[base, (key, bad)]))
                .unwrap_err()
                .contains(key));
        }
    }

    #[test]
    fn the_scheduled_wake_needs_all_its_settings() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let token = (
            "INFERENCE_GATE_SCHEDULED_WAKE_TOKEN",
            "synthetic-wake-secret",
        );
        let model = ("INFERENCE_GATE_SCHEDULED_WAKE_MODEL", "route-code");
        let file = ("INFERENCE_GATE_SCHEDULED_WAKE_CLAIMS_FILE", "/claims/gpu");
        assert!(from_env(env(&[base])).unwrap().scheduled_wake.is_none());
        let wake = from_env(env(&[base, token, model, file]))
            .unwrap()
            .scheduled_wake
            .unwrap();
        assert_eq!(wake.model, "route-code");
        assert_eq!(wake.claims_file, std::path::Path::new("/claims/gpu"));
        for bad in [
            vec![base, token],
            vec![base, model, file],
            vec![base, token, model],
            vec![base, (token.0, "short"), model, file],
            vec![base, token, (model.0, "a b\u{1}"), file],
            vec![base, token, model, (file.0, "claims/gpu")],
            vec![
                base,
                token,
                model,
                file,
                ("INFERENCE_GATE_USER_TOKEN", token.1),
            ],
            vec![base, token, model, file, ("GATE_ADMIN_TOKEN", token.1)],
        ] {
            let err = from_env(env(&bad)).err().unwrap();
            assert!(err.contains("SCHEDULED_WAKE"), "{err}");
            assert!(!err.contains(token.1), "{err}");
        }
    }

    #[test]
    fn queue_settings_are_read_and_strict() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let c = from_env(env(&[
            base,
            ("INFERENCE_GATE_DEFAULT_CLASS", "Agent"),
            ("INFERENCE_GATE_USER_TOKEN", "a-synthetic-user-secret"),
            ("INFERENCE_GATE_AGENT_TOKEN", "an-synthetic-agent-secret"),
            ("INFERENCE_GATE_SLOTS", "2"),
            ("INFERENCE_GATE_MAX_BACKGROUND_WAIT_S", "30"),
        ]))
        .unwrap();
        assert_eq!(c.default_class, Priority::Agent);
        assert_eq!(c.user_token.as_deref(), Some("a-synthetic-user-secret"));
        assert_eq!(c.agent_token.as_deref(), Some("an-synthetic-agent-secret"));
        assert_eq!(c.policy.slots, 2);
        assert_eq!(c.policy.max_background_wait_ms, 30_000);
        for bad in [
            ("INFERENCE_GATE_DEFAULT_CLASS", "admin"),
            ("INFERENCE_GATE_DEFAULT_CLASS", "user,agent"),
            ("INFERENCE_GATE_SLOTS", "65"),
            ("INFERENCE_GATE_SLOTS", "-1"),
            ("INFERENCE_GATE_MAX_BACKGROUND_WAIT_S", "abc"),
            // Aging must come before the wait limit (600 s by default): twice 300 s is not less.
            ("INFERENCE_GATE_MAX_BACKGROUND_WAIT_S", "300"),
            ("INFERENCE_GATE_USER_TOKEN", "has space"),
            ("INFERENCE_GATE_AGENT_TOKEN", "has space"),
        ] {
            let err = from_env(env(&[base, bad])).unwrap_err();
            assert!(err.contains(bad.0), "{err}");
            assert!(!err.contains(bad.1), "{err}");
        }
    }

    #[test]
    fn the_active_model_alias_needs_the_non_chat_models_and_must_not_be_one() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let alias = ("INFERENCE_GATE_ACTIVE_MODEL_ALIAS", " noevia-active ");
        let not_chat = ("INFERENCE_GATE_NON_CHAT_MODELS", " embed-a, embed-b ,");
        let ok = from_env(env(&[base, alias, not_chat])).unwrap();
        assert_eq!(ok.active_model_alias.as_deref(), Some("noevia-active"));
        assert_eq!(
            ok.admission.not_chat.iter().collect::<Vec<_>>(),
            ["embed-a", "embed-b"]
        );
        assert!(ok.admission.exempt.is_empty(), "the list exempts nothing");
        assert_eq!(from_env(env(&[base])).unwrap().active_model_alias, None);

        let missing = from_env(env(&[base, alias])).unwrap_err();
        assert!(
            missing.contains("INFERENCE_GATE_NON_CHAT_MODELS"),
            "{missing}"
        );
        for taken in [
            vec![
                base,
                ("INFERENCE_GATE_ACTIVE_MODEL_ALIAS", "embed-a"),
                not_chat,
            ],
            vec![
                base,
                alias,
                not_chat,
                ("GATE_EXEMPT_MODELS", "noevia-active"),
            ],
        ] {
            assert!(from_env(env(&taken)).is_err());
        }
    }

    #[test]
    fn hold_exempt_clients_are_none_by_default_and_checked() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let set = |v| from_env(env(&[base, ("GATE_OWNER_HOLD_EXEMPT_CLIENTS", v)]));
        assert!(from_env(env(&[base]))
            .unwrap()
            .hold_exempt_clients
            .is_empty());
        assert!(set(" , ").unwrap().hold_exempt_clients.is_empty());
        assert_eq!(
            set(" novie-heartbeat, b2,novie-heartbeat ,")
                .unwrap()
                .hold_exempt_clients,
            ["novie-heartbeat", "b2"]
        );
        let names = |n: usize| {
            (0..n)
                .map(|i| format!("c{i}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        let (most, too_many) = (names(16), names(17));
        assert_eq!(set(&most).unwrap().hold_exempt_clients.len(), 16);
        for bad in [
            "relay",
            "a,relay",
            "Novie",
            "a b",
            "*",
            "aaaaaaaaaaaaaaaaaaaaaaaaa",
            &too_many,
        ] {
            let err = set(bad).unwrap_err();
            assert!(err.contains("GATE_OWNER_HOLD_EXEMPT_CLIENTS"), "{err}");
        }
    }

    #[test]
    fn owner_hold_seconds_defaults_to_120_and_validates_bounds() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        assert_eq!(
            from_env(env(&[base])).unwrap().admission.owner_hold_ms,
            120_000
        );
        assert_eq!(
            from_env(env(&[base, ("GATE_OWNER_HOLD_SECONDS", "0")]))
                .unwrap()
                .admission
                .owner_hold_ms,
            0
        );
        assert_eq!(
            from_env(env(&[base, ("GATE_OWNER_HOLD_SECONDS", "180")]))
                .unwrap()
                .admission
                .owner_hold_ms,
            180_000
        );
        for bad in ["-1", "abc", "3601"] {
            let err = from_env(env(&[base, ("GATE_OWNER_HOLD_SECONDS", bad)])).unwrap_err();
            assert!(err.contains("GATE_OWNER_HOLD_SECONDS"), "{bad}: {err}");
            assert!(!err.contains(bad), "{bad}: {err}");
        }
    }

    #[test]
    fn refuses_bad_values_without_echoing_them() {
        for pairs in [
            vec![("GATE_UPSTREAM", "https://router:8080")],
            vec![("GATE_UPSTREAM", "http://user:pw@router:8080")],
            vec![("GATE_UPSTREAM", "http://router:8080/v1")],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_CHAT_SLOTS", "2"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_MAX_WAIT_SECONDS", "0"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_MAX_WAIT_SECONDS", "-5"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_MAX_WAITERS", "999999"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_ADMIN_TOKEN", "short"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_MAX_BODY_BYTES", "1000"),
                ("GATE_MAX_BUFFERED_BYTES", "10"),
            ],
            // Room for one full body, but not in the waiting half, counted in the gate's KiB
            // (noevia#2133 item 5): 3 KiB of permits hold 1 KiB waiting, the body needs 2.
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_MAX_BODY_BYTES", "2048"),
                ("GATE_MAX_BUFFERED_BYTES", "3072"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_MAX_BODY_BYTES", "4097"),
                ("GATE_MAX_BUFFERED_BYTES", "8194"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_LEASE_IDLE_SECONDS", "100"),
                ("GATE_LEASE_HARD_SECONDS", "10"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_MAX_CONNECTIONS", "0"),
            ],
            vec![
                ("GATE_UPSTREAM", "http://router:8080"),
                ("GATE_SESSION_HOLD_SECONDS", "0"),
            ],
        ] {
            let err = from_env(env(&pairs)).unwrap_err();
            assert!(!err.contains("pw"), "{err}");
        }
        let secret = "s3cret-token-with-length";
        let ok = from_env(env(&[
            ("GATE_UPSTREAM", "http://router:8080"),
            ("GATE_ADMIN_TOKEN", secret),
            ("GATE_EXEMPT_MODELS", " embed, rerank ,"),
        ]))
        .unwrap();
        assert_eq!(ok.admission.exempt.len(), 2);
        assert!(!format!("{:?}", ok.admin_token.as_ref().map(|_| "set")).contains(secret));
        // The boundary that does fit: 10 KiB of permits hold 5 KiB waiting, a 4097-byte body is 5.
        let ok = from_env(env(&[
            ("GATE_UPSTREAM", "http://router:8080"),
            ("GATE_MAX_BODY_BYTES", "4097"),
            ("GATE_MAX_BUFFERED_BYTES", "10240"),
        ]))
        .unwrap();
        assert_eq!((ok.max_body_bytes, ok.max_buffered_bytes), (4097, 10240));
    }

    #[test]
    fn require_token_flag_parses_strictly() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        assert!(!from_env(env(&[base])).unwrap().require_token);
        for off in ["0", "false", "FALSE", "no", "off", ""] {
            assert!(
                !from_env(env(&[base, ("INFERENCE_GATE_REQUIRE_TOKEN", off)]))
                    .unwrap()
                    .require_token,
                "{off}"
            );
        }
        for on in ["1", "true", "TRUE", "yes", "on"] {
            assert!(
                from_env(env(&[base, ("INFERENCE_GATE_REQUIRE_TOKEN", on)]))
                    .unwrap()
                    .require_token,
                "{on}"
            );
        }
        let err = from_env(env(&[base, ("INFERENCE_GATE_REQUIRE_TOKEN", "maybe")])).unwrap_err();
        assert!(err.contains("INFERENCE_GATE_REQUIRE_TOKEN"), "{err}");
    }

    #[test]
    fn automated_no_load_defaults_false_even_when_user_token_set() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let cfg = from_env(env(&[
            base,
            ("INFERENCE_GATE_USER_TOKEN", "synthetic-user-secret-01"),
            (
                "INFERENCE_GATE_HERMES_AGENT_TOKEN",
                "synthetic-hermes-secret-01",
            ),
        ]))
        .unwrap();
        assert!(!cfg.automated_no_load);
        assert_eq!(cfg.low_reasoning_budget_tokens, None);
        assert!(cfg.low_reasoning_budget_models.is_empty());
        assert!(cfg.hermes_preserve_reasoning);
    }

    #[test]
    fn automated_no_load_and_low_budget_parse_strictly() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        for (raw, want) in [
            ("1", true),
            ("true", true),
            ("YES", true),
            ("on", true),
            ("0", false),
            ("false", false),
            ("no", false),
            ("OFF", false),
        ] {
            let cfg = from_env(env(&[base, ("INFERENCE_GATE_AUTOMATED_NO_LOAD", raw)])).unwrap();
            assert_eq!(cfg.automated_no_load, want, "{raw}");
        }
        assert!(from_env(env(&[base, ("INFERENCE_GATE_AUTOMATED_NO_LOAD", "maybe")])).is_err());

        assert_eq!(
            from_env(env(&[base, ("GATE_LOW_REASONING_BUDGET_TOKENS", "0")]))
                .unwrap()
                .low_reasoning_budget_tokens,
            None
        );
        for ok in ["1", "128", "8192"] {
            assert_eq!(
                from_env(env(&[base, ("GATE_LOW_REASONING_BUDGET_TOKENS", ok)]))
                    .unwrap()
                    .low_reasoning_budget_tokens,
                Some(ok.parse().unwrap())
            );
        }
        for bad in ["-1", "8193", "abc"] {
            assert!(
                from_env(env(&[base, ("GATE_LOW_REASONING_BUDGET_TOKENS", bad)])).is_err(),
                "{bad}"
            );
        }

        let cfg = from_env(env(&[
            base,
            (
                "GATE_LOW_REASONING_BUDGET_MODELS",
                "NemoChonk-Nano-95B, Other-Model",
            ),
            ("GATE_HERMES_PRESERVE_REASONING", "0"),
        ]))
        .unwrap();
        assert!(cfg
            .low_reasoning_budget_models
            .contains("NemoChonk-Nano-95B"));
        assert!(cfg.low_reasoning_budget_models.contains("Other-Model"));
        assert!(!cfg.hermes_preserve_reasoning);

        assert!(from_env(env(&[base, ("GATE_LOW_REASONING_BUDGET_MODELS", "badid")])).is_err());
        assert!(from_env(env(&[base, ("GATE_HERMES_PRESERVE_REASONING", "maybe")])).is_err());
    }

    #[test]
    fn reserve_user_slot_env_flag() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let mut out = Vec::new();
        let d = from_env_os_with_writer(env_os(&[base]), &mut out).unwrap();
        assert!(!d.policy.reserve_user_slot);
        assert!(out.is_empty());
        let off = from_env_os_with_writer(
            env_os(&[base, ("INFERENCE_GATE_RESERVE_USER_SLOT", "0")]),
            &mut out,
        )
        .unwrap();
        assert!(!off.policy.reserve_user_slot);
        assert!(out.is_empty());
        let on = from_env_os_with_writer(
            env_os(&[base, ("INFERENCE_GATE_RESERVE_USER_SLOT", "1")]),
            &mut out,
        )
        .unwrap();
        assert!(on.policy.reserve_user_slot);
        assert!(out.is_empty());
        let err = from_env_os_with_writer(
            env_os(&[base, ("INFERENCE_GATE_RESERVE_USER_SLOT", "maybe")]),
            &mut out,
        )
        .unwrap_err();
        assert_eq!(
            err,
            "flag_invalid flag=INFERENCE_GATE_RESERVE_USER_SLOT reason=invalid len=5"
        );
        assert!(!err.contains("maybe"));
        assert!(out.is_empty());
    }

    #[test]
    fn user_queued_decode_budget_env_defaults_off_and_validates() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let d = from_env(env(&[base])).unwrap();
        assert_eq!(d.user_queued_decode_budget_secs, 0);
        assert_eq!(d.user_queued_decode_budget_tokens, 128);
        assert_eq!(d.user_queued_tool_grace_secs, 3);

        let c = from_env(env(&[
            base,
            ("INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_SECS", "5"),
            ("INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_TOKENS", "64"),
            ("INFERENCE_GATE_USER_QUEUED_TOOL_GRACE_SECS", "0"),
        ]))
        .unwrap();
        assert_eq!(c.user_queued_decode_budget_secs, 5);
        assert_eq!(c.user_queued_decode_budget_tokens, 64);
        assert_eq!(c.user_queued_tool_grace_secs, 0);

        for (k, bad) in [
            ("INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_SECS", "-1"),
            ("INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_SECS", "3601"),
            ("INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_SECS", "abc"),
            ("INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_TOKENS", "0"),
            ("INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_TOKENS", "65537"),
            ("INFERENCE_GATE_USER_QUEUED_TOOL_GRACE_SECS", "61"),
            ("INFERENCE_GATE_USER_QUEUED_TOOL_GRACE_SECS", "no"),
        ] {
            let err = from_env(env(&[base, (k, bad)])).unwrap_err();
            assert!(err.contains(k), "{k}={bad}: {err}");
        }
    }

    #[test]
    fn prefill_policy_env_flags_default_off_and_validate() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let d = from_env(env(&[base])).unwrap();
        assert!(!d.lane_slot_affinity);
        assert!(!d.log_cache_stats);
        assert!(!d.emit_no_persist);
        assert_eq!(
            d.lane_slot_map
                .effective_slot(crate::prefill_policy::AffinityLane::User),
            Some(0)
        );
        assert_eq!(
            d.lane_slot_map
                .effective_slot(crate::prefill_policy::AffinityLane::HermesAgent),
            Some(1)
        );

        let c = from_env(env(&[
            base,
            ("INFERENCE_GATE_LANE_SLOT_AFFINITY", "1"),
            ("INFERENCE_GATE_RESERVE_USER_SLOT", "1"),
            (
                "INFERENCE_GATE_LANE_SLOT_MAP",
                "user=0,hermes-agent=1,future-lane=2",
            ),
            ("INFERENCE_GATE_LOG_CACHE_STATS", "1"),
            ("INFERENCE_GATE_EMIT_NO_PERSIST", "1"),
        ]))
        .unwrap();
        assert!(c.lane_slot_affinity);
        assert!(c.log_cache_stats);
        assert!(c.emit_no_persist);
        assert_eq!(c.lane_slot_map.len(), 2);

        // Collision with reserved user slot must fail startup.
        let err = from_env(env(&[
            base,
            ("INFERENCE_GATE_LANE_SLOT_AFFINITY", "1"),
            ("INFERENCE_GATE_RESERVE_USER_SLOT", "1"),
            ("INFERENCE_GATE_LANE_SLOT_MAP", "user=0,agent=0"),
        ]))
        .unwrap_err();
        assert!(err.contains("reserved slot"), "{err}");

        // When affinity is OFF, INFERENCE_GATE_LANE_SLOT_MAP is not parsed eagerly, and emits one
        // content-free notice line (never echoing the raw map value).
        let mut out = Vec::new();
        let off = from_env_os_with_writer(
            env_os(&[base, ("INFERENCE_GATE_LANE_SLOT_MAP", "not-valid-canary")]),
            &mut out,
        )
        .unwrap();
        assert!(!off.lane_slot_affinity);
        let notice = String::from_utf8(out).unwrap();
        assert_eq!(notice, format!("{LANE_SLOT_MAP_IGNORED_LINE}\n"));
        assert!(!notice.contains("not-valid-canary"));

        // If a later strict flag fails validation, startup returns Err without emitting the
        // ignored-map notice beforehand.
        let mut out = Vec::new();
        let err = from_env_os_with_writer(
            env_os(&[
                base,
                ("INFERENCE_GATE_LANE_SLOT_MAP", "not-valid-canary"),
                ("INFERENCE_GATE_EMIT_NO_PERSIST", "maybe"),
            ]),
            &mut out,
        )
        .unwrap_err();
        assert_eq!(
            err,
            "flag_invalid flag=INFERENCE_GATE_EMIT_NO_PERSIST reason=invalid len=5"
        );
        assert!(
            out.is_empty(),
            "failing startup must not emit ignored-map notice: {out:?}"
        );

        // When affinity is OFF and map is empty or whitespace-only, no notice is emitted.
        for empty_map in ["", "   "] {
            let mut out = Vec::new();
            let off = from_env_os_with_writer(
                env_os(&[base, ("INFERENCE_GATE_LANE_SLOT_MAP", empty_map)]),
                &mut out,
            )
            .unwrap();
            assert!(!off.lane_slot_affinity);
            assert!(out.is_empty(), "empty map={empty_map:?} must be silent");
        }

        // Rejected strict booleans fail startup with content-free Err (never echoing raw value).
        for (k, bad, reason) in [
            ("INFERENCE_GATE_LANE_SLOT_AFFINITY", "maybe", "invalid"),
            ("INFERENCE_GATE_LOG_CACHE_STATS", "2", "invalid"),
            ("INFERENCE_GATE_EMIT_NO_PERSIST", "nope", "invalid"),
        ] {
            let mut out = Vec::new();
            let err = from_env_os_with_writer(env_os(&[base, (k, bad)]), &mut out).unwrap_err();
            assert_eq!(
                err,
                format!("flag_invalid flag={k} reason={reason} len={}", bad.len()),
                "{k}={bad}"
            );
            assert!(!err.contains(bad), "{k}={bad}");
            assert!(out.is_empty(), "{k}={bad}");
        }
        // Out-of-range slot (with affinity ON) fails startup.
        for bad in ["user=64", "user=-1", "unknown=99"] {
            let err = from_env(env(&[
                base,
                ("INFERENCE_GATE_LANE_SLOT_AFFINITY", "1"),
                ("INFERENCE_GATE_LANE_SLOT_MAP", bad),
            ]))
            .unwrap_err();
            assert!(
                err.contains("INFERENCE_GATE_LANE_SLOT_MAP"),
                "map={bad}: {err}"
            );
        }
    }

    fn env_os(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(*v)))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn strict_bool_env_full_value_matrix() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let big_spaces = format!("{}1", " ".repeat(100 * 1024));
        let one_mib_a = "A".repeat(1024 * 1024);
        let ansi_newline_canary = "\x1b[31m1\nnoevia-inference-gate: injected\r\n";

        let matrix: Vec<(Option<&str>, Result<bool, StrictBoolRejectReason>)> = vec![
            (None, Ok(false)),
            (Some(""), Ok(false)),
            (Some("0"), Ok(false)),
            (Some("1"), Ok(true)),
            // Whitespace variants (trimmed by str::trim).
            (Some(" 1"), Err(StrictBoolRejectReason::Whitespace)),
            (Some("1 "), Err(StrictBoolRejectReason::Whitespace)),
            (Some("\t1"), Err(StrictBoolRejectReason::Whitespace)),
            (Some("1\n"), Err(StrictBoolRejectReason::Whitespace)),
            (Some("1\r"), Err(StrictBoolRejectReason::Whitespace)),
            (Some("1\r\n"), Err(StrictBoolRejectReason::Whitespace)),
            (Some("\u{00a0}1"), Err(StrictBoolRejectReason::Whitespace)),
            (Some("1\u{00a0}"), Err(StrictBoolRejectReason::Whitespace)),
            (Some(" 0"), Err(StrictBoolRejectReason::Whitespace)),
            (Some("0 "), Err(StrictBoolRejectReason::Whitespace)),
            (Some("   "), Err(StrictBoolRejectReason::Whitespace)),
            (
                Some(big_spaces.as_str()),
                Err(StrictBoolRejectReason::Whitespace),
            ),
            // Legacy truthy words.
            (Some("true"), Err(StrictBoolRejectReason::LegacyTruthy)),
            (Some("TRUE"), Err(StrictBoolRejectReason::LegacyTruthy)),
            (Some("True"), Err(StrictBoolRejectReason::LegacyTruthy)),
            (Some("yes"), Err(StrictBoolRejectReason::LegacyTruthy)),
            (Some("YES"), Err(StrictBoolRejectReason::LegacyTruthy)),
            (Some("on"), Err(StrictBoolRejectReason::LegacyTruthy)),
            (Some("ON"), Err(StrictBoolRejectReason::LegacyTruthy)),
            // Legacy falsy words.
            (Some("false"), Err(StrictBoolRejectReason::LegacyFalsy)),
            (Some("FALSE"), Err(StrictBoolRejectReason::LegacyFalsy)),
            (Some("False"), Err(StrictBoolRejectReason::LegacyFalsy)),
            (Some("no"), Err(StrictBoolRejectReason::LegacyFalsy)),
            (Some("NO"), Err(StrictBoolRejectReason::LegacyFalsy)),
            (Some("off"), Err(StrictBoolRejectReason::LegacyFalsy)),
            (Some("OFF"), Err(StrictBoolRejectReason::LegacyFalsy)),
            // Unicode digits, signs, leading zeroes, floats, ZWSP/BOM, NUL, large/injection inputs.
            (Some("１"), Err(StrictBoolRejectReason::Invalid)),
            (Some("١"), Err(StrictBoolRejectReason::Invalid)),
            (Some("¹"), Err(StrictBoolRejectReason::Invalid)),
            (Some("+1"), Err(StrictBoolRejectReason::Invalid)),
            (Some("-1"), Err(StrictBoolRejectReason::Invalid)),
            (Some("01"), Err(StrictBoolRejectReason::Invalid)),
            (Some("00"), Err(StrictBoolRejectReason::Invalid)),
            (Some("1.0"), Err(StrictBoolRejectReason::Invalid)),
            (Some("\u{200b}1"), Err(StrictBoolRejectReason::Invalid)),
            (Some("\u{feff}1"), Err(StrictBoolRejectReason::Invalid)),
            (Some("1\0"), Err(StrictBoolRejectReason::Invalid)),
            (Some("\x001"), Err(StrictBoolRejectReason::Invalid)),
            (Some("\0"), Err(StrictBoolRejectReason::Invalid)),
            (Some("2"), Err(StrictBoolRejectReason::Invalid)),
            (Some("maybe"), Err(StrictBoolRejectReason::Invalid)),
            (
                Some("secret-canary-xyz"),
                Err(StrictBoolRejectReason::Invalid),
            ),
            (
                Some(one_mib_a.as_str()),
                Err(StrictBoolRejectReason::Invalid),
            ),
            // Note: trailing \n means str::trim() != other -> Whitespace (still Err, no control chars).
            (
                Some(ansi_newline_canary),
                Err(StrictBoolRejectReason::Whitespace),
            ),
            (
                Some("\x1b[31msecret-canary\x07!"),
                Err(StrictBoolRejectReason::Invalid),
            ),
        ];

        for flag in [
            "INFERENCE_GATE_EMIT_NO_PERSIST",
            "INFERENCE_GATE_LANE_SLOT_AFFINITY",
            "INFERENCE_GATE_RESERVE_USER_SLOT",
            "INFERENCE_GATE_LOG_CACHE_STATS",
        ] {
            for &(raw, want) in &matrix {
                let got = parse_strict_bool_env(flag, raw);
                match want {
                    Ok(want_on) => assert_eq!(got, Ok(want_on), "{flag}={raw:?}"),
                    Err(reason) => {
                        let raw_s = raw.unwrap();
                        let rej = got.unwrap_err();
                        assert_eq!(rej.flag, flag);
                        assert_eq!(rej.reason, reason, "{flag}={raw:?}");
                        assert_eq!(rej.value_len, raw_s.len(), "{flag}={raw:?}");
                        let msg = rej.error_message();
                        let expected = format!(
                            "flag_invalid flag={flag} reason={} len={}",
                            reason.as_str(),
                            raw_s.len()
                        );
                        assert_eq!(msg, expected, "{flag}={raw:?}");
                        assert_eq!(rej.to_string(), expected);
                        assert!(
                            !msg.chars().any(char::is_control),
                            "control char leaked for {flag}={raw:?}: {msg:?}"
                        );
                        assert!(
                            !msg.contains("secret-canary") && !msg.contains("injected"),
                            "canary leaked for {flag}: {msg:?}"
                        );
                    }
                }

                let mut pairs = vec![base];
                if let Some(val) = raw {
                    pairs.push((flag, val));
                }
                if flag == "INFERENCE_GATE_LANE_SLOT_AFFINITY" && want != Ok(true) {
                    pairs.push(("INFERENCE_GATE_LANE_SLOT_MAP", "not-valid"));
                }
                let mut err_out = Vec::new();
                let res = from_env_os_with_writer(env_os(&pairs), &mut err_out);
                match want {
                    Ok(want_on) => {
                        let cfg = res.unwrap();
                        let field = match flag {
                            "INFERENCE_GATE_EMIT_NO_PERSIST" => cfg.emit_no_persist,
                            "INFERENCE_GATE_LANE_SLOT_AFFINITY" => cfg.lane_slot_affinity,
                            "INFERENCE_GATE_RESERVE_USER_SLOT" => cfg.policy.reserve_user_slot,
                            "INFERENCE_GATE_LOG_CACHE_STATS" => cfg.log_cache_stats,
                            _ => unreachable!(),
                        };
                        assert_eq!(field, want_on, "from_env {flag}={raw:?}");
                        if flag == "INFERENCE_GATE_LANE_SLOT_AFFINITY" && !want_on {
                            assert_eq!(
                                String::from_utf8(err_out).unwrap(),
                                format!("{LANE_SLOT_MAP_IGNORED_LINE}\n")
                            );
                        } else {
                            assert!(err_out.is_empty(), "{flag}={raw:?}: {err_out:?}");
                        }
                    }
                    Err(reason) => {
                        let raw_s = raw.unwrap();
                        let err = res.unwrap_err();
                        assert_eq!(
                            err,
                            format!(
                                "flag_invalid flag={flag} reason={} len={}",
                                reason.as_str(),
                                raw_s.len()
                            ),
                            "from_env {flag}={raw:?}"
                        );
                        assert!(
                            !err.chars().any(char::is_control),
                            "control char leaked from_env {flag}: {err:?}"
                        );
                        assert!(
                            err_out.is_empty(),
                            "failing startup must not emit ignored-map notice for {flag}: {err_out:?}"
                        );
                    }
                }
            }
        }

        // Non-UTF-8 OsString bytes fail closed with reason=non_utf8 and encoded byte length.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            for flag in [
                "INFERENCE_GATE_EMIT_NO_PERSIST",
                "INFERENCE_GATE_LANE_SLOT_AFFINITY",
                "INFERENCE_GATE_RESERVE_USER_SLOT",
                "INFERENCE_GATE_LOG_CACHE_STATS",
            ] {
                for raw_bytes in [b"\xff1".as_slice(), b"1\xff".as_slice(), b"\x80".as_slice()] {
                    let os = OsStr::from_bytes(raw_bytes);
                    let rej = parse_strict_bool_env_os(flag, Some(os)).unwrap_err();
                    assert_eq!(rej.flag, flag);
                    assert_eq!(rej.reason, StrictBoolRejectReason::NonUtf8);
                    assert_eq!(rej.value_len, raw_bytes.len());
                    assert_eq!(
                        rej.error_message(),
                        format!(
                            "flag_invalid flag={flag} reason=non_utf8 len={}",
                            raw_bytes.len()
                        )
                    );

                    let os_owned = os.to_os_string();
                    let flag_owned = flag.to_owned();
                    let mut err_out = Vec::new();
                    let err = from_env_os_with_writer(
                        move |k| {
                            if k == "GATE_UPSTREAM" {
                                Some(OsString::from("http://router:8080"))
                            } else if k == flag_owned {
                                Some(os_owned.clone())
                            } else {
                                None
                            }
                        },
                        &mut err_out,
                    )
                    .unwrap_err();
                    assert_eq!(
                        err,
                        format!(
                            "flag_invalid flag={flag} reason=non_utf8 len={}",
                            raw_bytes.len()
                        )
                    );
                    assert!(err_out.is_empty());
                }
            }

            // Non-UTF-8 INFERENCE_GATE_LANE_SLOT_MAP while affinity is OFF still emits the
            // content-free ignored notice and never leaks raw bytes.
            let mut err_out = Vec::new();
            let cfg = from_env_os_with_writer(
                |k| match k {
                    "GATE_UPSTREAM" => Some(OsString::from("http://router:8080")),
                    "INFERENCE_GATE_LANE_SLOT_MAP" => {
                        Some(OsStr::from_bytes(b"\xffsecret").to_os_string())
                    }
                    _ => None,
                },
                &mut err_out,
            )
            .unwrap();
            assert!(!cfg.lane_slot_affinity);
            assert_eq!(
                err_out,
                format!("{LANE_SLOT_MAP_IGNORED_LINE}\n").as_bytes()
            );
        }

        // Non-strict flags keep lenient parsing unchanged.
        let mut err_out = Vec::new();
        let lenient = from_env_os_with_writer(
            env_os(&[
                base,
                ("INFERENCE_GATE_AUTOMATED_NO_LOAD", " true "),
                ("GATE_HERMES_PRESERVE_REASONING", " off "),
                ("INFERENCE_GATE_REQUIRE_TOKEN", " YES "),
            ]),
            &mut err_out,
        )
        .unwrap();
        assert!(lenient.automated_no_load);
        assert!(!lenient.hermes_preserve_reasoning);
        assert!(lenient.require_token);
        assert!(err_out.is_empty());
    }

    #[test]
    fn eof_watch_ms_strict_parsing_matrix() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let mut out = Vec::new();
        assert_eq!(
            from_env_os_with_writer(env_os(&[base]), &mut out)
                .unwrap()
                .eof_watch_ms,
            0
        );
        for (raw, want) in [
            ("", 0),
            ("0", 0),
            ("50", 50),
            ("100", 100),
            ("250", 250),
            ("500", 500),
        ] {
            let cfg = from_env_os_with_writer(env_os(&[base, (EOF_WATCH_MS_FLAG, raw)]), &mut out)
                .unwrap();
            assert_eq!(cfg.eof_watch_ms, want, "raw={raw:?}");
        }
        assert!(out.is_empty());

        for (raw, reason) in [
            (" 50", "whitespace"),
            ("50 ", "whitespace"),
            (" 0", "whitespace"),
            ("0\r", "whitespace"),
            ("   ", "whitespace"),
            ("1", "out_of_range"),
            ("49", "out_of_range"),
            ("501", "out_of_range"),
            ("1000", "out_of_range"),
            ("00", "invalid"),
            ("050", "invalid"),
            ("+50", "invalid"),
            ("-50", "invalid"),
            ("50ms", "invalid"),
            ("true", "invalid"),
            ("false", "invalid"),
            ("999999999999999999999999", "invalid"),
            ("secret-canary!", "invalid"),
        ] {
            let err = from_env_os_with_writer(env_os(&[base, (EOF_WATCH_MS_FLAG, raw)]), &mut out)
                .unwrap_err();
            let want = format!(
                "flag_invalid flag={EOF_WATCH_MS_FLAG} reason={reason} len={}",
                raw.len()
            );
            assert_eq!(err, want, "raw={raw:?}");
            assert!(!err.contains("secret-canary"));
        }

        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            for bytes in [b"\xff50".as_slice(), b"50\xff".as_slice()] {
                let err = from_env_os_with_writer(
                    |k| match k {
                        "GATE_UPSTREAM" => Some(OsString::from("http://router:8080")),
                        EOF_WATCH_MS_FLAG => Some(OsStr::from_bytes(bytes).to_os_string()),
                        _ => None,
                    },
                    &mut out,
                )
                .unwrap_err();
                assert_eq!(
                    err,
                    format!(
                        "flag_invalid flag={EOF_WATCH_MS_FLAG} reason=non_utf8 len={}",
                        bytes.len()
                    )
                );
            }
        }
    }

    #[test]
    fn pinned_model_env_is_opt_in_trimmed_and_fail_closed() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        // Unset, empty, or whitespace-only -> None (0 behavior change).
        assert_eq!(from_env(env(&[base])).unwrap().admission.pinned_model, None);
        for blank in ["", "   ", "\t "] {
            assert_eq!(
                from_env(env(&[base, (PINNED_MODEL_ENV, blank)]))
                    .unwrap()
                    .admission
                    .pinned_model,
                None,
                "{blank:?}"
            );
        }
        // Valid model ID is trimmed.
        let cfg = from_env(env(&[base, (PINNED_MODEL_ENV, "  synthetic-brain-35b  ")])).unwrap();
        assert_eq!(
            cfg.admission.pinned_model.as_deref(),
            Some("synthetic-brain-35b")
        );
        // Invalid model IDs (control chars or >256 bytes) fail closed without echoing the value.
        let too_long = "a".repeat(257);
        for bad in ["bad\nmodel", "bad\x00model", too_long.as_str()] {
            let err = from_env(env(&[base, (PINNED_MODEL_ENV, bad)])).unwrap_err();
            assert!(err.contains(PINNED_MODEL_ENV), "{err}");
            assert!(!err.contains(bad), "{err}");
        }
        // Collisions with exempt/not_chat/active alias are rejected.
        let err = from_env(env(&[
            base,
            ("INFERENCE_GATE_NON_CHAT_MODELS", "embed-a"),
            (PINNED_MODEL_ENV, "embed-a"),
        ]))
        .unwrap_err();
        assert!(err.contains(PINNED_MODEL_ENV), "{err}");
        let err = from_env(env(&[
            base,
            ("GATE_EXEMPT_MODELS", "embed-a"),
            (PINNED_MODEL_ENV, "embed-a"),
        ]))
        .unwrap_err();
        assert!(err.contains(PINNED_MODEL_ENV), "{err}");
        let err = from_env(env(&[
            base,
            ("INFERENCE_GATE_NON_CHAT_MODELS", "embed-a"),
            ("INFERENCE_GATE_ACTIVE_MODEL_ALIAS", "active-chat"),
            (PINNED_MODEL_ENV, "active-chat"),
        ]))
        .unwrap_err();
        assert!(err.contains(PINNED_MODEL_ENV), "{err}");

        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            let mut out = Vec::new();
            let err = from_env_os_with_writer(
                |k| match k {
                    "GATE_UPSTREAM" => Some(OsString::from("http://router:8080")),
                    PINNED_MODEL_ENV => Some(OsStr::from_bytes(b"brain\xff").to_os_string()),
                    _ => None,
                },
                &mut out,
            )
            .unwrap_err();
            assert!(err.contains(PINNED_MODEL_ENV), "{err}");
            assert!(err.contains("UTF-8"), "{err}");
        }
    }
}
