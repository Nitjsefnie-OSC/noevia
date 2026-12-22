//! Self-hosted web search sidecar hook (`local-search` crate: SearXNG + Crawl4AI + CPU TEI reranker).
//!
//! Switch: `NOEVIA_FEATURE_LOCAL_SEARCH` (default OFF).
//! - While OFF: `POST /v1/local-search/tool` answers `404`, no sidecar URLs are parsed, no
//!   `reqwest::Client` is allocated, and existing external web-search routing is untouched.
//! - While ON: `POST /v1/local-search/tool` (protected by the internal store secret, same as
//!   `/v1/kiwix/tool`) executes `web_search`/`tavily_search` and `fetch_url`/`tavily_extract`
//!   using a single shared [`LocalSearchProvider`] (reusing one `reqwest::Client`) stored on
//!   [`crate::App`].

use crate::App;
pub use ::local_search::LocalSearchProvider;
use ::local_search::{Config, SearchRequest};
use axum::{body::Body, http::StatusCode, response::Response};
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
    #[serde(default, alias = "userId", alias = "user")]
    user_id: Option<String>,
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

/// Execute one internal tool op (`POST /v1/local-search/tool`) using an already-built
/// [`LocalSearchProvider`] (reusing its `reqwest::Client`).
pub async fn run_with_provider(provider: &LocalSearchProvider, raw: &[u8]) -> (StatusCode, Value) {
    let config = provider.config();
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
                Err(::local_search::SearchError::EgressRefused) => (
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": crate::egress::TAINTED_ERR_CODE,
                        "code": crate::egress::TAINTED_ERR_CODE,
                        "fallback": false,
                    }),
                ),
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
                Err(::local_search::SearchError::EgressRefused) => (
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": crate::egress::TAINTED_ERR_CODE,
                        "code": crate::egress::TAINTED_ERR_CODE,
                        "fallback": false,
                    }),
                ),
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

/// Returns the shared [`LocalSearchProvider`] cached in `app.local_search`, ALWAYS installing the
/// structural [`::local_search::EgressGuard`] regardless of whether `local_search::internal_op` or
/// `web_search_routes` initializes the cell first (R6-5(2)).
pub fn shared_provider(app: &Arc<App>) -> Option<Arc<LocalSearchProvider>> {
    let config = &app.config.local_search.config;
    if !config.enabled {
        return None;
    }
    let egress_source = Arc::clone(&app.egress_source);
    app.local_search
        .get_or_init(|| {
            let guard: ::local_search::EgressGuard = Arc::new(move |_url: &str| {
                match crate::egress::current_context() {
                    Some(ctx) => !egress_source.is_context_tainted_ram_only(
                        ctx.tenant().as_deref(),
                        &ctx.credential_scope(),
                        &ctx.lineage(),
                    ),
                    None => !egress_source.is_tainted_ram_only(None),
                }
            });
            LocalSearchProvider::new(config.clone())
                .ok()
                .map(|p| Arc::new(p.with_egress_guard(guard)))
        })
        .clone()
}

/// Internal store-authenticated entry point for `POST /v1/local-search/tool`.
/// Reuses one `LocalSearchProvider` (and its `reqwest::Client`) cached in `app.local_search`.
///
/// R5-2: Refuses Diary-tainted tenants (and fails closed when `userId` is absent while any tenant
/// is tainted) BEFORE invoking SearXNG/Crawl4AI, and installs an [`::local_search::EgressGuard`]
/// on the shared provider.
pub async fn internal_op(app: Option<Arc<App>>, raw: &[u8]) -> Response<Body> {
    let Some(app) = app else {
        return json_reply(
            StatusCode::NOT_FOUND,
            json!({ "error": "local search is disabled" }),
        );
    };
    let config = &app.config.local_search.config;
    if !config.enabled {
        return json_reply(
            StatusCode::NOT_FOUND,
            json!({ "error": "local search is disabled" }),
        );
    }
    let req_uid = serde_json::from_slice::<ToolOpRequest>(raw)
        .ok()
        .and_then(|r| r.user_id)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let (cred_scope, lineage) =
        crate::egress::caller_scope(&app.egress_source, req_uid.as_deref());
    if app
        .egress_source
        .is_context_tainted_async(req_uid.clone(), cred_scope, lineage)
        .await
    {
        return crate::hermes_diary_bridge::diary_tainted_refused_response();
    }
    let Some(provider) = shared_provider(&app) else {
        return json_reply(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "error": "transport",
                "fallback": config.fallback_to_external,
            }),
        );
    };
    let (status, body) = crate::egress::scope_source(
        Arc::clone(&app.egress_source),
        req_uid,
        run_with_provider(&provider, raw),
    )
    .await;
    json_reply(status, body)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use axum::http::{header, Request};
    use axum::routing::post;
    use axum::Router;
    use local_search::DnsResolver;
    use std::future::Future;
    use std::net::{IpAddr, Ipv4Addr};
    use std::pin::Pin;
    use tokio::net::TcpListener;
    use tower::ServiceExt;

    struct PublicTestDns;
    impl DnsResolver for PublicTestDns {
        fn resolve<'a>(
            &'a self,
            _host: &'a str,
            _port: u16,
        ) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + Send + 'a>> {
            Box::pin(async { vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))] })
        }
    }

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
    async fn http_layer_requires_store_token_401_and_flag_off_404() {
        let dir = tempfile::tempdir().unwrap();
        let secret = "synthetic-store-secret-0123456789abcdef";
        let store = crate::project_store::Store {
            data_dir: dir.path().to_path_buf(),
            token: Arc::from(secret),
            switch: server_store::RustProjects::owned(),
            start_id: Arc::from("test-start"),
        };
        let app_router = crate::project_store::router_with_app(store, None, None);

        // Missing token -> 401 Unauthorized.
        let missing = app_router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/local-search/tool")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"name":"web_search","arguments":{"query":"rust"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

        // Wrong token -> 401 Unauthorized.
        let wrong = app_router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/local-search/tool")
                    .header(
                        crate::project_store::TOKEN_HEADER,
                        "wrong-secret-0123456789abcdef012345",
                    )
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"name":"web_search","arguments":{"query":"rust"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

        // Valid token with no enabled app (flag off) -> 404 Not Found.
        let ok_auth_flag_off = app_router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/local-search/tool")
                    .header(crate::project_store::TOKEN_HEADER, secret)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"name":"web_search","arguments":{"query":"rust"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_auth_flag_off.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn flag_off_returns_404() {
        let provider = LocalSearchProvider::new(Config::default()).unwrap();
        let (status, _) = run_with_provider(
            &provider,
            br#"{"name":"web_search","arguments":{"query":"rust"}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn flag_on_unconfigured_returns_503_and_bad_json_returns_400() {
        let provider = LocalSearchProvider::new(Config {
            enabled: true,
            ..Config::default()
        })
        .unwrap();
        assert_eq!(
            run_with_provider(&provider, b"{").await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            run_with_provider(&provider, br#"{"name":"web_search","cap":0}"#)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        let (status, body) = run_with_provider(
            &provider,
            br#"{"name":"web_search","arguments":{"query":"rust"}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["fallback"], false);
        assert_eq!(
            run_with_provider(&provider, br#"{"name":"unrelated_tool","arguments":{}}"#).await,
            (StatusCode::OK, json!({ "text": null }))
        );
    }

    #[tokio::test]
    async fn flag_on_reuses_provider_for_mocked_search_and_extract() {
        let searxng = spawn(Router::new().route(
            "/search",
            post(|| async {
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

        let provider = LocalSearchProvider::with_resolver(
            Config {
                enabled: true,
                searxng_url: Some(searxng),
                crawl4ai_url: Some(crawl4ai),
                ..Config::default()
            },
            Arc::new(PublicTestDns),
        )
        .unwrap();

        let (status, body) = run_with_provider(
            &provider,
            br#"{"name":"tavily_search","arguments":{"query":"rust docs","max_results":3},"cap":120}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["provider"], "local-search");
        assert_eq!(body["results"][0]["title"], "Rust Docs");
        let text = body["text"].as_str().unwrap();
        assert!(text.starts_with("<untrusted kind=\"web search\""));
        assert!(!text.contains("<script>"));
        // Caller cap of 120 (< 256) is respected on the inner payload.
        assert!(text.lines().nth(1).unwrap_or("").chars().count() <= 120);

        let (ex_status, ex_body) = run_with_provider(
            &provider,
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
