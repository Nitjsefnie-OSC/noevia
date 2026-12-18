//! Scoped, read-only web search and page fetch endpoints (`/api/web/search`, `/api/web/fetch`) for
//! isolated assistants (such as Hermes) routed through Noevia's own web search backend.
//!
//! Security and egress invariants (fail closed):
//! 1. **Dedicated least-privilege service token only** (`Scope::WebSearch`, held alone): never
//!    accepts session cookies, legacy tokens, device tokens, or service tokens carrying other scopes.
//!    Incoming `Cookie` headers are ignored; responses never set `Set-Cookie`.
//! 2. **Honours the account's Noevia web policy (fail closed)**: refuses (`403`, zero outbound
//!    requests) when `app.config.data_dir` is unset, `user_dir` cannot be resolved,
//!    `account-preferences.json` is unreadable or corrupt (`server_account::try_tool_prefs` returns
//!    `None`), the account has `"web-search"` turned off in `account-preferences.json`, or the
//!    specific tool (`tavily_search` / `tavily_extract`) is blocked in `tool_policies`
//!    (`connector_routes::mode_of`).
//! 3. **Diary egress gate**: refuses (`403`, zero outbound requests, never logs the query/URL) any
//!    query or URL that matches Noevia's shared Rung-0 Diary/private-egress detector
//!    (`autorouter::decider::extract_features`) or Diary path/tool markers, including percent-decoded
//!    URL variants.
//! 4. **Read-only, SSRF-checked, plain-text, capped**: strict request body cap (8 KiB), query/URL
//!    length caps, `ssrf_policy` + DNS public-IP enforcement on fetch URLs, bounded concurrency and
//!    per-token rate limit, 20 s execution deadline, HTML/control-char stripping, and hard UTF-8 byte
//!    caps on returned plain text (12 KiB search / 16 KiB fetch).

use crate::{identity, App};
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, Response, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use server_auth::service::{verify_service_bearer, Scope, ServiceTokenDenied, ServiceTokenInfo};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// Exact path for read-only web search.
pub const SEARCH_PATH: &str = "/api/web/search";
/// Exact path for read-only web page fetch.
pub const FETCH_PATH: &str = "/api/web/fetch";

/// Largest JSON request body accepted (8 KiB).
pub const MAX_BODY_BYTES: usize = 8 * 1024;
/// Maximum search query length in Unicode scalar values.
pub const MAX_QUERY_CHARS: usize = 500;
/// Maximum search query length in UTF-8 bytes.
pub const MAX_QUERY_BYTES: usize = 2000;
/// Maximum URL length in bytes for fetch.
pub const MAX_URL_BYTES: usize = 2048;
/// Default and upper bound for `max_results` on search.
pub const DEFAULT_MAX_RESULTS: u8 = 5;
pub const MAX_RESULTS_CAP: u8 = 5;
/// Hard plain-text output caps (UTF-8 bytes).
pub const MAX_SEARCH_TEXT_BYTES: usize = 12 * 1024;
pub const MAX_FETCH_TEXT_BYTES: usize = 16 * 1024;
/// Hard execution timeout for a single search or fetch call.
pub const WEB_TIMEOUT: Duration = Duration::from_secs(20);
/// DNS lookup timeout for SSRF verification on fetch hostnames.
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum concurrent web search/fetch calls handled by this route.
const MAX_INFLIGHT: usize = 4;
/// Maximum requests per minute per service token.
const MAX_RPM_PER_TOKEN: usize = 30;
const RATE_WINDOW: Duration = Duration::from_secs(60);

const TOOL_SEARCH: &str = "tavily_search";
const TOOL_FETCH: &str = "tavily_extract";

/// Internal Diary markers refused unconditionally in addition to `autorouter`'s Rung-0 detector.
const DIARY_MARKERS: [&str; 12] = [
    "/var/lib/noevia-diary",
    "noevia-diary",
    "diaryro",
    "diary_read",
    "diary_write",
    "diary_search",
    "diary-ro",
    "diary/entries",
    "sealed diary",
    "private diary",
    "journal/entry",
    "journal/entries",
];

static INFLIGHT: OnceLock<Semaphore> = OnceLock::new();
static RATE_LIMITER: OnceLock<Mutex<HashMap<String, VecDeque<Instant>>>> = OnceLock::new();

fn inflight() -> &'static Semaphore {
    INFLIGHT.get_or_init(|| Semaphore::new(MAX_INFLIGHT))
}

fn take_rate_slot(token_id: &str) -> Result<(), u64> {
    let lock = RATE_LIMITER.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut map) = lock.lock() else {
        return Err(60);
    };
    let now = Instant::now();
    // Prune stale buckets if the map grows.
    if map.len() > 256 {
        map.retain(|_, q| {
            while q
                .front()
                .is_some_and(|t| now.duration_since(*t) >= RATE_WINDOW)
            {
                q.pop_front();
            }
            !q.is_empty()
        });
    }
    let q = map.entry(token_id.to_owned()).or_default();
    while q
        .front()
        .is_some_and(|t| now.duration_since(*t) >= RATE_WINDOW)
    {
        q.pop_front();
    }
    if q.len() >= MAX_RPM_PER_TOKEN {
        let retry_after = q
            .front()
            .map(|t| {
                RATE_WINDOW
                    .saturating_sub(now.duration_since(*t))
                    .as_secs()
                    .max(1)
            })
            .unwrap_or(1);
        return Err(retry_after);
    }
    q.push_back(now);
    Ok(())
}

/// Whether `path` is owned by this module.
pub fn owns(path: &str) -> bool {
    path == SEARCH_PATH || path == FETCH_PATH
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchBody {
    query: String,
    #[serde(default)]
    max_results: Option<u8>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchBody {
    url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyRefusal {
    /// Account turned `"web-search"` off in saved tool preferences (`account-preferences.json`).
    WebSearchDisabled,
    /// Specific tool (`tavily_search` / `tavily_extract`) is set to `"block"` in `tool_policies`.
    ToolBlocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Search,
    Fetch,
}

impl Op {
    fn tool_name(self) -> &'static str {
        match self {
            Op::Search => TOOL_SEARCH,
            Op::Fetch => TOOL_FETCH,
        }
    }

    fn max_text_bytes(self) -> usize {
        match self {
            Op::Search => MAX_SEARCH_TEXT_BYTES,
            Op::Fetch => MAX_FETCH_TEXT_BYTES,
        }
    }
}

fn json_response(status: StatusCode, body: &Value) -> Response<Body> {
    let text = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_owned());
    let mut res = Response::new(Body::from(text));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res.headers_mut().insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    res
}

fn denied_response(why: ServiceTokenDenied) -> Response<Body> {
    let status = StatusCode::from_u16(why.status()).unwrap_or(StatusCode::FORBIDDEN);
    let msg = match why {
        ServiceTokenDenied::Missing => "authentication required",
        ServiceTokenDenied::Invalid => "invalid service token",
        ServiceTokenDenied::WrongScope
        | ServiceTokenDenied::Revoked
        | ServiceTokenDenied::Expired => "forbidden",
        ServiceTokenDenied::Unavailable => "service unavailable",
    };
    json_response(status, &json!({ "error": msg }))
}

async fn authenticate(
    app: &Arc<App>,
    bearer: String,
) -> Result<ServiceTokenInfo, ServiceTokenDenied> {
    let app = Arc::clone(app);
    tokio::task::spawn_blocking(move || {
        let store = app
            .identity
            .store_blocking()
            .map_err(|_| ServiceTokenDenied::Unavailable)?;
        let writer = app
            .writes
            .writer()
            .map_err(|_| ServiceTokenDenied::Unavailable)?;
        let info = verify_service_bearer(
            &store,
            &writer,
            &bearer,
            Scope::WebSearch,
            identity::now_ms(),
        )?;
        // Defense-in-depth: `web_search` must be held alone.
        if info.scopes.len() != 1 || info.scopes.first() != Some(&Scope::WebSearch) {
            return Err(ServiceTokenDenied::WrongScope);
        }
        Ok(info)
    })
    .await
    .unwrap_or(Err(ServiceTokenDenied::Unavailable))
}

/// Checks whether `user_id` is allowed to run `tool_name` (`tavily_search` or `tavily_extract`)
/// according to the exact same account preferences and per-tool policy chat enforces.
///
/// Fails closed: if `app.config.data_dir` is unset, `user_dir` cannot be resolved, or
/// `account-preferences.json` is unreadable/corrupt (`try_tool_prefs` returns `None`), refuses
/// with [`PolicyRefusal::WebSearchDisabled`].
pub fn account_web_allowed(app: &App, user_id: &str, tool_name: &str) -> Result<(), PolicyRefusal> {
    let Some(data_dir) = app.config.data_dir.as_deref() else {
        return Err(PolicyRefusal::WebSearchDisabled);
    };
    let Ok(user_dir) = server_projects::store::user_dir(data_dir, user_id) else {
        return Err(PolicyRefusal::WebSearchDisabled);
    };
    let Some(prefs) = server_account::try_tool_prefs(&user_dir) else {
        return Err(PolicyRefusal::WebSearchDisabled);
    };
    if prefs
        .off
        .iter()
        .any(|id| id == chat_prepare::tools_mode::WEB_SEARCH_BOX)
    {
        return Err(PolicyRefusal::WebSearchDisabled);
    }
    if crate::connector_routes::mode_of(app, user_id, tool_name, false) == "block" {
        return Err(PolicyRefusal::ToolBlocked);
    }
    Ok(())
}

/// Percent-decodes ASCII `%XX` sequences in `raw` (best-effort, replacing invalid UTF-8 lossily) so
/// URL-encoded Diary words cannot evade the egress gate.
fn percent_decode_lossy(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            if let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(a), Some(b)) = (hex_nibble(h1), hex_nibble(h2)) {
                    out.push((a << 4) | b);
                    i += 3;
                    continue;
                }
            }
        }
        if let Some(&b) = bytes.get(i) {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn check_diary_single(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    // 1. Shared Rung-0 Diary / personal journal / local-only / no-cloud egress detector.
    let features = autorouter::decider::extract_features(text);
    if features.has_diary_mention {
        return true;
    }
    // 2. Internal Diary paths and markers.
    let lower = text.to_lowercase();
    if DIARY_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }
    // 3. Diary tool identifiers anywhere in tokens (including URL path segments).
    let normalized = lower.replace(['/', '?', '&', '=', '#', '+', '%', '.'], " ");
    if normalized
        .split_whitespace()
        .any(crate::chat_graph::is_diary_tool)
    {
        return true;
    }
    // Also re-run Rung-0 on path-separated text (e.g. https://example.com/my-diary/entry).
    if normalized != lower && autorouter::decider::extract_features(&normalized).has_diary_mention {
        return true;
    }
    false
}

/// Fail-closed Diary egress check for outbound queries and fetch URLs.
pub fn is_diary_blocked_text(raw: &str) -> bool {
    if check_diary_single(raw) {
        return true;
    }
    if raw.contains('%') {
        let decoded = percent_decode_lossy(raw);
        if decoded != raw && check_diary_single(&decoded) {
            return true;
        }
        // Double-encoded defense (e.g. %2564iary).
        if decoded.contains('%') {
            let decoded2 = percent_decode_lossy(&decoded);
            if decoded2 != decoded && check_diary_single(&decoded2) {
                return true;
            }
        }
    }
    false
}

/// Validates a fetch URL against SSRF policy (scheme, credentials, blocked/local hostnames, IP
/// literals, and DNS resolution to public IPs only).
async fn validate_fetch_url(url: &str, qa_loopback: bool) -> Result<(), &'static str> {
    if url.is_empty() || url.len() > MAX_URL_BYTES {
        return Err("URL must be between 1 and 2048 bytes.");
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL must not contain whitespace or control characters.");
    }
    let accepted = ssrf_policy::check_url(url, ssrf_policy::Mode::Fetch, qa_loopback)
        .map_err(|_| "URL is not an allowed public http/https address.")?;
    if accepted.kind == ssrf_policy::Kind::Name {
        let lower = accepted.host.to_ascii_lowercase();
        if lower == "localhost"
            || lower.ends_with(".localhost")
            || lower.ends_with(".local")
            || lower.ends_with(".internal")
        {
            return Err("URL host is not allowed.");
        }
        let lookup = tokio::time::timeout(
            DNS_TIMEOUT,
            tokio::net::lookup_host((accepted.host.as_str(), 80)),
        )
        .await
        .map_err(|_| "URL host resolution timed out.")?
        .map_err(|_| "URL host could not be resolved.")?;
        let ips: Vec<String> = lookup.map(|addr| addr.ip().to_string()).collect();
        if !ssrf_policy::addresses_public(&ips) {
            return Err("URL resolves to a private or non-public address.");
        }
    }
    Ok(())
}

/// Strips HTML tags, script/style blocks, and control characters, then caps the result to at most
/// `max_bytes` UTF-8 bytes on a character boundary.
pub fn sanitize_plain_text(raw: &str, max_bytes: usize) -> (String, bool) {
    let mut cleaned = String::with_capacity(raw.len().min(max_bytes.saturating_add(64)));
    let bytes = raw.as_bytes();
    let lower = raw.to_ascii_lowercase();
    let mut i = 0;
    while i < raw.len() {
        if bytes.get(i) == Some(&b'<') {
            if let Some(rest_lower) = lower.get(i..) {
                if rest_lower.starts_with("<script") {
                    if let Some(end_rel) = rest_lower.find("</script>") {
                        i += end_rel + "</script>".len();
                        cleaned.push(' ');
                        continue;
                    }
                    break;
                }
                if rest_lower.starts_with("<style") {
                    if let Some(end_rel) = rest_lower.find("</style>") {
                        i += end_rel + "</style>".len();
                        cleaned.push(' ');
                        continue;
                    }
                    break;
                }
            }
            // Advance past `<...>` tag if a closing `>` exists.
            if let Some(rest) = raw.get(i + 1..) {
                if let Some(gt) = rest.find('>') {
                    i = i + 1 + gt + 1;
                    cleaned.push(' ');
                    continue;
                }
            }
        }
        if let Some(ch) = raw.get(i..).and_then(|s| s.chars().next()) {
            i += ch.len_utf8();
            if ch == '\r' {
                continue;
            }
            if ch == '\n' || ch == '\t' || !ch.is_control() {
                cleaned.push(ch);
            }
        } else {
            break;
        }
    }

    // Collapse runs of more than 2 blank lines and trim outer whitespace.
    let mut normalized = String::with_capacity(cleaned.len());
    let mut newline_run = 0u8;
    for ch in cleaned.trim().chars() {
        if ch == '\n' {
            newline_run = newline_run.saturating_add(1);
            if newline_run <= 2 {
                normalized.push('\n');
            }
        } else {
            newline_run = 0;
            normalized.push(ch);
        }
    }

    if normalized.len() <= max_bytes {
        return (normalized, false);
    }
    let mut end = max_bytes;
    while end > 0 && !normalized.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = normalized.get(..end).unwrap_or("").trim_end().to_owned();
    (prefix, true)
}

enum BackendOutcome {
    Text(String),
    Unavailable,
    TimedOut,
    Failed(String),
}

async fn execute_backend(app: &Arc<App>, user_id: &str, op: Op, args: Value) -> BackendOutcome {
    let tool_name = op.tool_name();
    let max_bytes = op.max_text_bytes();

    // 1. Primary path: Rust-native MCP execution (`tavily_search` / `tavily_extract` via app.mcp).
    #[cfg(feature = "rust-storage-reads")]
    if let (Some(mcp), Some(handle)) = (
        app.mcp.as_ref().map(Arc::clone),
        crate::mcp_discovery_backend::handle(app),
    ) {
        if let Some(snap) = crate::mcp_discovery::discovered(handle).await {
            if let Ok(server_id) = crate::tool_runner::route_mcp_tool(&snap, tool_name, None) {
                let j_args = js_json::parse(&args.to_string()).unwrap_or_else(|_| {
                    js_json::JValue::obj(std::iter::empty::<(&str, js_json::JValue)>())
                });
                let req = crate::mcp_call::Request {
                    user: user_id.to_owned(),
                    workspace_user: Some(user_id.to_owned()),
                    server: server_id,
                    name: tool_name.to_owned(),
                    arguments: j_args,
                    project: None,
                    edit_target: None,
                    write: false,
                    nextcloud: None,
                    write_fence: None,
                    local_turn: Some(false),
                    time_zone: None,
                };
                let stopped = Arc::new(|| false);
                return match tokio::time::timeout(
                    WEB_TIMEOUT,
                    crate::mcp_call::call_native(app, &mcp, &req, None, stopped),
                )
                .await
                {
                    Ok(crate::mcp_call::NativeCall::Answer(ans)) => BackendOutcome::Text(ans.text),
                    Ok(crate::mcp_call::NativeCall::Fenced) => {
                        BackendOutcome::Failed("Web search call was refused.".to_owned())
                    }
                    Ok(crate::mcp_call::NativeCall::Unavailable) => BackendOutcome::Unavailable,
                    Err(_) => BackendOutcome::TimedOut,
                };
            }
        }
    }

    // 2. Secondary path: self-hosted local-search sidecar when enabled.
    if app.config.local_search.config.enabled {
        let provider = app.local_search.get_or_init(|| {
            crate::local_search::LocalSearchProvider::new(app.config.local_search.config.clone())
                .ok()
                .map(Arc::new)
        });
        if let Some(provider) = provider.as_ref() {
            let payload = json!({
                "name": tool_name,
                "arguments": args,
                "cap": max_bytes,
            });
            let raw = serde_json::to_vec(&payload).unwrap_or_default();
            match tokio::time::timeout(
                WEB_TIMEOUT,
                crate::local_search::run_with_provider(provider, &raw),
            )
            .await
            {
                Ok((StatusCode::OK, val)) => {
                    if let Some(text) = val.get("text").and_then(Value::as_str) {
                        return BackendOutcome::Text(text.to_owned());
                    }
                }
                Ok(_) => {}
                Err(_) => return BackendOutcome::TimedOut,
            }
        }
    }

    // 3. Fallback path: Node operator tool bridge (`/internal/research/tool`, trusted front only),
    // which invokes the exact same `executeOperatorToolCall` Tavily backend as Research/Chat.
    let bridge_body = json!({
        "user": user_id,
        "name": tool_name,
        "args": args,
    });
    match tokio::time::timeout(
        WEB_TIMEOUT,
        app.config
            .research
            .node_call("/internal/research/tool", &bridge_body, WEB_TIMEOUT),
    )
    .await
    {
        Ok(Some((200, bytes))) => {
            let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let text = val
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            BackendOutcome::Text(text)
        }
        Ok(Some((401 | 403 | 404, _))) => BackendOutcome::Unavailable,
        Ok(Some((_, bytes))) => {
            let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let err = val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Web search request failed.")
                .to_owned();
            BackendOutcome::Failed(err)
        }
        Ok(None) => BackendOutcome::Unavailable,
        Err(_) => BackendOutcome::TimedOut,
    }
}

/// Entry point called by `lib.rs::answer` for `/api/web/search` and `/api/web/fetch`.
pub async fn serve(app: &Arc<App>, req: Request<Body>) -> Response<Body> {
    let raw_path = req.uri().path().to_owned();
    let op = match raw_path.as_str() {
        SEARCH_PATH => Op::Search,
        FETCH_PATH => Op::Fetch,
        _ => return json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" })),
    };

    if req.method() != Method::POST {
        return json_response(
            StatusCode::METHOD_NOT_ALLOWED,
            &json!({ "error": "method not allowed" }),
        );
    }

    // Extract Authorization header only; Cookie headers are ignored completely.
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();

    let info = match authenticate(app, bearer).await {
        Ok(info) => info,
        Err(why) => return denied_response(why),
    };

    // Refuse external web search/fetch while any Hermes Diary bridge credential for this tenant
    // is actively tainted (or if the tenant's taint store is corrupt/unreadable — fail closed).
    if app
        .hermes_diary_bridge
        .is_web_egress_tainted(
            app.config.data_dir.clone(),
            info.user_id.clone(),
            info.token_id.clone(),
            identity::now_ms(),
        )
        .await
    {
        return json_response(
            StatusCode::FORBIDDEN,
            &json!({
                "error": "diary_tainted_external_refused",
                "code": "diary_tainted_external_refused",
            }),
        );
    }

    if let Err(retry_after) = take_rate_slot(&info.token_id) {
        let mut res = json_response(
            StatusCode::TOO_MANY_REQUESTS,
            &json!({ "error": "web search rate limit exceeded", "code": "rate_limited" }),
        );
        if let Ok(v) = HeaderValue::from_str(&retry_after.to_string()) {
            res.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return res;
    }

    let Ok(_permit) = inflight().try_acquire() else {
        return json_response(
            StatusCode::TOO_MANY_REQUESTS,
            &json!({ "error": "too many concurrent web search requests", "code": "busy" }),
        );
    };

    let body_bytes = match axum::body::to_bytes(req.into_body(), MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                &json!({ "error": "request body too large", "code": "body_too_large" }),
            );
        }
    };

    // Account web policy check runs before any outbound call or DNS lookup.
    if let Err(refusal) = account_web_allowed(app, &info.user_id, op.tool_name()) {
        let (code, msg) = match refusal {
            PolicyRefusal::WebSearchDisabled => (
                "web_search_disabled",
                "Web search is turned off for this account.",
            ),
            PolicyRefusal::ToolBlocked => (
                "web_tool_blocked",
                "This web search tool is blocked for this account.",
            ),
        };
        return json_response(
            StatusCode::FORBIDDEN,
            &json!({ "error": msg, "code": code }),
        );
    }

    let args = match op {
        Op::Search => {
            let parsed: SearchBody = match serde_json::from_slice(&body_bytes) {
                Ok(v) => v,
                Err(_) => {
                    return json_response(
                        StatusCode::BAD_REQUEST,
                        &json!({ "error": "invalid search request JSON", "code": "bad_request" }),
                    );
                }
            };
            let query = parsed.query.trim();
            if query.is_empty()
                || query.chars().count() > MAX_QUERY_CHARS
                || query.len() > MAX_QUERY_BYTES
                || query.chars().any(char::is_control)
            {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "query must be 1 to 500 printable characters", "code": "invalid_query" }),
                );
            }
            if is_diary_blocked_text(query) {
                return json_response(
                    StatusCode::FORBIDDEN,
                    &json!({
                        "error": "Refused: private or Diary-related queries cannot leave the server.",
                        "code": "diary_egress_blocked",
                    }),
                );
            }
            let max_results = parsed
                .max_results
                .unwrap_or(DEFAULT_MAX_RESULTS)
                .clamp(1, MAX_RESULTS_CAP);
            json!({ "query": query, "max_results": max_results })
        }
        Op::Fetch => {
            let parsed: FetchBody = match serde_json::from_slice(&body_bytes) {
                Ok(v) => v,
                Err(_) => {
                    return json_response(
                        StatusCode::BAD_REQUEST,
                        &json!({ "error": "invalid fetch request JSON", "code": "bad_request" }),
                    );
                }
            };
            let url = parsed.url.trim();
            if is_diary_blocked_text(url) {
                return json_response(
                    StatusCode::FORBIDDEN,
                    &json!({
                        "error": "Refused: private or Diary-related URLs cannot leave the server.",
                        "code": "diary_egress_blocked",
                    }),
                );
            }
            if let Err(msg) = validate_fetch_url(url, app.config.mcp.qa_loopback).await {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": msg, "code": "invalid_url" }),
                );
            }
            json!({ "urls": [url] })
        }
    };

    match execute_backend(app, &info.user_id, op, args).await {
        BackendOutcome::Text(raw) => {
            let (text, truncated) = sanitize_plain_text(&raw, op.max_text_bytes());
            json_response(
                StatusCode::OK,
                &json!({
                    "ok": true,
                    "tool": op.tool_name(),
                    "text": text,
                    "truncated": truncated,
                }),
            )
        }
        BackendOutcome::TimedOut => json_response(
            StatusCode::GATEWAY_TIMEOUT,
            &json!({ "error": "web search timed out", "code": "timeout" }),
        ),
        BackendOutcome::Unavailable => json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({ "error": "web search is not configured on this server", "code": "web_search_unavailable" }),
        ),
        BackendOutcome::Failed(msg) => {
            let (safe_msg, _) = sanitize_plain_text(&msg, 400);
            json_response(
                StatusCode::BAD_GATEWAY,
                &json!({ "error": safe_msg, "code": "upstream_error" }),
            )
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn diary_egress_gate_blocks_diary_and_allows_public_queries() {
        for blocked in [
            "search my diary for tuesday",
            "what did I write in my journal yesterday",
            "Tagebuch Eintrag 2026",
            "/var/lib/noevia-diary/entries",
            "https://example.com/noevia-diary/export",
            "https://example.com/search?q=my%20diary%20notes",
            "https://example.com/search?q=%2564iary",
            "keep this private and never send to cloud",
            "diary_read latest entry",
            "sealed diary summary",
        ] {
            assert!(
                is_diary_blocked_text(blocked),
                "expected Diary egress gate to block: {blocked}"
            );
        }
        for allowed in [
            "rust tokio timeout documentation",
            "weather in Berlin tomorrow",
            "RFC 9110 HTTP semantics",
            "private method in Rust struct",
            "local git branch rebase guide",
            "https://docs.rs/tokio/latest/tokio/",
        ] {
            assert!(
                !is_diary_blocked_text(allowed),
                "unexpected false positive on: {allowed}"
            );
        }
    }

    #[test]
    fn sanitize_plain_text_strips_html_and_caps_bytes() {
        let html = "<h1>Title</h1><script>alert('x')</script><style>body{}</style><p>Hello <b>world</b>!\x00\x07</p>";
        let (clean, truncated) = sanitize_plain_text(html, 500);
        assert!(!truncated);
        assert!(!clean.contains('<'));
        assert!(!clean.contains("alert"));
        assert!(!clean.contains("body{}"));
        assert!(!clean.contains('\x00'));
        assert!(clean.contains("Title") && clean.contains("Hello") && clean.contains("world"));

        // UTF-8 multi-byte boundary cap test.
        let long = "é".repeat(100); // 200 bytes
        let (capped, was_truncated) = sanitize_plain_text(&long, 21);
        assert!(was_truncated);
        assert!(capped.len() <= 21);
        assert_eq!(capped.len(), 20);
    }

    #[tokio::test]
    async fn validate_fetch_url_blocks_private_and_bad_schemes() {
        for bad in [
            "",
            "file:///etc/passwd",
            "ftp://example.com/a",
            "http://127.0.0.1:8080/secret",
            "http://10.0.0.1/admin", // host-hygiene: allow private-ipv4 -- SSRF test fixture
            "http://192.168.1.1/",   // host-hygiene: allow private-ipv4 -- SSRF test fixture
            "http://169.254.169.254/latest/meta-data/", // host-hygiene: allow link-local-ula -- SSRF metadata test fixture
            "http://[::1]/",
            "http://user:pass@93.184.216.34/",
            "http://metadata.google.internal/", // host-hygiene: allow local-hostname -- SSRF metadata test fixture
            "http://localhost/admin",
            "http://foo.local/bar", // host-hygiene: allow local-hostname -- SSRF local-domain test fixture
            "https://93.184.216.34/has space",
        ] {
            assert!(
                validate_fetch_url(bad, false).await.is_err(),
                "expected SSRF rejection for: {bad}"
            );
        }
        // Public IP literal is accepted without DNS.
        assert!(validate_fetch_url("https://93.184.216.34/page", false)
            .await
            .is_ok());
        // Loopback is allowed only when qa_loopback is enabled.
        assert!(validate_fetch_url("http://127.0.0.1:18080/page", true)
            .await
            .is_ok());
    }
}
