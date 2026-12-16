//! Self-hosted web search sidecar hook (`local-search` crate: SearXNG + Crawl4AI + CPU TEI reranker).
//!
//! Switch: `NOEVIA_FEATURE_LOCAL_SEARCH` (default OFF).
//! - While OFF: `POST /v1/local-search/tool` answers `404` and existing external web-search routing is
//!   completely untouched.
//! - While ON: `POST /v1/local-search/tool` (protected by the internal store secret, same as
//!   `/v1/kiwix/tool`) executes `web_search`/`tavily_search` and `fetch_url`/`tavily_extract`
//!   against the local sidecars, stripping HTML and framing every excerpt as `<untrusted>`.
//!   If the sidecar is unconfigured or fails, the response reports `fallback` according to
//!   `LOCAL_SEARCH_FALLBACK_EXTERNAL` (default `false`: fail closed so queries are never silently
//!   sent to an external provider without operator opt-in).

use crate::App;
use axum::{body::Body, http::StatusCode, response::Response};
use local_search::{Config, LocalSearchProvider, SearchRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// Operator feature switch controlling the local search provider. Defaults OFF.
pub const SWITCH: &str = local_search::FEATURE_FLAG;

/// Server settings wrapper for [`local_search::Config`].
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub config: Config,
}

impl Settings {
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        Ok(Self {
            config: Config::from_lookup(get)?,
        })
    }
}

#[derive(Deserialize)]
struct ToolOpRequest {
    name: String,
    #[serde(default)]
    arguments: Value,
    #[serde(default)]
    cap: Option<usize>,
}

fn json_reply(status: StatusCode, body: Value) -> Response<Body> {
    let text = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_owned());
    let mut res = Response::new(Body::from(text));
    *res.status_mut() = status;
    res.headers_mut().insert(
        "content-type",
        axum::http::HeaderValue::from_static("application/json"),
    );
    res.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    res
}

/// Execute one internal tool op (`POST /v1/local-search/tool`) against `config`.
pub async fn run(config: &Config, raw: &[u8]) -> (StatusCode, Value) {
    if !config.enabled {
        return (
            StatusCode::NOT_FOUND,
            json!({ "error": "local search is disabled" }),
        );
    }

    let req: ToolOpRequest = match serde_json::from_slice(raw) {
        Ok(r) => r,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                json!({ "error": "malformed local-search request" }),
            )
        }
    };

    if matches!(req.cap, Some(0)) {
        return (
            StatusCode::BAD_REQUEST,
            json!({ "error": "cap must be a positive integer" }),
        );
    }
    let cap = req
        .cap
        .unwrap_or(config.max_total_chars)
        .min(config.max_total_chars);

    let provider = match LocalSearchProvider::new(config.clone()) {
        Ok(p) => p,
        Err(err) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "error": err.code(),
                    "fallback": config.fallback_to_external,
                }),
            )
        }
    };

    match req.name.as_str() {
        "web_search" | "tavily_search" => {
            if config.searxng_url.is_none() {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({
                        "error": "local search sidecar URL is not configured",
                        "fallback": config.fallback_to_external,
                    }),
                );
            }
            let query = req
                .arguments
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let max_results = req
                .arguments
                .get("max_results")
                .or_else(|| req.arguments.get("maxResults"))
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok());

            match provider.search(&SearchRequest { query, max_results }).await {
                Ok(resp) => {
                    let framed = resp.to_framed_tool_text(cap);
                    (
                        StatusCode::OK,
                        json!({
                            "text": framed,
                            "provider": resp.provider,
                            "query": resp.query,
                            "results": resp.results,
                            "degraded": resp.degraded,
                        }),
                    )
                }
                Err(err) => (
                    StatusCode::OK,
                    json!({
                        "text": format!("ERROR: {err}"),
                        "error": err.code(),
                        "fallback": config.fallback_to_external,
                    }),
                ),
            }
        }
        "fetch_url" | "tavily_extract" => {
            if config.crawl4ai_url.is_none() {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({
                        "error": "local search crawl4ai URL is not configured",
                        "fallback": config.fallback_to_external,
                    }),
                );
            }
            let target = req
                .arguments
                .get("url")
                .and_then(Value::as_str)
                .or_else(|| {
                    req.arguments
                        .get("urls")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(Value::as_str)
                })
                .unwrap_or("");
            match provider.extract(target).await {
                Ok(resp) => {
                    let framed = resp.to_framed_tool_text(cap);
                    (
                        StatusCode::OK,
                        json!({
                            "text": framed,
                            "provider": resp.provider,
                            "url": resp.url,
                        }),
                    )
                }
                Err(err) => (
                    StatusCode::OK,
                    json!({
                        "text": format!("ERROR: {err}"),
                        "error": err.code(),
                        "fallback": config.fallback_to_external,
                    }),
                ),
            }
        }
        _ => (StatusCode::OK, json!({ "text": Value::Null })),
    }
}

/// Internal store-authenticated entry point for `POST /v1/local-search/tool`.
pub async fn internal_op(app: Option<Arc<App>>, raw: &[u8]) -> Response<Body> {
    let Some(app) = app else {
        return json_reply(
            StatusCode::NOT_FOUND,
            json!({ "error": "local search is disabled" }),
        );
    };
    let (status, body) = run(&app.config.local_search.config, raw).await;
    json_reply(status, body)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use axum::http::header;
    use axum::routing::{get, post};
    use axum::Router;
    use tokio::net::TcpListener;

    fn json_ok(val: Value) -> (StatusCode, [(header::HeaderName, &'static str); 1], String) {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            serde_json::to_string(&val).unwrap(),
        )
    }

    async fn spawn(router: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn flag_off_returns_404() {
        let cfg = Config::default();
        let (status, _) = run(
            &cfg,
            br#"{"name":"web_search","arguments":{"query":"rust"}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn flag_on_unconfigured_returns_503_and_bad_json_returns_400() {
        let cfg = Config {
            enabled: true,
            ..Config::default()
        };
        assert_eq!(run(&cfg, b"{").await.0, StatusCode::BAD_REQUEST);
        assert_eq!(
            run(&cfg, br#"{"name":"web_search","cap":0}"#).await.0,
            StatusCode::BAD_REQUEST
        );
        let (status, body) = run(
            &cfg,
            br#"{"name":"web_search","arguments":{"query":"rust"}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["fallback"], false);
        assert_eq!(
            run(&cfg, br#"{"name":"unrelated_tool","arguments":{}}"#).await,
            (StatusCode::OK, json!({ "text": null }))
        );
    }

    #[tokio::test]
    async fn flag_on_runs_mocked_search_and_extract() {
        let searxng = spawn(Router::new().route(
            "/search",
            get(|| async {
                json_ok(json!({
                    "results": [{
                        "title": "Rust <b>Docs</b>",
                        "url": "https://docs.example.test/rust",
                        "content": "Rust programming language docs."
                    }]
                }))
            }),
        ))
        .await;
        let crawl4ai = spawn(Router::new().route(
            "/crawl",
            post(|| async {
                json_ok(json!({
                    "results": [{
                        "url": "https://docs.example.test/rust",
                        "success": true,
                        "markdown": "<script>bad()</script>Clean crawled Rust documentation."
                    }]
                }))
            }),
        ))
        .await;

        let cfg = Config {
            enabled: true,
            searxng_url: Some(searxng),
            crawl4ai_url: Some(crawl4ai),
            ..Config::default()
        };

        let (status, body) = run(
            &cfg,
            br#"{"name":"tavily_search","arguments":{"query":"rust docs","max_results":3}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["provider"], "local-search");
        assert_eq!(body["results"][0]["title"], "Rust Docs");
        assert!(body["text"]
            .as_str()
            .unwrap()
            .starts_with("<untrusted kind=\"web search\""));
        assert!(!body["text"].as_str().unwrap().contains("<script>"));

        let (ex_status, ex_body) = run(
            &cfg,
            br#"{"name":"tavily_extract","arguments":{"urls":["https://docs.example.test/rust"]}}"#,
        )
        .await;
        assert_eq!(ex_status, StatusCode::OK);
        assert!(ex_body["text"]
            .as_str()
            .unwrap()
            .contains("Clean crawled Rust documentation."));
    }
}
