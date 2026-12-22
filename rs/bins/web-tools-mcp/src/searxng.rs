//! Paced SearXNG JSON client (`POST /search`, privacy default).
//!
//! Enforces:
//! - Rejects NUL and ASCII control chars in outgoing search queries (M5).
//! - Egress scrubbing on every outgoing search query (redacts secret-like patterns and the
//!   service's own `WEB_TOOLS_MCP_TOKEN`).
//! - Search pacing (`>= 1 req / 5 s` in production, bounded queue with retry-after).
//! - `POST` form-encoded body so queries never appear in URL request lines.
//! - Response body size cap (2 MiB) and timeout cap.
//! - Full sanitization & delimiter neutralization on every title, URL, and snippet (H3).
//! - Normalizes result URLs via `validate_url_syntax`, re-serializes WHATWG `Url::to_string()`,
//!   rejects non-http(s), and escapes/neutralizes any residual markup or delimiters (H3).
//! - Wraps results ONCE in [`TaintedSearchEnvelope`].

use crate::pacer::{PacerSnapshot, SearchPacer};
use crate::scrub::scrub_query;
use crate::ssrf::validate_url_syntax;
use crate::taint::{
    neutralize_delimiters, sanitize_untrusted_async, wrap_search, TaintedSearchEnvelope,
    TaintedSearchResultItem,
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::{HeaderValue, ACCEPT, ACCEPT_ENCODING, CONTENT_TYPE, HOST, USER_AGENT};
use hyper::Request;
use hyper_util::rt::TokioIo;
use local_search::sanitize::truncate_chars;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use url::Url;

pub const MAX_QUERY_CHARS: usize = 400;
pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_SNIPPET_CHARS: usize = 800;
pub const SEARXNG_BODY_CAP_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchError {
    Unconfigured,
    EmptyQuery,
    QueryTooLong,
    InvalidQuery,
    RateLimited { retry_after_ms: u64 },
    UpstreamStatus(u16),
    BodyTooLarge,
    MalformedResponse,
    Timeout,
    Transport,
}

impl SearchError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unconfigured => "searxng_unconfigured",
            Self::EmptyQuery => "empty_query",
            Self::QueryTooLong => "query_too_long",
            Self::InvalidQuery => "invalid_query",
            Self::RateLimited { .. } => "rate_limited",
            Self::UpstreamStatus(_) => "upstream_status",
            Self::BodyTooLarge => "body_too_large",
            Self::MalformedResponse => "malformed_response",
            Self::Timeout => "timeout",
            Self::Transport => "transport",
        }
    }
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimited { retry_after_ms } => {
                write!(f, "rate_limited:retry_after_ms={retry_after_ms}")
            }
            Self::UpstreamStatus(code) => write!(f, "upstream_status:{code}"),
            other => f.write_str(other.code()),
        }
    }
}

#[derive(Deserialize)]
struct SearxngResponse {
    #[serde(default)]
    results: Vec<SearxngItem>,
}

#[derive(Deserialize)]
struct SearxngItem {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    score: Option<f64>,
}

pub struct SearxngClient {
    base_url: Option<String>,
    timeout: Duration,
    max_results: usize,
    allowed_ports: BTreeSet<u16>,
    pacer: Arc<SearchPacer>,
    user_agent: String,
    own_secret: String,
}

impl fmt::Debug for SearxngClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearxngClient")
            .field("configured", &self.base_url.is_some())
            .field("timeout", &self.timeout)
            .field("max_results", &self.max_results)
            .field("allowed_ports", &self.allowed_ports)
            .field("own_secret", &"<redacted>")
            .finish()
    }
}

fn normalize_result_url(raw_url: &str, allowed_ports: &BTreeSet<u16>) -> Option<String> {
    let trimmed = raw_url.trim();
    let validated = validate_url_syntax(trimmed, allowed_ports).ok()?;
    if !matches!(validated.url.scheme(), "http" | "https") {
        return None;
    }
    let serialized = validated.url.to_string();
    // Double-check normalized URL carries no raw angle brackets, backslashes, or delimiter tokens.
    if serialized.contains(['<', '>', '\\']) {
        return None;
    }
    let safe = neutralize_delimiters(&serialized);
    if safe != serialized {
        return None;
    }
    Some(safe)
}

impl SearxngClient {
    pub fn new(
        base_url: Option<String>,
        timeout: Duration,
        max_results: usize,
        allowed_ports: BTreeSet<u16>,
        pacer: Arc<SearchPacer>,
        user_agent: String,
        own_secret: String,
    ) -> Self {
        Self {
            base_url,
            timeout,
            max_results: max_results.clamp(1, 10),
            allowed_ports,
            pacer,
            user_agent,
            own_secret,
        }
    }

    pub fn is_configured(&self) -> bool {
        self.base_url.is_some()
    }

    pub fn pacer_snapshot(&self) -> PacerSnapshot {
        self.pacer.snapshot()
    }

    pub async fn search(
        &self,
        raw_query: &str,
        max_results_override: Option<usize>,
    ) -> Result<TaintedSearchEnvelope, SearchError> {
        let Some(base_url) = self.base_url.as_deref() else {
            return Err(SearchError::Unconfigured);
        };
        if raw_query.chars().any(char::is_control) {
            return Err(SearchError::InvalidQuery);
        }
        let trimmed = raw_query.trim();
        if trimmed.is_empty() {
            return Err(SearchError::EmptyQuery);
        }
        if trimmed.chars().count() > MAX_QUERY_CHARS {
            return Err(SearchError::QueryTooLong);
        }

        let scrubbed = scrub_query(trimmed, &self.own_secret);
        let meaningful = scrubbed.text.replace("[REDACTED]", "").trim().to_owned();
        if meaningful.is_empty() {
            return Err(SearchError::EmptyQuery);
        }

        let limit = max_results_override
            .unwrap_or(self.max_results)
            .clamp(1, self.max_results);

        let _permit = self
            .pacer
            .acquire()
            .await
            .map_err(|rl| SearchError::RateLimited {
                retry_after_ms: rl.retry_after_ms,
            })?;

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", &scrubbed.text)
            .append_pair("format", "json")
            .append_pair("safesearch", "0")
            .finish();

        let bytes = self.post_form(base_url, form_body).await?;
        let parsed: SearxngResponse =
            serde_json::from_slice(&bytes).map_err(|_| SearchError::MalformedResponse)?;

        let mut items = Vec::with_capacity(limit);
        for raw_item in parsed.results {
            if items.len() >= limit {
                break;
            }
            let Some(normalized_url) = normalize_result_url(&raw_item.url, &self.allowed_ports)
            else {
                continue;
            };
            let clean_title = truncate_chars(
                &sanitize_untrusted_async(raw_item.title).await,
                MAX_TITLE_CHARS,
            );
            let clean_snippet = truncate_chars(
                &sanitize_untrusted_async(raw_item.content).await,
                MAX_SNIPPET_CHARS,
            );
            let score = raw_item.score.filter(|s| s.is_finite()).unwrap_or(0.0);
            items.push(TaintedSearchResultItem {
                title: if clean_title.is_empty() {
                    truncate_chars(&normalized_url, MAX_TITLE_CHARS)
                } else {
                    clean_title
                },
                url: normalized_url,
                snippet: clean_snippet,
                score,
            });
        }

        Ok(wrap_search(items, scrubbed.scrubbed))
    }

    async fn post_form(&self, base_url: &str, form_body: String) -> Result<Vec<u8>, SearchError> {
        let endpoint = format!("{}/search", base_url.trim_end_matches('/'));
        let parsed = Url::parse(&endpoint).map_err(|_| SearchError::Unconfigured)?;
        if parsed.scheme() != "http" {
            // Internal SearXNG sidecar speaks plain HTTP on the internal bridge (no external hop).
            return Err(SearchError::Unconfigured);
        }
        let host = parsed
            .host_str()
            .ok_or(SearchError::Unconfigured)?
            .to_owned();
        let port = parsed.port_or_known_default().unwrap_or(8080);
        let path = parsed.path().to_owned();
        let host_header = if port == 80 {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        let ua = self.user_agent.clone();

        let fut = async move {
            let tcp = TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|_| SearchError::Transport)?;
            let _ = tcp.set_nodelay(true);
            let io = TokioIo::new(tcp);
            let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
                .await
                .map_err(|_| SearchError::Transport)?;
            let h = tokio::spawn(async move {
                let _ = conn.await;
            });

            let req = Request::builder()
                .method("POST")
                .uri(&path)
                .header(
                    HOST,
                    HeaderValue::from_str(&host_header).map_err(|_| SearchError::Transport)?,
                )
                .header(
                    USER_AGENT,
                    HeaderValue::from_str(&ua).map_err(|_| SearchError::Transport)?,
                )
                .header(
                    CONTENT_TYPE,
                    HeaderValue::from_static("application/x-www-form-urlencoded"),
                )
                .header(ACCEPT, HeaderValue::from_static("application/json"))
                .header(ACCEPT_ENCODING, HeaderValue::from_static("identity"))
                .body(Full::new(Bytes::from(form_body)))
                .map_err(|_| SearchError::Transport)?;

            let res = sender
                .send_request(req)
                .await
                .map_err(|_| SearchError::Transport)?;
            let status = res.status().as_u16();
            if !(200..300).contains(&status) {
                h.abort();
                return Err(SearchError::UpstreamStatus(status));
            }
            let mut stream = res.into_body();
            let mut body = Vec::new();
            while let Some(frame_res) = stream.frame().await {
                let frame = frame_res.map_err(|_| SearchError::Transport)?;
                if let Ok(chunk) = frame.into_data() {
                    if body.len().saturating_add(chunk.len()) > SEARXNG_BODY_CAP_BYTES {
                        h.abort();
                        return Err(SearchError::BodyTooLarge);
                    }
                    body.extend_from_slice(&chunk);
                }
            }
            h.abort();
            Ok(body)
        };

        tokio::time::timeout(self.timeout, fut)
            .await
            .map_err(|_| SearchError::Timeout)?
    }
}
