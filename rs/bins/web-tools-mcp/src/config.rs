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

use crate::auth::{AuthToken, TokenError, MAX_TOKEN_LEN};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io::Read;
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
pub const DEFAULT_HEADER_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_BODY_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_MAX_CONNECTIONS: usize = 64;
pub const HARD_MAX_CONNECTIONS: usize = 256;
pub const DEFAULT_MAX_CONCURRENT_READS: usize = 4;
pub const DEFAULT_MAX_CONCURRENT_SEARCHES: usize = 2;
pub const HARD_MAX_CONCURRENCY: usize = 4;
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
    "WEB_TOOLS_RENDER_ENABLED",
    "WEB_TOOLS_RENDER_TOKEN_FILE",
    "WEB_TOOLS_SEARXNG_URL",
    "WEB_TOOLS_ALLOWED_HOSTS",
    "WEB_TOOLS_ALLOWED_ORIGINS",
    "WEB_TOOLS_ALLOWED_PORTS",
    "WEB_TOOLS_MAX_RESPONSE_BYTES",
    "WEB_TOOLS_MAX_OUTPUT_CHARS",
    "WEB_TOOLS_REQUEST_TIMEOUT_MS",
    "WEB_TOOLS_SEARCH_TIMEOUT_MS",
    "WEB_TOOLS_HEADER_TIMEOUT_MS",
    "WEB_TOOLS_BODY_TIMEOUT_MS",
    "WEB_TOOLS_MAX_CONNECTIONS",
    "WEB_TOOLS_MAX_CONCURRENT_READS",
    "WEB_TOOLS_MAX_CONCURRENT_SEARCHES",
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
    TokenFileTooLarge,
    TokenFileNotRegular,
    TokenFileInsecurePermissions,
    InvalidUrl,
    InvalidSocketAddr,
    InvalidHost,
    InvalidOrigin,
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
            Self::TokenFileTooLarge => "token_file_too_large",
            Self::TokenFileNotRegular => "token_file_not_regular",
            Self::TokenFileInsecurePermissions => "token_file_insecure_permissions",
            Self::InvalidUrl => "invalid_url",
            Self::InvalidSocketAddr => "invalid_socket_addr",
            Self::InvalidHost => "invalid_host",
            Self::InvalidOrigin => "invalid_origin",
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
    pub render_token: Option<AuthToken>,
    pub searxng_url: Option<String>,
    pub allowed_hosts: BTreeSet<String>,
    pub allowed_origins: BTreeSet<String>,
    pub allowed_ports: BTreeSet<u16>,
    pub max_response_bytes: usize,
    pub max_output_chars: usize,
    pub request_timeout: Duration,
    pub search_timeout: Duration,
    pub header_timeout: Duration,
    pub body_timeout: Duration,
    pub max_connections: usize,
    pub max_concurrent_reads: usize,
    pub max_concurrent_searches: usize,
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
            .field("allowed_hosts", &self.allowed_hosts)
            .field("allowed_origins_count", &self.allowed_origins.len())
            .field("allowed_ports", &self.allowed_ports)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("max_output_chars", &self.max_output_chars)
            .field("request_timeout", &self.request_timeout)
            .field("search_timeout", &self.search_timeout)
            .field("header_timeout", &self.header_timeout)
            .field("body_timeout", &self.body_timeout)
            .field("max_connections", &self.max_connections)
            .field("max_concurrent_reads", &self.max_concurrent_reads)
            .field("max_concurrent_searches", &self.max_concurrent_searches)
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

/// Validates and normalizes an allowed `Host` header value (`host:port` or `host`).
/// Rejects wildcards, whitespace, control chars, non-ASCII, slashes, `@`, and invalid ports.
pub fn normalize_allowed_host(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > 255
        || !raw.is_ascii()
        || raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || raw.contains(['/', '\\', '@', '?', '#', '*'])
    {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        if addr.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        if let Some(port_s) = after.strip_prefix(':') {
            if port_s.is_empty()
                || port_s.starts_with('0')
                || !port_s.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let p = port_s.parse::<u16>().ok()?;
            if p == 0 {
                return None;
            }
            return Some(format!("[{addr}]:{p}"));
        }
        if !after.is_empty() {
            return None;
        }
        return Some(format!("[{addr}]"));
    }
    let mut parts = lower.split(':');
    let host = parts.next()?;
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    if let Some(port_s) = parts.next() {
        if parts.next().is_some()
            || port_s.is_empty()
            || port_s.starts_with('0')
            || !port_s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let p = port_s.parse::<u16>().ok()?;
        if p == 0 {
            return None;
        }
        return Some(format!("{host}:{p}"));
    }
    Some(host.to_owned())
}

fn default_allowed_hosts(listen: SocketAddr) -> BTreeSet<String> {
    let port = listen.port();
    let mut hosts = BTreeSet::new();
    if listen.ip().is_unspecified() {
        if port > 0 {
            hosts.insert(format!("127.0.0.1:{port}"));
            hosts.insert(format!("localhost:{port}"));
            hosts.insert(format!("[::1]:{port}"));
            hosts.insert(format!("web-tools-mcp:{port}"));
        }
    } else {
        hosts.insert(listen.to_string().to_ascii_lowercase());
        if listen.ip().is_loopback() && port > 0 {
            hosts.insert(format!("localhost:{port}"));
        }
    }
    hosts
}

fn parse_allowed_hosts(
    raw: Option<&OsStr>,
    listen: SocketAddr,
) -> Result<BTreeSet<String>, ConfigError> {
    let name = "WEB_TOOLS_ALLOWED_HOSTS";
    let Some(text) = require_utf8(name, raw)? else {
        return Ok(default_allowed_hosts(listen));
    };
    let mut hosts = BTreeSet::new();
    for part in text.split(',') {
        let Some(norm) = normalize_allowed_host(part) else {
            return Err(ConfigError::new(
                name,
                RejectReason::InvalidHost,
                text.len(),
            ));
        };
        hosts.insert(norm);
    }
    if hosts.is_empty() {
        return Err(ConfigError::new(
            name,
            RejectReason::InvalidHost,
            text.len(),
        ));
    }
    Ok(hosts)
}

/// Validates and normalizes an explicit browser `Origin` allowlist entry (`http(s)://host[:port]`).
/// Wildcards, credentials, paths, queries, fragments, and trailing slashes are rejected.
pub fn normalize_allowed_origin(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > 255
        || !raw.is_ascii()
        || raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || raw.contains(['\\', '*', '@', '?', '#'])
    {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path() != "/"
    {
        return None;
    }
    // Reject explicit trailing slash in input so entries stay canonical origin strings.
    if raw.ends_with('/') {
        return None;
    }
    Some(parsed.origin().ascii_serialization().to_ascii_lowercase())
}

fn parse_allowed_origins(raw: Option<&OsStr>) -> Result<BTreeSet<String>, ConfigError> {
    let name = "WEB_TOOLS_ALLOWED_ORIGINS";
    let Some(text) = require_utf8(name, raw)? else {
        return Ok(BTreeSet::new());
    };
    let mut origins = BTreeSet::new();
    for part in text.split(',') {
        let Some(norm) = normalize_allowed_origin(part) else {
            return Err(ConfigError::new(
                name,
                RejectReason::InvalidOrigin,
                text.len(),
            ));
        };
        origins.insert(norm);
    }
    Ok(origins)
}

fn parse_searxng_url(raw: Option<&OsStr>) -> Result<Option<String>, ConfigError> {
    let name = "WEB_TOOLS_SEARXNG_URL";
    let Some(text) = require_utf8(name, raw)? else {
        return Ok(None);
    };
    let parsed = Url::parse(text)
        .map_err(|_| ConfigError::new(name, RejectReason::InvalidUrl, text.len()))?;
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

/// Reads a token file with a hard upper bound (`MAX_TOKEN_LEN + 16` bytes) after verifying it is
/// a regular file (refusing symlinks, FIFOs, sockets, devices, directories, and group/other-
/// writable modes on Unix) so `WEB_TOOLS_MCP_TOKEN_FILE` cannot hang, follow symlinks, read a
/// world/group-writable token, or exhaust memory.
fn read_token_file_bounded(flag: &str, path: &Path) -> Result<Vec<u8>, ConfigError> {
    let path_len = path.as_os_str().as_encoded_bytes().len();
    let pre_meta = std::fs::symlink_metadata(path).map_err(|_| {
        ConfigError::new(
            flag,
            RejectReason::TokenFileUnreadable,
            path_len,
        )
    })?;
    if pre_meta.file_type().is_symlink() || !pre_meta.is_file() {
        return Err(ConfigError::new(
            flag,
            RejectReason::TokenFileNotRegular,
            path_len,
        ));
    }
    let file = std::fs::File::open(path).map_err(|_| {
        ConfigError::new(
            flag,
            RejectReason::TokenFileUnreadable,
            path_len,
        )
    })?;
    let meta = file.metadata().map_err(|_| {
        ConfigError::new(
            flag,
            RejectReason::TokenFileUnreadable,
            path_len,
        )
    })?;
    if !meta.is_file() {
        return Err(ConfigError::new(
            flag,
            RejectReason::TokenFileNotRegular,
            path_len,
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if pre_meta.dev() != meta.dev() || pre_meta.ino() != meta.ino() {
            return Err(ConfigError::new(
                flag,
                RejectReason::TokenFileNotRegular,
                path_len,
            ));
        }
        let mode = meta.permissions().mode();
        if mode & 0o022 != 0 {
            return Err(ConfigError::new(
                flag,
                RejectReason::TokenFileInsecurePermissions,
                path_len,
            ));
        }
    }
    let max_read = (MAX_TOKEN_LEN + 16) as u64;
    let mut bytes = Vec::with_capacity(MAX_TOKEN_LEN + 16);
    file.take(max_read).read_to_end(&mut bytes).map_err(|_| {
        ConfigError::new(
            flag,
            RejectReason::TokenFileUnreadable,
            path_len,
        )
    })?;
    if bytes.len() as u64 >= max_read {
        return Err(ConfigError::new(
            flag,
            RejectReason::TokenFileTooLarge,
            bytes.len(),
        ));
    }
    Ok(bytes)
}

fn load_token_file(flag: &str, raw_path: Option<&OsStr>) -> Result<AuthToken, ConfigError> {
    let path = require_utf8(flag, raw_path)?
        .ok_or_else(|| ConfigError::new(flag, RejectReason::MissingToken, 0))?;
    let bytes = read_token_file_bounded(flag, Path::new(path))?;
    let raw = std::str::from_utf8(&bytes)
        .map_err(|_| ConfigError::new(flag, RejectReason::NonUtf8, bytes.len()))?;
    // Allow one trailing newline from secret-file writers.
    let token = raw.strip_suffix("\r\n").or_else(|| raw.strip_suffix('\n')).unwrap_or(raw);
    AuthToken::parse(token).map_err(|err| map_token_err(flag, err))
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
        return load_token_file("WEB_TOOLS_MCP_TOKEN_FILE", file_raw);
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

    let render_token = if parse_strict_bool(
        "WEB_TOOLS_RENDER_ENABLED",
        map.get("WEB_TOOLS_RENDER_ENABLED").copied(),
    )? {
        let flag = "WEB_TOOLS_RENDER_TOKEN_FILE";
        Some(load_token_file(flag, map.get(flag).copied())?)
    } else {
        None
    };

    let searxng_url = parse_searxng_url(map.get("WEB_TOOLS_SEARXNG_URL").copied())?;
    let allowed_hosts = parse_allowed_hosts(map.get("WEB_TOOLS_ALLOWED_HOSTS").copied(), listen)?;
    let allowed_origins = parse_allowed_origins(map.get("WEB_TOOLS_ALLOWED_ORIGINS").copied())?;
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
    let header_timeout_ms = parse_u64_strict(
        "WEB_TOOLS_HEADER_TIMEOUT_MS",
        map.get("WEB_TOOLS_HEADER_TIMEOUT_MS").copied(),
        DEFAULT_HEADER_TIMEOUT_MS,
        500,
        HARD_MAX_REQUEST_TIMEOUT_MS,
    )?;
    let body_timeout_ms = parse_u64_strict(
        "WEB_TOOLS_BODY_TIMEOUT_MS",
        map.get("WEB_TOOLS_BODY_TIMEOUT_MS").copied(),
        DEFAULT_BODY_TIMEOUT_MS,
        500,
        HARD_MAX_REQUEST_TIMEOUT_MS,
    )?;
    let max_connections = parse_usize_strict(
        "WEB_TOOLS_MAX_CONNECTIONS",
        map.get("WEB_TOOLS_MAX_CONNECTIONS").copied(),
        DEFAULT_MAX_CONNECTIONS,
        1,
        HARD_MAX_CONNECTIONS,
    )?;
    let max_concurrent_reads = parse_usize_strict(
        "WEB_TOOLS_MAX_CONCURRENT_READS",
        map.get("WEB_TOOLS_MAX_CONCURRENT_READS").copied(),
        DEFAULT_MAX_CONCURRENT_READS,
        1,
        HARD_MAX_CONCURRENCY,
    )?;
    let max_concurrent_searches = parse_usize_strict(
        "WEB_TOOLS_MAX_CONCURRENT_SEARCHES",
        map.get("WEB_TOOLS_MAX_CONCURRENT_SEARCHES").copied(),
        DEFAULT_MAX_CONCURRENT_SEARCHES,
        1,
        HARD_MAX_CONCURRENCY,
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
        render_token,
        searxng_url,
        allowed_hosts,
        allowed_origins,
        allowed_ports,
        max_response_bytes,
        max_output_chars,
        request_timeout: Duration::from_millis(request_timeout_ms),
        search_timeout: Duration::from_millis(search_timeout_ms),
        header_timeout: Duration::from_millis(header_timeout_ms),
        body_timeout: Duration::from_millis(body_timeout_ms),
        max_connections,
        max_concurrent_reads,
        max_concurrent_searches,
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
