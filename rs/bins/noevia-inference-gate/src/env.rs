//! The gate's configuration from `GATE_*` environment variables. Every value is bounded; an
//! invalid one is an error naming the variable (never its value, which may be a secret).

use crate::GateConfig;
use inference_admission::{Config, Priority, QueuePolicy};
use std::net::SocketAddr;
use std::time::Duration;

const MIB: u64 = 1024 * 1024;

/// Fixed reason enum emitted when a strict persistence/prefix boolean env flag is rejected to OFF.
/// Only this enum and the byte length are logged — never the raw env value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrictBoolRejectReason {
    /// Value has leading or trailing whitespace (including whitespace-only strings).
    Whitespace,
    /// Legacy truthy word (`true`, `yes`, `on`, ASCII case-insensitive).
    LegacyTruthy,
    /// Legacy falsy word (`false`, `no`, `off`, ASCII case-insensitive).
    LegacyFalsy,
    /// Any other non-empty unrecognized value.
    Invalid,
}

impl StrictBoolRejectReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Whitespace => "whitespace",
            Self::LegacyTruthy => "legacy_truthy",
            Self::LegacyFalsy => "legacy_falsy",
            Self::Invalid => "invalid",
        }
    }
}

/// Content-free startup warning emitted when a strict boolean env flag is rejected to OFF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StrictBoolRejection {
    pub flag: &'static str,
    pub reason: StrictBoolRejectReason,
    pub value_len: usize,
}

impl StrictBoolRejection {
    /// Formats a startup log line containing only the flag name, fixed enums, and byte length.
    pub fn log_line(&self) -> String {
        format!(
            "noevia-inference-gate: flag_rejected flag={} state=off reason={} len={}",
            self.flag,
            self.reason.as_str(),
            self.value_len
        )
    }
}

/// Parses a strict persistence/prefix boolean environment variable without trimming.
///
/// Exactly `"1"` enables (`true`). Unset, `""`, and `"0"` disable silently. Every other
/// non-empty value (including `"true"`, `"yes"`, `"on"`, `" 1"`, `"1 "`) disables (`false`) and
/// returns a content-free [`StrictBoolRejection`] so an operator typo does not silently disable a
/// safety flag.
pub fn parse_strict_bool_env(
    name: &'static str,
    raw: Option<&str>,
) -> (bool, Option<StrictBoolRejection>) {
    match raw {
        None | Some("") | Some("0") => (false, None),
        Some("1") => (true, None),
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
            (
                false,
                Some(StrictBoolRejection {
                    flag: name,
                    reason,
                    value_len: other.len(),
                }),
            )
        }
    }
}

/// Reads the configuration through `get` (the process environment in production), logging any
/// rejected non-empty strict boolean flag values (enum + length only, never raw values).
pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<GateConfig, String> {
    let (cfg, warnings) = from_env_with_warnings(get)?;
    for warning in warnings {
        eprintln!("{}", warning.log_line());
    }
    Ok(cfg)
}

/// Reads the configuration through `get` and returns any content-free warnings from strict
/// persistence/prefix boolean flags alongside the parsed [`GateConfig`].
pub fn from_env_with_warnings(
    get: impl Fn(&str) -> Option<String>,
) -> Result<(GateConfig, Vec<StrictBoolRejection>), String> {
    let mut warnings = Vec::new();
    let mut strict_bool = |name: &'static str| -> bool {
        let raw = get(name);
        let (enabled, warning) = parse_strict_bool_env(name, raw.as_deref());
        if let Some(w) = warning {
            warnings.push(w);
        }
        enabled
    };
    let read = |key: &str| {
        get(key)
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
    let exempt = read("GATE_EXEMPT_MODELS")
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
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
    let reserve_user_slot = strict_bool("INFERENCE_GATE_RESERVE_USER_SLOT");
    let policy = QueuePolicy {
        slots,
        max_background_wait_ms,
        reserve_user_slot,
    };
    // Explicit opt-in default (false) so existing deployments without lane tokens wired on every
    // user-facing caller are not broken on upgrade.
    let automated_no_load = parse_bool_env("INFERENCE_GATE_AUTOMATED_NO_LOAD", false)?;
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
    let lane_slot_affinity = strict_bool("INFERENCE_GATE_LANE_SLOT_AFFINITY");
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
        crate::prefill_policy::LaneSlotMap::default_map()
    };
    let log_cache_stats = strict_bool("INFERENCE_GATE_LOG_CACHE_STATS");
    let emit_no_persist = strict_bool("INFERENCE_GATE_EMIT_NO_PERSIST");
    Ok((
        GateConfig {
            listen,
            upstream,
            admin_token,
            agent_status_file,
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
            policy,
            ..GateConfig::defaults(listen, String::new())
        },
        warnings,
    ))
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
        let (d, w) = from_env_with_warnings(env(&[base])).unwrap();
        assert!(!d.policy.reserve_user_slot);
        assert!(w.is_empty());
        let (off, w) =
            from_env_with_warnings(env(&[base, ("INFERENCE_GATE_RESERVE_USER_SLOT", "0")]))
                .unwrap();
        assert!(!off.policy.reserve_user_slot);
        assert!(w.is_empty());
        let (on, w) =
            from_env_with_warnings(env(&[base, ("INFERENCE_GATE_RESERVE_USER_SLOT", "1")]))
                .unwrap();
        assert!(on.policy.reserve_user_slot);
        assert!(w.is_empty());
        let (bad, w) =
            from_env_with_warnings(env(&[base, ("INFERENCE_GATE_RESERVE_USER_SLOT", "maybe")]))
                .unwrap();
        assert!(!bad.policy.reserve_user_slot);
        assert_eq!(
            w,
            vec![StrictBoolRejection {
                flag: "INFERENCE_GATE_RESERVE_USER_SLOT",
                reason: StrictBoolRejectReason::Invalid,
                value_len: 5,
            }]
        );
        assert!(!w.first().unwrap().log_line().contains("maybe"));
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

        // When affinity is OFF, INFERENCE_GATE_LANE_SLOT_MAP is not parsed eagerly.
        let off = from_env(env(&[base, ("INFERENCE_GATE_LANE_SLOT_MAP", "not-valid")])).unwrap();
        assert!(!off.lane_slot_affinity);

        // Out-of-range slot (with affinity ON) fails startup; rejected strict booleans fail to
        // OFF with content-free warnings (never echoing the raw value).
        for (k, bad, reason) in [
            (
                "INFERENCE_GATE_LANE_SLOT_AFFINITY",
                "maybe",
                StrictBoolRejectReason::Invalid,
            ),
            (
                "INFERENCE_GATE_LOG_CACHE_STATS",
                "2",
                StrictBoolRejectReason::Invalid,
            ),
            (
                "INFERENCE_GATE_EMIT_NO_PERSIST",
                "nope",
                StrictBoolRejectReason::Invalid,
            ),
        ] {
            let (cfg, warnings) = from_env_with_warnings(env(&[base, (k, bad)])).unwrap();
            assert!(!cfg.lane_slot_affinity, "{k}={bad}");
            assert!(!cfg.log_cache_stats, "{k}={bad}");
            assert!(!cfg.emit_no_persist, "{k}={bad}");
            assert_eq!(
                warnings,
                vec![StrictBoolRejection {
                    flag: k,
                    reason,
                    value_len: bad.len(),
                }],
                "{k}={bad}"
            );
            assert!(
                !warnings.first().unwrap().log_line().contains(bad),
                "{k}={bad}"
            );
        }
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

    #[test]
    fn strict_bool_env_full_value_matrix() {
        let base = ("GATE_UPSTREAM", "http://router:8080");
        let matrix: &[(Option<&str>, bool, Option<StrictBoolRejectReason>)] = &[
            (None, false, None),
            (Some(""), false, None),
            (Some("0"), false, None),
            (Some("1"), true, None),
            (Some(" 1"), false, Some(StrictBoolRejectReason::Whitespace)),
            (Some("1 "), false, Some(StrictBoolRejectReason::Whitespace)),
            (Some("\t1"), false, Some(StrictBoolRejectReason::Whitespace)),
            (Some("1\n"), false, Some(StrictBoolRejectReason::Whitespace)),
            (
                Some("\u{00a0}1"),
                false,
                Some(StrictBoolRejectReason::Whitespace),
            ),
            (Some(" 0"), false, Some(StrictBoolRejectReason::Whitespace)),
            (Some("0 "), false, Some(StrictBoolRejectReason::Whitespace)),
            (Some("   "), false, Some(StrictBoolRejectReason::Whitespace)),
            (
                Some("true"),
                false,
                Some(StrictBoolRejectReason::LegacyTruthy),
            ),
            (
                Some("TRUE"),
                false,
                Some(StrictBoolRejectReason::LegacyTruthy),
            ),
            (
                Some("True"),
                false,
                Some(StrictBoolRejectReason::LegacyTruthy),
            ),
            (
                Some("yes"),
                false,
                Some(StrictBoolRejectReason::LegacyTruthy),
            ),
            (
                Some("YES"),
                false,
                Some(StrictBoolRejectReason::LegacyTruthy),
            ),
            (
                Some("on"),
                false,
                Some(StrictBoolRejectReason::LegacyTruthy),
            ),
            (
                Some("ON"),
                false,
                Some(StrictBoolRejectReason::LegacyTruthy),
            ),
            (
                Some("false"),
                false,
                Some(StrictBoolRejectReason::LegacyFalsy),
            ),
            (
                Some("FALSE"),
                false,
                Some(StrictBoolRejectReason::LegacyFalsy),
            ),
            (Some("no"), false, Some(StrictBoolRejectReason::LegacyFalsy)),
            (Some("NO"), false, Some(StrictBoolRejectReason::LegacyFalsy)),
            (
                Some("off"),
                false,
                Some(StrictBoolRejectReason::LegacyFalsy),
            ),
            (
                Some("OFF"),
                false,
                Some(StrictBoolRejectReason::LegacyFalsy),
            ),
            (Some("2"), false, Some(StrictBoolRejectReason::Invalid)),
            (Some("01"), false, Some(StrictBoolRejectReason::Invalid)),
            (Some("00"), false, Some(StrictBoolRejectReason::Invalid)),
            (Some("+1"), false, Some(StrictBoolRejectReason::Invalid)),
            (Some("maybe"), false, Some(StrictBoolRejectReason::Invalid)),
            (
                Some("secret-canary-xyz"),
                false,
                Some(StrictBoolRejectReason::Invalid),
            ),
        ];

        for flag in [
            "INFERENCE_GATE_EMIT_NO_PERSIST",
            "INFERENCE_GATE_LANE_SLOT_AFFINITY",
            "INFERENCE_GATE_RESERVE_USER_SLOT",
            "INFERENCE_GATE_LOG_CACHE_STATS",
        ] {
            for &(raw, want_on, want_reason) in matrix {
                let (got_on, got_warn) = parse_strict_bool_env(flag, raw);
                assert_eq!(got_on, want_on, "{flag}={raw:?}");
                match want_reason {
                    None => assert_eq!(got_warn, None, "{flag}={raw:?}"),
                    Some(reason) => {
                        let raw_s = raw.unwrap();
                        let w = got_warn.unwrap();
                        assert_eq!(w.flag, flag);
                        assert_eq!(w.reason, reason, "{flag}={raw:?}");
                        assert_eq!(w.value_len, raw_s.len(), "{flag}={raw:?}");
                        let line = w.log_line();
                        assert_eq!(
                            line,
                            format!(
                                "noevia-inference-gate: flag_rejected flag={flag} state=off reason={} len={}",
                                reason.as_str(),
                                raw_s.len()
                            ),
                            "{flag}={raw:?}"
                        );
                    }
                }

                let mut pairs = vec![base];
                if let Some(val) = raw {
                    pairs.push((flag, val));
                }
                // Prove lane_slot_map is not eagerly parsed when affinity rejects to OFF.
                if flag == "INFERENCE_GATE_LANE_SLOT_AFFINITY" && !want_on {
                    pairs.push(("INFERENCE_GATE_LANE_SLOT_MAP", "not-valid"));
                }
                let (cfg, warnings) = from_env_with_warnings(env(&pairs)).unwrap();
                let field = match flag {
                    "INFERENCE_GATE_EMIT_NO_PERSIST" => cfg.emit_no_persist,
                    "INFERENCE_GATE_LANE_SLOT_AFFINITY" => cfg.lane_slot_affinity,
                    "INFERENCE_GATE_RESERVE_USER_SLOT" => cfg.policy.reserve_user_slot,
                    "INFERENCE_GATE_LOG_CACHE_STATS" => cfg.log_cache_stats,
                    _ => unreachable!(),
                };
                assert_eq!(field, want_on, "from_env {flag}={raw:?}");
                assert_eq!(
                    warnings.len(),
                    usize::from(want_reason.is_some()),
                    "from_env warnings {flag}={raw:?}: {warnings:?}"
                );
            }
        }

        // Non-strict flags keep lenient parsing with zero strict warnings.
        let (lenient, warnings) = from_env_with_warnings(env(&[
            base,
            ("INFERENCE_GATE_AUTOMATED_NO_LOAD", " true "),
            ("GATE_HERMES_PRESERVE_REASONING", " off "),
            ("INFERENCE_GATE_REQUIRE_TOKEN", " YES "),
        ]))
        .unwrap();
        assert!(lenient.automated_no_load);
        assert!(!lenient.hermes_preserve_reasoning);
        assert!(lenient.require_token);
        assert!(warnings.is_empty());
    }
}
