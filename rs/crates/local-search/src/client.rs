//! HTTP adapter orchestrating SearXNG metasearch, Crawl4AI fetch-and-clean, HTML sanitization,
//! and local CPU reranking into the canonical Noevia web-search result shape.

use crate::rerank::{lexical_rerank_scores, tei_rerank};
use crate::sanitize::{frame_untrusted_text, strip_html, truncate_chars};
use crate::{
    Config, DegradedNotes, ExtractResponse, SearchError, SearchRequest, SearchResponse,
    SearchResult, CRAWL4AI_BODY_CAP_BYTES, HARD_MAX_EXCERPT_CHARS, HARD_MAX_RESULTS,
    HARD_MAX_TOTAL_CHARS, MAX_CRAWL_CANDIDATES, MAX_QUERY_CHARS, MAX_TITLE_CHARS,
    SEARXNG_BODY_CAP_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use url::Url;

/// Provider adapter for the self-hosted SearXNG + Crawl4AI + CPU reranker stack.
#[derive(Debug, Clone)]
pub struct LocalSearchProvider {
    config: Config,
    http: reqwest::Client,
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
struct Crawl4aiRequest<'a> {
    urls: &'a [String],
    cache_mode: &'static str,
    word_count_threshold: u32,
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
    /// Build a provider from a validated [`Config`].
    ///
    /// Configures the HTTP client with:
    /// - redirects disabled (`Policy::none()`) to prevent redirect-based SSRF;
    /// - cookie store disabled (`cookie_store(false)`);
    /// - generic non-identifying `User-Agent`.
    pub fn new(config: Config) -> Result<Self, SearchError> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(config.user_agent.clone())
            .build()
            .map_err(|_| SearchError::Transport)?;
        Ok(Self { config, http })
    }

    /// Borrow the active configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Run a local web search: SearXNG -> URL hygiene -> Crawl4AI -> HTML strip -> CPU rerank -> cap.
    pub async fn search(&self, req: &SearchRequest) -> Result<SearchResponse, SearchError> {
        if !self.config.enabled {
            return Err(SearchError::Disabled);
        }
        let searxng_base = self
            .config
            .searxng_url
            .as_deref()
            .ok_or(SearchError::Unconfigured)?;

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
        let max_total_chars = self.config.max_total_chars.clamp(256, HARD_MAX_TOTAL_CHARS);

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
            if trimmed_url.is_empty() || !is_allowed_public_url(trimmed_url) {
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

        // Strip HTML from EVERY title and excerpt (both crawled passages and SearXNG snippets).
        let mut prepared: Vec<(usize, String, String, String, f64)> =
            Vec::with_capacity(candidates.len());
        let mut rerank_docs: Vec<String> = Vec::with_capacity(candidates.len());

        for cand in candidates {
            let raw_title = if cand.title.trim().is_empty() {
                cand.url.clone()
            } else {
                cand.title
            };
            let clean_title = truncate_chars(&strip_html(&raw_title), MAX_TITLE_CHARS);
            let title_final = if clean_title.is_empty() {
                truncate_chars(&cand.url, MAX_TITLE_CHARS)
            } else {
                clean_title
            };

            let raw_body = crawled_map.get(&cand.url).cloned().unwrap_or(cand.snippet);
            let clean_body = truncate_chars(&strip_html(&raw_body), max_excerpt_chars);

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
            Some(rerank_base) => match tei_rerank(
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
            None => lexical_rerank_scores(&clean_query, &rerank_docs),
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
        let target = raw_url.trim();
        if !is_allowed_public_url(target) {
            return Err(SearchError::InvalidUrl);
        }
        let max_total_chars = self.config.max_total_chars.clamp(256, HARD_MAX_TOTAL_CHARS);
        let urls = vec![target.to_owned()];
        let crawled = self.fetch_crawl4ai(crawl_base, &urls).await?;
        let raw_content = crawled.get(target).cloned().unwrap_or_default();
        let clean = truncate_chars(&strip_html(&raw_content), max_total_chars);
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
        let mut url = Url::parse(&format!("{}/search", base_url.trim_end_matches('/')))
            .map_err(|_| SearchError::Unconfigured)?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("format", "json")
            .append_pair("safesearch", "0");

        let bytes = read_capped_response(
            self.http
                .get(url)
                .header("accept", "application/json")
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
        let payload = Crawl4aiRequest {
            urls,
            cache_mode: "bypass",
            word_count_threshold: 10,
        };
        let payload_bytes =
            serde_json::to_vec(&payload).map_err(|_| SearchError::MalformedResponse)?;
        let bytes = read_capped_response(
            self.http
                .post(&endpoint)
                .header("content-type", "application/json")
                .header("accept", "application/json")
                .body(payload_bytes)
                .send(),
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
    F: std::future::Future<Output = Result<reqwest::Response, reqwest::Error>>,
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

/// Public-URL guard using Noevia's `ssrf-policy` crate (`Mode::Fetch`): refuses non-http(s),
/// userinfo credentials, loopback/private/link-local/metadata IPs, and blocked metadata hostnames.
pub fn is_allowed_public_url(raw: &str) -> bool {
    ssrf_policy::check_url(raw, ssrf_policy::Mode::Fetch, false).is_ok()
}

impl SearchResponse {
    /// Render the canonical JSON result shape shared with Tavily / Parallel AI / `research-core`:
    /// `{ "query": "...", "provider": "local-search", "results": [ { "title", "url", "content", "score" } ] }`.
    pub fn to_provider_json(&self) -> String {
        serde_json::to_string(self)
            .unwrap_or_else(|_| r#"{"query":"","provider":"local-search","results":[]}"#.to_owned())
    }

    /// Render the tool-facing text wrapped inside Noevia's `<untrusted ...>` boundary, capped to
    /// `max_total_chars`.
    pub fn to_framed_tool_text(&self, max_total_chars: usize) -> String {
        let cap = max_total_chars.clamp(256, HARD_MAX_TOTAL_CHARS);
        let inner = if self.results.is_empty() {
            format!("No web search results found for \"{}\".", self.query)
        } else {
            truncate_chars(&self.to_provider_json(), cap)
        };
        frame_untrusted_text("web search", crate::PROVIDER_ID, &inner)
    }
}

impl ExtractResponse {
    /// Render the extracted page text wrapped inside Noevia's `<untrusted ...>` boundary.
    pub fn to_framed_tool_text(&self, max_total_chars: usize) -> String {
        let cap = max_total_chars.clamp(256, HARD_MAX_TOTAL_CHARS);
        let label = Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| crate::PROVIDER_ID.to_owned());
        let body = if self.content.is_empty() {
            format!("No readable content extracted from {}.", self.url)
        } else {
            truncate_chars(&self.content, cap)
        };
        frame_untrusted_text("web page", &label, &body)
    }
}
