//! HTTP adapter orchestrating SearXNG metasearch (`POST`), DNS-resolved SSRF URL validation,
//! Crawl4AI fetch-and-clean, `html5ever` text extraction, and local CPU reranking into the
//! canonical Noevia web-search result shape.

use crate::rerank::{lexical_rerank_scores, tei_rerank};
use crate::sanitize::{frame_untrusted_text, strip_html_async, truncate_chars};
use crate::{
    Config, DegradedNotes, ExtractResponse, SearchError, SearchRequest, SearchResponse,
    SearchResult, CRAWL4AI_BODY_CAP_BYTES, DNS_LOOKUP_TIMEOUT_MS, HARD_MAX_EXCERPT_CHARS,
    HARD_MAX_RESULTS, HARD_MAX_TOTAL_CHARS, MAX_CRAWL_CANDIDATES, MAX_QUERY_CHARS, MAX_TITLE_CHARS,
    SEARXNG_BODY_CAP_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ssrf_policy::{addresses_public, check_url, Kind, Mode};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// Async DNS resolver abstraction used by [`validate_public_url_with_dns`] so production uses
/// `tokio::net::lookup_host` and tests can inject deterministic DNS answers.
pub trait DnsResolver: Send + Sync {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + Send + 'a>>;
}

/// Default production DNS resolver backed by `tokio::net::lookup_host` with a bounded timeout.
#[derive(Debug, Default, Clone, Copy)]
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

/// Structural egress guard callback invoked before every outbound HTTP call (R5-2).
/// Returning `false` aborts the call with [`SearchError::EgressRefused`] before DNS/TCP.
pub type EgressGuard = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Provider adapter for the self-hosted SearXNG + Crawl4AI + CPU reranker stack.
///
/// Build once and reuse across requests so the internal `reqwest::Client` connection pool is shared.
#[derive(Clone)]
pub struct LocalSearchProvider {
    config: Config,
    http: reqwest::Client,
    resolver: Arc<dyn DnsResolver>,
    egress_guard: Option<EgressGuard>,
}

impl std::fmt::Debug for LocalSearchProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSearchProvider")
            .field("config", &self.config)
            .finish()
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

#[derive(Serialize)]
struct Crawl4aiBrowserConfig<'a> {
    user_agent: &'a str,
    text_mode: bool,
    java_script_enabled: bool,
}

#[derive(Serialize)]
struct Crawl4aiCrawlerConfig {
    cache_mode: &'static str,
    word_count_threshold: u32,
    page_timeout: u64,
    follow_redirects: bool,
    max_content_length: usize,
}

#[derive(Serialize)]
struct Crawl4aiRequest<'a> {
    urls: &'a [String],
    cache_mode: &'static str,
    word_count_threshold: u32,
    browser_config: Crawl4aiBrowserConfig<'a>,
    crawler_config: Crawl4aiCrawlerConfig,
}

#[derive(Deserialize)]
struct Crawl4aiResponse {
    #[serde(default)]
    results: Vec<Crawl4aiItem>,
}

#[derive(Deserialize)]
struct Crawl4aiItem {
    #[serde(default)]
    url: String,
    #[serde(default)]
    success: Option<bool>,
    #[serde(default)]
    markdown: Option<Value>,
    #[serde(default)]
    cleaned_html: Option<String>,
    #[serde(default)]
    extracted_content: Option<String>,
}

impl Crawl4aiItem {
    fn best_text(&self) -> Option<String> {
        if self.success == Some(false) {
            return None;
        }
        if let Some(md) = &self.markdown {
            match md {
                Value::String(s) if !s.trim().is_empty() => return Some(s.clone()),
                Value::Object(map) => {
                    for key in ["fit_markdown", "raw_markdown", "markdown_with_citations"] {
                        if let Some(Value::String(s)) = map.get(key) {
                            if !s.trim().is_empty() {
                                return Some(s.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(extracted) = &self.extracted_content {
            if !extracted.trim().is_empty() {
                return Some(extracted.clone());
            }
        }
        if let Some(cleaned) = &self.cleaned_html {
            if !cleaned.trim().is_empty() {
                return Some(cleaned.clone());
            }
        }
        None
    }
}

struct Candidate {
    orig_rank: usize,
    title: String,
    url: String,
    snippet: String,
    searxng_score: f64,
}

impl LocalSearchProvider {
    /// Build a reusable provider from a validated [`Config`] using [`SystemDnsResolver`].
    ///
    /// Configures the HTTP client with redirects disabled (`Policy::none()`), no cookie store
    /// (not compiled in), and the generic non-identifying `User-Agent`.
    pub fn new(config: Config) -> Result<Self, SearchError> {
        Self::with_resolver(config, Arc::new(SystemDnsResolver))
    }

    /// Build a reusable provider with a custom [`DnsResolver`] (for deterministic SSRF tests).
    pub fn with_resolver(
        config: Config,
        resolver: Arc<dyn DnsResolver>,
    ) -> Result<Self, SearchError> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(config.user_agent.clone())
            .build()
            .map_err(|_| SearchError::Transport)?;
        Ok(Self {
            config,
            http,
            resolver,
            egress_guard: None,
        })
    }

    /// Installs a structural egress guard checked before every outbound request (R5-2).
    pub fn with_egress_guard(mut self, guard: EgressGuard) -> Self {
        self.egress_guard = Some(guard);
        self
    }

    fn check_egress(&self, url: &str) -> Result<(), SearchError> {
        if let Some(guard) = &self.egress_guard {
            if !guard(url) {
                return Err(SearchError::EgressRefused);
            }
        }
        Ok(())
    }

    /// Borrow the active configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Run a local web search: SearXNG (`POST`) -> DNS SSRF guard -> Crawl4AI -> `html5ever` ->
    /// CPU rerank -> count & size caps.
    pub async fn search(&self, req: &SearchRequest) -> Result<SearchResponse, SearchError> {
        if !self.config.enabled {
            return Err(SearchError::Disabled);
        }
        let searxng_base = self
            .config
            .searxng_url
            .as_deref()
            .ok_or(SearchError::Unconfigured)?;
        self.check_egress(searxng_base)?;

        let clean_query = truncate_chars(req.query.trim(), MAX_QUERY_CHARS);
        if clean_query.is_empty() {
            return Err(SearchError::InvalidQuery);
        }

        let hard_cap = self.config.max_results.clamp(1, HARD_MAX_RESULTS);
        let max_results = req.max_results.unwrap_or(hard_cap).clamp(1, hard_cap);
        let max_excerpt_chars = self
            .config
            .max_excerpt_chars
            .clamp(64, HARD_MAX_EXCERPT_CHARS);
        let max_total_chars = self.config.max_total_chars.clamp(1, HARD_MAX_TOTAL_CHARS);

        let raw_items = self.query_searxng(searxng_base, &clean_query).await?;
        if raw_items.is_empty() {
            return Ok(SearchResponse {
                query: clean_query,
                provider: crate::PROVIDER_ID,
                results: Vec::new(),
                degraded: DegradedNotes::default(),
            });
        }

        let crawl_cap = (max_results.saturating_mul(2)).min(MAX_CRAWL_CANDIDATES);
        let mut candidates = Vec::new();
        let mut seen_urls = HashSet::new();

        for (idx, item) in raw_items.into_iter().enumerate() {
            let trimmed_url = item.url.trim();
            if trimmed_url.is_empty()
                || !validate_public_url_with_dns(trimmed_url, self.resolver.as_ref()).await
            {
                continue;
            }
            if !seen_urls.insert(trimmed_url.to_owned()) {
                continue;
            }
            candidates.push(Candidate {
                orig_rank: idx,
                title: item.title,
                url: trimmed_url.to_owned(),
                snippet: item.content,
                searxng_score: item.score.filter(|s| s.is_finite()).unwrap_or(0.0),
            });
            if candidates.len() >= crawl_cap {
                break;
            }
        }

        if candidates.is_empty() {
            return Ok(SearchResponse {
                query: clean_query,
                provider: crate::PROVIDER_ID,
                results: Vec::new(),
                degraded: DegradedNotes::default(),
            });
        }

        let mut degraded = DegradedNotes::default();

        // Fetch and clean candidate pages via Crawl4AI; gracefully degrade to SearXNG snippets.
        let crawled_map = match self.config.crawl4ai_url.as_deref() {
            Some(crawl_base) => {
                let urls: Vec<String> = candidates.iter().map(|c| c.url.clone()).collect();
                match self.fetch_crawl4ai(crawl_base, &urls).await {
                    Ok(map) => {
                        if map.len() < urls.len() {
                            degraded.crawl_fallback = true;
                        }
                        map
                    }
                    Err(_) => {
                        degraded.crawl_fallback = true;
                        HashMap::new()
                    }
                }
            }
            None => {
                degraded.crawl_fallback = true;
                HashMap::new()
            }
        };

        // Extract plain text via html5ever on EVERY title and excerpt.
        let mut prepared: Vec<(usize, String, String, String, f64)> =
            Vec::with_capacity(candidates.len());
        let mut rerank_docs: Vec<String> = Vec::with_capacity(candidates.len());

        for cand in candidates {
            let raw_title = if cand.title.trim().is_empty() {
                cand.url.clone()
            } else {
                cand.title
            };
            let clean_title = truncate_chars(&strip_html_async(raw_title).await, MAX_TITLE_CHARS);
            let title_final = if clean_title.is_empty() {
                truncate_chars(&cand.url, MAX_TITLE_CHARS)
            } else {
                clean_title
            };

            let raw_body = crawled_map.get(&cand.url).cloned().unwrap_or(cand.snippet);
            let clean_body = truncate_chars(&strip_html_async(raw_body).await, max_excerpt_chars);

            rerank_docs.push(format!("{title_final}\n{clean_body}"));
            prepared.push((
                cand.orig_rank,
                title_final,
                cand.url,
                clean_body,
                cand.searxng_score,
            ));
        }

        // Rerank on CPU via TEI if configured; fall back cleanly to deterministic lexical CPU scoring.
        let scores = match self.config.rerank_url.as_deref() {
            Some(rerank_base) if self.check_egress(rerank_base).is_ok() => match tei_rerank(
                &self.http,
                rerank_base,
                &clean_query,
                &rerank_docs,
                self.config.rerank_timeout,
            )
            .await
            {
                Ok(s) => s,
                Err(_) => {
                    degraded.rerank_fallback = true;
                    lexical_rerank_scores(&clean_query, &rerank_docs)
                }
            },
            _ => lexical_rerank_scores(&clean_query, &rerank_docs),
        };

        let mut ranked: Vec<(usize, SearchResult)> = prepared
            .into_iter()
            .zip(scores)
            .map(|((orig_rank, title, url, content, searxng_score), score)| {
                let effective_score = if score.is_finite() {
                    score
                } else {
                    searxng_score
                };
                (
                    orig_rank,
                    SearchResult {
                        title,
                        url,
                        content,
                        score: effective_score,
                    },
                )
            })
            .collect();

        ranked.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));

        // Apply result count cap and total size budget across all kept results.
        let mut results = Vec::new();
        let mut total_chars = 0usize;
        for (_, mut item) in ranked.into_iter().take(max_results) {
            let meta_chars = item.title.chars().count() + item.url.chars().count() + 48;
            if total_chars.saturating_add(meta_chars) > max_total_chars {
                break;
            }
            let remaining = max_total_chars.saturating_sub(total_chars.saturating_add(meta_chars));
            if item.content.chars().count() > remaining {
                item.content = truncate_chars(&item.content, remaining);
            }
            total_chars = total_chars
                .saturating_add(meta_chars)
                .saturating_add(item.content.chars().count());
            results.push(item);
        }

        Ok(SearchResponse {
            query: clean_query,
            provider: crate::PROVIDER_ID,
            results,
            degraded,
        })
    }

    /// Fetch and clean a single public URL via Crawl4AI (`fetch_url` / `tavily_extract` parity).
    pub async fn extract(&self, raw_url: &str) -> Result<ExtractResponse, SearchError> {
        if !self.config.enabled {
            return Err(SearchError::Disabled);
        }
        let crawl_base = self
            .config
            .crawl4ai_url
            .as_deref()
            .ok_or(SearchError::Unconfigured)?;
        self.check_egress(crawl_base)?;
        let target = raw_url.trim();
        self.check_egress(target)?;
        if !validate_public_url_with_dns(target, self.resolver.as_ref()).await {
            return Err(SearchError::InvalidUrl);
        }
        let max_total_chars = self.config.max_total_chars.clamp(1, HARD_MAX_TOTAL_CHARS);
        let urls = vec![target.to_owned()];
        let crawled = self.fetch_crawl4ai(crawl_base, &urls).await?;
        let raw_content = crawled.get(target).cloned().unwrap_or_default();
        let clean = truncate_chars(&strip_html_async(raw_content).await, max_total_chars);
        Ok(ExtractResponse {
            url: target.to_owned(),
            content: clean,
            provider: crate::PROVIDER_ID,
        })
    }

    async fn query_searxng(
        &self,
        base_url: &str,
        query: &str,
    ) -> Result<Vec<SearxngItem>, SearchError> {
        let endpoint = format!("{}/search", base_url.trim_end_matches('/'));
        self.check_egress(&endpoint)?;
        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", query)
            .append_pair("format", "json")
            .append_pair("safesearch", "0")
            .finish();

        // Use POST with form-encoded body (SearXNG privacy default) so query text never appears
        // in HTTP request lines or proxy/access URL logs.
        let bytes = read_capped_response(
            self.http
                .post(&endpoint)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("accept", "application/json")
                .body(form_body)
                .send(),
            self.config.searxng_timeout,
            SEARXNG_BODY_CAP_BYTES,
        )
        .await?;

        let parsed: SearxngResponse =
            serde_json::from_slice(&bytes).map_err(|_| SearchError::MalformedResponse)?;
        Ok(parsed.results)
    }

    async fn fetch_crawl4ai(
        &self,
        base_url: &str,
        urls: &[String],
    ) -> Result<HashMap<String, String>, SearchError> {
        if urls.is_empty() {
            return Ok(HashMap::new());
        }
        let endpoint = format!("{}/crawl", base_url.trim_end_matches('/'));
        self.check_egress(&endpoint)?;
        let page_timeout = u64::try_from(self.config.crawl_timeout.as_millis())
            .unwrap_or(8_000)
            .clamp(500, 15_000);
        let payload = Crawl4aiRequest {
            urls,
            cache_mode: "bypass",
            word_count_threshold: 10,
            browser_config: Crawl4aiBrowserConfig {
                user_agent: &self.config.user_agent,
                text_mode: true,
                java_script_enabled: self.config.crawl_javascript_enabled,
            },
            crawler_config: Crawl4aiCrawlerConfig {
                cache_mode: "bypass",
                word_count_threshold: 10,
                page_timeout,
                follow_redirects: false,
                max_content_length: CRAWL4AI_BODY_CAP_BYTES,
            },
        };
        let payload_bytes =
            serde_json::to_vec(&payload).map_err(|_| SearchError::MalformedResponse)?;
        let mut req = self
            .http
            .post(&endpoint)
            .header("content-type", "application/json")
            .header("accept", "application/json");
        if let Some(tok) = self.config.crawl4ai_ingress_token.as_deref() {
            req = req.header(crate::CRAWL_INGRESS_TOKEN_HEADER, tok);
        }
        let bytes = read_capped_response(
            req.body(payload_bytes).send(),
            self.config.crawl_timeout,
            CRAWL4AI_BODY_CAP_BYTES,
        )
        .await?;

        let parsed: Crawl4aiResponse =
            serde_json::from_slice(&bytes).map_err(|_| SearchError::MalformedResponse)?;
        let mut out = HashMap::new();
        for item in parsed.results {
            if let Some(text) = item.best_text() {
                if !item.url.is_empty() {
                    out.insert(item.url, text);
                }
            }
        }
        Ok(out)
    }
}

async fn read_capped_response<F>(
    fut: F,
    timeout: Duration,
    cap_bytes: usize,
) -> Result<Vec<u8>, SearchError>
where
    F: Future<Output = Result<reqwest::Response, reqwest::Error>>,
{
    let run = async {
        let mut res = fut.await.map_err(|_| SearchError::Transport)?;
        let status = res.status();
        if !status.is_success() {
            return Err(SearchError::UpstreamStatus(status.as_u16()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| SearchError::Transport)? {
            let room = cap_bytes.saturating_sub(body.len());
            if chunk.len() > room {
                return Err(SearchError::BodyTooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    };
    tokio::time::timeout(timeout, run)
        .await
        .map_err(|_| SearchError::Timeout)?
}

/// Public-URL guard using `ssrf-policy` (`Mode::Fetch`) PLUS DNS resolution:
/// 1. Validates scheme (`http`/`https` only), port (80/443 only), no credentials, no blocked hostnames.
/// 2. If host is an IP literal, verifies it is public.
/// 3. If host is a domain name, resolves DNS via `resolver` and verifies EVERY resolved address
///    is public (`ssrf_policy::addresses_public`), blocking loopback, RFC1918, link-local/metadata,
///    CGNAT (RFC 6598 shared address space), and IPv6 ULA/link-local before handing the URL to Crawl4AI.
pub async fn validate_public_url_with_dns(raw: &str, resolver: &dyn DnsResolver) -> bool {
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    let port = match parsed.port_or_known_default() {
        Some(80) => 80,
        Some(443) => 443,
        _ => return false,
    };
    match check_url(raw, Mode::Fetch, false) {
        Ok(accepted) => match accepted.kind {
            Kind::Ip => true,
            Kind::Name => {
                let addrs = resolver.resolve(&accepted.host, port).await;
                if addrs.is_empty() {
                    return false;
                }
                let as_strings: Vec<String> = addrs.iter().map(ToString::to_string).collect();
                let refs: Vec<&str> = as_strings.iter().map(String::as_str).collect();
                addresses_public(&refs)
            }
        },
        Err(_) => false,
    }
}

impl SearchResponse {
    /// Render the canonical JSON result shape shared with Tavily / Parallel AI / `research-core`:
    /// `{ "query": "...", "provider": "local-search", "results": [ { "title", "url", "content", "score" } ] }`.
    pub fn to_provider_json(&self) -> String {
        serde_json::to_string(self)
            .unwrap_or_else(|_| r#"{"query":"","provider":"local-search","results":[]}"#.to_owned())
    }

    /// Render the tool-facing text wrapped inside Noevia's `<untrusted ...>` boundary, honoring
    /// caller `max_total_chars` caps down to 1 character (including values < 256).
    pub fn to_framed_tool_text(&self, max_total_chars: usize) -> String {
        let cap = max_total_chars.clamp(1, HARD_MAX_TOTAL_CHARS);
        let inner = if self.results.is_empty() {
            truncate_chars(
                &format!("No web search results found for \"{}\".", self.query),
                cap,
            )
        } else {
            truncate_chars(&self.to_provider_json(), cap)
        };
        frame_untrusted_text("web search", crate::PROVIDER_ID, &inner)
    }
}

impl ExtractResponse {
    /// Render the extracted page text wrapped inside Noevia's `<untrusted ...>` boundary, honoring
    /// caller `max_total_chars` caps down to 1 character (including values < 256).
    pub fn to_framed_tool_text(&self, max_total_chars: usize) -> String {
        let cap = max_total_chars.clamp(1, HARD_MAX_TOTAL_CHARS);
        let label = Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| crate::PROVIDER_ID.to_owned());
        let body = if self.content.is_empty() {
            truncate_chars(
                &format!("No readable content extracted from {}.", self.url),
                cap,
            )
        } else {
            truncate_chars(&self.content, cap)
        };
        frame_untrusted_text("web page", &label, &body)
    }
}
