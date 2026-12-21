//! Dial-time SSRF-pinned HTTP/1.1 + rustls HTTPS page fetcher.
//!
//! Security properties:
//! - Connects TCP directly to the validated, pinned [`SocketAddr`] (zero second DNS lookup,
//!   closing DNS-rebinding TOCTOU completely).
//! - TLS certificate verification uses `webpki-roots` and the original hostname SNI.
//! - Zero cookies (never sends `Cookie`, ignores `Set-Cookie`).
//! - Zero JS execution (plain HTTP + `html5ever` text extraction only; PR 2 adds Crawl4AI).
//! - Zero stealth, zero anti-bot/CAPTCHA bypass, zero Tor, zero proxy env vars.
//! - Sends `Accept-Encoding: identity` (no auto-decompression / gzip-bomb surface).
//! - Re-validates every redirect hop (scheme, port, parser differentials, egress secret scrub,
//!   `robots.txt`, per-host pacing, DNS resolution + pinning) up to `max_redirects`.
//! - Enforces strict response `Content-Type` allowlist, byte cap, character cap, and wall-clock
//!   request timeout.

use crate::pacer::HostPacer;
use crate::robots::{RobotsCache, RobotsPolicy, MAX_ROBOTS_BYTES, OUR_AGENT_TOKEN};
use crate::scrub::url_contains_secret;
use crate::ssrf::{resolve_and_pin, DnsResolver, PinnedTarget, SsrfError};
use crate::taint::{wrap_read, TaintedReadEnvelope};
use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper::header::{HeaderValue, ACCEPT, ACCEPT_ENCODING, HOST, LOCATION, RETRY_AFTER, USER_AGENT};
use hyper::Request;
use hyper_util::rt::TokioIo;
use local_search::sanitize::{strip_html_async, truncate_chars};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use std::collections::BTreeSet;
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

/// Runtime settings for [`SafeFetcher`].
#[derive(Clone, Debug)]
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

/// Safe HTTP page fetcher enforcing SSRF pinning, robots.txt, pacing, and taint wrapping.
pub struct SafeFetcher {
    settings: FetcherSettings,
    resolver: Arc<dyn DnsResolver>,
    host_pacer: Arc<HostPacer>,
    robots_cache: Arc<RobotsCache>,
    tls_connector: TlsConnector,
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
        let tls_config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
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
        })
    }

    pub fn tracked_hosts(&self) -> usize {
        self.host_pacer.tracked_hosts()
    }

    /// Fetches a public URL through full SSRF pinning, `robots.txt` check, per-host pacing,
    /// per-hop redirect validation, content-type/size/time caps, HTML stripping, and taint framing.
    pub async fn fetch(
        &self,
        initial_url: &str,
        max_chars_override: Option<usize>,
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
            if url_contains_secret(&current_url, &self.settings.own_secret) {
                return Err(FetchError::SecretInUrl);
            }

            let target = resolve_and_pin(
                &current_url,
                &self.settings.allowed_ports,
                self.resolver.as_ref(),
            )
            .await
            .map_err(FetchError::Ssrf)?;

            // Respect robots.txt for the target origin (cached; fetched via the same SSRF guard).
            let policy = self.fetch_or_get_robots(&target, deadline).await?;
            let path_and_query = path_with_query(&target.url);
            if !policy.is_allowed(&path_and_query) {
                return Err(FetchError::RobotsDisallowed);
            }

            // Pace per-host (honoring Crawl-delay when larger).
            self.host_pacer
                .wait_turn(&target.host, policy.crawl_delay())
                .await;

            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(FetchError::Timeout);
            }

            let resp = self
                .pinned_get(
                    &target,
                    remaining,
                    self.settings.max_response_bytes,
                    false,
                )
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

            let raw_text =
                std::str::from_utf8(&resp.body).map_err(|_| FetchError::InvalidUtf8)?;
            let extracted = if mime == "text/html" || mime == "application/xhtml+xml" {
                strip_html_async(raw_text.to_owned()).await
            } else {
                raw_text.to_owned()
            };

            let truncated = extracted.chars().count() > max_chars;
            let bounded = truncate_chars(&extracted, max_chars);

            return Ok(wrap_read(
                target.url.to_string(),
                &target.host,
                mime,
                resp.status,
                redirects_followed,
                truncated,
                true,
                bounded,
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

        let robots_url_str = format!("{origin}/robots.txt");
        let robots_target = resolve_and_pin(
            &robots_url_str,
            &self.settings.allowed_ports,
            self.resolver.as_ref(),
        )
        .await
        .map_err(FetchError::Ssrf)?;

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
                let text = std::str::from_utf8(&resp.body).unwrap_or("");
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

fn validate_redirect_location(loc: &str) -> Result<(), FetchError> {
    if loc.is_empty()
        || loc.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || !loc.is_ascii()
        || loc.starts_with("\\\\")
    {
        return Err(FetchError::Ssrf(SsrfError::InvalidUrl));
    }
    if let Some((_, rest)) = loc.split_once("://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let auth = rest.get(..end).unwrap_or("");
        if auth.contains('\\') {
            return Err(FetchError::Ssrf(SsrfError::BackslashInAuthority));
        }
        if auth.contains('@') {
            return Err(FetchError::Ssrf(SsrfError::UserInfoForbidden));
        }
    } else if let Some(rest) = loc.strip_prefix("//") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let auth = rest.get(..end).unwrap_or("");
        if auth.contains('\\') {
            return Err(FetchError::Ssrf(SsrfError::BackslashInAuthority));
        }
        if auth.contains('@') {
            return Err(FetchError::Ssrf(SsrfError::UserInfoForbidden));
        }
    }
    Ok(())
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

    async fn spawn_one_shot(response_bytes: Vec<u8>) -> (SocketAddr, tokio::task::JoinHandle<String>) {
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
            .pinned_get(&target_for(addr, "/hello"), Duration::from_secs(2), 1024, false)
            .await;
        let raw_req = server.await.unwrap_or_default().to_ascii_lowercase();
        assert!(!raw_req.contains("\ncookie:"));
        assert!(raw_req.contains("accept-encoding: identity"));
        assert!(raw_req.contains("host: example.com\r\n"));
        assert!(matches!(got, Ok(r) if r.status == 200 && r.body == b"<p>hi!</p>\n"));
    }

    #[tokio::test]
    async fn pinned_get_rejects_oversized_content_length() {
        let resp = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5000\r\n\r\nabc".to_vec();
        let (addr, _server) = spawn_one_shot(resp).await;
        let f = test_fetcher(1024, 5, Duration::from_secs(3));
        let err = f
            .pinned_get(&target_for(addr, "/big"), Duration::from_secs(2), 1024, false)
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
            .pinned_get(&target_for(addr, "/chunk"), Duration::from_secs(2), 1024, false)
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
            .pinned_get(&target_for(addr, "/slow"), Duration::from_millis(120), 1024, false)
            .await;
        assert_eq!(err.err(), Some(FetchError::Timeout));
    }

    #[test]
    fn redirect_location_rejects_hostile_targets() {
        assert!(validate_redirect_location("http://8.8.8.8\\@127.0.0.1/").is_err());
        assert!(validate_redirect_location("http://user:pass@example.com/").is_err());
        assert!(validate_redirect_location("//example.com\\@127.0.0.1/").is_err());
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
        assert!(!is_allowed_mime(&normalize_mime("application/octet-stream")));
        assert!(!is_allowed_mime(&normalize_mime("application/pdf")));
        assert!(!is_allowed_mime(&normalize_mime("image/png")));
        assert!(!is_allowed_mime(&normalize_mime("application/zip")));
        assert!(!is_allowed_mime(""));
    }
}
