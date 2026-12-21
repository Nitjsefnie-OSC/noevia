//! Strict startup configuration for `web-tools-mcp`.
//!
//! Every `WEB_TOOLS_*` environment variable is validated against a closed allowlist so typos
//! (e.g. `WEB_TOOLS_SEARXNG_ULR` or `WEB_TOOLS_ROBOTS_RESPECT=0`) fail closed before the listener
//! binds (exit code 2). Error messages are content-free: they emit only the variable name, a
//! fixed reason code, and byte length — never raw values or secrets.
//!
//! Strict boolean flags follow the `noevia-inference-gate` rule: exact `"1"` enables; unset,
//! `""`, or `"0"` disables; every other value (including `"true"`, `"yes"`, `"on"`, `"false"`,
//! whitespace, or non-UTF-8 bytes) is rejected.

use crate::auth::{AuthToken, TokenError};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;
use url::Url;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8091";
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
pub const HARD_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAX_OUTPUT_CHARS: usize = 15_000;
pub const HARD_MAX_OUTPUT_CHARS: usize = 15_000;
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 15_000;
pub const HARD_MAX_REQUEST_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_SEARCH_TIMEOUT_MS: u64 = 10_000;
pub const DEFAULT_MAX_REDIRECTS: usize = 5;
pub const HARD_MAX_REDIRECTS: usize = 10;
pub const DEFAULT_SEARCH_MIN_INTERVAL_MS: u64 = 5_000;
pub const MIN_SEARCH_INTERVAL_MS: u64 = 5_000;
pub const MAX_SEARCH_INTERVAL_MS: u64 = 60_000;
pub const DEFAULT_SEARCH_MAX_QUEUE: usize = 4;
pub const HARD_MAX_SEARCH_QUEUE: usize = 16;
pub const DEFAULT_HOST_MIN_INTERVAL_MS: u64 = 2_000;
pub const MIN_HOST_INTERVAL_MS: u64 = 500;
pub const MAX_HOST_INTERVAL_MS: u64 = 60_000;
pub const DEFAULT_MAX_RESULTS: usize = 5;
pub const HARD_MAX_RESULTS: usize = 10;
pub const DEFAULT_ROBOTS_CACHE_TTL_SECS: u64 = 3_600;
pub const DEFAULT_ROBOTS_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_USER_AGENT: &str = "noevia-web-tools/0.1 (+self-hosted; respects robots.txt)";

/// Closed allowlist of recognized `WEB_TOOLS_*` environment variable names.
/// Any other `WEB_TOOLS_*` variable present in the environment causes startup to fail closed.
pub const KNOWN_ENV_KEYS: &[&str] = &[
    "WEB_TOOLS_ENABLED",
    "WEB_TOOLS_LISTEN",
    "WEB_TOOLS_MCP_TOKEN",
    "WEB_TOOLS_MCP_TOKEN_FILE",
    "WEB_TOOLS_SEARXNG_URL",
    "WEB_TOOLS_ALLOWED_PORTS",
    "WEB_TOOLS_MAX_RESPONSE_BYTES",
    "WEB_TOOLS_MAX_OUTPUT_CHARS",
    "WEB_TOOLS_REQUEST_TIMEOUT_MS",
    "WEB_TOOLS_SEARCH_TIMEOUT_MS",
    "WEB_TOOLS_MAX_REDIRECTS",
    "WEB_TOOLS_SEARCH_MIN_INTERVAL_MS",
    "WEB_TOOLS_SEARCH_MAX_QUEUE",
    "WEB_TOOLS_HOST_MIN_INTERVAL_MS",
    "WEB_TOOLS_MAX_RESULTS",
    "WEB_TOOLS_ROBOTS_CACHE_TTL_SECS",
    "WEB_TOOLS_ROBOTS_TIMEOUT_MS",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    Disabled,
    UnknownFlag,
    Whitespace,
    LegacyTruthy,
    LegacyFalsy,
    Invalid,
    OutOfRange,
    NonUtf8,
    MissingToken,
    ConflictingTokenSource,
    TokenTooShort,
    TokenInvalidChar,
    TokenFileUnreadable,
    InvalidUrl,
    InvalidSocketAddr,
}

impl RejectReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::UnknownFlag => "unknown_flag",
            Self::Whitespace => "whitespace",
            Self::LegacyTruthy => "legacy_truthy",
            Self::LegacyFalsy => "legacy_falsy",
            Self::Invalid => "invalid",
            Self::OutOfRange => "out_of_range",
            Self::NonUtf8 => "non_utf8",
            Self::MissingToken => "missing_token",
            Self::ConflictingTokenSource => "conflicting_token_source",
            Self::TokenTooShort => "token_too_short",
            Self::TokenInvalidChar => "token_invalid_char",
            Self::TokenFileUnreadable => "token_file_unreadable",
            Self::InvalidUrl => "invalid_url",
            Self::InvalidSocketAddr => "invalid_socket_addr",
        }
    }
}

/// Content-free startup configuration error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub flag: String,
    pub reason: RejectReason,
    pub value_len: usize,
}

impl ConfigError {
    fn new(flag: impl Into<String>, reason: RejectReason, value_len: usize) -> Self {
        Self {
            flag: flag.into(),
            reason,
            value_len,
        }
    }

    pub fn message(&self) -> String {
        format!(
            "flag_invalid flag={} reason={} len={}",
            self.flag,
            self.reason.as_str(),
            self.value_len
        )
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ConfigError {}

/// Validated runtime configuration for `web-tools-mcp`.
#[derive(Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub auth_token: AuthToken,
    pub searxng_url: Option<String>,
    pub allowed_ports: BTreeSet<u16>,
    pub max_response_bytes: usize,
    pub max_output_chars: usize,
    pub request_timeout: Duration,
    pub search_timeout: Duration,
    pub max_redirects: usize,
    pub search_min_interval: Duration,
    pub search_max_queue: usize,
    pub host_min_interval: Duration,
    pub max_results: usize,
    pub robots_cache_ttl: Duration,
    pub robots_timeout: Duration,
    pub user_agent: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Deliberately omit auth_token and searxng_url so secrets/URLs are never debug-logged.
        f.debug_struct("Config")
            .field("listen", &self.listen)
            .field("auth_token", &"<redacted>")
            .field("searxng_configured", &self.searxng_url.is_some())
            .field("allowed_ports", &self.allowed_ports)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("max_output_chars", &self.max_output_chars)
            .field("request_timeout", &self.request_timeout)
            .field("search_timeout", &self.search_timeout)
            .field("max_redirects", &self.max_redirects)
            .field("search_min_interval", &self.search_min_interval)
            .field("search_max_queue", &self.search_max_queue)
            .field("host_min_interval", &self.host_min_interval)
            .field("max_results", &self.max_results)
            .field("robots_cache_ttl", &self.robots_cache_ttl)
            .field("robots_timeout", &self.robots_timeout)
            .finish()
    }
}

/// Parses a strict boolean flag without trimming: exact `"1"` is ON; unset, `""`, or `"0"` is OFF.
pub fn parse_strict_bool(name: &str, raw: Option<&OsStr>) -> Result<bool, ConfigError> {
    let Some(os) = raw else {
        return Ok(false);
    };
    let Some(text) = os.to_str() else {
        return Err(ConfigError::new(
            name,
            RejectReason::NonUtf8,
            os.as_encoded_bytes().len(),
        ));
    };
    match text {
        "" | "0" => Ok(false),
        "1" => Ok(true),
        other => {
            let reason = if other.trim() != other {
                RejectReason::Whitespace
            } else if other.eq_ignore_ascii_case("true")
                || other.eq_ignore_ascii_case("yes")
                || other.eq_ignore_ascii_case("on")
            {
                RejectReason::LegacyTruthy
            } else if other.eq_ignore_ascii_case("false")
                || other.eq_ignore_ascii_case("no")
                || other.eq_ignore_ascii_case("off")
            {
                RejectReason::LegacyFalsy
            } else {
                RejectReason::Invalid
            };
            Err(ConfigError::new(name, reason, other.len()))
        }
    }
}

fn require_utf8<'a>(name: &str, raw: Option<&'a OsStr>) -> Result<Option<&'a str>, ConfigError> {
    let Some(os) = raw else {
        return Ok(None);
    };
    let Some(text) = os.to_str() else {
        return Err(ConfigError::new(
            name,
            RejectReason::NonUtf8,
            os.as_encoded_bytes().len(),
        ));
    };
    if text.is_empty() {
        return Ok(None);
    }
    if text.trim() != text {
        return Err(ConfigError::new(name, RejectReason::Whitespace, text.len()));
    }
    Ok(Some(text))
}

fn parse_u64_strict(
    name: &str,
    raw: Option<&OsStr>,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, ConfigError> {
    let Some(text) = require_utf8(name, raw)? else {
        return Ok(default);
    };
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ConfigError::new(name, RejectReason::Invalid, text.len()));
    }
    let val = text
        .parse::<u64>()
        .map_err(|_| ConfigError::new(name, RejectReason::OutOfRange, text.len()))?;
    if !(min..=max).contains(&val) {
        return Err(ConfigError::new(name, RejectReason::OutOfRange, text.len()));
    }
    Ok(val)
}

fn parse_usize_strict(
    name: &str,
    raw: Option<&OsStr>,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, ConfigError> {
    let v = parse_u64_strict(name, raw, default as u64, min as u64, max as u64)?;
    usize::try_from(v).map_err(|_| ConfigError::new(name, RejectReason::OutOfRange, 0))
}

fn parse_ports_strict(raw: Option<&OsStr>) -> Result<BTreeSet<u16>, ConfigError> {
    let name = "WEB_TOOLS_ALLOWED_PORTS";
    let Some(text) = require_utf8(name, raw)? else {
        return Ok([80u16, 443u16].into_iter().collect());
    };
    let mut ports = BTreeSet::new();
    for part in text.split(',') {
        if part.is_empty() || part.trim() != part || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ConfigError::new(name, RejectReason::Invalid, text.len()));
        }
        let port = part
            .parse::<u16>()
            .map_err(|_| ConfigError::new(name, RejectReason::OutOfRange, text.len()))?;
        if port == 0 {
            return Err(ConfigError::new(name, RejectReason::OutOfRange, text.len()));
        }
        ports.insert(port);
    }
    if ports.is_empty() {
        return Err(ConfigError::new(name, RejectReason::Invalid, text.len()));
    }
    Ok(ports)
}

fn parse_searxng_url(raw: Option<&OsStr>) -> Result<Option<String>, ConfigError> {
    let name = "WEB_TOOLS_SEARXNG_URL";
    let Some(text) = require_utf8(name, raw)? else {
        return Ok(None);
    };
    let parsed =
        Url::parse(text).map_err(|_| ConfigError::new(name, RejectReason::InvalidUrl, text.len()))?;
    let valid = parsed.scheme() == "http"
        && parsed.host().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && !text.contains('\\');
    if !valid {
        return Err(ConfigError::new(name, RejectReason::InvalidUrl, text.len()));
    }
    let origin = parsed.origin().ascii_serialization();
    let path = parsed.path().trim_end_matches('/');
    Ok(Some(format!("{origin}{path}")))
}

fn map_token_err(flag: &str, err: TokenError) -> ConfigError {
    let (reason, len) = match err {
        TokenError::TooShort(n) => (RejectReason::TokenTooShort, n),
        TokenError::InvalidChar(n) => (RejectReason::TokenInvalidChar, n),
    };
    ConfigError::new(flag, reason, len)
}

fn load_token_from_env(
    env_raw: Option<&OsStr>,
    file_raw: Option<&OsStr>,
) -> Result<AuthToken, ConfigError> {
    let has_env = env_raw.is_some_and(|v| !v.is_empty());
    let has_file = file_raw.is_some_and(|v| !v.is_empty());
    if has_env && has_file {
        return Err(ConfigError::new(
            "WEB_TOOLS_MCP_TOKEN",
            RejectReason::ConflictingTokenSource,
            0,
        ));
    }
    if has_env {
        let Some(text) = env_raw.and_then(OsStr::to_str) else {
            return Err(ConfigError::new(
                "WEB_TOOLS_MCP_TOKEN",
                RejectReason::NonUtf8,
                env_raw.map_or(0, |v| v.as_encoded_bytes().len()),
            ));
        };
        return AuthToken::parse(text).map_err(|e| map_token_err("WEB_TOOLS_MCP_TOKEN", e));
    }
    if has_file {
        let Some(path_str) = require_utf8("WEB_TOOLS_MCP_TOKEN_FILE", file_raw)? else {
            return Err(ConfigError::new(
                "WEB_TOOLS_MCP_TOKEN_FILE",
                RejectReason::MissingToken,
                0,
            ));
        };
        let bytes = std::fs::read(Path::new(path_str)).map_err(|_| {
            ConfigError::new(
                "WEB_TOOLS_MCP_TOKEN_FILE",
                RejectReason::TokenFileUnreadable,
                path_str.len(),
            )
        })?;
        let raw_str = std::str::from_utf8(&bytes).map_err(|_| {
            ConfigError::new(
                "WEB_TOOLS_MCP_TOKEN_FILE",
                RejectReason::NonUtf8,
                bytes.len(),
            )
        })?;
        // Allow exactly one trailing newline from secret-file writers (e.g. Docker secrets).
        let trimmed = raw_str
            .strip_suffix("\r\n")
            .or_else(|| raw_str.strip_suffix('\n'))
            .unwrap_or(raw_str);
        return AuthToken::parse(trimmed)
            .map_err(|e| map_token_err("WEB_TOOLS_MCP_TOKEN_FILE", e));
    }
    Err(ConfigError::new(
        "WEB_TOOLS_MCP_TOKEN",
        RejectReason::MissingToken,
        0,
    ))
}

/// Validates and loads configuration from an iterator of `(key, value)` environment pairs.
///
/// Any unrecognized `WEB_TOOLS_*` key is rejected before listening so typos cannot silently
/// disable a security control.
pub fn from_pairs(pairs: &[(OsString, OsString)]) -> Result<Config, ConfigError> {
    let mut map: std::collections::BTreeMap<&str, &OsStr> = std::collections::BTreeMap::new();
    for (k, v) in pairs {
        let Some(key) = k.to_str() else {
            continue;
        };
        if key.starts_with("WEB_TOOLS_") {
            if !KNOWN_ENV_KEYS.contains(&key) {
                return Err(ConfigError::new(
                    key,
                    RejectReason::UnknownFlag,
                    v.as_encoded_bytes().len(),
                ));
            }
            map.insert(key, v.as_os_str());
        }
    }

    let enabled = parse_strict_bool("WEB_TOOLS_ENABLED", map.get("WEB_TOOLS_ENABLED").copied())?;
    if !enabled {
        return Err(ConfigError::new(
            "WEB_TOOLS_ENABLED",
            RejectReason::Disabled,
            0,
        ));
    }

    let listen_raw = require_utf8("WEB_TOOLS_LISTEN", map.get("WEB_TOOLS_LISTEN").copied())?
        .unwrap_or(DEFAULT_LISTEN);
    let listen = listen_raw.parse::<SocketAddr>().map_err(|_| {
        ConfigError::new(
            "WEB_TOOLS_LISTEN",
            RejectReason::InvalidSocketAddr,
            listen_raw.len(),
        )
    })?;

    let auth_token = load_token_from_env(
        map.get("WEB_TOOLS_MCP_TOKEN").copied(),
        map.get("WEB_TOOLS_MCP_TOKEN_FILE").copied(),
    )?;

    let searxng_url = parse_searxng_url(map.get("WEB_TOOLS_SEARXNG_URL").copied())?;
    let allowed_ports = parse_ports_strict(map.get("WEB_TOOLS_ALLOWED_PORTS").copied())?;

    let max_response_bytes = parse_usize_strict(
        "WEB_TOOLS_MAX_RESPONSE_BYTES",
        map.get("WEB_TOOLS_MAX_RESPONSE_BYTES").copied(),
        DEFAULT_MAX_RESPONSE_BYTES,
        1_024,
        HARD_MAX_RESPONSE_BYTES,
    )?;
    let max_output_chars = parse_usize_strict(
        "WEB_TOOLS_MAX_OUTPUT_CHARS",
        map.get("WEB_TOOLS_MAX_OUTPUT_CHARS").copied(),
        DEFAULT_MAX_OUTPUT_CHARS,
        100,
        HARD_MAX_OUTPUT_CHARS,
    )?;
    let request_timeout_ms = parse_u64_strict(
        "WEB_TOOLS_REQUEST_TIMEOUT_MS",
        map.get("WEB_TOOLS_REQUEST_TIMEOUT_MS").copied(),
        DEFAULT_REQUEST_TIMEOUT_MS,
        500,
        HARD_MAX_REQUEST_TIMEOUT_MS,
    )?;
    let search_timeout_ms = parse_u64_strict(
        "WEB_TOOLS_SEARCH_TIMEOUT_MS",
        map.get("WEB_TOOLS_SEARCH_TIMEOUT_MS").copied(),
        DEFAULT_SEARCH_TIMEOUT_MS,
        500,
        HARD_MAX_REQUEST_TIMEOUT_MS,
    )?;
    let max_redirects = parse_usize_strict(
        "WEB_TOOLS_MAX_REDIRECTS",
        map.get("WEB_TOOLS_MAX_REDIRECTS").copied(),
        DEFAULT_MAX_REDIRECTS,
        0,
        HARD_MAX_REDIRECTS,
    )?;
    let search_min_interval_ms = parse_u64_strict(
        "WEB_TOOLS_SEARCH_MIN_INTERVAL_MS",
        map.get("WEB_TOOLS_SEARCH_MIN_INTERVAL_MS").copied(),
        DEFAULT_SEARCH_MIN_INTERVAL_MS,
        MIN_SEARCH_INTERVAL_MS,
        MAX_SEARCH_INTERVAL_MS,
    )?;
    let search_max_queue = parse_usize_strict(
        "WEB_TOOLS_SEARCH_MAX_QUEUE",
        map.get("WEB_TOOLS_SEARCH_MAX_QUEUE").copied(),
        DEFAULT_SEARCH_MAX_QUEUE,
        1,
        HARD_MAX_SEARCH_QUEUE,
    )?;
    let host_min_interval_ms = parse_u64_strict(
        "WEB_TOOLS_HOST_MIN_INTERVAL_MS",
        map.get("WEB_TOOLS_HOST_MIN_INTERVAL_MS").copied(),
        DEFAULT_HOST_MIN_INTERVAL_MS,
        MIN_HOST_INTERVAL_MS,
        MAX_HOST_INTERVAL_MS,
    )?;
    let max_results = parse_usize_strict(
        "WEB_TOOLS_MAX_RESULTS",
        map.get("WEB_TOOLS_MAX_RESULTS").copied(),
        DEFAULT_MAX_RESULTS,
        1,
        HARD_MAX_RESULTS,
    )?;
    let robots_cache_ttl_secs = parse_u64_strict(
        "WEB_TOOLS_ROBOTS_CACHE_TTL_SECS",
        map.get("WEB_TOOLS_ROBOTS_CACHE_TTL_SECS").copied(),
        DEFAULT_ROBOTS_CACHE_TTL_SECS,
        60,
        86_400,
    )?;
    let robots_timeout_ms = parse_u64_strict(
        "WEB_TOOLS_ROBOTS_TIMEOUT_MS",
        map.get("WEB_TOOLS_ROBOTS_TIMEOUT_MS").copied(),
        DEFAULT_ROBOTS_TIMEOUT_MS,
        500,
        15_000,
    )?;

    Ok(Config {
        listen,
        auth_token,
        searxng_url,
        allowed_ports,
        max_response_bytes,
        max_output_chars,
        request_timeout: Duration::from_millis(request_timeout_ms),
        search_timeout: Duration::from_millis(search_timeout_ms),
        max_redirects,
        search_min_interval: Duration::from_millis(search_min_interval_ms),
        search_max_queue,
        host_min_interval: Duration::from_millis(host_min_interval_ms),
        max_results,
        robots_cache_ttl: Duration::from_secs(robots_cache_ttl_secs),
        robots_timeout: Duration::from_millis(robots_timeout_ms),
        user_agent: DEFAULT_USER_AGENT.to_owned(),
    })
}

/// Loads configuration from the real process environment.
pub fn from_env() -> Result<Config, ConfigError> {
    let pairs: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    from_pairs(&pairs)
}
