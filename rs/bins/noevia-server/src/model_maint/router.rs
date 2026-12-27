//! The llama.cpp router, as the maintenance routes talk to it (llamacpp-manager.cjs `request`,
//! `rawModels`, http.cjs `fetchJson`): plain http, no redirects, no proxy, a per-call timeout and
//! the 8 MiB response cap. An answer is `{ ok, status, body }` where `body` is the parsed JSON or,
//! when the text is not JSON, the text itself (as `fetchJson` settles it). A transport failure, a
//! timeout or a redirect is an `Err`, the JS promise's rejection.

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;
use std::time::Duration;
use zeroize::Zeroizing;

/// http.cjs `DEFAULT_MAX_RESPONSE_BYTES`.
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// llamacpp-manager.cjs `rawRequest`'s default timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(8000);

/// What a request settles to (a rejection is `Err(Fault)`).
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub ok: bool,
    pub status: u16,
    /// `None`: the response was too large to read (fetchJson answers `{ok:false, error}` with no body).
    pub body: Option<Value>,
}

/// An answer with its bytes as they came: `bytes` is `None` when the response was too large to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawReply {
    pub ok: bool,
    pub status: u16,
    pub bytes: Option<Vec<u8>>,
}

/// A request that did not settle: the engine did not answer, answered after the timeout, or
/// redirected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault;

const ADMIN_HEADER: &str = "x-noevia-gate-admin";
const CLASS_HEADER: &str = "x-noevia-class";
const CLASS_TOKEN_HEADER: &str = "x-noevia-class-token";
const CLIENT_HEADER: &str = "x-noevia-client";
const CLIENT_LABEL: &str = "model-maint";

fn credential(token: Option<&str>) -> Option<Zeroizing<String>> {
    token
        .map(str::trim)
        .filter(|token| !token.is_empty() && HeaderValue::from_str(token).is_ok())
        .map(|token| Zeroizing::new(token.to_owned()))
}

fn sensitive_header(token: Option<&Zeroizing<String>>) -> Option<HeaderValue> {
    let mut header = HeaderValue::from_str(token?.as_str()).ok()?;
    header.set_sensitive(true);
    Some(header)
}

fn is_reload(method: &reqwest::Method, path: &str) -> bool {
    let Some((endpoint, query)) = path.split_once('?') else {
        return false;
    };
    matches!(method.as_str(), "GET" | "HEAD")
        && matches!(endpoint, "/models" | "/v1/models")
        && url::form_urlencoded::parse(query.as_bytes())
            .find(|(name, _)| name == "reload")
            .is_some_and(|(_, value)| !value.is_empty())
}

#[derive(Clone)]
pub struct Router {
    client: crate::egress::Client,
    base: String,
    authorization: Option<HeaderValue>,
    gate_admin: Option<Zeroizing<String>>,
    gate_lane: Option<Zeroizing<String>>,
    budget_fence: Option<std::path::PathBuf>,
    budget_preset: Option<std::path::PathBuf>,
    budget_node: Option<super::budget_watch::NodeBridge>,
}

impl std::fmt::Debug for Router {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the key.
        f.debug_struct("Router")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Router {
    /// `base` as the engine adapter holds it (no trailing slash, no `/v1`), the key as configured.
    pub fn new(base: &str, key: Option<&str>) -> Result<Router, String> {
        let client = crate::egress::Client::builder()
            .no_redirects()
            .no_proxy()
            .build()
            .map_err(|e| format!("model router client: {e}"))?;
        let authorization = key
            .filter(|k| !k.is_empty() && *k != "local")
            .and_then(crate::bearer::bearer);
        Ok(Router {
            client,
            base: base.to_owned(),
            authorization,
            gate_admin: None,
            gate_lane: None,
            budget_fence: None,
            budget_preset: None,
            budget_node: None,
        })
    }

    pub fn with_budget_fence(
        mut self,
        dir: Option<std::path::PathBuf>,
        preset: Option<std::path::PathBuf>,
        node: super::budget_watch::NodeBridge,
    ) -> Self {
        self.budget_fence = dir;
        self.budget_preset = preset;
        self.budget_node = Some(node);
        self
    }

    /// The engine's gate credentials. Prefer the lower-privilege agent token for routine work.
    pub fn with_gate_credentials(
        mut self,
        admin: Option<&str>,
        agent: Option<&str>,
        user: Option<&str>,
    ) -> Self {
        self.gate_admin = credential(admin);
        self.gate_lane = [agent, user]
            .into_iter()
            .filter_map(credential)
            .find(|token| self.gate_admin.as_deref() != Some(&**token));
        self
    }

    fn admin_header(&self) -> Option<HeaderValue> {
        sensitive_header(self.gate_admin.as_ref())
    }

    fn lane_headers(&self) -> Vec<(HeaderName, HeaderValue)> {
        let mut out = vec![(
            HeaderName::from_static(CLIENT_HEADER),
            HeaderValue::from_static(CLIENT_LABEL),
        )];
        if let Some(token) = sensitive_header(self.gate_lane.as_ref()) {
            out.push((
                HeaderName::from_static(CLASS_HEADER),
                HeaderValue::from_static("background"),
            ));
            out.push((HeaderName::from_static(CLASS_TOKEN_HEADER), token));
        }
        out
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// SSE stream request to `${base}/models/sse` (download tracker, no redirects/proxy).
    pub(crate) fn sse_request(&self) -> crate::egress::RequestBuilder {
        let mut request = self
            .client
            .get(format!("{}/models/sse", self.base))
            .header(CLIENT_HEADER, CLIENT_LABEL);
        if let Some(authorization) = &self.authorization {
            request = request.header(AUTHORIZATION, authorization.clone());
        }
        if let Some(admin) = self.admin_header() {
            request = request.header(ADMIN_HEADER, admin);
        }
        request
    }

    /// #2286: build the image probe on this exact identity/admission target, with its credentials.
    /// The default chat provider may be a different engine and is never substituted here.
    pub(super) fn image_probe_request(
        &self,
        body: &Value,
        lease_headers: &[(String, String)],
    ) -> crate::egress::RequestBuilder {
        let mut request = self
            .client
            .post(format!("{}/v1/chat/completions", self.base))
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string());
        if !lease_headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(CLIENT_HEADER))
        {
            request = request.header(CLIENT_HEADER, CLIENT_LABEL);
        }
        if let Some(authorization) = &self.authorization {
            request = request.header(AUTHORIZATION, authorization.clone());
        }
        for (name, value) in lease_headers {
            request = request.header(name.as_str(), value.as_str());
        }
        request
    }

    /// One request. `hold` is the maintenance hold token this process holds (its requests carry it).
    pub async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        hold: Option<&str>,
        timeout: Duration,
    ) -> Result<Reply, Fault> {
        self.request_with(method, path, body, hold, &[], timeout)
            .await
    }

    /// Calibration's completion probes use the maintenance lane even without a remote hold.
    pub(super) async fn calibration_request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        hold: Option<&str>,
        timeout: Duration,
    ) -> Result<Reply, Fault> {
        let extra = if method == reqwest::Method::POST && path == "/v1/chat/completions" {
            self.lane_headers()
        } else {
            Vec::new()
        };
        self.request_with(method, path, body, hold, &extra, timeout)
            .await
    }

    /// [`Router::request`] with headers of the caller's own on top (the gate's admin header on the
    /// memory watchdog's forced unload, the model-loader token on its backend read).
    pub async fn request_with(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        hold: Option<&str>,
        extra: &[(HeaderName, HeaderValue)],
        timeout: Duration,
    ) -> Result<Reply, Fault> {
        // Every preset reload (preset apply, calibration and autotune recovery, restores) ends here: a models.ini that
        // would load unpredictably (duplicate section or key, malformed, not UTF-8) is never handed to the router.
        if is_reload(&method, path) {
            if let Some(file) = self.budget_preset.clone() {
                let bad = tokio::task::spawn_blocking(move || {
                    if !std::fs::metadata(&file).ok()?.is_file() {
                        return None;
                    }
                    let bytes = std::fs::read(file).ok()?;
                    match String::from_utf8(bytes) {
                        Ok(text) => llamacpp_presets::guard::summary(&text),
                        Err(_) => Some("the file is not valid UTF-8".to_owned()),
                    }
                })
                .await
                .ok()
                .flatten();
                if let Some(problems) = bad {
                    return Ok(Reply {
                        ok: false,
                        status: 422,
                        body: Some(serde_json::json!({
                            "error": format!("The presets file is invalid, so the router was not reloaded: {problems}")
                        })),
                    });
                }
            }
        }
        // All native maintenance loaders (including calibration) use this shared router.
        // A pending or recorded watchdog obligation fences admission even while Core is unavailable.
        if method == reqwest::Method::POST && path.split('?').next() == Some("/models/load") {
            if let (Some(dir), Some(model)) = (
                &self.budget_fence,
                body.and_then(|b| b.get("model")).and_then(Value::as_str),
            ) {
                let fenced = if super::budget_watch::journal::fenced(dir, model) {
                    let revision = match &self.budget_preset {
                        Some(file) => crate::model_sizing::read_presets(file)
                            .ok()
                            .map(|p| Some(p.revision)),
                        None => Some(None),
                    };
                    let budget = match &self.budget_node {
                        Some(node) => node.budget().await,
                        None => None,
                    };
                    super::budget_watch::journal::admission(
                        dir,
                        model,
                        &super::budget_watch::journal::Context::current(revision, budget),
                    )
                } else {
                    false
                };
                if fenced {
                    return Ok(Reply {
                        ok: false,
                        status: 409,
                        body: Some(
                            serde_json::json!({ "error": "This model stays unloaded until its settings or inference budget change.", "code": "inference_budget_unloaded" }),
                        ),
                    });
                }
            }
        }
        let raw = self
            .send_raw(method, path, body, hold, extra, timeout)
            .await?;
        let Some(bytes) = raw.bytes else {
            return Ok(Reply {
                ok: false,
                status: raw.status,
                body: None,
            });
        };
        let (ok, status) = (raw.ok, raw.status);
        let body = match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => v,
            Err(_) => Value::String(String::from_utf8_lossy(&bytes).into_owned()),
        };
        Ok(Reply {
            ok,
            status,
            body: Some(body),
        })
    }

    /// One request, its answer's bytes as they came (`bytes` is `None` over [`MAX_RESPONSE_BYTES`]):
    /// for a caller that reads the body the way `JSON.parse` does (key order, number text).
    pub async fn send_raw(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        hold: Option<&str>,
        extra: &[(HeaderName, HeaderValue)],
        timeout: Duration,
    ) -> Result<RawReply, Fault> {
        self.send_text(
            method,
            path,
            body.map(Value::to_string),
            hold,
            extra,
            timeout,
        )
        .await
    }

    /// [`Router::send_raw`] with the body as JSON text already written (`JSON.stringify`'s bytes,
    /// key order and lone surrogates kept).
    pub async fn send_text(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<String>,
        hold: Option<&str>,
        extra: &[(HeaderName, HeaderValue)],
        timeout: Duration,
    ) -> Result<RawReply, Fault> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            HeaderName::from_static(CLIENT_HEADER),
            HeaderValue::from_static(CLIENT_LABEL),
        );
        if let Some(a) = &self.authorization {
            headers.insert(AUTHORIZATION, a.clone());
        }
        if let Some(h) = hold.and_then(|h| HeaderValue::from_str(h).ok()) {
            headers.insert(HeaderName::from_static("x-noevia-maintenance"), h);
        }
        // A leading slash keeps even caller-supplied paths on the configured origin when appended.
        if !path.starts_with('/') {
            return Err(Fault);
        }
        let endpoint = path.split('?').next().unwrap_or(path);
        let admin_only = matches!((method.as_str(), endpoint), ("POST" | "DELETE", "/models"));
        let unload = method == reqwest::Method::POST && endpoint == "/models/unload";
        let forced_unload = unload && extra.iter().any(|(name, _)| name == ADMIN_HEADER);
        if admin_only {
            if let Some(admin) = self.admin_header() {
                headers.insert(ADMIN_HEADER, admin);
            }
        } else if !forced_unload
            && (is_reload(&method, path)
                || matches!(
                    (method.as_str(), endpoint),
                    ("POST", "/models/load" | "/models/unload" | "/tokenize")
                ))
        {
            for (name, value) in self.lane_headers() {
                headers.insert(name, value);
            }
        }
        for (name, value) in extra {
            if name == ADMIN_HEADER && !forced_unload {
                continue;
            }
            let mut value = value.clone();
            if name == ADMIN_HEADER || name == CLASS_TOKEN_HEADER {
                value.set_sensitive(true);
            }
            headers.insert(name.clone(), value);
        }
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.base))
            .headers(headers)
            .timeout(timeout);
        if let Some(b) = body {
            req = req.body(b);
        }
        let res = req.send().await.map_err(|_| Fault)?;
        let status = res.status().as_u16();
        let ok = res.status().is_success();
        let bytes = read_capped(res).await.map_err(|()| Fault)?;
        Ok(RawReply { ok, status, bytes })
    }

    /// `rawModels()` with the answer's bytes (see [`Router::send_raw`]).
    pub async fn models_raw(&self, hold: Option<&str>) -> Result<RawReply, Fault> {
        self.send_raw(
            reqwest::Method::GET,
            "/models",
            None,
            hold,
            &[],
            DEFAULT_TIMEOUT,
        )
        .await
    }

    pub async fn get(
        &self,
        path: &str,
        hold: Option<&str>,
        timeout: Duration,
    ) -> Result<Reply, Fault> {
        self.request(reqwest::Method::GET, path, None, hold, timeout)
            .await
    }

    /// A streamed calibration probe: the response once its head arrived, or `Err` when it did
    /// not start. `timeout` bounds the whole exchange.
    pub async fn stream(
        &self,
        path: &str,
        body: &Value,
        hold: Option<&str>,
        timeout: Duration,
    ) -> Result<reqwest::Response, Fault> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            HeaderName::from_static(CLIENT_HEADER),
            HeaderValue::from_static(CLIENT_LABEL),
        );
        if let Some(a) = &self.authorization {
            headers.insert(AUTHORIZATION, a.clone());
        }
        if let Some(h) = hold.and_then(|h| HeaderValue::from_str(h).ok()) {
            headers.insert(HeaderName::from_static("x-noevia-maintenance"), h);
        }
        if path != "/v1/chat/completions" {
            return Err(Fault);
        }
        for (name, value) in self.lane_headers() {
            headers.insert(name, value);
        }
        self.client
            .post(format!("{}{path}", self.base))
            .headers(headers)
            .timeout(timeout)
            .body(body.to_string())
            .send()
            .await
            .map_err(|_| Fault)
    }

    /// `rawModels()`: the router's listing.
    pub async fn models(&self, hold: Option<&str>) -> Result<Reply, Fault> {
        self.get("/models", hold, DEFAULT_TIMEOUT).await
    }

    /// `post('/models/unload', { model }, 60000)`.
    pub async fn unload(&self, model: &str, hold: Option<&str>) -> Result<Reply, Fault> {
        self.request(
            reqwest::Method::POST,
            "/models/unload",
            Some(&serde_json::json!({ "model": model })),
            hold,
            Duration::from_secs(60),
        )
        .await
    }
}

/// The body, or `Ok(None)` when it passes [`MAX_RESPONSE_BYTES`].
async fn read_capped(mut res: reqwest::Response) -> Result<Option<Vec<u8>>, ()> {
    let mut out: Vec<u8> = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| ())? {
        if out.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Ok(None);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(Some(out))
}

/// The rows of a listing body (`body.data`), when it is an array.
pub fn rows(body: &Option<Value>) -> Option<&Vec<Value>> {
    body.as_ref()?.get("data")?.as_array()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used)]
    use super::*;

    #[test]
    fn gate_admin_attaches_only_when_configured() {
        let bare = Router::new("http://127.0.0.1:1", None)
            .unwrap()
            .with_gate_credentials(Some("   "), None, None);
        assert!(bare.admin_header().is_none());
        let bare_req = bare.sse_request().build().unwrap();
        assert!(bare_req.headers().get("x-noevia-gate-admin").is_none());

        let authed = Router::new("http://127.0.0.1:1", None)
            .unwrap()
            .with_gate_credentials(Some(" synthetic-admin-tok "), None, None);
        assert!(authed.admin_header().unwrap().is_sensitive());
        let sse_req = authed.sse_request().build().unwrap();
        assert_eq!(
            sse_req
                .headers()
                .get("x-noevia-gate-admin")
                .and_then(|v| v.to_str().ok()),
            Some("synthetic-admin-tok")
        );
    }

    #[test]
    fn maintenance_uses_the_agent_lane_or_a_distinct_user_token() {
        let router = Router::new("http://127.0.0.1:1", None).unwrap();
        for (agent, expected) in [
            (Some("synthetic-agent"), "synthetic-agent"),
            (None, "synthetic-user"),
            (Some("synthetic-admin"), "synthetic-user"),
        ] {
            let router = router.clone().with_gate_credentials(
                Some("synthetic-admin"),
                agent,
                Some("synthetic-user"),
            );
            let lane: HeaderMap = router.lane_headers().into_iter().collect();
            assert_eq!(lane[CLIENT_HEADER], CLIENT_LABEL);
            assert_eq!(lane[CLASS_HEADER], "background");
            assert_eq!(lane[CLASS_TOKEN_HEADER], expected);
            assert!(lane[CLASS_TOKEN_HEADER].is_sensitive());
            assert!(!lane.contains_key(ADMIN_HEADER));
            assert!(!format!("{router:?}").contains(expected));
        }
    }

    #[tokio::test]
    async fn router_dispatches_only_the_credential_required_by_the_operation() {
        use axum::{extract::Request, routing::any};
        use reqwest::Method;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let app = axum::Router::new().fallback(any(move |request: Request| {
            let tx = tx.clone();
            async move {
                tx.send(request.headers().clone()).unwrap();
                if request.uri().query() == Some("model=redirect") {
                    return axum::response::Redirect::temporary("http://other.invalid/models")
                        .into_response();
                }
                "{}".into_response()
            }
        }));
        use axum::response::IntoResponse;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let bare = Router::new(&base, None).unwrap();
        let configured = bare.clone().with_gate_credentials(
            Some("synthetic-admin"),
            Some("synthetic-agent"),
            Some("synthetic-user"),
        );
        let body = serde_json::json!({"model": "synthetic"});
        for router in [&bare, &configured] {
            let admin = router.admin_header().map(|_| "synthetic-admin");
            let lane = router.gate_lane.as_ref().map(|_| "synthetic-agent");
            for (method, path, want_admin, want_lane) in [
                (Method::POST, "/models/load", None, lane),
                (Method::POST, "/models/unload", None, lane),
                (Method::GET, "/v1/models?other=1&%72eload=1", None, lane),
                (Method::GET, "/models?reload=", None, None),
                (Method::POST, "/tokenize", None, lane),
                (Method::DELETE, "/models?model=synthetic", admin, None),
                (Method::POST, "/models", admin, None),
                (Method::GET, "/models", None, None),
                (Method::POST, "/v1/chat/completions", None, None),
                (
                    Method::POST,
                    "/v1/chat/completions?autoload=false",
                    None,
                    None,
                ),
                (Method::POST, "/v1/embeddings", None, None),
            ] {
                let data = (method == Method::POST).then_some(&body);
                assert!(
                    router
                        .request(method, path, data, None, DEFAULT_TIMEOUT)
                        .await
                        .unwrap()
                        .ok
                );
                let headers = rx.try_recv().unwrap();
                let client_vals: Vec<_> = headers
                    .get_all(CLIENT_HEADER)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .collect();
                assert_eq!(client_vals, vec![CLIENT_LABEL], "{path}");
                assert_eq!(
                    headers.get(ADMIN_HEADER).and_then(|v| v.to_str().ok()),
                    want_admin,
                    "{path}"
                );
                assert_eq!(
                    headers
                        .get(CLASS_TOKEN_HEADER)
                        .and_then(|v| v.to_str().ok()),
                    want_lane,
                    "{path}"
                );
            }
            let path = "/v1/chat/completions";
            assert!(
                router
                    .calibration_request(Method::POST, path, Some(&body), None, DEFAULT_TIMEOUT)
                    .await
                    .unwrap()
                    .ok
            );
            assert!(router
                .stream(path, &body, None, DEFAULT_TIMEOUT)
                .await
                .unwrap()
                .status()
                .is_success());
            for _ in 0..2 {
                let headers = rx.try_recv().unwrap();
                let client_vals: Vec<_> = headers
                    .get_all(CLIENT_HEADER)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .collect();
                assert_eq!(client_vals, vec![CLIENT_LABEL]);
                assert_eq!(
                    headers
                        .get(CLASS_TOKEN_HEADER)
                        .and_then(|v| v.to_str().ok()),
                    lane
                );
                assert_eq!(
                    headers.get(CLASS_HEADER).and_then(|v| v.to_str().ok()),
                    lane.map(|_| "background")
                );
                assert!(!headers.contains_key(ADMIN_HEADER));
            }
        }
        // SSE and image probe requests also carry a single x-noevia-client header.
        let sse_req = configured.sse_request().build().unwrap();
        assert_eq!(
            sse_req
                .headers()
                .get_all(CLIENT_HEADER)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect::<Vec<_>>(),
            vec![CLIENT_LABEL]
        );
        let probe_req = configured.image_probe_request(&body, &[]).build().unwrap();
        assert_eq!(
            probe_req
                .headers()
                .get_all(CLIENT_HEADER)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect::<Vec<_>>(),
            vec![CLIENT_LABEL]
        );
        // Even a credential-bearing delete stops at the first response.
        let redirect = configured
            .request(
                Method::DELETE,
                "/models?model=redirect",
                None,
                None,
                DEFAULT_TIMEOUT,
            )
            .await
            .unwrap();
        assert_eq!(redirect.status, 307);
        assert_eq!(rx.try_recv().unwrap()[ADMIN_HEADER], "synthetic-admin");
        server.abort();
    }
}
