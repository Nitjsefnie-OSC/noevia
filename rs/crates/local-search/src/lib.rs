//! Self-hosted search sidecar provider adapter (SearXNG + Crawl4AI + CPU TEI reranker).
//!
//! Feature-flagged OFF by default via `NOEVIA_FEATURE_LOCAL_SEARCH`. When enabled, provides a
//! privacy-preserving local replacement for paid external web search providers while returning
//! the same structured result shape (`{ query, provider, results: [{ title, url, content, score }] }`)
//! and framing every excerpt as untrusted data through `prompt-framing`.
#![forbid(unsafe_code)]

pub mod client;
pub mod rerank;
pub mod sanitize;

pub use client::{
    validate_public_url_with_dns, DnsResolver, EgressGuard, LocalSearchProvider, SystemDnsResolver,
};
pub use rerank::{
    lexical_rerank_scores, lexical_rerank_scores_with_tmm, tei_rerank, tmm_rerank_enabled,
    RerankError, TMM_RERANK_ENV,
};
pub use sanitize::{frame_untrusted_text, strip_html, strip_html_async, truncate_chars};

use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;
use url::Url;

/// Operator feature switch controlling the self-hosted search provider. Defaults OFF.
pub const FEATURE_FLAG: &str = "NOEVIA_FEATURE_LOCAL_SEARCH";
/// Provider identifier returned in structured search payloads and untrusted framing labels.
pub const PROVIDER_ID: &str = "local-search";
/// Generic non-identifying User-Agent sent by the adapter (no hostnames or product fingerprint).
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (compatible; PrivateSearchClient/1.0)";
/// Shared-secret header sent from `web` to the `crawl-egress` ingress forwarder.
pub const CRAWL_INGRESS_TOKEN_HEADER: &str = "x-noevia-crawl-ingress-token";

pub const MAX_QUERY_CHARS: usize = 400;
pub const MAX_TITLE_CHARS: usize = 200;
pub const DEFAULT_MAX_RESULTS: usize = 5;
pub const HARD_MAX_RESULTS: usize = 10;
pub const MAX_CRAWL_CANDIDATES: usize = 8;
pub const DEFAULT_MAX_EXCERPT_CHARS: usize = 1_200;
pub const HARD_MAX_EXCERPT_CHARS: usize = 2_400;
pub const DEFAULT_MAX_TOTAL_CHARS: usize = 8_000;
pub const HARD_MAX_TOTAL_CHARS: usize = 12_000;

pub const SEARXNG_BODY_CAP_BYTES: usize = 2 * 1024 * 1024;
pub const CRAWL4AI_BODY_CAP_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_SEARXNG_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_CRAWL_TIMEOUT_MS: u64 = 8_000;
pub const DEFAULT_RERANK_TIMEOUT_MS: u64 = 3_000;
pub const DNS_LOOKUP_TIMEOUT_MS: u64 = 2_000;

/// Validated sidecar configuration for [`LocalSearchProvider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Whether `NOEVIA_FEATURE_LOCAL_SEARCH` is enabled (defaults to `false`).
    pub enabled: bool,
    /// Internal SearXNG origin (e.g. `http://searxng:8080`).
    pub searxng_url: Option<String>,
    /// Internal Crawl4AI origin (e.g. `http://crawl-egress-api:11235`).
    pub crawl4ai_url: Option<String>,
    /// Shared secret sent to the `crawl-egress` ingress forwarder (`x-noevia-crawl-ingress-token`).
    pub crawl4ai_ingress_token: Option<String>,
    /// Whether JavaScript execution is enabled in Crawl4AI browser fetches (defaults to `false`).
    pub crawl_javascript_enabled: bool,
    /// Internal CPU TEI reranker origin (e.g. `http://search-rerank:8080`).
    pub rerank_url: Option<String>,
    /// Timeout for the SearXNG metasearch request.
    pub searxng_timeout: Duration,
    /// Timeout for the Crawl4AI batch fetch request.
    pub crawl_timeout: Duration,
    /// Timeout for the local CPU reranker request.
    pub rerank_timeout: Duration,
    /// Default and ceiling count of search results returned per query (clamped `1..=10`).
    pub max_results: usize,
    /// Maximum characters per result excerpt (clamped `64..=2400`).
    pub max_excerpt_chars: usize,
    /// Maximum total characters across all returned results (clamped `1..=12000`).
    pub max_total_chars: usize,
    /// Generic non-identifying User-Agent header.
    pub user_agent: String,
    /// Whether callers may fall back to an external paid provider if local search is unavailable.
    /// Defaults to `false` (fail closed for privacy).
    pub fallback_to_external: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            searxng_url: None,
            crawl4ai_url: None,
            crawl4ai_ingress_token: None,
            crawl_javascript_enabled: false,
            rerank_url: None,
            searxng_timeout: Duration::from_millis(DEFAULT_SEARXNG_TIMEOUT_MS),
            crawl_timeout: Duration::from_millis(DEFAULT_CRAWL_TIMEOUT_MS),
            rerank_timeout: Duration::from_millis(DEFAULT_RERANK_TIMEOUT_MS),
            max_results: DEFAULT_MAX_RESULTS,
            max_excerpt_chars: DEFAULT_MAX_EXCERPT_CHARS,
            max_total_chars: DEFAULT_MAX_TOTAL_CHARS,
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            fallback_to_external: false,
        }
    }
}

impl Config {
    /// Parse configuration from an environment lookup closure.
    ///
    /// When `NOEVIA_FEATURE_LOCAL_SEARCH` is OFF (the default), sidecar URLs are NOT parsed so
    /// unused or placeholder environment entries never prevent server startup. When ON, malformed
    /// service URLs or invalid boolean flags fail closed with a static error string.
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let enabled = parse_bool_env(get(FEATURE_FLAG).as_deref())
            .ok_or_else(|| format!("{FEATURE_FLAG}: expected true/false"))?;
        if !enabled {
            return Ok(Self::default());
        }

        let fallback_to_external = parse_bool_env(get("LOCAL_SEARCH_FALLBACK_EXTERNAL").as_deref())
            .ok_or_else(|| "LOCAL_SEARCH_FALLBACK_EXTERNAL: expected true/false".to_owned())?;

        let searxng_url = parse_optional_origin(
            "LOCAL_SEARCH_SEARXNG_URL",
            get("LOCAL_SEARCH_SEARXNG_URL").as_deref(),
        )?;
        let crawl4ai_url = parse_optional_origin(
            "LOCAL_SEARCH_CRAWL4AI_URL",
            get("LOCAL_SEARCH_CRAWL4AI_URL").as_deref(),
        )?;
        let crawl4ai_ingress_token = get("LOCAL_SEARCH_CRAWL4AI_INGRESS_TOKEN")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        if let Some(ref tok) = crawl4ai_ingress_token {
            if tok.len() < 16 || tok.bytes().any(|c| c.is_ascii_control() || c == b' ') {
                return Err(
                    "LOCAL_SEARCH_CRAWL4AI_INGRESS_TOKEN: must be at least 16 printable bytes without spaces"
                        .to_owned(),
                );
            }
        }
        let crawl_javascript_enabled =
            parse_bool_env(get("LOCAL_SEARCH_CRAWL_JS_ENABLED").as_deref())
                .ok_or_else(|| "LOCAL_SEARCH_CRAWL_JS_ENABLED: expected true/false".to_owned())?;
        let rerank_url = parse_optional_origin(
            "LOCAL_SEARCH_RERANK_URL",
            get("LOCAL_SEARCH_RERANK_URL").as_deref(),
        )?;

        let searxng_timeout = Duration::from_millis(parse_u64_clamped(
            get("LOCAL_SEARCH_TIMEOUT_MS").as_deref(),
            DEFAULT_SEARXNG_TIMEOUT_MS,
            200,
            30_000,
        ));
        let crawl_timeout = Duration::from_millis(parse_u64_clamped(
            get("LOCAL_SEARCH_CRAWL_TIMEOUT_MS").as_deref(),
            DEFAULT_CRAWL_TIMEOUT_MS,
            200,
            30_000,
        ));
        let rerank_timeout = Duration::from_millis(parse_u64_clamped(
            get("LOCAL_SEARCH_RERANK_TIMEOUT_MS").as_deref(),
            DEFAULT_RERANK_TIMEOUT_MS,
            100,
            15_000,
        ));

        let max_results = parse_usize_clamped(
            get("LOCAL_SEARCH_MAX_RESULTS").as_deref(),
            DEFAULT_MAX_RESULTS,
            1,
            HARD_MAX_RESULTS,
        );
        let max_excerpt_chars = parse_usize_clamped(
            get("LOCAL_SEARCH_MAX_EXCERPT_CHARS").as_deref(),
            DEFAULT_MAX_EXCERPT_CHARS,
            64,
            HARD_MAX_EXCERPT_CHARS,
        );
        let max_total_chars = parse_usize_clamped(
            get("LOCAL_SEARCH_MAX_TOTAL_CHARS").as_deref(),
            DEFAULT_MAX_TOTAL_CHARS,
            1,
            HARD_MAX_TOTAL_CHARS,
        );

        let user_agent = get("LOCAL_SEARCH_USER_AGENT")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 200)
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_owned());

        Ok(Self {
            enabled,
            searxng_url,
            crawl4ai_url,
            crawl4ai_ingress_token,
            crawl_javascript_enabled,
            rerank_url,
            searxng_timeout,
            crawl_timeout,
            rerank_timeout,
            max_results,
            max_excerpt_chars,
            max_total_chars,
            user_agent,
            fallback_to_external,
        })
    }
}

/// Validate a plain `http(s)` service origin without embedded credentials or query strings.
pub fn validate_service_origin(raw: &str) -> Result<String, &'static str> {
    let url = Url::parse(raw.trim()).map_err(|_| "invalid service URL")?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none_or(str::is_empty)
        && url.query().is_none_or(str::is_empty)
        && url.fragment().is_none();
    if !plain {
        return Err("service URL must be a plain http(s) origin without credentials or query");
    }
    let origin = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/');
    Ok(format!("{origin}{path}"))
}

fn parse_optional_origin(name: &str, raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    validate_service_origin(text)
        .map(Some)
        .map_err(|e| format!("{name}: {e}"))
}

fn parse_bool_env(raw: Option<&str>) -> Option<bool> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(false);
    };
    match s.to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn parse_u64_clamped(raw: Option<&str>, default: u64, min: u64, max: u64) -> u64 {
    raw.and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

fn parse_usize_clamped(raw: Option<&str>, default: usize, min: usize, max: usize) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

/// Incoming search request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SearchRequest {
    pub query: String,
    #[serde(default)]
    pub max_results: Option<usize>,
}

/// One ranked, HTML-stripped search result matching Noevia's web-search result contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub content: String,
    pub score: f64,
}

/// Degradation telemetry flags (booleans only — never raw queries or content).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DegradedNotes {
    pub crawl_fallback: bool,
    pub rerank_fallback: bool,
}

/// Structured search response matching the current provider shape (`results: [{ title, url, content, score }]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    pub provider: &'static str,
    pub results: Vec<SearchResult>,
    #[serde(skip_serializing_if = "DegradedNotes::is_clean")]
    pub degraded: DegradedNotes,
}

impl DegradedNotes {
    pub fn is_clean(&self) -> bool {
        !self.crawl_fallback && !self.rerank_fallback
    }
}

/// Structured single-page extraction response (`fetch_url` / `tavily_extract` parity).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractResponse {
    pub url: String,
    pub content: String,
    pub provider: &'static str,
}

/// Structured provider errors. Messages are fixed strings and never echo queries or upstream bodies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    Disabled,
    Unconfigured,
    InvalidQuery,
    InvalidUrl,
    Timeout,
    UpstreamStatus(u16),
    BodyTooLarge,
    MalformedResponse,
    Transport,
    EgressRefused,
}

impl SearchError {
    /// Stable error code suitable for logs or metrics without leaking user content.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Unconfigured => "unconfigured",
            Self::InvalidQuery => "invalid_query",
            Self::InvalidUrl => "invalid_url",
            Self::Timeout => "timeout",
            Self::UpstreamStatus(_) => "upstream_status",
            Self::BodyTooLarge => "body_too_large",
            Self::MalformedResponse => "malformed_response",
            Self::Transport => "transport",
            Self::EgressRefused => "diary_tainted_external_refused",
        }
    }
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => f.write_str("local search is disabled"),
            Self::Unconfigured => f.write_str("local search sidecar URL is not configured"),
            Self::InvalidQuery => f.write_str("a non-empty search query is required"),
            Self::InvalidUrl => f.write_str("target URL must be a public http(s) address"),
            Self::Timeout => f.write_str("local search timed out"),
            Self::UpstreamStatus(code) => write!(f, "local search upstream answered HTTP {code}"),
            Self::BodyTooLarge => f.write_str("local search upstream response exceeded size cap"),
            Self::MalformedResponse => f.write_str("local search upstream returned malformed JSON"),
            Self::Transport => f.write_str("local search upstream could not be reached"),
            Self::EgressRefused => f.write_str("diary_tainted_external_refused"),
        }
    }
}

impl std::error::Error for SearchError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_off_skips_url_validation() {
        let cfg = Config::from_lookup(&|k| match k {
            "LOCAL_SEARCH_SEARXNG_URL" => Some("not a valid url :::".to_owned()),
            "LOCAL_SEARCH_CRAWL4AI_URL" => Some("ftp://bad.invalid".to_owned()),
            _ => None,
        });
        assert!(cfg.is_ok(), "flag off must not fail startup on unused URLs");
        assert!(!cfg.is_ok_and(|c| c.enabled));

        // When enabled, invalid URLs fail closed.
        let err = Config::from_lookup(&|k| match k {
            "NOEVIA_FEATURE_LOCAL_SEARCH" => Some("true".to_owned()),
            "LOCAL_SEARCH_SEARXNG_URL" => Some("not a valid url :::".to_owned()),
            _ => None,
        });
        assert!(err.is_err());
    }
}
