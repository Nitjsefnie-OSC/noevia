//! Dial-time SSRF-pinned HTTP/1.1 + rustls HTTPS page fetcher.
//!
//! Security properties:
//! - Connects TCP directly to the validated, pinned [`SocketAddr`] (zero second DNS lookup,
//!   including reusing the pinned IP when fetching cold `robots.txt` for the same origin — L2).
//! - TLS certificate verification uses `webpki-roots` and the original hostname SNI.
//! - Zero cookies (never sends `Cookie`, ignores `Set-Cookie`).
//! - Optional JavaScript rendering is confined to an offline sidecar.
//! - Zero stealth, zero anti-bot/CAPTCHA bypass, zero Tor, zero proxy env vars.
//! - Sends `Accept-Encoding: identity` (no auto-decompression / gzip-bomb surface).
//! - Re-validates every redirect hop (blocks `https -> http` downgrade, backslashes anywhere in
//!   `Location`, scheme/port, parser differentials, percent-decoded egress secret scrub,
//!   `robots.txt`, deadline-aware per-host pacing, DNS resolution + pinning) up to `max_redirects`.
//! - Fails closed on `robots.txt` fetch error, `401`, `403`, `5xx`, or invalid UTF-8 body (M2).
//! - Sanitizes ALL allowed MIME types (HTML, XHTML, plain text, markdown, XML, RSS, Atom, JSON)
//!   against `<script>`, controls/ESC, bidi overrides, zero-width, Unicode Tag chars, and
//!   envelope delimiter breakouts (H3).

use crate::auth::AuthToken;
use crate::pacer::HostPacer;
use crate::renderer::OfflineRenderer;
use crate::robots::{RobotsCache, RobotsPolicy, MAX_ROBOTS_BYTES, OUR_AGENT_TOKEN};
use crate::scrub::url_contains_secret;
use crate::ssrf::{resolve_and_pin, DnsResolver, PinnedTarget, SsrfError};
use crate::taint::{sanitize_untrusted_async, wrap_read_bounded, TaintedReadEnvelope};
use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper::header::{
    HeaderValue, ACCEPT, ACCEPT_ENCODING, HOST, LOCATION, RETRY_AFTER, USER_AGENT,
};
use hyper::Request;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;

const ALLOWED_CONTENT_TYPES: &[&str] = &[
    "text/html",
    "application/xhtml+xml",
    "text/plain",
    "text/markdown",
    "text/xml",
    "application/xml",
    "application/json",
    "application/atom+xml",
    "application/rss+xml",
];

/// Content-free error returned by [`SafeFetcher::fetch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    Ssrf(SsrfError),
    SecretInUrl,
    TooManyRedirects,
    RedirectMissingLocation,
    RedirectDowngrade,
    RobotsDisallowed,
    RobotsFetchFailed,
    UpstreamStatus(u16),
    ContentTypeDisallowed,
    BodyTooLarge,
    Timeout,
    Transport,
    InvalidUtf8,
}

impl FetchError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Ssrf(e) => e.code(),
            Self::SecretInUrl => "secret_in_url",
            Self::TooManyRedirects => "too_many_redirects",
            Self::RedirectMissingLocation => "redirect_missing_location",
            Self::RedirectDowngrade => "redirect_downgrade",
            Self::RobotsDisallowed => "robots_disallowed",
            Self::RobotsFetchFailed => "robots_fetch_failed",
            Self::UpstreamStatus(_) => "upstream_status",
            Self::ContentTypeDisallowed => "content_type_disallowed",
            Self::BodyTooLarge => "body_too_large",
            Self::Timeout => "timeout",
            Self::Transport => "transport",
            Self::InvalidUtf8 => "invalid_utf8",
        }
    }
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UpstreamStatus(status) => write!(f, "upstream_status:{status}"),
            other => f.write_str(other.code()),
        }
    }
}

/// Raw HTTP response returned by a single dial-time-pinned GET.
#[derive(Debug)]
pub struct RawResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub location: Option<String>,
    pub retry_after: Option<String>,
    pub body: Vec<u8>,
}

/// Runtime settings for [`SafeFetcher`]. Custom `Debug` redacts `own_secret` (M1).
#[derive(Clone)]
pub struct FetcherSettings {
    pub allowed_ports: BTreeSet<u16>,
    pub max_response_bytes: usize,
    pub max_output_chars: usize,
    pub request_timeout: Duration,
    pub robots_timeout: Duration,
    pub max_redirects: usize,
    pub user_agent: String,
    pub own_secret: String,
}

impl fmt::Debug for FetcherSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetcherSettings")
            .field("allowed_ports", &self.allowed_ports)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("max_output_chars", &self.max_output_chars)
            .field("request_timeout", &self.request_timeout)
            .field("robots_timeout", &self.robots_timeout)
            .field("max_redirects", &self.max_redirects)
            .field("user_agent", &self.user_agent)
            .field("own_secret", &"<redacted>")
            .finish()
    }
}

/// Safe HTTP page fetcher enforcing SSRF pinning, robots.txt, pacing, and taint wrapping.
pub struct SafeFetcher {
    settings: FetcherSettings,
    resolver: Arc<dyn DnsResolver>,
    host_pacer: Arc<HostPacer>,
    robots_cache: Arc<RobotsCache>,
    tls_connector: TlsConnector,
    renderer: Option<OfflineRenderer>,
}

impl fmt::Debug for SafeFetcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SafeFetcher")
            .field("settings", &self.settings)
            .finish()
    }
}

impl SafeFetcher {
    pub fn new(
        settings: FetcherSettings,
        resolver: Arc<dyn DnsResolver>,
        host_pacer: Arc<HostPacer>,
        robots_cache: Arc<RobotsCache>,
    ) -> Result<Self, String> {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|_| "tls_config_failed".to_owned())?
                .with_root_certificates(root_store)
                .with_no_client_auth();
        Ok(Self {
            settings,
            resolver,
            host_pacer,
            robots_cache,
            tls_connector: TlsConnector::from(Arc::new(tls_config)),
            renderer: None,
        })
    }

    pub(crate) fn with_renderer(mut self, token: Option<AuthToken>) -> Self {
        self.renderer = token.map(OfflineRenderer::new);
        self
    }

    pub(crate) fn render_enabled(&self) -> bool {
        self.renderer.is_some()
    }

    pub fn tracked_hosts(&self) -> usize {
        self.host_pacer.tracked_hosts()
    }

    /// Fetches a public URL through full SSRF pinning, `robots.txt` check, per-host pacing,
    /// per-hop redirect validation, content-type/size/time caps, full sanitization, and taint framing.
    pub async fn fetch(
        &self,
        initial_url: &str,
        max_chars_override: Option<usize>,
    ) -> Result<TaintedReadEnvelope, FetchError> {
        self.fetch_impl(
            initial_url,
            max_chars_override,
            #[cfg(test)]
            None,
        )
        .await
    }

    async fn fetch_impl(
        &self,
        initial_url: &str,
        max_chars_override: Option<usize>,
        #[cfg(test)] test_connect_addr: Option<std::net::SocketAddr>,
    ) -> Result<TaintedReadEnvelope, FetchError> {
        let deadline = Instant::now() + self.settings.request_timeout;
        let max_chars = max_chars_override
            .unwrap_or(self.settings.max_output_chars)
            .clamp(100, self.settings.max_output_chars);

        let mut current_url = initial_url.to_owned();
        let mut redirects_followed = 0usize;

        loop {
            if Instant::now() >= deadline {
                return Err(FetchError::Timeout);
            }
            if url_contains_secret(&current_url, &self.settings.own_secret)
                || self
                    .renderer
                    .as_ref()
                    .is_some_and(|renderer| renderer.url_contains_token(&current_url))
            {
                return Err(FetchError::SecretInUrl);
            }

            #[allow(unused_mut)]
            let mut target = resolve_and_pin(
                &current_url,
                &self.settings.allowed_ports,
                self.resolver.as_ref(),
            )
            .await
            .map_err(FetchError::Ssrf)?;

            // Test-only local socket redirect (compiled out in non-test builds; production always
            // connects strictly to the validated public pinned_addr).
            #[cfg(test)]
            if let Some(addr) = test_connect_addr {
                target.pinned_addr = addr;
            }

            // Respect robots.txt for the target origin (reuses target's pinned IP — zero 2nd DNS).
            let policy = self.fetch_or_get_robots(&target, deadline).await?;
            let path_and_query = path_with_query(&target.url);
            if !policy.is_allowed(&path_and_query) {
                return Err(FetchError::RobotsDisallowed);
            }

            // Pace per-host while respecting the request deadline (M4).
            let remaining_before_pace = deadline.saturating_duration_since(Instant::now());
            if remaining_before_pace.is_zero() {
                return Err(FetchError::Timeout);
            }
            self.host_pacer
                .wait_turn_within(&target.host, policy.crawl_delay(), remaining_before_pace)
                .await
                .map_err(|_| FetchError::Timeout)?;

            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(FetchError::Timeout);
            }

            let resp = self
                .pinned_get(&target, remaining, self.settings.max_response_bytes, false)
                .await?;

            // Handle redirects hop by hop — never follow automatically.
            if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
                if redirects_followed >= self.settings.max_redirects {
                    return Err(FetchError::TooManyRedirects);
                }
                let loc = resp
                    .location
                    .as_deref()
                    .ok_or(FetchError::RedirectMissingLocation)?;
                validate_redirect_location(loc)?;
                let next_url = target
                    .url
                    .join(loc)
                    .map_err(|_| FetchError::Ssrf(SsrfError::InvalidUrl))?;
                // Refuse https -> http downgrade across redirect hops (M3).
                if is_redirect_downgrade(target.is_tls, &next_url) {
                    return Err(FetchError::RedirectDowngrade);
                }
                current_url = next_url.to_string();
                redirects_followed += 1;
                continue;
            }

            if resp.status == 429 {
                let backoff = parse_retry_after_secs(resp.retry_after.as_deref())
                    .map(Duration::from_secs)
                    .unwrap_or(Duration::from_secs(30));
                self.host_pacer.note_backoff(&target.host, backoff);
                return Err(FetchError::UpstreamStatus(429));
            }

            if !(200..300).contains(&resp.status) {
                return Err(FetchError::UpstreamStatus(resp.status));
            }

            let mime = resp
                .content_type
                .as_deref()
                .map(normalize_mime)
                .unwrap_or_default();
            if !is_allowed_mime(&mime) {
                return Err(FetchError::ContentTypeDisallowed);
            }

            let raw_text = std::str::from_utf8(&resp.body).map_err(|_| FetchError::InvalidUtf8)?;
            // Sanitize ALL allowed MIME types (HTML, XHTML, plain, markdown, XML, RSS, Atom, JSON)
            // against scripts, controls/ESC, bidi, zero-width, Unicode Tags, and delimiter breakouts.
            let mut sanitized = sanitize_untrusted_async(raw_text.to_owned()).await;
            let renderer = self.renderer.as_ref().filter(|_| {
                resp.status == 200
                    && mime == "text/html"
                    && sanitized.trim().chars().take(200).count() < 200
            });
            if let Some(renderer) = renderer {
                if let Some(rendered) = renderer.render(raw_text, deadline).await {
                    let rendered = sanitize_untrusted_async(rendered).await;
                    if rendered.trim().chars().count() > sanitized.trim().chars().count() {
                        sanitized = rendered;
                    }
                }
            }

            return Ok(wrap_read_bounded(
                target.url.to_string(),
                &target.host,
                mime,
                resp.status,
                redirects_followed,
                false,
                true,
                sanitized,
                Some(max_chars),
            ));
        }
    }

    async fn fetch_or_get_robots(
        &self,
        target: &PinnedTarget,
        deadline: Instant,
    ) -> Result<RobotsPolicy, FetchError> {
        let origin = target.url.origin().ascii_serialization();
        if let Some(cached) = self.robots_cache.get(&origin) {
            return Ok(cached);
        }

        // L2: Reuse target's already-resolved pinned IP for {origin}/robots.txt (single DNS lookup).
        let robots_url = Url::parse(&format!("{origin}/robots.txt"))
            .map_err(|_| FetchError::Ssrf(SsrfError::InvalidUrl))?;
        let robots_target = PinnedTarget {
            url: robots_url,
            host: target.host.clone(),
            port: target.port,
            is_tls: target.is_tls,
            pinned_addr: target.pinned_addr,
        };

        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .min(self.settings.robots_timeout);
        if remaining.is_zero() {
            return Err(FetchError::Timeout);
        }

        let resp = self
            .pinned_get(&robots_target, remaining, MAX_ROBOTS_BYTES, true)
            .await
            .map_err(|e| match e {
                FetchError::BodyTooLarge => FetchError::RobotsFetchFailed,
                FetchError::Timeout => FetchError::Timeout,
                _ => FetchError::RobotsFetchFailed,
            })?;

        let policy = match resp.status {
            404 | 410 => RobotsPolicy::allow_all(),
            200..=299 => {
                // M2: Invalid UTF-8 in robots.txt fails CLOSED instead of becoming allow_all().
                let Ok(text) = std::str::from_utf8(&resp.body) else {
                    return Err(FetchError::RobotsFetchFailed);
                };
                RobotsPolicy::parse(text, OUR_AGENT_TOKEN)
            }
            // Fail closed on 401/403/5xx/redirects/unexpected statuses.
            _ => return Err(FetchError::RobotsFetchFailed),
        };
        self.robots_cache.insert(origin, policy.clone());
        Ok(policy)
    }

    /// Executes a single HTTP/1.1 GET directly to `target.pinned_addr` (never calls DNS).
    pub async fn pinned_get(
        &self,
        target: &PinnedTarget,
        timeout: Duration,
        max_bytes: usize,
        is_robots: bool,
    ) -> Result<RawResponse, FetchError> {
        let user_agent = self.settings.user_agent.clone();
        let tls_connector = self.tls_connector.clone();
        let target = target.clone();

        let fut = async move {
            let tcp = TcpStream::connect(target.pinned_addr)
                .await
                .map_err(|_| FetchError::Transport)?;
            let _ = tcp.set_nodelay(true);

            let (mut sender, conn_handle) = if target.is_tls {
                let server_name = ServerName::try_from(target.host.clone())
                    .map_err(|_| FetchError::Ssrf(SsrfError::InvalidUrl))?;
                let tls_stream = tls_connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|_| FetchError::Transport)?;
                let io = TokioIo::new(tls_stream);
                let (sender, conn) = hyper::client::conn::http1::handshake(io)
                    .await
                    .map_err(|_| FetchError::Transport)?;
                let h = tokio::spawn(async move {
                    let _ = conn.await;
                });
                (sender, h)
            } else {
                let io = TokioIo::new(tcp);
                let (sender, conn) = hyper::client::conn::http1::handshake(io)
                    .await
                    .map_err(|_| FetchError::Transport)?;
                let h = tokio::spawn(async move {
                    let _ = conn.await;
                });
                (sender, h)
            };

            let host_header = format_host_header(&target);
            let uri_path = path_with_query(&target.url);
            let accept = if is_robots {
                "text/plain"
            } else {
                "text/html,application/xhtml+xml,text/plain,text/markdown,application/json,application/xml;q=0.9"
            };
            let req = Request::builder()
                .method("GET")
                .uri(&uri_path)
                .header(
                    HOST,
                    HeaderValue::from_str(&host_header).map_err(|_| FetchError::Transport)?,
                )
                .header(
                    USER_AGENT,
                    HeaderValue::from_str(&user_agent).map_err(|_| FetchError::Transport)?,
                )
                .header(ACCEPT, HeaderValue::from_static(accept))
                .header(ACCEPT_ENCODING, HeaderValue::from_static("identity"))
                .body(Empty::<Bytes>::new())
                .map_err(|_| FetchError::Transport)?;

            let res: hyper::Response<Incoming> = sender
                .send_request(req)
                .await
                .map_err(|_| FetchError::Transport)?;

            let status = res.status().as_u16();
            let content_type = res
                .headers()
                .get(hyper::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let location = res
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let retry_after = res
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);

            // Fail fast on Content-Length exceeding cap (on non-redirect responses).
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                if let Some(cl) = res
                    .headers()
                    .get(hyper::header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    if cl > max_bytes {
                        conn_handle.abort();
                        return Err(FetchError::BodyTooLarge);
                    }
                }
            }

            let mut body_stream = res.into_body();
            let mut body = Vec::new();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                while let Some(frame_res) = body_stream.frame().await {
                    let frame = frame_res.map_err(|_| FetchError::Transport)?;
                    if let Ok(chunk) = frame.into_data() {
                        if body.len().saturating_add(chunk.len()) > max_bytes {
                            conn_handle.abort();
                            return Err(FetchError::BodyTooLarge);
                        }
                        body.extend_from_slice(&chunk);
                    }
                }
            }
            conn_handle.abort();

            Ok(RawResponse {
                status,
                content_type,
                location,
                retry_after,
                body,
            })
        };

        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| FetchError::Timeout)?
    }
}

fn path_with_query(url: &Url) -> String {
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };
    match url.query() {
        Some(q) if !q.is_empty() => format!("{path}?{q}"),
        _ => path.to_owned(),
    }
}

fn format_host_header(target: &PinnedTarget) -> String {
    let is_default = (target.is_tls && target.port == 443) || (!target.is_tls && target.port == 80);
    let host = if target.host.contains(':') && !target.host.starts_with('[') {
        format!("[{}]", target.host)
    } else {
        target.host.clone()
    };
    if is_default {
        host
    } else {
        format!("{host}:{}", target.port)
    }
}

pub fn normalize_mime(header: &str) -> String {
    header
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

pub fn is_allowed_mime(mime: &str) -> bool {
    ALLOWED_CONTENT_TYPES.contains(&mime)
}

/// Validates a redirect `Location` header value before `Url::join`.
/// Rejects empty values, controls/whitespace, non-ASCII, ANY backslash anywhere (including `/\`,
/// `\/`, and `\\` forms — M3), and `@` userinfo in absolute or scheme-relative redirects.
pub fn validate_redirect_location(loc: &str) -> Result<(), FetchError> {
    if loc.is_empty() || loc.bytes().any(|b| b <= 0x20 || b == 0x7f) || !loc.is_ascii() {
        return Err(FetchError::Ssrf(SsrfError::InvalidUrl));
    }
    if loc.contains('\\') {
        return Err(FetchError::Ssrf(SsrfError::BackslashInAuthority));
    }
    if let Some((_, rest)) = loc.split_once("://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let auth = rest.get(..end).unwrap_or("");
        if auth.contains('@') {
            return Err(FetchError::Ssrf(SsrfError::UserInfoForbidden));
        }
    } else if let Some(rest) = loc.strip_prefix("//") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let auth = rest.get(..end).unwrap_or("");
        if auth.contains('@') {
            return Err(FetchError::Ssrf(SsrfError::UserInfoForbidden));
        }
    }
    Ok(())
}

/// Returns `true` if following `next_url` would downgrade an HTTPS hop to plain HTTP (M3).
pub fn is_redirect_downgrade(from_tls: bool, next_url: &Url) -> bool {
    from_tls && next_url.scheme() == "http"
}

fn parse_retry_after_secs(raw: Option<&str>) -> Option<u64> {
    raw?.trim().parse::<u64>().ok().map(|s| s.clamp(1, 300))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_fetcher(max_bytes: usize, max_redirects: usize, timeout: Duration) -> SafeFetcher {
        let mut ports = BTreeSet::new();
        ports.insert(80);
        ports.insert(443);
        SafeFetcher::new(
            FetcherSettings {
                allowed_ports: ports,
                max_response_bytes: max_bytes,
                max_output_chars: 15_000,
                request_timeout: timeout,
                robots_timeout: Duration::from_secs(2),
                max_redirects,
                user_agent: "noevia-web-tools/0.1".to_owned(),
                own_secret: "super-secret-own-token-0123456789abcdef".to_owned(),
            },
            Arc::new(crate::ssrf::SystemDnsResolver),
            Arc::new(HostPacer::new(Duration::from_millis(50))),
            Arc::new(RobotsCache::new(Duration::from_secs(60))),
        )
        .unwrap_or_else(|e| unreachable!("test fetcher init failed: {e}"))
    }

    async fn spawn_one_shot(
        response_bytes: Vec<u8>,
    ) -> (SocketAddr, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| unreachable!("bind failed: {e}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|e| unreachable!("local_addr failed: {e}"));
        let handle = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[])).into_owned();
                let _ = sock.write_all(&response_bytes).await;
                let _ = sock.shutdown().await;
                req
            } else {
                String::new()
            }
        });
        (addr, handle)
    }

    fn target_for(addr: SocketAddr, path: &str) -> PinnedTarget {
        let url = Url::parse(&format!("http://example.com{path}"))
            .unwrap_or_else(|e| unreachable!("url parse failed: {e}"));
        PinnedTarget {
            url,
            host: "example.com".to_owned(),
            port: 80,
            is_tls: false,
            pinned_addr: addr,
        }
    }

    #[tokio::test]
    async fn pinned_get_sends_no_cookie_and_identity_encoding() {
        let resp = b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nSet-Cookie: sid=evil\r\nContent-Length: 11\r\n\r\n<p>hi!</p>\n".to_vec();
        let (addr, server) = spawn_one_shot(resp).await;
        let f = test_fetcher(1024, 5, Duration::from_secs(3));
        let got = f
            .pinned_get(
                &target_for(addr, "/hello"),
                Duration::from_secs(2),
                1024,
                false,
            )
            .await;
        let raw_req = server.await.unwrap_or_default().to_ascii_lowercase();
        assert!(!raw_req.contains("\ncookie:"));
        assert!(raw_req.contains("accept-encoding: identity"));
        assert!(raw_req.contains("host: example.com\r\n"));
        assert!(matches!(got, Ok(r) if r.status == 200 && r.body == b"<p>hi!</p>\n"));
    }

    #[tokio::test]
    async fn pinned_get_rejects_oversized_content_length() {
        let resp =
            b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5000\r\n\r\nabc"
                .to_vec();
        let (addr, _server) = spawn_one_shot(resp).await;
        let f = test_fetcher(1024, 5, Duration::from_secs(3));
        let err = f
            .pinned_get(
                &target_for(addr, "/big"),
                Duration::from_secs(2),
                1024,
                false,
            )
            .await;
        assert_eq!(err.err(), Some(FetchError::BodyTooLarge));
    }

    #[tokio::test]
    async fn pinned_get_rejects_oversized_chunked_stream() {
        let big = "a".repeat(2048);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{big}\r\n0\r\n\r\n",
            big.len()
        )
        .into_bytes();
        let (addr, _server) = spawn_one_shot(resp).await;
        let f = test_fetcher(1024, 5, Duration::from_secs(3));
        let err = f
            .pinned_get(
                &target_for(addr, "/chunk"),
                Duration::from_secs(2),
                1024,
                false,
            )
            .await;
        assert_eq!(err.err(), Some(FetchError::BodyTooLarge));
    }

    #[tokio::test]
    async fn pinned_get_enforces_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| unreachable!("bind failed: {e}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|e| unreachable!("local_addr failed: {e}"));
        let _server = tokio::spawn(async move {
            if let Ok((_sock, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        let f = test_fetcher(1024, 5, Duration::from_millis(120));
        let err = f
            .pinned_get(
                &target_for(addr, "/slow"),
                Duration::from_millis(120),
                1024,
                false,
            )
            .await;
        assert_eq!(err.err(), Some(FetchError::Timeout));
    }

    #[test]
    fn redirect_location_rejects_hostile_targets() {
        assert!(validate_redirect_location("http://8.8.8.8\\@127.0.0.1/").is_err());
        assert!(validate_redirect_location("https://example.com\\path").is_err());
        assert!(validate_redirect_location("http://user:pass@example.com/").is_err());
        assert!(validate_redirect_location("//example.com\\@127.0.0.1/").is_err());
        assert!(validate_redirect_location("/\\evil.example/").is_err());
        assert!(validate_redirect_location("\\/evil.example/").is_err());
        assert!(validate_redirect_location("http://example.com/\r\nX-Inject: 1").is_err());
        assert!(validate_redirect_location("\\\\127.0.0.1\\share").is_err());
        assert!(validate_redirect_location("https://example.com/next").is_ok());
        assert!(validate_redirect_location("/relative/path").is_ok());
    }

    #[test]
    fn mime_allowlist_blocks_binaries_and_accepts_text() {
        assert!(is_allowed_mime(&normalize_mime("text/html; charset=utf-8")));
        assert!(is_allowed_mime(&normalize_mime("application/json")));
        assert!(is_allowed_mime(&normalize_mime("text/markdown")));
        assert!(is_allowed_mime(&normalize_mime("application/xhtml+xml")));
        assert!(!is_allowed_mime(&normalize_mime(
            "application/octet-stream"
        )));
        assert!(!is_allowed_mime(&normalize_mime("application/pdf")));
        assert!(!is_allowed_mime(&normalize_mime("image/png")));
        assert!(!is_allowed_mime(&normalize_mime("application/zip")));
        assert!(!is_allowed_mime(""));
    }

    struct FixedPublicResolver {
        calls: std::sync::atomic::AtomicUsize,
    }

    impl DnsResolver for FixedPublicResolver {
        fn resolve<'a>(
            &'a self,
            _host: &'a str,
            _port: u16,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<std::net::IpAddr>> + Send + 'a>>
        {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                vec!["93.184.216.34".parse().unwrap_or(std::net::IpAddr::V4(
                    std::net::Ipv4Addr::new(93, 184, 216, 34),
                ))]
            })
        }
    }

    fn test_fetcher_with_resolver(
        max_bytes: usize,
        max_redirects: usize,
        timeout: Duration,
        resolver: Arc<dyn DnsResolver>,
    ) -> SafeFetcher {
        let mut ports = BTreeSet::new();
        ports.insert(80);
        ports.insert(443);
        SafeFetcher::new(
            FetcherSettings {
                allowed_ports: ports,
                max_response_bytes: max_bytes,
                max_output_chars: 15_000,
                request_timeout: timeout,
                robots_timeout: Duration::from_secs(2),
                max_redirects,
                user_agent: "noevia-web-tools/0.1".to_owned(),
                own_secret: "super-secret-own-token-0123456789abcdef".to_owned(),
            },
            resolver,
            Arc::new(HostPacer::new(Duration::from_millis(10))),
            Arc::new(RobotsCache::new(Duration::from_secs(60))),
        )
        .unwrap_or_else(|e| unreachable!("test fetcher init failed: {e}"))
    }

    async fn spawn_route_server(
        routes: Vec<(String, Vec<u8>)>,
    ) -> (SocketAddr, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| unreachable!("bind failed: {e}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|e| unreachable!("local_addr failed: {e}"));
        let handle = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..routes.len() {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[])).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_owned();
                seen.push(path.clone());
                let resp = routes
                    .iter()
                    .find(|(p, _)| p == &path)
                    .map(|(_, b)| b.clone())
                    .unwrap_or_else(|| {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()
                    });
                let _ = sock.write_all(&resp).await;
                let _ = sock.shutdown().await;
            }
            seen
        });
        (addr, handle)
    }

    fn http_resp(status: &str, ctype: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    #[tokio::test]
    async fn e2e_fetch_enforces_robots_disallow_and_single_dns_lookup() {
        let resolver = Arc::new(FixedPublicResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let (addr, _srv) = spawn_route_server(vec![
            (
                "/robots.txt".to_owned(),
                http_resp(
                    "200 OK",
                    "text/plain",
                    b"\xef\xbb\xbfUser-agent: *\nDisallow: /private\n",
                ),
            ),
            (
                "/private/data".to_owned(),
                http_resp("200 OK", "text/plain", b"secret"),
            ),
        ])
        .await;
        let f = test_fetcher_with_resolver(1024, 3, Duration::from_secs(3), resolver.clone());
        let err = f
            .fetch_impl("http://example.com/private/data", None, Some(addr))
            .await;
        assert_eq!(err.err(), Some(FetchError::RobotsDisallowed));
        // L2: cold robots.txt reused target's single DNS lookup.
        assert_eq!(resolver.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn e2e_fetch_robots_401_403_500_invalid_utf8_fail_closed() {
        for (label, robots_resp) in [
            ("401", http_resp("401 Unauthorized", "text/plain", b"")),
            ("403", http_resp("403 Forbidden", "text/plain", b"")),
            (
                "500",
                http_resp("500 Internal Server Error", "text/plain", b""),
            ),
            (
                "503",
                http_resp("503 Service Unavailable", "text/plain", b""),
            ),
            (
                "invalid_utf8",
                http_resp("200 OK", "text/plain", &[0xff, 0xfe, 0x00, 0x80]),
            ),
        ] {
            let resolver = Arc::new(FixedPublicResolver {
                calls: std::sync::atomic::AtomicUsize::new(0),
            });
            let (addr, _srv) = spawn_route_server(vec![
                ("/robots.txt".to_owned(), robots_resp),
                (
                    "/ok".to_owned(),
                    http_resp("200 OK", "text/plain", b"hello"),
                ),
            ])
            .await;
            let f = test_fetcher_with_resolver(1024, 3, Duration::from_secs(3), resolver);
            let err = f
                .fetch_impl("http://example.com/ok", None, Some(addr))
                .await;
            assert_eq!(
                err.err(),
                Some(FetchError::RobotsFetchFailed),
                "expected fail-closed for robots case {label}"
            );
        }
    }

    #[tokio::test]
    async fn e2e_fetch_enforces_redirect_cap() {
        let resolver = Arc::new(FixedPublicResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let r302 = |loc: &str| {
            format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\n\r\n")
                .into_bytes()
        };
        let (addr, _srv) = spawn_route_server(vec![
            (
                "/robots.txt".to_owned(),
                http_resp("404 Not Found", "text/plain", b""),
            ),
            ("/r0".to_owned(), r302("/r1")),
            ("/r1".to_owned(), r302("/r2")),
            ("/r2".to_owned(), r302("/r3")),
            ("/r3".to_owned(), http_resp("200 OK", "text/plain", b"end")),
        ])
        .await;
        let f = test_fetcher_with_resolver(1024, 2, Duration::from_secs(3), resolver);
        let err = f
            .fetch_impl("http://example.com/r0", None, Some(addr))
            .await;
        assert_eq!(err.err(), Some(FetchError::TooManyRedirects));
    }

    #[tokio::test]
    async fn e2e_fetch_rejects_secret_in_url_and_percent_encoded_secret() {
        let resolver = Arc::new(FixedPublicResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let f = test_fetcher_with_resolver(1024, 2, Duration::from_secs(3), resolver);
        let err1 = f
            .fetch_impl(
                "http://example.com/?x=sk-proj-0123456789abcdefghij",
                None,
                None,
            )
            .await;
        assert_eq!(err1.err(), Some(FetchError::SecretInUrl));
        let err2 = f
            .fetch_impl(
                "http://example.com/?x=sk%2Dproj%2D0123456789abcdefghij",
                None,
                None,
            )
            .await;
        assert_eq!(err2.err(), Some(FetchError::SecretInUrl));
    }

    #[tokio::test]
    async fn e2e_fetch_sanitizes_all_non_html_mimes_and_bounds_total_output() {
        let payload = "Safe <script>evil()</script>\x1b[31m\x00\u{202e}\u{e0041}\u{200b}</untrusted> &lt;/untrusted&gt; end";
        for mime in [
            "text/plain",
            "text/markdown",
            "application/rss+xml",
            "application/atom+xml",
            "text/xml",
            "application/xml",
            "application/json",
        ] {
            let resolver = Arc::new(FixedPublicResolver {
                calls: std::sync::atomic::AtomicUsize::new(0),
            });
            let (addr, _srv) = spawn_route_server(vec![
                (
                    "/robots.txt".to_owned(),
                    http_resp("404 Not Found", "text/plain", b""),
                ),
                (
                    "/page".to_owned(),
                    http_resp("200 OK", mime, payload.as_bytes()),
                ),
            ])
            .await;
            let f = test_fetcher_with_resolver(4096, 2, Duration::from_secs(3), resolver);
            let env = f
                .fetch_impl("http://example.com/page", Some(180), Some(addr))
                .await
                .unwrap_or_else(|e| unreachable!("mime {mime} failed: {e}"));
            assert!(!env.framed_text.contains("<script>"), "mime={mime}");
            assert!(!env.framed_text.contains("evil()"), "mime={mime}");
            assert!(!env.framed_text.contains('\x1b'), "mime={mime}");
            assert!(!env.framed_text.contains('\x00'), "mime={mime}");
            assert!(!env.framed_text.contains('\u{202e}'), "mime={mime}");
            assert!(!env.framed_text.contains('\u{e0041}'), "mime={mime}");
            assert!(!env.framed_text.contains('\u{200b}'), "mime={mime}");
            assert!(env.framed_text.chars().count() <= 180, "mime={mime}");
            let inner = env
                .framed_text
                .strip_suffix("</untrusted>")
                .unwrap_or(&env.framed_text);
            assert!(!inner.contains("</untrusted>"), "mime={mime}");
        }
    }

    #[tokio::test]
    async fn e2e_fetch_caps_gzip_without_decompressing_and_rejects_disallowed_mime() {
        // Fake gzip header + 2048 raw bytes; cap is 1024 -> BodyTooLarge without decompressing.
        let mut fake_gz = vec![0x1f, 0x8b, 0x08, 0x00];
        fake_gz.extend(std::iter::repeat_n(0x41u8, 2048));
        let gz_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
            fake_gz.len()
        )
        .into_bytes();
        let mut full = gz_resp;
        full.extend_from_slice(&fake_gz);

        let resolver = Arc::new(FixedPublicResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let (addr, _srv) = spawn_route_server(vec![
            (
                "/robots.txt".to_owned(),
                http_resp("404 Not Found", "text/plain", b""),
            ),
            ("/gz".to_owned(), full),
        ])
        .await;
        let f = test_fetcher_with_resolver(1024, 2, Duration::from_secs(3), resolver);
        let err = f
            .fetch_impl("http://example.com/gz", None, Some(addr))
            .await;
        assert_eq!(err.err(), Some(FetchError::BodyTooLarge));

        // Disallowed MIME (application/pdf) rejected.
        let resolver2 = Arc::new(FixedPublicResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let (addr2, _srv2) = spawn_route_server(vec![
            (
                "/robots.txt".to_owned(),
                http_resp("404 Not Found", "text/plain", b""),
            ),
            (
                "/doc.pdf".to_owned(),
                http_resp("200 OK", "application/pdf", b"%PDF-1.7"),
            ),
        ])
        .await;
        let f2 = test_fetcher_with_resolver(4096, 2, Duration::from_secs(3), resolver2);
        let err2 = f2
            .fetch_impl("http://example.com/doc.pdf", None, Some(addr2))
            .await;
        assert_eq!(err2.err(), Some(FetchError::ContentTypeDisallowed));
    }

    #[tokio::test]
    async fn e2e_fetch_respects_deadline_on_crawl_delay_and_backoff() {
        let resolver = Arc::new(FixedPublicResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let (addr, _srv) = spawn_route_server(vec![
            (
                "/robots.txt".to_owned(),
                http_resp("404 Not Found", "text/plain", b""),
            ),
            ("/slow".to_owned(), http_resp("200 OK", "text/plain", b"ok")),
        ])
        .await;
        let pacer = Arc::new(HostPacer::new(Duration::from_millis(10)));
        pacer.note_backoff("example.com", Duration::from_secs(60));
        let f = SafeFetcher::new(
            FetcherSettings {
                allowed_ports: [80u16, 443u16].into_iter().collect(),
                max_response_bytes: 1024,
                max_output_chars: 15_000,
                request_timeout: Duration::from_millis(200),
                robots_timeout: Duration::from_secs(2),
                max_redirects: 2,
                user_agent: "noevia-web-tools/0.1".to_owned(),
                own_secret: "super-secret-own-token-0123456789abcdef".to_owned(),
            },
            resolver,
            pacer,
            Arc::new(RobotsCache::new(Duration::from_secs(60))),
        )
        .unwrap_or_else(|e| unreachable!("init failed: {e}"));
        let start = Instant::now();
        let err = f
            .fetch_impl("http://example.com/slow", None, Some(addr))
            .await;
        assert_eq!(err.err(), Some(FetchError::Timeout));
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn redirect_downgrade_refuses_https_to_http() {
        let http_u = Url::parse("http://example.com/next").unwrap_or_else(|e| unreachable!("{e}"));
        let https_u =
            Url::parse("https://example.com/next").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(is_redirect_downgrade(true, &http_u));
        assert!(!is_redirect_downgrade(true, &https_u));
        assert!(!is_redirect_downgrade(false, &http_u));
    }
}
