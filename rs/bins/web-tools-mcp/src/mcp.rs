//! Stateless Streamable-HTTP MCP server (`POST /mcp`, `GET /healthz`).
//!
//! Protocol: JSON-RPC 2.0 (`initialize`, `notifications/initialized`, `ping`, `tools/list`,
//! `tools/call`) per MCP `2025-06-18`.
//!
//! Security defenses enforced BEFORE reading or parsing any request body:
//! - Strict `Host` allowlist check (`403 Forbidden` on missing/duplicate/unknown Host).
//! - Strict `Origin` allowlist check (`403 Forbidden` on any browser Origin not allowlisted;
//!   absent Origin allowed only for non-browser MCP clients).
//! - Constant-time bearer authentication (`401 Unauthorized` with 0 body bytes buffered).
//! - `Content-Type: application/json` requirement (`415 Unsupported Media Type`).
//! - `Accept` header check per MCP `2025-06-18` requiring both `application/json` and
//!   `text/event-stream` (`406 Not Acceptable`).
//! - Outer `DefaultBodyLimit::max(PRE_AUTH_BODY_LIMIT)` (1 KiB) safety net, post-auth bounded
//!   streaming read capped at `MAX_MCP_BODY_BYTES` (64 KiB) with `body_timeout` (`408`/`413`).
//! - Global + per-token concurrency semaphores (`<= 4`) with fast `429 Too Many Requests`.
//! - Duplicate-key-rejecting JSON parser with depth cap; JSON-RPC `id` restricted to integer
//!   or string (`<= 128` bytes), else `null`.

use crate::auth::AuthToken;
use crate::config::{normalize_allowed_host, normalize_allowed_origin};
use crate::fetcher::SafeFetcher;
use crate::searxng::SearxngClient;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use hyper_util::rt::TokioTimer;
use hyper_util::service::TowerToHyperService;
use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::Deserializer;
use serde_json::{json, Map, Number, Value};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const PRE_AUTH_BODY_LIMIT: usize = 1024;
pub const MAX_MCP_BODY_BYTES: usize = 64 * 1024;
pub const MAX_RPC_ID_LEN: usize = 128;
pub const MAX_JSON_DEPTH: usize = 32;
pub const MAX_PER_TOKEN_BUCKETS: usize = 64;
pub const HARD_MAX_CONCURRENCY: usize = 4;
const HYPER_MAX_BUF_SIZE: usize = 8 * 1024;

#[derive(Clone, Copy)]
struct AuthTokenDigest([u8; 32]);

/// Global and per-token bounded concurrency limits for `web_read` and `web_search`.
pub struct ConcurrencyLimiter {
    global_read: Arc<Semaphore>,
    global_search: Arc<Semaphore>,
    per_token_read_cap: usize,
    per_token_search_cap: usize,
    per_token_read: Mutex<HashMap<[u8; 32], Arc<Semaphore>>>,
    per_token_search: Mutex<HashMap<[u8; 32], Arc<Semaphore>>>,
}

impl ConcurrencyLimiter {
    pub fn new(max_reads: usize, max_searches: usize) -> Self {
        let reads = max_reads.clamp(1, HARD_MAX_CONCURRENCY);
        let searches = max_searches.clamp(1, HARD_MAX_CONCURRENCY);
        // Keep per-token cap strictly below the global cap whenever global > 1 so one token
        // cannot starve others when multi-token auth is used.
        let per_token_read_cap = if reads > 1 { reads - 1 } else { 1 };
        let per_token_search_cap = if searches > 1 { searches - 1 } else { 1 };
        Self {
            global_read: Arc::new(Semaphore::new(reads)),
            global_search: Arc::new(Semaphore::new(searches)),
            per_token_read_cap,
            per_token_search_cap,
            per_token_read: Mutex::new(HashMap::new()),
            per_token_search: Mutex::new(HashMap::new()),
        }
    }

    fn token_semaphore(
        map: &Mutex<HashMap<[u8; 32], Arc<Semaphore>>>,
        token_digest: [u8; 32],
        cap: usize,
    ) -> Arc<Semaphore> {
        let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = guard.get(&token_digest) {
            return Arc::clone(existing);
        }
        if guard.len() >= MAX_PER_TOKEN_BUCKETS {
            // Bounded map: share an existing entry only when idle? Better: evict an arbitrary
            // idle bucket so hostile churn cannot grow memory unboundedly.
            if let Some(idle_key) = guard
                .iter()
                .find(|(_, sem)| sem.available_permits() == cap)
                .map(|(k, _)| *k)
            {
                guard.remove(&idle_key);
            } else {
                // Fail closed with a zero-permit semaphore when all buckets are actively saturated.
                return Arc::new(Semaphore::new(0));
            }
        }
        let sem = Arc::new(Semaphore::new(cap));
        guard.insert(token_digest, Arc::clone(&sem));
        sem
    }

    pub fn try_acquire_read(
        &self,
        token_digest: [u8; 32],
    ) -> Option<(OwnedSemaphorePermit, OwnedSemaphorePermit)> {
        let global = Arc::clone(&self.global_read).try_acquire_owned().ok()?;
        let tok_sem =
            Self::token_semaphore(&self.per_token_read, token_digest, self.per_token_read_cap);
        let per_tok = tok_sem.try_acquire_owned().ok()?;
        Some((global, per_tok))
    }

    pub fn try_acquire_search(
        &self,
        token_digest: [u8; 32],
    ) -> Option<(OwnedSemaphorePermit, OwnedSemaphorePermit)> {
        let global = Arc::clone(&self.global_search).try_acquire_owned().ok()?;
        let tok_sem = Self::token_semaphore(
            &self.per_token_search,
            token_digest,
            self.per_token_search_cap,
        );
        let per_tok = tok_sem.try_acquire_owned().ok()?;
        Some((global, per_tok))
    }
}

pub struct AppState {
    pub auth: AuthToken,
    pub searxng: Arc<SearxngClient>,
    pub fetcher: Arc<SafeFetcher>,
    pub allowed_hosts: BTreeSet<String>,
    pub allowed_origins: BTreeSet<String>,
    pub body_timeout: Duration,
    pub header_timeout: Duration,
    pub max_connections: usize,
    pub limiter: Arc<ConcurrencyLimiter>,
    pub max_response_bytes: usize,
    pub max_output_chars: usize,
    pub max_redirects: usize,
}

impl fmt::Debug for AppState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppState")
            .field("auth", &self.auth)
            .field("allowed_hosts", &self.allowed_hosts)
            .field("allowed_origins_count", &self.allowed_origins.len())
            .field("body_timeout", &self.body_timeout)
            .field("header_timeout", &self.header_timeout)
            .field("max_connections", &self.max_connections)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("max_output_chars", &self.max_output_chars)
            .field("max_redirects", &self.max_redirects)
            .finish()
    }
}

/// Builds the Axum router for `web-tools-mcp`.
///
/// Layer ordering:
/// 1. Outer `DefaultBodyLimit::max(PRE_AUTH_BODY_LIMIT)` (1 KiB) defense-in-depth cap.
/// 2. `mcp_security_middleware` on `/mcp` runs Host/Origin/Bearer/Content-Type/Accept/Content-Length
///    checks BEFORE any body bytes are read or buffered.
/// 3. `handle_mcp` reads the body manually via bounded streaming (`MAX_MCP_BODY_BYTES`, 64 KiB)
///    with `body_timeout` only after authentication succeeds.
pub fn router(state: Arc<AppState>) -> Router {
    let mcp_route = post(handle_mcp)
        .get(method_not_allowed)
        .delete(method_not_allowed)
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            mcp_security_middleware,
        ));

    Router::new()
        .route("/healthz", get(handle_healthz))
        .route("/mcp", mcp_route)
        .layer(DefaultBodyLimit::max(PRE_AUTH_BODY_LIMIT))
        .with_state(state)
}

/// Runs the HTTP/1.1 server with bounded concurrent connections, header read timeout, and
/// bounded hyper per-connection read buffers (prevents slowloris & unauthenticated flood OOM
/// inside a `128m` container).
pub async fn serve_with_limits(
    listener: TcpListener,
    state: Arc<AppState>,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), std::io::Error> {
    let max_conns = state.max_connections.clamp(1, 256);
    let header_timeout = state.header_timeout;
    let conn_sem = Arc::new(Semaphore::new(max_conns));
    let app = router(state);
    tokio::pin!(shutdown);

    loop {
        let accepted = tokio::select! {
            res = listener.accept() => res,
            () = &mut shutdown => return Ok(()),
        };
        let (stream, _) = match accepted {
            Ok(pair) => pair,
            Err(_) => continue,
        };
        let Ok(permit) = Arc::clone(&conn_sem).try_acquire_owned() else {
            // Fast-drop excess connections when saturated instead of allocating unbounded tasks.
            drop(stream);
            continue;
        };
        let _ = stream.set_nodelay(true);
        let svc = TowerToHyperService::new(app.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let io = TokioIo::new(stream);
            let conn = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(header_timeout)
                .max_buf_size(HYPER_MAX_BUF_SIZE)
                .keep_alive(true)
                .serve_connection(io, svc);
            let _ = conn.await;
        });
    }
}

async fn handle_healthz() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        r#"{"status":"ok"}"#,
    )
        .into_response()
}

async fn method_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        "method not allowed",
    )
        .into_response()
}

fn json_response(status: StatusCode, body: Value) -> Response {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}

fn too_many_requests(id: Value, message: &str) -> Response {
    let bytes = serde_json::to_vec(&rpc_error(id, -32029, message))
        .unwrap_or_else(|_| br#"{"error":"rate_limited"}"#.to_vec());
    (
        StatusCode::TOO_MANY_REQUESTS,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
            (header::RETRY_AFTER, "1"),
        ],
        bytes,
    )
        .into_response()
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn tool_error(text: &str) -> Value {
    json!({
        "isError": true,
        "content": [
            { "type": "text", "text": text }
        ]
    })
}

fn tool_ok_json(payload: &impl serde::Serialize) -> Value {
    let text = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "isError": false,
        "content": [
            { "type": "text", "text": text }
        ]
    })
}

fn validate_host_header(headers: &HeaderMap, allowed_hosts: &BTreeSet<String>) -> bool {
    let mut iter = headers.get_all(header::HOST).iter();
    let Some(first) = iter.next() else {
        return false;
    };
    if iter.next().is_some() {
        return false;
    }
    let Ok(raw) = first.to_str() else {
        return false;
    };
    let Some(norm) = normalize_allowed_host(raw) else {
        return false;
    };
    allowed_hosts.contains(&norm)
}

fn validate_origin_header(headers: &HeaderMap, allowed_origins: &BTreeSet<String>) -> bool {
    let mut iter = headers.get_all(header::ORIGIN).iter();
    let Some(first) = iter.next() else {
        // Absent Origin is allowed only for non-browser MCP clients.
        return true;
    };
    if iter.next().is_some() {
        return false;
    }
    let Ok(raw) = first.to_str() else {
        return false;
    };
    let Some(norm) = normalize_allowed_origin(raw) else {
        return false;
    };
    allowed_origins.contains(&norm)
}

fn validate_content_type_json(headers: &HeaderMap) -> bool {
    let mut iter = headers.get_all(header::CONTENT_TYPE).iter();
    let Some(first) = iter.next() else {
        return false;
    };
    if iter.next().is_some() {
        return false;
    }
    let Ok(raw) = first.to_str() else {
        return false;
    };
    let media = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media == "application/json"
}

/// Validates the `Accept` header per MCP `2025-06-18` Streamable HTTP:
/// must list both `application/json` and `text/event-stream` as acceptable (q > 0).
fn validate_accept_mcp(headers: &HeaderMap) -> bool {
    let mut has_json = false;
    let mut has_sse = false;
    for value in headers.get_all(header::ACCEPT).iter() {
        let Ok(raw) = value.to_str() else {
            return false;
        };
        for item in raw.split(',') {
            let mut parts = item.split(';');
            let media = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            let mut q_zero = false;
            for param in parts {
                let p = param.trim().to_ascii_lowercase();
                if let Some(qval) = p.strip_prefix("q=") {
                    let qt = qval.trim();
                    let strict_syntax = !qt.is_empty()
                        && qt.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                        && qt.bytes().filter(|&b| b == b'.').count() <= 1;
                    let valid = strict_syntax
                        && qt.parse::<f64>().ok().is_some_and(|q| q > 0.0 && q <= 1.0);
                    if !valid {
                        q_zero = true;
                    }
                }
            }
            if q_zero {
                continue;
            }
            if media == "application/json" {
                has_json = true;
            } else if media == "text/event-stream" {
                has_sse = true;
            }
        }
    }
    has_json && has_sse
}

fn check_content_length(headers: &HeaderMap, max_bytes: usize) -> Result<(), StatusCode> {
    let mut iter = headers.get_all(header::CONTENT_LENGTH).iter();
    let Some(first) = iter.next() else {
        return Ok(());
    };
    if iter.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Ok(raw) = first.to_str() else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Ok(len) = trimmed.parse::<usize>() else {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    };
    if len > max_bytes {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(())
}

/// Pre-body security middleware for `/mcp`.
/// Runs Host, Origin, constant-time bearer auth, Content-Type, Accept, and Content-Length checks
/// before a single byte of the request body is buffered.
async fn mcp_security_middleware(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let headers = req.headers();
    if !validate_host_header(headers, &state.allowed_hosts) {
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "forbidden_host" }));
    }
    if !validate_origin_header(headers, &state.allowed_origins) {
        return json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": "forbidden_origin" }),
        );
    }

    if *req.method() == Method::POST {
        // Authenticate BEFORE inspecting Content-Type/Accept/Content-Length or reading body.
        if !state.auth.verify_headers(headers) {
            return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "unauthorized" }));
        }
        if !validate_content_type_json(headers) {
            return json_response(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                json!({ "error": "unsupported_media_type" }),
            );
        }
        if !validate_accept_mcp(headers) {
            return json_response(
                StatusCode::NOT_ACCEPTABLE,
                json!({ "error": "not_acceptable" }),
            );
        }
        if let Err(status) = check_content_length(headers, MAX_MCP_BODY_BYTES) {
            let msg = if status == StatusCode::PAYLOAD_TOO_LARGE {
                "request_too_large"
            } else {
                "invalid_content_length"
            };
            return json_response(status, rpc_error(Value::Null, -32600, msg));
        }
        req.extensions_mut()
            .insert(AuthTokenDigest(state.auth.digest()));
    }

    next.run(req).await
}

async fn read_body_bounded(
    body: Body,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, StatusCode> {
    let fut = async move {
        let mut out = Vec::new();
        let mut stream = body;
        while let Some(frame_res) = stream.frame().await {
            let frame = frame_res.map_err(|_| StatusCode::BAD_REQUEST)?;
            if let Ok(chunk) = frame.into_data() {
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(StatusCode::PAYLOAD_TOO_LARGE);
                }
                out.extend_from_slice(&chunk);
            }
        }
        Ok(out)
    };
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
}

/// Strict JSON parser that rejects duplicate object keys at every nesting level and caps depth.
pub fn parse_json_no_dups(input: &[u8]) -> Result<Value, String> {
    let mut de = serde_json::Deserializer::from_slice(input);
    let seed = StrictValueSeed {
        depth_remaining: MAX_JSON_DEPTH,
    };
    let val = seed
        .deserialize(&mut de)
        .map_err(|_| "parse_error".to_owned())?;
    de.end().map_err(|_| "parse_error".to_owned())?;
    Ok(val)
}

struct StrictValueSeed {
    depth_remaining: usize,
}

impl<'de> DeserializeSeed<'de> for StrictValueSeed {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictValueVisitor {
            depth_remaining: self.depth_remaining,
        })
    }
}

struct StrictValueVisitor {
    depth_remaining: usize,
}

impl<'de> Visitor<'de> for StrictValueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any valid JSON value without duplicate object keys")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(Number::from(v)))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(Number::from(v)))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E>
    where
        E: serde::de::Error,
    {
        Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| serde::de::Error::custom("invalid_number"))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        if self.depth_remaining == 0 {
            return Err(serde::de::Error::custom("max_depth_exceeded"));
        }
        let mut items = Vec::new();
        while let Some(elem) = seq.next_element_seed(StrictValueSeed {
            depth_remaining: self.depth_remaining - 1,
        })? {
            items.push(elem);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        if self.depth_remaining == 0 {
            return Err(serde::de::Error::custom("max_depth_exceeded"));
        }
        let mut obj = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if obj.contains_key(&key) {
                return Err(serde::de::Error::custom("duplicate_key"));
            }
            let val = map.next_value_seed(StrictValueSeed {
                depth_remaining: self.depth_remaining - 1,
            })?;
            obj.insert(key, val);
        }
        Ok(Value::Object(obj))
    }
}

/// Echoes only JSON-RPC `id` values that are integers or strings up to [`MAX_RPC_ID_LEN`] bytes;
/// all other shapes (objects, arrays, booleans, floats, overlong strings) collapse to `null`.
pub fn sanitize_rpc_id(raw: Option<&Value>) -> Value {
    match raw {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Value::Number(n.clone()),
        Some(Value::String(s)) if s.len() <= MAX_RPC_ID_LEN && !s.chars().any(char::is_control) => {
            Value::String(s.clone())
        }
        _ => Value::Null,
    }
}

async fn handle_mcp(State(state): State<Arc<AppState>>, req: Request) -> Response {
    // Defense-in-depth: extract authenticated token digest set by `mcp_security_middleware`.
    let token_digest = match req.extensions().get::<AuthTokenDigest>() {
        Some(d) => d.0,
        None => {
            return json_response(StatusCode::UNAUTHORIZED, json!({ "error": "unauthorized" }));
        }
    };

    // Bounded post-auth body read with explicit timeout.
    let body =
        match read_body_bounded(req.into_body(), MAX_MCP_BODY_BYTES, state.body_timeout).await {
            Ok(b) => b,
            Err(StatusCode::PAYLOAD_TOO_LARGE) => {
                return json_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    rpc_error(Value::Null, -32600, "request_too_large"),
                );
            }
            Err(StatusCode::REQUEST_TIMEOUT) => {
                return json_response(
                    StatusCode::REQUEST_TIMEOUT,
                    rpc_error(Value::Null, -32600, "request_timeout"),
                );
            }
            Err(_) => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    rpc_error(Value::Null, -32700, "body_read_error"),
                );
            }
        };

    // Parse JSON-RPC envelope while rejecting duplicate object keys at every depth.
    let req: Value = match parse_json_no_dups(&body) {
        Ok(v) => v,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                rpc_error(Value::Null, -32700, "parse_error"),
            );
        }
    };
    let Some(obj) = req.as_object() else {
        return json_response(
            StatusCode::BAD_REQUEST,
            rpc_error(Value::Null, -32600, "invalid_request"),
        );
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return json_response(
            StatusCode::BAD_REQUEST,
            rpc_error(Value::Null, -32600, "invalid_jsonrpc_version"),
        );
    }
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return json_response(
            StatusCode::BAD_REQUEST,
            rpc_error(Value::Null, -32600, "missing_method"),
        );
    };
    let has_id = obj.contains_key("id");
    let id = sanitize_rpc_id(obj.get("id"));

    // Notifications (no id, including notifications/initialized) return 202 Accepted.
    if !has_id {
        return StatusCode::ACCEPTED.into_response();
    }

    let params = obj.get("params");
    match method {
        "initialize" => json_response(
            StatusCode::OK,
            rpc_ok(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "web-tools-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ),
        ),
        "ping" => json_response(StatusCode::OK, rpc_ok(id, json!({}))),
        "tools/list" => json_response(
            StatusCode::OK,
            rpc_ok(id, tool_definitions(state.fetcher.render_enabled())),
        ),
        "tools/call" => dispatch_tool_call(&state, token_digest, id, params).await,
        _ => json_response(StatusCode::OK, rpc_error(id, -32601, "method_not_found")),
    }
}

fn tool_definitions(render_enabled: bool) -> Value {
    let read_description = if render_enabled {
        "Read a public HTTP(S) page through the SSRF-pinned HTTP fetcher with robots.txt, pacing, size and time limits. Eligible HTML may run inline JavaScript in an offline renderer. Returns an UNTRUSTED taint envelope."
    } else {
        "Read a public http(s) web page via dial-time SSRF-pinned HTTP with robots.txt respect, per-host pacing, size/time/content-type caps, HTML5/markup text extraction, and an UNTRUSTED taint envelope. No JS execution, no cookies, no stealth."
    };
    json!({
        "tools": [
            {
                "name": "web_search",
                "description": "Search the public web through self-hosted SearXNG (paced >= 1 req/5s, egress-scrubbed queries, results wrapped as UNTRUSTED data). No JS execution, no cookies, no stealth.",
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "openWorldHint": true
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["query"],
                    "properties": {
                        "query": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 400,
                            "description": "Public search query (secret-like values are scrubbed before egress; control chars rejected)."
                        },
                        "max_results": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 10,
                            "description": "Maximum number of results to return (default 5, max 10)."
                        }
                    }
                }
            },
            {
                "name": "web_read",
                "description": read_description,
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "openWorldHint": true
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["url"],
                    "properties": {
                        "url": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 2048,
                            "description": "Public http or https URL (no credentials, no private/metadata hosts)."
                        },
                        "max_chars": {
                            "type": "integer",
                            "minimum": 100,
                            "maximum": 15000,
                            "description": "Maximum total framed output characters to return (default 15000, max 15000)."
                        }
                    }
                }
            },
            {
                "name": "web_status",
                "description": "Report service health, policy invariants, and current pacing queue state without exposing URLs, queries, or secrets.",
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "openWorldHint": false
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                }
            }
        ]
    })
}

async fn dispatch_tool_call(
    state: &AppState,
    token_digest: [u8; 32],
    id: Value,
    params: Option<&Value>,
) -> Response {
    let Some(pobj) = params.and_then(Value::as_object) else {
        return json_response(StatusCode::OK, rpc_ok(id, tool_error("invalid_params")));
    };
    let Some(name) = pobj.get("name").and_then(Value::as_str) else {
        return json_response(StatusCode::OK, rpc_ok(id, tool_error("missing_tool_name")));
    };
    let empty_map = serde_json::Map::new();
    let args = match pobj.get("arguments") {
        None | Some(Value::Null) => &empty_map,
        Some(Value::Object(m)) => m,
        Some(_) => {
            return json_response(StatusCode::OK, rpc_ok(id, tool_error("invalid_arguments")));
        }
    };

    match name {
        "web_search" => {
            if args.keys().any(|k| k != "query" && k != "max_results") {
                return json_response(StatusCode::OK, rpc_ok(id, tool_error("unknown_argument")));
            }
            let Some(query) = args.get("query").and_then(Value::as_str) else {
                return json_response(
                    StatusCode::OK,
                    rpc_ok(id, tool_error("missing_or_invalid_query")),
                );
            };
            if query.chars().any(char::is_control) {
                return json_response(
                    StatusCode::OK,
                    rpc_ok(id, tool_error("invalid_query_control_char")),
                );
            }
            let max_results = match args.get("max_results") {
                None => None,
                Some(v) => {
                    let Some(n) = v.as_u64() else {
                        return json_response(
                            StatusCode::OK,
                            rpc_ok(id, tool_error("invalid_max_results")),
                        );
                    };
                    if n == 0 || n > 10 {
                        return json_response(
                            StatusCode::OK,
                            rpc_ok(id, tool_error("max_results_out_of_range")),
                        );
                    }
                    usize::try_from(n).ok()
                }
            };
            let Some(_permits) = state.limiter.try_acquire_search(token_digest) else {
                return too_many_requests(id, "concurrency_limit_exceeded");
            };
            let res = match state.searxng.search(query, max_results).await {
                Ok(env) => tool_ok_json(&env),
                Err(e) => tool_error(&e.to_string()),
            };
            json_response(StatusCode::OK, rpc_ok(id, res))
        }
        "web_read" => {
            if args.keys().any(|k| k != "url" && k != "max_chars") {
                return json_response(StatusCode::OK, rpc_ok(id, tool_error("unknown_argument")));
            }
            let Some(url) = args.get("url").and_then(Value::as_str) else {
                return json_response(
                    StatusCode::OK,
                    rpc_ok(id, tool_error("missing_or_invalid_url")),
                );
            };
            let max_chars = match args.get("max_chars") {
                None => None,
                Some(v) => {
                    let Some(n) = v.as_u64() else {
                        return json_response(
                            StatusCode::OK,
                            rpc_ok(id, tool_error("invalid_max_chars")),
                        );
                    };
                    if !(100..=15_000).contains(&n) {
                        return json_response(
                            StatusCode::OK,
                            rpc_ok(id, tool_error("max_chars_out_of_range")),
                        );
                    }
                    usize::try_from(n).ok()
                }
            };
            let Some(_permits) = state.limiter.try_acquire_read(token_digest) else {
                return too_many_requests(id, "concurrency_limit_exceeded");
            };
            let res = match state.fetcher.fetch(url, max_chars).await {
                Ok(env) => tool_ok_json(&env),
                Err(e) => tool_error(&e.to_string()),
            };
            json_response(StatusCode::OK, rpc_ok(id, res))
        }
        "web_status" => {
            if !args.is_empty() {
                return json_response(StatusCode::OK, rpc_ok(id, tool_error("unknown_argument")));
            }
            let snap = state.searxng.pacer_snapshot();
            let res = tool_ok_json(&json!({
                "status": "ok",
                "js_execution": state.fetcher.render_enabled(),
                "cookies": false,
                "stealth": false,
                "tor": false,
                "robots_txt": true,
                "searxng_configured": state.searxng.is_configured(),
                "search_pacer": {
                    "queued": snap.queued,
                    "max_queue": snap.max_queue,
                    "min_interval_ms": snap.min_interval_ms,
                    "next_slot_in_ms": snap.next_slot_in_ms
                },
                "tracked_hosts": state.fetcher.tracked_hosts(),
                "caps": {
                    "max_response_bytes": state.max_response_bytes,
                    "max_output_chars": state.max_output_chars,
                    "max_redirects": state.max_redirects
                }
            }));
            json_response(StatusCode::OK, rpc_ok(id, res))
        }
        _ => json_response(StatusCode::OK, rpc_ok(id, tool_error("unknown_tool"))),
    }
}
