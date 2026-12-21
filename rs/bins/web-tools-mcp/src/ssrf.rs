//! Dial-time SSRF protection and URL parser-differential defense.
//!
//! Enforces:
//! - Strict pre-parse checks (reject ASCII control chars, whitespace, non-ASCII, backslashes
//!   in authority, userinfo `@`, percent-encoding in host, empty host).
//! - Scheme allowlist (`http` / `https` only).
//! - Port allowlist (default `{80, 443}`).
//! - Non-canonical numeric host rejection (decimal/octal/hex/short IPv4 forms such as
//!   `2130706433`, `0177.0.0.1`, `0x7f000001`, `127.1`, `010.0.0.1` fail closed even before // host-hygiene: allow private-ipv4 -- doc example of non-canonical IPv4 rejected by SSRF guard
//!   WHATWG normalization to close parser-differential gaps).
//! - Core URL & IP checks via `ssrf_policy::check_url` and `egress::is_private_ip` (loopback,
//!   RFC1918, link-local, CGNAT, metadata, multicast, reserved, documentation, benchmarking,
//!   IPv6 loopback/unspecified/ULA/link-local/6to4/Teredo/zones), plus unconditional rejection of
//!   ALL IPv4-mapped IPv6 addresses (`::ffff:0:0/96`, including mapped public IPv4) to prevent
//!   dual-stack parser differentials.
//! - Blocked metadata & local hostnames (`metadata.google.internal`, `metadata.goog`, // host-hygiene: allow local-hostname -- doc example of blocked cloud metadata hostname
//!   `metadata`, `instance-data`, `localhost`, `*.localhost`, `*.local`, `*.lan`, `*.home`,
//!   `*.internal`, `*.home.arpa`, `*.ts.net`, `wpad`, `isatap`).
//! - Single DNS lookup via [`DnsResolver`], verifying the result is non-empty and EVERY address
//!   is public, returning the exact pinned [`SocketAddr`] for TCP connect (zero TOCTOU).

use ssrf_policy::{addresses_public, check_url, is_private_ip, Kind, Mode};
use std::collections::BTreeSet;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::time::Duration;
use url::{Host, Url};

pub const MAX_URL_LEN: usize = 2_048;
pub const DNS_LOOKUP_TIMEOUT_MS: u64 = 3_000;

const BLOCKED_EXACT_HOSTS: &[&str] = &[
    "localhost",
    "metadata",
    "metadata.google.internal", // host-hygiene: allow local-hostname -- blocked cloud metadata hostname
    "metadata.goog",
    "instance-data",
    "wpad",
    "isatap",
];

const BLOCKED_SUFFIXES: &[&str] = &[
    ".localhost",
    ".local",
    ".lan",
    ".home",
    ".internal",
    ".home.arpa",
    ".ts.net",
];

/// Fixed, content-free SSRF refusal reasons (never echo attacker input).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SsrfError {
    UrlTooLong,
    ControlOrWhitespace,
    NonAscii,
    BackslashInAuthority,
    UserInfoForbidden,
    PercentEncodedHost,
    InvalidUrl,
    SchemeForbidden,
    PortForbidden,
    NonCanonicalIpHost,
    BlockedHost,
    TrailingDot,
    IdnHost,
    PrivateAddress,
    DnsEmptyOrFailed,
    DnsContainsPrivateAddress,
}

impl SsrfError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::UrlTooLong => "url_too_long",
            Self::ControlOrWhitespace => "control_or_whitespace",
            Self::NonAscii => "non_ascii",
            Self::BackslashInAuthority => "backslash_in_authority",
            Self::UserInfoForbidden => "userinfo_forbidden",
            Self::PercentEncodedHost => "percent_encoded_host",
            Self::InvalidUrl => "invalid_url",
            Self::SchemeForbidden => "scheme_forbidden",
            Self::PortForbidden => "port_forbidden",
            Self::NonCanonicalIpHost => "non_canonical_ip_host",
            Self::BlockedHost => "blocked_host",
            Self::TrailingDot => "trailing_dot",
            Self::IdnHost => "idn_host",
            Self::PrivateAddress => "private_address",
            Self::DnsEmptyOrFailed => "dns_empty_or_failed",
            Self::DnsContainsPrivateAddress => "dns_contains_private_address",
        }
    }
}

/// Validated URL before DNS resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedUrl {
    pub url: Url,
    pub host: String,
    pub port: u16,
    pub is_tls: bool,
    pub kind: Kind,
}

/// Validated target pinned to a concrete public [`SocketAddr`] for dial-time connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedTarget {
    pub url: Url,
    pub host: String,
    pub port: u16,
    pub is_tls: bool,
    pub pinned_addr: SocketAddr,
}

/// Async DNS resolver abstraction so tests can inject deterministic or rebinding sequences.
pub trait DnsResolver: Send + Sync {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + Send + 'a>>;
}

/// Production DNS resolver backed by `tokio::net::lookup_host` with a bounded timeout.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemDnsResolver;

impl DnsResolver for SystemDnsResolver {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + Send + 'a>> {
        Box::pin(async move {
            let fut = tokio::net::lookup_host((host, port));
            match tokio::time::timeout(Duration::from_millis(DNS_LOOKUP_TIMEOUT_MS), fut).await {
                Ok(Ok(addrs)) => addrs.map(|sa| sa.ip()).collect(),
                _ => Vec::new(),
            }
        })
    }
}

/// Extracts the raw authority slice between `://` and the first `/`, `?`, `#`, or end.
fn raw_authority(raw: &str) -> Result<&str, SsrfError> {
    let Some((_, after_scheme)) = raw.split_once("://") else {
        return Err(SsrfError::InvalidUrl);
    };
    let end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let auth = after_scheme.get(..end).ok_or(SsrfError::InvalidUrl)?;
    if auth.is_empty() {
        return Err(SsrfError::InvalidUrl);
    }
    Ok(auth)
}

/// Extracts the raw host portion from a validated authority (no `@`, no `\`).
fn raw_host_from_authority(auth: &str) -> Result<&str, SsrfError> {
    if auth.starts_with('[') {
        let Some(close) = auth.find(']') else {
            return Err(SsrfError::InvalidUrl);
        };
        let host = auth.get(1..close).ok_or(SsrfError::InvalidUrl)?;
        let rest = auth.get(close + 1..).unwrap_or("");
        if !rest.is_empty() && !rest.starts_with(':') {
            return Err(SsrfError::InvalidUrl);
        }
        return Ok(host);
    }
    // Reject extra colons outside IPv6 brackets (e.g. malformed port or IPv6 without brackets).
    let mut parts = auth.split(':');
    let host = parts.next().unwrap_or("");
    if host.is_empty() {
        return Err(SsrfError::InvalidUrl);
    }
    if let Some(port_part) = parts.next() {
        if parts.next().is_some() {
            return Err(SsrfError::InvalidUrl);
        }
        if !port_part.is_empty() && !port_part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(SsrfError::PortForbidden);
        }
    }
    Ok(host)
}

/// Returns `true` if `host` looks like a numeric/hex/octal IPv4 obfuscation rather than a normal
/// DNS name or canonical dotted-quad IPv4 literal.
fn is_non_canonical_numeric_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.is_empty() {
        return true;
    }
    let last_looks_numeric = labels.last().is_some_and(|l| {
        !l.is_empty()
            && (l.bytes().all(|b| b.is_ascii_digit())
                || (l.starts_with("0x")
                    && l.len() > 2
                    && l.bytes().skip(2).all(|b| b.is_ascii_hexdigit())))
    });
    if !last_looks_numeric {
        return false;
    }
    // Must be strictly 4 canonical decimal octets (0..=255, no leading zero).
    !egress::is_ipv4(&lower)
}

fn is_ipv4_mapped_ipv6(ip: std::net::Ipv6Addr) -> bool {
    matches!(ip.segments(), [0, 0, 0, 0, 0, 0xffff, _, _])
}

fn is_blocked_hostname(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if BLOCKED_EXACT_HOSTS.contains(&lower.as_str()) {
        return true;
    }
    BLOCKED_SUFFIXES.iter().any(|suf| lower.ends_with(suf))
}

/// Checks raw URL syntax, scheme, port allowlist, parser differentials, blocked names, and
/// literal IP privacy rules WITHOUT performing DNS.
pub fn validate_url_syntax(
    raw: &str,
    allowed_ports: &BTreeSet<u16>,
) -> Result<ValidatedUrl, SsrfError> {
    if raw.is_empty() {
        return Err(SsrfError::InvalidUrl);
    }
    if raw.len() > MAX_URL_LEN {
        return Err(SsrfError::UrlTooLong);
    }
    if raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(SsrfError::ControlOrWhitespace);
    }
    if !raw.is_ascii() {
        return Err(SsrfError::NonAscii);
    }
    if raw.contains('\\') {
        return Err(SsrfError::BackslashInAuthority);
    }
    // Check scheme prefix strictly before parsing (rejects `http:example.com`, `javascript:`, etc.).
    let Some((raw_scheme, _)) = raw.split_once("://") else {
        return Err(if raw.contains(':') {
            SsrfError::SchemeForbidden
        } else {
            SsrfError::InvalidUrl
        });
    };
    if !raw_scheme.eq_ignore_ascii_case("http") && !raw_scheme.eq_ignore_ascii_case("https") {
        return Err(SsrfError::SchemeForbidden);
    }

    let auth = raw_authority(raw)?;
    if auth.contains('\\') {
        return Err(SsrfError::BackslashInAuthority);
    }
    if auth.contains('@') {
        return Err(SsrfError::UserInfoForbidden);
    }
    let raw_host = raw_host_from_authority(auth)?;
    if raw_host.contains('%') {
        return Err(SsrfError::PercentEncodedHost);
    }
    if raw_host.ends_with('.') {
        return Err(SsrfError::TrailingDot);
    }
    if !raw_host.contains(':') && is_non_canonical_numeric_host(raw_host) {
        return Err(SsrfError::NonCanonicalIpHost);
    }
    if is_blocked_hostname(raw_host) {
        return Err(SsrfError::BlockedHost);
    }

    // Check against Noevia's canonical `ssrf-policy` WHATWG validator.
    let accepted = check_url(raw, Mode::Fetch, false).map_err(|r| match r {
        ssrf_policy::Refusal::Unparseable => SsrfError::InvalidUrl,
        ssrf_policy::Refusal::Scheme => SsrfError::SchemeForbidden,
        ssrf_policy::Refusal::Credentials => SsrfError::UserInfoForbidden,
        ssrf_policy::Refusal::PrivateAddress => SsrfError::PrivateAddress,
        ssrf_policy::Refusal::BlockedName => SsrfError::BlockedHost,
        ssrf_policy::Refusal::TrailingDot => SsrfError::TrailingDot,
        ssrf_policy::Refusal::Idn => SsrfError::IdnHost,
    })?;

    let url = Url::parse(raw).map_err(|_| SsrfError::InvalidUrl)?;
    let is_tls = url.scheme() == "https";
    let port = url
        .port_or_known_default()
        .ok_or(SsrfError::PortForbidden)?;
    if !allowed_ports.contains(&port) {
        return Err(SsrfError::PortForbidden);
    }
    if (is_tls && port == 80) || (!is_tls && port == 443) {
        return Err(SsrfError::PortForbidden);
    }

    // Double-check serialized host matches raw host (case-insensitive) to close parser differentials.
    match url.host() {
        Some(Host::Domain(d)) => {
            if !d.eq_ignore_ascii_case(raw_host) {
                return Err(SsrfError::InvalidUrl);
            }
            if is_blocked_hostname(d) {
                return Err(SsrfError::BlockedHost);
            }
        }
        Some(Host::Ipv4(ip)) => {
            if ip.to_string() != raw_host {
                return Err(SsrfError::NonCanonicalIpHost);
            }
            if is_private_ip(&ip.to_string()) {
                return Err(SsrfError::PrivateAddress);
            }
        }
        Some(Host::Ipv6(ip)) => {
            if is_ipv4_mapped_ipv6(ip) || is_private_ip(&ip.to_string()) {
                return Err(SsrfError::PrivateAddress);
            }
        }
        None => return Err(SsrfError::InvalidUrl),
    }

    Ok(ValidatedUrl {
        url,
        host: accepted.host,
        port,
        is_tls,
        kind: accepted.kind,
    })
}

/// Validates a URL, resolves DNS exactly ONCE (when hostname), verifies EVERY returned address is
/// public, and returns a [`PinnedTarget`] with the concrete [`SocketAddr`] to dial.
pub async fn resolve_and_pin(
    raw: &str,
    allowed_ports: &BTreeSet<u16>,
    resolver: &dyn DnsResolver,
) -> Result<PinnedTarget, SsrfError> {
    let validated = validate_url_syntax(raw, allowed_ports)?;
    let pinned_ip: IpAddr = match validated.kind {
        Kind::Ip => {
            let ip: IpAddr = validated
                .host
                .parse()
                .map_err(|_| SsrfError::PrivateAddress)?;
            if matches!(ip, IpAddr::V6(v6) if is_ipv4_mapped_ipv6(v6))
                || is_private_ip(&ip.to_string())
            {
                return Err(SsrfError::PrivateAddress);
            }
            ip
        }
        Kind::Name => {
            let addrs = resolver.resolve(&validated.host, validated.port).await;
            if addrs.is_empty() {
                return Err(SsrfError::DnsEmptyOrFailed);
            }
            if addrs
                .iter()
                .any(|ip| matches!(ip, IpAddr::V6(v6) if is_ipv4_mapped_ipv6(*v6)))
            {
                return Err(SsrfError::DnsContainsPrivateAddress);
            }
            let as_strings: Vec<String> = addrs.iter().map(ToString::to_string).collect();
            let refs: Vec<&str> = as_strings.iter().map(String::as_str).collect();
            if !addresses_public(&refs) {
                return Err(SsrfError::DnsContainsPrivateAddress);
            }
            addrs.first().copied().ok_or(SsrfError::DnsEmptyOrFailed)?
        }
    };
    Ok(PinnedTarget {
        url: validated.url,
        host: validated.host,
        port: validated.port,
        is_tls: validated.is_tls,
        pinned_addr: SocketAddr::new(pinned_ip, validated.port),
    })
}
