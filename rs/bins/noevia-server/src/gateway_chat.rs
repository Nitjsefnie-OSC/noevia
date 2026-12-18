//! `POST /v1/chat/completions` of the inbound gateway (plan step C): a stateless OpenAI-shaped chat through the
//! inference gate on the token's lane (`user` only for an admin-issued `inference:owner` token, `agent` for
//! ordinary `inference` tokens; never from client headers), streaming or not.
//!
//! What the caller sends is allow-listed (`ALLOWED`; unknown fields are dropped, `n` other than 1 is refused);
//! `model` is a role id or `auto` (v1: `auto` is the account's `smart` role, else the first role configured, until
//! the router seam lands). Nothing of the caller's is saved to any chat history and no Brain or Diary text is added:
//! the gateway has no chat id, so there is nothing to read. The answer's `model` is always the id the caller sent;
//! `reasoning_content`, llama `timings` and the real model name never reach it. Waiting is not a timeout: a
//! streaming request gets `: keep-alive` comment lines until the first chunk; a request that waits past
//! `NOEVIA_GATEWAY_MAX_WAIT_S` is a 503 `model_busy` with `Retry-After`. Logs are counts only.

use crate::gateway::{error, unavailable};
use crate::App;
use axum::body::Body;
use axum::http::{header, HeaderValue, Response, StatusCode};
use bytes::Bytes;
use js_json::JValue;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most a request body may hold.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// The most a non-streaming answer may hold.
const MAX_REPLY: usize = 32 * 1024 * 1024;
/// What a caller may set; everything else is dropped.
const ALLOWED: &[&str] = &[
    "messages",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "response_format",
    "temperature",
    "top_p",
    "max_tokens",
    "max_completion_tokens",
    "stop",
    "seed",
    "presence_penalty",
    "frequency_penalty",
    "stream",
    "stream_options",
    "logprobs",
    "top_logprobs",
];
/// Documented `llama-server` `reasoning_effort` ladder values accepted inside `chat_template_kwargs`
/// before per-model capability mapping and `<= high` clamping.
const ALLOWED_REASONING_EFFORT: &[&str] = chat_template_caps::reasoning_effort::LADDER;
/// `auto` picks the first of these the account has configured.
const AUTO_ORDER: [&str; 4] = ["smart", "fast", "code", "creative"];

/// A checked request: what the caller named, whether it streams, the body to send to the gate.
#[derive(Debug)]
pub struct Plan {
    pub requested: String,
    pub resolved_model: String,
    pub stream: bool,
    pub body: Vec<u8>,
    /// Caller-supplied `chat_template_kwargs.reasoning_effort`, if any, for per-model mapping.
    pub requested_effort: Option<String>,
    /// The model name when the caller PINNED a local model with a `local:` id (a role or `auto` is not a pin).
    pub pinned: Option<String>,
}

fn bad(code: &str, message: &str) -> Response<Body> {
    error(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        code,
        message,
    )
}

/// The model a role (or `auto`) stands for now, from the account's roles; `None` when it names none.
pub fn resolve(roles: &JValue, id: &str) -> Option<String> {
    let of = |role: &str| {
        roles
            .get(role)
            .as_str()
            .filter(|m| !m.trim().is_empty())
            .map(str::to_owned)
    };
    if id == "auto" {
        return AUTO_ORDER.iter().find_map(|r| of(r));
    }
    // A role id; `vision` takes images, so it is addressed by name like the others.
    ["fast", "smart", "code", "creative", "vision"]
        .contains(&id)
        .then(|| of(id))
        .flatten()
}

/// Whether every URL in the messages is an inline `data:` URI. The engine fetches `http(s)://` and `file://`
/// media URLs itself, so a caller must never be able to name one (SSRF): any string under a key `url` or ending
/// in `_url`, at any depth, that does not start with `data:` makes the request invalid.
pub fn media_is_inline(v: &Value) -> bool {
    match v {
        Value::Object(map) => map.iter().all(|(k, val)| {
            if k == "url" || k.ends_with("_url") {
                match val {
                    Value::String(s) => s.trim_start().to_ascii_lowercase().starts_with("data:"),
                    Value::Object(_) | Value::Array(_) => media_is_inline(val),
                    _ => true,
                }
            } else {
                media_is_inline(val)
            }
        }),
        Value::Array(items) => items.iter().all(media_is_inline),
        _ => true,
    }
}

/// Filters caller-supplied `chat_template_kwargs` down to documented `llama-server` keys with strict primitive types:
/// - `enable_thinking`: boolean only (`llama-server` rejects string values);
/// - `reasoning_effort`: closed lowercase enum (`none|minimal|low|medium|high`).
///
/// Non-objects, unknown keys, wrong types, and nested structures are dropped; returns `None` when nothing survives
/// so an empty object is never forwarded.
pub fn sanitize_chat_template_kwargs(v: &Value) -> Option<Map<String, Value>> {
    let obj = v.as_object()?;
    let mut clean = Map::new();
    if let Some(Value::Bool(b)) = obj.get("enable_thinking") {
        clean.insert("enable_thinking".into(), Value::Bool(*b));
    }
    if let Some(Value::String(s)) = obj.get("reasoning_effort") {
        if ALLOWED_REASONING_EFFORT.contains(&s.as_str()) {
            clean.insert("reasoning_effort".into(), Value::String(s.clone()));
        }
    }
    (!clean.is_empty()).then_some(clean)
}

/// Checks `raw` and builds what goes to the gate.
pub fn plan(
    roles: &JValue,
    catalog: &crate::gateway::Catalog,
    raw: &[u8],
) -> Result<Plan, Box<Response<Body>>> {
    if raw.len() > MAX_BODY {
        return Err(Box::new(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request_error",
            "request_too_large",
            "The request body is too large.",
        )));
    }
    let Ok(Value::Object(input)) = serde_json::from_slice::<Value>(raw) else {
        return Err(Box::new(bad(
            "invalid_json",
            "The body must be a JSON object.",
        )));
    };
    let Some(requested) = input.get("model").and_then(Value::as_str) else {
        return Err(Box::new(bad("missing_model", "`model` is required.")));
    };
    let has_messages = input
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|m| !m.is_empty());
    if !has_messages {
        return Err(Box::new(bad(
            "invalid_messages",
            "`messages` must be a non-empty array.",
        )));
    }
    if let Some(messages) = input.get("messages") {
        if !media_is_inline(messages) {
            return Err(Box::new(bad(
                "unsupported_media_url",
                "Media must be sent inline as data: URIs; URLs are never fetched.",
            )));
        }
    }
    if input.get("n").is_some_and(|n| n.as_u64() != Some(1)) {
        return Err(Box::new(bad("unsupported_value", "Only n=1 is supported.")));
    }
    let refuse_provider = |rest: &str| -> Response<Body> {
        if !catalog.providers_allowed {
            return error(
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                "model_not_found",
                "No such model.",
            );
        }
        match crate::gateway::parse_provider_id(rest) {
            Some((row, model))
                if catalog
                    .providers
                    .iter()
                    .any(|(r, m)| r == row && m == model) =>
            {
                error(
                    StatusCode::NOT_IMPLEMENTED,
                    "server_error",
                    "provider_not_served",
                    "Provider models are not available through this endpoint yet.",
                )
            }
            Some(_) => error(
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                "model_not_found",
                "No such model.",
            ),
            None => bad("invalid_model", "That model id is not valid."),
        }
    };
    // Provider ids are hidden from local-only tokens (consistent with /v1/models hiding them): return 404
    // model_not_found without parsing or touching any provider row or the network. For a full `inference`
    // token, a listed id is not served yet (501), a syntactically valid unlisted id is 404 model_not_found,
    // and a malformed id is 400 invalid_model. Nothing here touches the network.
    if !catalog.providers_allowed && crate::gateway::is_provider_ref(requested) {
        return Err(Box::new(error(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "model_not_found",
            "No such model.",
        )));
    }
    if let Some(rest) = requested.strip_prefix("provider:") {
        return Err(Box::new(refuse_provider(rest)));
    }
    let pinned = requested
        .strip_prefix("local:")
        .filter(|n| catalog.served.iter().any(|l| l == n))
        .map(str::to_owned);
    let Some(model) = resolve(roles, requested).or_else(|| pinned.clone()) else {
        return Err(Box::new(error(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "model_not_found",
            "No such model.",
        )));
    };
    // Also reject any role / `auto` target that resolves to `provider:*` (case-insensitive after trim)
    // before any outbound call, so local-only tokens fail closed with 404 model_not_found and full tokens
    // never forward a provider id to the local chat gate.
    if let Some(rest) = crate::gateway::strip_provider_prefix(&model) {
        return Err(Box::new(refuse_provider(rest)));
    }
    let mut out = Map::new();
    for key in ALLOWED {
        if let Some(v) = input.get(*key) {
            out.insert((*key).to_owned(), v.clone());
        }
    }
    let mut requested_effort = None;
    if let Some(clean_kwargs) = input
        .get("chat_template_kwargs")
        .and_then(sanitize_chat_template_kwargs)
    {
        requested_effort = clean_kwargs
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .map(str::to_owned);
        out.insert("chat_template_kwargs".into(), Value::Object(clean_kwargs));
    }
    let resolved_model = model.clone();
    out.insert("model".into(), Value::String(model));
    let stream = out.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let body = serde_json::to_vec(&Value::Object(out))
        .map_err(|_| Box::new(bad("invalid_json", "The body could not be read.")))?;
    Ok(Plan {
        requested: requested.to_owned(),
        resolved_model,
        stream,
        body,
        requested_effort,
        pinned,
    })
}

/// What the caller sees of an answer (or one stream chunk): `model` is the id it sent, no hidden reasoning, no
/// engine timings.
pub fn scrub(v: &mut Value, requested: &str) {
    let Some(obj) = v.as_object_mut() else {
        return;
    };
    if obj.contains_key("model") {
        obj.insert("model".into(), Value::String(requested.to_owned()));
    }
    if obj.contains_key("error") {
        // Whatever the engine said is never passed on.
        *v = json!({"error": {"message": "The model did not answer.", "type": "server_error", "code": "upstream_error"}});
        return;
    }
    obj.remove("timings");
    obj.remove("system_fingerprint");
    if let Some(choices) = obj.get_mut("choices").and_then(Value::as_array_mut) {
        for choice in choices {
            for part in ["message", "delta"] {
                if let Some(m) = choice.get_mut(part).and_then(Value::as_object_mut) {
                    m.remove("reasoning_content");
                    m.remove("reasoning");
                }
            }
        }
    }
}

/// One complete SSE line from the engine, as the caller gets it; `None` drops it. Only comments, blank lines
/// (event ends), `data: [DONE]` and `data:` lines that are JSON pass; `event:`, `id:`, `retry:` and `data:`
/// text that is not JSON are the engine's own and are dropped.
pub fn scrub_line(line: &str, requested: &str) -> Option<String> {
    if line.is_empty() || line.starts_with(':') {
        return Some(line.to_owned());
    }
    let data = line.strip_prefix("data:")?.trim_start();
    if data == "[DONE]" {
        return Some("data: [DONE]".to_owned());
    }
    let mut v = serde_json::from_str::<Value>(data).ok()?;
    scrub(&mut v, requested);
    Some(format!("data: {v}"))
}

/// `(prompt, completion)` token counts in an answer or a stream's last chunk.
fn usage_of(v: &Value) -> (Option<u64>, Option<u64>) {
    let u = v.get("usage");
    (
        u.and_then(|u| u.get("prompt_tokens"))
            .and_then(Value::as_u64),
        u.and_then(|u| u.get("completion_tokens"))
            .and_then(Value::as_u64),
    )
}

fn log_counts(
    stream: bool,
    lane: crate::inference_queue::Lane,
    status: u16,
    usage: (Option<u64>, Option<u64>),
    started: Instant,
) {
    // Counts and class only: never a prompt, an answer, a model, a key or an account.
    eprintln!(
        "[gateway] chat class={} stream={stream} status={status} prompt_tokens={} completion_tokens={} ms={}",
        lane.as_str(),
        usage.0.map_or_else(|| "-".to_owned(), |n| n.to_string()),
        usage.1.map_or_else(|| "-".to_owned(), |n| n.to_string()),
        started.elapsed().as_millis()
    );
}

/// 503 `model_busy`: a swap or the queue took longer than the caller may wait.
pub fn busy(retry_after: u64) -> Response<Body> {
    let mut res = error(
        StatusCode::SERVICE_UNAVAILABLE,
        "server_error",
        "model_busy",
        "The model is busy; try again shortly.",
    );
    if let Ok(v) = HeaderValue::from_str(&retry_after.to_string()) {
        res.headers_mut().insert(header::RETRY_AFTER, v);
    }
    res
}

/// 503 `gateway_not_configured`: the gate refused our lane secret, or none is set.
pub fn not_configured() -> Response<Body> {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "server_error",
        "gateway_not_configured",
        "The endpoint is not available right now.",
    )
}

/// The models the router has in a slot now, by the router's own ids; empty when it cannot be asked (a pin then needs
/// the allow-swap grant: closed, never open). One short read of the engine's own listing, nothing else.
async fn loaded_models(app: &App) -> std::collections::HashSet<String> {
    let Some(router) = app.config.maint.router.as_ref() else {
        return Default::default();
    };
    let Ok(Ok(reply)) = tokio::time::timeout(Duration::from_secs(5), router.models(None)).await
    else {
        return Default::default();
    };
    let mut out = std::collections::HashSet::new();
    if let Some(rows) = crate::model_maint::router::rows(&reply.body) {
        for row in rows {
            let state = row
                .get("status")
                .and_then(|s| s.get("value"))
                .and_then(Value::as_str);
            if matches!(state, Some("loaded" | "sleeping")) {
                if let Some(id) = row.get("id").and_then(Value::as_str) {
                    out.insert(id.to_owned());
                }
            }
        }
    }
    out
}

/// Fetch and cache `EffortCaps` from `GET /props?model=<id>&autoload=false` ONLY when `model`
/// is already loaded, bounded by `min(1 s, budget)`, with 60 s negative caching on failure.
async fn fetch_effort_caps(
    app: &App,
    model: &str,
    known_loaded: Option<&std::collections::HashSet<String>>,
    budget: Duration,
) -> Option<chat_template_caps::reasoning_effort::EffortCaps> {
    use chat_template_caps::reasoning_effort::{encode_query_component, CacheLookup, EffortCaps};

    match app.gateway.effort_caps.lookup(model) {
        CacheLookup::Hit(cached) => return Some(cached),
        CacheLookup::NegativeHit => return None,
        CacheLookup::Miss => {}
    }
    let cap_budget = budget.min(Duration::from_secs(1));
    if cap_budget.is_zero() {
        return None;
    }
    let started = Instant::now();
    // Check loaded state BEFORE negative-caching so an unloaded model is never negative-cached.
    let is_loaded = match known_loaded {
        Some(set) => set.contains(model),
        None => match tokio::time::timeout(cap_budget, loaded_models(app)).await {
            Ok(set) => set.contains(model),
            Err(_) => return None,
        },
    };
    if !is_loaded {
        return None;
    }
    let remaining = cap_budget.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return None;
    }
    let probe = async {
        let router = app.config.maint.router.as_ref()?;
        let path = format!(
            "/props?model={}&autoload=false",
            encode_query_component(model)
        );
        let reply = router.get(&path, None, remaining).await.ok()?;
        if !(200..300).contains(&reply.status) {
            return None;
        }
        EffortCaps::from_props_json(reply.body.as_ref()?)
    };
    match tokio::time::timeout(remaining, probe).await {
        Ok(Some(caps)) => {
            app.gateway
                .effort_caps
                .insert(model.to_owned(), caps.clone());
            Some(caps)
        }
        _ => {
            app.gateway.effort_caps.insert_negative(model.to_owned());
            None
        }
    }
}

async fn read_error_prefix(mut response: reqwest::Response) -> Vec<u8> {
    let cap = chat_template_caps::reasoning_effort::MAX_ERROR_SNIFF;
    let mut out = Vec::new();
    while out.len() < cap {
        match response.chunk().await {
            Ok(Some(c)) => {
                let take = (cap - out.len()).min(c.len());
                if let Some(slice) = c.get(..take) {
                    out.extend_from_slice(slice);
                }
            }
            _ => break,
        }
    }
    out
}

fn attach_effort_header(res: &mut Response<Body>, effort_header: Option<&str>) {
    if let Some(val) = effort_header {
        if let Ok(hv) = HeaderValue::from_str(val) {
            res.headers_mut().insert(
                header::HeaderName::from_static(
                    chat_template_caps::reasoning_effort::EFFORT_HEADER,
                ),
                hv,
            );
        }
    }
}

/// 503 `model_not_loaded`: a `local:` pin names a model that is not loaded; the ids that are loaded are listed.
pub fn not_loaded(loaded: &[String]) -> Response<Body> {
    let mut res = crate::reply::json(
        StatusCode::SERVICE_UNAVAILABLE,
        &json!({"error": {
            "message": "That model is not loaded right now. Use a loaded model, or a role.",
            "type": "server_error",
            "code": "model_not_loaded",
            "loaded": loaded,
        }}),
        true,
    );
    if let Ok(v) = HeaderValue::from_str("30") {
        res.headers_mut().insert(header::RETRY_AFTER, v);
    }
    res
}

fn gate_refusal_code(headers: &reqwest::header::HeaderMap) -> Option<&str> {
    headers
        .get("x-noevia-gate-refusal")
        .and_then(|v| v.to_str().ok())
}

fn attach_rerouted_header(res: &mut Response<Body>, rerouted: bool) {
    if rerouted {
        res.headers_mut().insert(
            header::HeaderName::from_static("x-noevia-rerouted"),
            HeaderValue::from_static("true"),
        );
    }
}

/// What an engine refusal becomes for the caller: no engine text, no model name.
fn refused(status: u16, gate_code: Option<&str>) -> Response<Body> {
    if gate_code == Some("automated_load_denied") {
        return not_loaded(&[]);
    }
    match status {
        429 | 503 => busy(30),
        401 | 403 => not_configured(),
        400..=499 => bad("upstream_rejected", "The model rejected the request."),
        _ => error(
            StatusCode::BAD_GATEWAY,
            "server_error",
            "upstream_error",
            "The model did not answer.",
        ),
    }
}

/// Requests each account has in flight (a stream counts until it ends).
#[derive(Default)]
pub struct Live(Mutex<HashMap<String, u32>>);

/// Held for the life of one request; gives the account's slot back when dropped.
pub struct Slot {
    live: Arc<Live>,
    account: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut m) = self.live.0.lock() {
            if let Some(n) = m.get_mut(&self.account) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    m.remove(&self.account);
                }
            }
        }
    }
}

/// The account's running-request slot, `None` at its cap (shared by chat and embeddings).
pub(crate) fn acquire_slot(app: &App, account: &str) -> Option<Slot> {
    acquire(&app.gateway.live, account, app.config.gateway_streams)
}

/// An account's slot, or `None` at its cap. A poisoned table also says `None`: closed, never open.
fn acquire(live: &Arc<Live>, account: &str, cap: u32) -> Option<Slot> {
    let mut m = live.0.lock().ok()?;
    let n = m.entry(account.to_owned()).or_insert(0);
    if *n >= cap {
        return None;
    }
    *n += 1;
    Some(Slot {
        live: Arc::clone(live),
        account: account.to_owned(),
    })
}

pub(crate) fn too_many_streams() -> Response<Body> {
    error(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limit_error",
        "rate_limit_exceeded",
        "Too many requests are running for this account; wait for one to end.",
    )
}

fn json_reply(status: StatusCode, body: &Value) -> Response<Body> {
    crate::reply::json(status, body, true)
}

/// The chat call: `info` is the checked token, `roles` its account's roles, `raw` the request body.
#[allow(clippy::too_many_arguments)]
pub async fn chat(
    app: &Arc<App>,
    account: &str,
    roles: &JValue,
    catalog: &crate::gateway::Catalog,
    swap: bool,
    allow_above_high: bool,
    lane: crate::inference_queue::Lane,
    diary_tainted: bool,
    raw: &Bytes,
) -> Response<Body> {
    let started = Instant::now();
    let mut plan = match plan(roles, catalog, raw) {
        Ok(p) => p,
        Err(refusal) => return *refusal,
    };
    let Some(gate) = app.config.maint.gate.clone() else {
        return unavailable();
    };
    // Dispatch-time credential taint enforcement: classify BOTH the deployment's default row AND
    // the resolved dispatch upstream URL (`gate.base()`) via `provider_egress` op 1 AND op 7.
    if diary_tainted {
        let (ref def_id, ref def_row) = app.config.default_provider_row;
        let resolved_ok = crate::hermes_diary_bridge::verify_upstream_row_local(def_row, def_id)
            .is_ok()
            && crate::hermes_diary_bridge::verify_upstream_url_local(gate.base(), def_id).is_ok();
        if !resolved_ok {
            return crate::gateway::diary_tainted_refused();
        }
    }
    // A pin may not make the engine swap models (it flushes the owner's cache and takes a minute or two): it must
    // name a model that is loaded now, unless the token holds the allow-swap grant (default off).
    let mut known_loaded: Option<std::collections::HashSet<String>> = None;
    if let (Some(model), false) = (plan.pinned.as_deref(), swap) {
        let loaded = loaded_models(app).await;
        if !loaded.contains(model) {
            let mut alt: Vec<String> = catalog
                .served
                .iter()
                .filter(|n| loaded.contains(*n))
                .map(|n| format!("local:{n}"))
                .collect();
            alt.sort();
            log_counts(plan.stream, lane, 503, (None, None), started);
            return not_loaded(&alt);
        }
        known_loaded = Some(loaded);
    }
    // Never go out without the required lane's own secret: the gate would otherwise downgrade the
    // request to its default class (`background`) instead of honouring `user` or `agent`.
    if !gate.has_lane_token(lane) {
        log_counts(plan.stream, lane, 503, (None, None), started);
        return not_configured();
    }
    let Some(slot) = acquire(&app.gateway.live, account, app.config.gateway_streams) else {
        return too_many_streams();
    };
    let max_wait = Duration::from_secs(app.config.gateway_max_wait_s);
    let mut can_retry_400 = true;
    let mut effort_header: Option<String> = None;
    let mut effective_requested = plan.requested_effort.clone();
    if let Some(ref req_effort) = plan.requested_effort {
        if let Ok(mut body_val) = serde_json::from_slice::<Value>(&plan.body) {
            let probe_budget = max_wait.saturating_sub(started.elapsed());
            if let Some(caps) = fetch_effort_caps(
                app,
                &plan.resolved_model,
                known_loaded.as_ref(),
                probe_budget,
            )
            .await
            {
                can_retry_400 = caps.partial;
                if let Some(rw) =
                    chat_template_caps::reasoning_effort::rewrite_chat_template_kwargs_effort(
                        &mut body_val,
                        &caps,
                        allow_above_high,
                    )
                {
                    if rw.mapped.was_changed() {
                        eprintln!(
                            "[gateway] reasoning_effort_remapped model={} requested={} applied={}",
                            plan.resolved_model,
                            rw.requested,
                            rw.mapped.header_value()
                        );
                    }
                    effective_requested = rw.mapped.applied_str().map(str::to_owned);
                    effort_header = Some(rw.mapped.header_value().to_owned());
                    if let Ok(bytes) = serde_json::to_vec(&body_val) {
                        plan.body = bytes;
                    }
                }
            } else {
                let clamped = chat_template_caps::reasoning_effort::clamp_without_caps(
                    req_effort,
                    allow_above_high,
                );
                if let chat_template_caps::reasoning_effort::MappedEffort::Keep(ref norm) = clamped
                {
                    if norm != req_effort {
                        if let Some(kwargs) = body_val
                            .get_mut("chat_template_kwargs")
                            .and_then(Value::as_object_mut)
                        {
                            kwargs
                                .insert("reasoning_effort".to_owned(), Value::String(norm.clone()));
                        }
                        effective_requested = Some(norm.clone());
                        if let Ok(bytes) = serde_json::to_vec(&body_val) {
                            plan.body = bytes;
                        }
                    }
                } else if let chat_template_caps::reasoning_effort::MappedEffort::Remapped(
                    ref new_lvl,
                ) = clamped
                {
                    if let Some(kwargs) = body_val
                        .get_mut("chat_template_kwargs")
                        .and_then(Value::as_object_mut)
                    {
                        kwargs.insert(
                            "reasoning_effort".to_owned(),
                            Value::String(new_lvl.clone()),
                        );
                    }
                    eprintln!(
                        "[gateway] reasoning_effort_remapped model={} requested={} applied={}",
                        plan.resolved_model, req_effort, new_lvl
                    );
                    effective_requested = Some(new_lvl.clone());
                    if let Ok(bytes) = serde_json::to_vec(&body_val) {
                        plan.body = bytes;
                    }
                }
                effort_header = Some(clamped.header_value().to_owned());
            }
        }
    }

    let ticket = crate::inference_queue::new_ticket();
    if plan.stream {
        return stream(
            app,
            gate,
            plan,
            allow_above_high,
            can_retry_400,
            effective_requested,
            effort_header,
            lane,
            ticket,
            slot,
            started,
        );
    }
    let call = gate.chat_completions(plan.body.clone(), lane, &ticket);
    let mut response = match tokio::time::timeout(max_wait, call).await {
        Err(_) => {
            log_counts(false, lane, 503, (None, None), started);
            return busy(30);
        }
        Ok(Err(_)) => return error_after_log(false, lane, 502, started),
        Ok(Ok(r)) => r,
    };
    let mut status = response.status().as_u16();
    // Defensive fallback if an upstream rejects chat_template_kwargs.reasoning_effort with
    // "supported levels:" when /props was unavailable or partial.
    if can_retry_400 && status == StatusCode::BAD_REQUEST.as_u16() {
        if let Some(ref eff_req) = effective_requested {
            let remaining = max_wait.saturating_sub(started.elapsed());
            let err_prefix = tokio::time::timeout(
                remaining.min(Duration::from_secs(5)),
                read_error_prefix(response),
            )
            .await
            .unwrap_or_default();
            if let Some(parsed_caps) =
                chat_template_caps::reasoning_effort::EffortCaps::from_supported_levels_error(
                    &err_prefix,
                    eff_req,
                )
            {
                let parsed_caps = app
                    .gateway
                    .effort_caps
                    .merge_partial(plan.resolved_model.clone(), parsed_caps);
                if let Ok(mut body_val) = serde_json::from_slice::<Value>(&plan.body) {
                    if let Some(rw) =
                        chat_template_caps::reasoning_effort::rewrite_chat_template_kwargs_effort(
                            &mut body_val,
                            &parsed_caps,
                            allow_above_high,
                        )
                    {
                        eprintln!(
                            "[gateway] reasoning_effort_remapped model={} requested={} applied={}",
                            plan.resolved_model,
                            eff_req,
                            rw.mapped.header_value()
                        );
                        effort_header = Some(rw.mapped.header_value().to_owned());
                    }
                    if let Ok(retry_body) = serde_json::to_vec(&body_val) {
                        let retry_ticket = crate::inference_queue::new_ticket();
                        let remaining = max_wait.saturating_sub(started.elapsed());
                        let retry_call = gate.chat_completions(retry_body, lane, &retry_ticket);
                        response = match tokio::time::timeout(remaining, retry_call).await {
                            Err(_) => {
                                log_counts(false, lane, 503, (None, None), started);
                                return busy(30);
                            }
                            Ok(Err(_)) => return error_after_log(false, lane, 502, started),
                            Ok(Ok(r)) => r,
                        };
                        status = response.status().as_u16();
                    } else {
                        log_counts(false, lane, status, (None, None), started);
                        return refused(status, None);
                    }
                } else {
                    log_counts(false, lane, status, (None, None), started);
                    return refused(status, None);
                }
            } else {
                log_counts(false, lane, status, (None, None), started);
                return refused(status, None);
            }
        }
    }
    if !(200..300).contains(&status) {
        let code = gate_refusal_code(response.headers()).map(str::to_owned);
        log_counts(false, lane, status, (None, None), started);
        return refused(status, code.as_deref());
    }
    let rerouted = response
        .headers()
        .get("x-noevia-rerouted")
        .and_then(|v| v.to_str().ok())
        == Some("true");
    let remaining = max_wait.saturating_sub(started.elapsed());
    let bytes = match tokio::time::timeout(remaining, read_all(response)).await {
        Ok(Some(b)) => b,
        Ok(None) => return error_after_log(false, lane, 502, started),
        Err(_) => {
            log_counts(false, lane, 503, (None, None), started);
            return busy(30);
        }
    };
    drop(slot);
    let Ok(mut answer) = serde_json::from_slice::<Value>(&bytes) else {
        return error_after_log(false, lane, 502, started);
    };
    let usage = usage_of(&answer);
    scrub(&mut answer, &plan.requested);
    log_counts(false, lane, 200, usage, started);
    let mut reply = json_reply(StatusCode::OK, &answer);
    attach_effort_header(&mut reply, effort_header.as_deref());
    attach_rerouted_header(&mut reply, rerouted);
    reply
}

fn error_after_log(
    stream: bool,
    lane: crate::inference_queue::Lane,
    status: u16,
    started: Instant,
) -> Response<Body> {
    log_counts(stream, lane, status, (None, None), started);
    error(
        StatusCode::BAD_GATEWAY,
        "server_error",
        "upstream_error",
        "The model did not answer.",
    )
}

async fn read_all(mut response: reqwest::Response) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(c)) => {
                if out.len().saturating_add(c.len()) > MAX_REPLY {
                    return None;
                }
                out.extend_from_slice(&c);
            }
            Ok(None) => return Some(out),
            Err(_) => return None,
        }
    }
}

/// Longest a send to a caller that does not read may block before the stream is dropped.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest one SSE line (and so one buffered partial line) may be.
const MAX_LINE: usize = 1024 * 1024;

/// Sends `b` to the caller; `false` when the caller is gone or does not read within `limit`.
async fn emit(tx: &tokio::sync::mpsc::Sender<Bytes>, b: Bytes, limit: Duration) -> bool {
    matches!(tokio::time::timeout(limit, tx.send(b)).await, Ok(Ok(())))
}

/// The error event and the end of a stream that failed; every path out of the task goes through here or returns
/// because the caller left.
async fn finish_with(
    tx: &tokio::sync::mpsc::Sender<Bytes>,
    code: &str,
    message: &str,
    retry_after: Option<u64>,
) {
    let _ = emit(tx, error_event(code, message, retry_after), SEND_TIMEOUT).await;
    let _ = emit(tx, Bytes::from_static(b"data: [DONE]\n\n"), SEND_TIMEOUT).await;
}

/// A streaming answer: the 200 and a `: keep-alive` comment every keep-alive period go out at once, so the caller
/// does not time out while the request waits for a swap or the queue; then the engine's chunks follow, scrubbed.
/// Three clocks end it: `max_wait` (until the engine answers), `idle` (silence from the engine) and `total` (the
/// whole stream). The account slot and the gate's place are released on every exit: the task owns them.
#[allow(clippy::too_many_arguments)]
fn stream(
    app: &Arc<App>,
    gate: Arc<crate::model_maint::gate::Gate>,
    plan: Plan,
    allow_above_high: bool,
    can_retry_400: bool,
    effective_requested: Option<String>,
    effort_header: Option<String>,
    lane: crate::inference_queue::Lane,
    ticket: String,
    slot: Slot,
    started: Instant,
) -> Response<Body> {
    let keepalive = Duration::from_millis(app.config.gateway_keepalive_ms);
    let max_wait = Duration::from_secs(app.config.gateway_max_wait_s);
    let idle = Duration::from_secs(app.config.gateway_idle_s);
    let total = Duration::from_secs(app.config.gateway_total_s);
    let app_clone = Arc::clone(app);
    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(32);
    crate::egress::spawn_in_context(async move {
        let _slot = slot;
        let end = tokio::time::Instant::now() + total;
        let wait_end = tokio::time::Instant::now() + max_wait.min(total);
        let call = gate.chat_completions(plan.body.clone(), lane, &ticket);
        tokio::pin!(call);
        let mut tick = tokio::time::interval(keepalive);
        tick.tick().await;
        let response = loop {
            tokio::select! {
                r = &mut call => break r,
                _ = tick.tick() => {
                    // The caller left or does not read: dropping the call frees its place in the queue.
                    if !emit(&tx, Bytes::from_static(b": keep-alive\n\n"), SEND_TIMEOUT).await {
                        return;
                    }
                }
                _ = tokio::time::sleep_until(wait_end) => {
                    log_counts(true, lane, 503, (None, None), started);
                    finish_with(&tx, "model_busy", "The model is busy; try again shortly.", Some(30)).await;
                    return;
                }
            }
        };
        let response = match response {
            Ok(r) if can_retry_400 && r.status() == StatusCode::BAD_REQUEST => {
                if let Some(ref eff_req) = effective_requested {
                    let sniff_end =
                        wait_end.min(tokio::time::Instant::now() + Duration::from_secs(5));
                    let sniff = read_error_prefix(r);
                    tokio::pin!(sniff);
                    let err_prefix = loop {
                        tokio::select! {
                            bytes = &mut sniff => break bytes,
                            _ = tick.tick() => {
                                if !emit(&tx, Bytes::from_static(b": keep-alive\n\n"), SEND_TIMEOUT).await {
                                    return;
                                }
                            }
                            _ = tokio::time::sleep_until(sniff_end) => break Vec::new(),
                        }
                    };
                    if let Some(parsed_caps) =
                        chat_template_caps::reasoning_effort::EffortCaps::from_supported_levels_error(
                            &err_prefix,
                            eff_req,
                        )
                    {
                        let parsed_caps = app_clone
                            .gateway
                            .effort_caps
                            .merge_partial(plan.resolved_model.clone(), parsed_caps);
                        if let Ok(mut body_val) = serde_json::from_slice::<Value>(&plan.body) {
                            if let Some(rw) =
                                chat_template_caps::reasoning_effort::rewrite_chat_template_kwargs_effort(
                                    &mut body_val,
                                    &parsed_caps,
                                    allow_above_high,
                                )
                            {
                                eprintln!("[gateway] reasoning_effort_remapped model={} requested={} applied={}", plan.resolved_model, eff_req, rw.mapped.header_value());
                            }
                            if let Ok(retry_body) = serde_json::to_vec(&body_val) {
                                let retry_ticket = crate::inference_queue::new_ticket();
                                let retry_call =
                                    gate.chat_completions(retry_body, lane, &retry_ticket);
                                tokio::pin!(retry_call);
                                loop {
                                    tokio::select! {
                                        r2 = &mut retry_call => break r2,
                                        _ = tick.tick() => {
                                            if !emit(&tx, Bytes::from_static(b": keep-alive\n\n"), SEND_TIMEOUT).await {
                                                return;
                                            }
                                        }
                                        _ = tokio::time::sleep_until(wait_end) => {
                                            log_counts(true, lane, 503, (None, None), started);
                                            finish_with(&tx, "model_busy", "The model is busy; try again shortly.", Some(30)).await;
                                            return;
                                        }
                                    }
                                }
                            } else {
                                log_counts(true, lane, 400, (None, None), started);
                                finish_with(&tx, "upstream_error", "The model did not answer.", None).await;
                                return;
                            }
                        } else {
                            log_counts(true, lane, 400, (None, None), started);
                            finish_with(&tx, "upstream_error", "The model did not answer.", None).await;
                            return;
                        }
                    } else {
                        log_counts(true, lane, 400, (None, None), started);
                        finish_with(&tx, "upstream_error", "The model did not answer.", None).await;
                        return;
                    }
                } else {
                    Ok(r)
                }
            }
            other => other,
        };
        let mut response = match response {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                let status = r.status().as_u16();
                let gate_code = gate_refusal_code(r.headers()).map(str::to_owned);
                log_counts(true, lane, status, (None, None), started);
                if gate_code.as_deref() == Some("automated_load_denied") {
                    finish_with(
                        &tx,
                        "model_not_loaded",
                        "That model is not loaded right now. Use a loaded model, or a role.",
                        Some(30),
                    )
                    .await;
                    return;
                }
                match status {
                    429 | 503 => {
                        finish_with(
                            &tx,
                            "model_busy",
                            "The model is busy; try again shortly.",
                            Some(30),
                        )
                        .await;
                    }
                    401 | 403 => {
                        finish_with(
                            &tx,
                            "gateway_not_configured",
                            "The endpoint is not available right now.",
                            None,
                        )
                        .await;
                    }
                    _ => {
                        finish_with(&tx, "upstream_error", "The model did not answer.", None).await
                    }
                }
                return;
            }
            Err(_) => {
                log_counts(true, lane, 502, (None, None), started);
                finish_with(&tx, "upstream_error", "The model did not answer.", None).await;
                return;
            }
        };
        let mut pending: Vec<u8> = Vec::new();
        let mut usage = (None, None);
        let mut last = tokio::time::Instant::now();
        loop {
            let stop = (last + idle).min(end);
            let chunk = tokio::select! {
                c = response.chunk() => c,
                // Quiet while the model thinks: keep the caller's connection alive.
                _ = tick.tick() => {
                    if !emit(&tx, Bytes::from_static(b": keep-alive\n\n"), SEND_TIMEOUT).await {
                        return;
                    }
                    continue;
                }
                _ = tokio::time::sleep_until(stop) => {
                    log_counts(true, lane, 504, usage, started);
                    finish_with(&tx, "upstream_timeout", "The model stopped answering.", None).await;
                    return;
                }
            };
            match chunk {
                Ok(Some(c)) => {
                    last = tokio::time::Instant::now();
                    pending.extend_from_slice(&c);
                    while let Some(at) = pending.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = pending.drain(..=at).collect();
                        let text = String::from_utf8_lossy(&line);
                        let text = text.trim_end_matches(['\r', '\n']);
                        if let Some(data) = text.strip_prefix("data:") {
                            if let Ok(v) = serde_json::from_str::<Value>(data.trim_start()) {
                                let u = usage_of(&v);
                                if u.0.is_some() || u.1.is_some() {
                                    usage = u;
                                }
                            }
                        }
                        if let Some(out) = scrub_line(text, &plan.requested) {
                            if !emit(&tx, Bytes::from(format!("{out}\n")), SEND_TIMEOUT).await {
                                return;
                            }
                        }
                    }
                    if pending.len() > MAX_LINE {
                        log_counts(true, lane, 502, usage, started);
                        finish_with(&tx, "upstream_error", "The model did not answer.", None).await;
                        return;
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    log_counts(true, lane, 502, usage, started);
                    finish_with(&tx, "upstream_error", "The model stopped answering.", None).await;
                    return;
                }
            }
        }
        log_counts(true, lane, 200, usage, started);
    });
    let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|b| (Ok::<Bytes, std::io::Error>(b), rx))
    }));
    let mut res = Response::new(body);
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    attach_effort_header(&mut res, effort_header.as_deref());
    res
}

fn error_event(code: &str, message: &str, retry_after: Option<u64>) -> Bytes {
    let mut e = json!({"message": message, "type": "server_error", "code": code});
    if let (Some(n), Some(o)) = (retry_after, e.as_object_mut()) {
        o.insert("retry_after".into(), json!(n));
    }
    Bytes::from(format!("data: {}\n\n", json!({ "error": e })))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;
    use crate::gateway::Catalog;

    fn roles() -> JValue {
        JValue::Obj(vec![
            ("fast".into(), JValue::from("qa-fast-real")),
            ("smart".into(), JValue::from("qa-smart-real")),
            ("code".into(), JValue::from("")),
        ])
    }

    fn body(v: Value) -> Vec<u8> {
        serde_json::to_vec(&v).unwrap()
    }

    #[test]
    fn auto_and_roles_resolve_to_the_configured_model_only() {
        let r = roles();
        assert_eq!(resolve(&r, "auto").as_deref(), Some("qa-smart-real"));
        assert_eq!(resolve(&r, "fast").as_deref(), Some("qa-fast-real"));
        assert_eq!(resolve(&r, "code"), None);
        assert_eq!(resolve(&r, "creative"), None);
        // A real model name is not an id (the full list comes later).
        assert_eq!(resolve(&r, "qa-fast-real"), None);
        assert_eq!(resolve(&JValue::Obj(vec![]), "auto"), None);
    }

    #[test]
    fn the_body_is_allow_listed_and_the_model_is_swapped() {
        let p = plan(
            &roles(),
            &Catalog::default(),
            &body(json!({
                "model": "auto", "messages": [{"role": "user", "content": "hi"}],
                "user": "someone", "x-evil": 1, "temperature": 0.2, "stream": true,
                "tools": [{"type": "function", "function": {"name": "f"}}],
                "chat_template_kwargs": {"enable_thinking": true, "evil_kwarg": "x"}, "n": 1
            })),
        )
        .unwrap();
        assert_eq!(p.requested, "auto");
        assert!(p.stream);
        let sent: Value = serde_json::from_slice(&p.body).unwrap();
        assert_eq!(sent["model"], "qa-smart-real");
        assert_eq!(sent["temperature"], 0.2);
        assert!(sent["tools"].is_array());
        assert_eq!(
            sent["chat_template_kwargs"],
            json!({"enable_thinking": true})
        );
        for dropped in ["user", "x-evil", "n"] {
            assert!(sent.get(dropped).is_none(), "{dropped}");
        }
    }

    #[test]
    fn bad_requests_are_refused_before_the_gate() {
        let m = json!([{"role": "user", "content": "x"}]);
        let status = |v: Value| {
            plan(&roles(), &Catalog::default(), &body(v))
                .unwrap_err()
                .status()
                .as_u16()
        };
        assert_eq!(status(json!({"messages": m})), 400);
        assert_eq!(status(json!({"model": "auto"})), 400);
        assert_eq!(status(json!({"model": "auto", "messages": []})), 400);
        assert_eq!(status(json!({"model": "auto", "messages": m, "n": 2})), 400);
        assert_eq!(status(json!({"model": "nope", "messages": m})), 404);
        assert_eq!(
            plan(&roles(), &Catalog::default(), b"[1]")
                .unwrap_err()
                .status()
                .as_u16(),
            400
        );
        assert_eq!(
            plan(&roles(), &Catalog::default(), b"not json")
                .unwrap_err()
                .status()
                .as_u16(),
            400
        );
        let big = vec![b' '; MAX_BODY + 1];
        assert_eq!(
            plan(&roles(), &Catalog::default(), &big)
                .unwrap_err()
                .status()
                .as_u16(),
            413
        );
    }

    #[test]
    fn an_answer_shows_the_callers_model_and_no_hidden_reasoning_or_timings() {
        let mut v = json!({
            "model": "qa-smart-real", "system_fingerprint": "b1", "timings": {"cache_n": 1},
            "choices": [{"message": {"content": "ok", "reasoning_content": "hmm"}}],
            "usage": {"prompt_tokens": 3, "completion_tokens": 2}
        });
        scrub(&mut v, "auto");
        assert_eq!(v["model"], "auto");
        assert!(v.get("timings").is_none() && v.get("system_fingerprint").is_none());
        assert!(v["choices"][0]["message"]
            .get("reasoning_content")
            .is_none());
        assert_eq!(usage_of(&v), (Some(3), Some(2)));
        let line = scrub_line(
            r#"data: {"model":"qa-smart-real","choices":[{"delta":{"reasoning_content":"x","content":"a"}}]}"#,
            "fast",
        )
        .unwrap();
        assert!(line.starts_with("data: "));
        assert!(!line.contains("qa-smart-real") && !line.contains("reasoning_content"));
        assert!(line.contains(r#""model":"fast""#) && line.contains(r#""content":"a""#));
        assert_eq!(
            scrub_line("data: [DONE]", "x").as_deref(),
            Some("data: [DONE]")
        );
        assert_eq!(
            scrub_line(": keep-alive", "x").as_deref(),
            Some(": keep-alive")
        );
        assert_eq!(scrub_line("", "x").as_deref(), Some(""));
        // The engine's own words never pass: broken data, other SSE fields, error objects.
        assert_eq!(scrub_line("data: {broken qa-engine-secret", "x"), None);
        assert_eq!(scrub_line("event: error", "x"), None);
        assert_eq!(scrub_line("id: 7", "x"), None);
        let e = scrub_line(
            r#"data: {"error":{"message":"qa-engine-secret","code":"x"}}"#,
            "x",
        )
        .unwrap();
        assert!(
            !e.contains("qa-engine-secret") && e.contains("upstream_error"),
            "{e}"
        );
    }

    #[test]
    fn an_account_has_a_cap_and_gives_its_slot_back() {
        let live = Arc::new(Live::default());
        let a = acquire(&live, "qa-acct-1", 2).unwrap();
        let b = acquire(&live, "qa-acct-1", 2).unwrap();
        assert!(acquire(&live, "qa-acct-1", 2).is_none());
        assert!(acquire(&live, "qa-acct-2", 2).is_some());
        drop(a);
        let c = acquire(&live, "qa-acct-1", 2).unwrap();
        assert!(acquire(&live, "qa-acct-1", 2).is_none());
        drop((b, c));
        assert!(acquire(&live, "qa-acct-1", 1).is_some());
    }

    #[test]
    fn only_inline_media_is_accepted() {
        let ok = json!([{"role":"user","content":[
            {"type":"text","text":"see https://example.com/x.png"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}},
            {"type":"input_audio","input_audio":{"data":"AAAA","format":"wav"}}]}]);
        assert!(media_is_inline(&ok));
        for bad_url in [
            "http://10.0.0.5/secret",
            "https://qa.example/x.png",
            "file:///etc/passwd",
            "ftp://x",
            "//x",
            " HTTP://x",
        ] {
            for shape in [
                json!([{"role":"user","content":[{"type":"image_url","image_url":{"url": bad_url}}]}]),
                json!([{"role":"user","content":[{"type":"audio_url","audio_url": bad_url}]}]),
                json!([{"role":"user","content":[{"type":"video_url","video_url":{"url": bad_url}}]}]),
                json!([{"role":"user","content":[{"type":"file","file":{"file_url": bad_url}}]}]),
            ] {
                assert!(!media_is_inline(&shape), "{shape}");
                let e = plan(
                    &roles(),
                    &Catalog::default(),
                    &body(json!({"model":"auto","messages": shape})),
                )
                .unwrap_err();
                assert_eq!(e.status().as_u16(), 400);
            }
        }
    }

    #[tokio::test]
    async fn a_caller_that_does_not_read_is_dropped_after_the_limit() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(1);
        assert!(emit(&tx, Bytes::from_static(b"a"), Duration::from_millis(20)).await);
        // The channel is full and nobody reads: the send gives up instead of blocking the task.
        assert!(!emit(&tx, Bytes::from_static(b"b"), Duration::from_millis(20)).await);
        rx.close();
        assert!(!emit(&tx, Bytes::from_static(b"c"), Duration::from_millis(20)).await);
    }

    #[test]
    fn a_local_id_pins_that_model_and_a_provider_id_is_taken_apart_strictly() {
        let catalog = Catalog {
            served: vec!["qa-local-a".to_owned()],
            providers: vec![("qa-row".into(), "qa-vendor/m-1".into())],
            providers_allowed: true,
            ..Default::default()
        };
        let m = json!([{"role":"user","content":"x"}]);
        let go = |model: &str| {
            plan(
                &roles(),
                &catalog,
                &body(json!({"model": model, "messages": m})),
            )
        };
        let p = go("local:qa-local-a").unwrap();
        let sent: Value = serde_json::from_slice(&p.body).unwrap();
        assert_eq!(sent["model"], "qa-local-a");
        assert_eq!(p.requested, "local:qa-local-a");
        assert_eq!(p.pinned.as_deref(), Some("qa-local-a"));
        // A role is not a pin.
        assert!(go("fast").unwrap().pinned.is_none());
        // Not served: 404, whether or not the bare name exists.
        assert_eq!(go("local:qa-missing").unwrap_err().status().as_u16(), 404);
        assert_eq!(go("qa-local-a").unwrap_err().status().as_u16(), 404);
        // Full inference token: listed provider id -> 501, valid unlisted -> 404, malformed -> 400.
        assert_eq!(
            go("provider:qa-row/qa-vendor/m-1")
                .unwrap_err()
                .status()
                .as_u16(),
            501
        );
        for unknown in ["provider:qa-row/unknown", "provider:other/qa-vendor/m-1"] {
            assert_eq!(go(unknown).unwrap_err().status().as_u16(), 404, "{unknown}");
        }
        for bad in [
            "provider:",
            "provider:qa-row",
            "provider:qa-row/",
            "provider:/m",
            "provider:qa-row/../x",
            "provider:qa-row/http://x",
            "provider:qa row/m",
        ] {
            assert_eq!(go(bad).unwrap_err().status().as_u16(), 400, "{bad}");
        }
        // Local-only token (providers_allowed = false): every provider:* id is hidden as 404 model_not_found.
        let local_catalog = Catalog {
            served: vec!["qa-local-a".to_owned()],
            providers: Vec::new(),
            providers_allowed: false,
            embed: false,
        };
        for hidden in [
            "provider:qa-row/qa-vendor/m-1",
            "provider:none/none",
            "provider:",
            "provider:../x/y",
        ] {
            assert_eq!(
                plan(
                    &roles(),
                    &local_catalog,
                    &body(json!({"model": hidden, "messages": m})),
                )
                .unwrap_err()
                .status()
                .as_u16(),
                404,
                "{hidden}"
            );
        }
    }

    #[test]
    fn role_or_auto_resolving_to_provider_id_is_rejected_before_outbound() {
        let provider_roles = JValue::Obj(
            [
                ("smart".to_owned(), JValue::from("provider:qa-row/qa-model")),
                (
                    "fast".to_owned(),
                    JValue::from("  PROVIDER:qa-row/vendor/model  "),
                ),
                ("code".to_owned(), JValue::from("provider:unlisted/m")),
                ("creative".to_owned(), JValue::from("provider:bad id/m")),
                ("vision".to_owned(), JValue::from("qa-local-vision")),
            ]
            .into_iter()
            .collect(),
        );
        let m = json!([{"role":"user","content":"x"}]);
        let local_catalog = Catalog {
            served: vec!["qa-local-a".to_owned()],
            providers: Vec::new(),
            providers_allowed: false,
            embed: false,
        };
        for target in [
            "smart",
            "auto",
            "fast",
            "code",
            "creative",
            "PROVIDER:qa-row/qa-model",
            " provider:qa-row/qa-model",
            "provider:qa-row/qa-model ",
            "provider: qa-row/qa-model",
            "provider:qa-row/vendor/model",
        ] {
            let err = plan(
                &provider_roles,
                &local_catalog,
                &body(json!({"model": target, "messages": m})),
            )
            .unwrap_err();
            assert_eq!(err.status().as_u16(), 404, "{target}");
        }
        // Local role still succeeds.
        assert!(plan(
            &provider_roles,
            &local_catalog,
            &body(json!({"model": "vision", "messages": m})),
        )
        .is_ok());

        // Full inference token also never forwards provider:* to gate.chat_completions.
        let full_catalog = Catalog {
            served: vec!["qa-local-a".to_owned()],
            providers: vec![
                ("qa-row".into(), "qa-model".into()),
                ("qa-row".into(), "vendor/model".into()),
            ],
            providers_allowed: true,
            embed: false,
        };
        for (target, want) in [
            ("smart", 501),
            ("auto", 501),
            ("fast", 501),
            ("code", 404),
            ("creative", 400),
        ] {
            let err = plan(
                &provider_roles,
                &full_catalog,
                &body(json!({"model": target, "messages": m})),
            )
            .unwrap_err();
            assert_eq!(err.status().as_u16(), want, "{target}");
        }
    }

    #[test]
    fn chat_template_kwargs_forwards_only_allowlisted_typed_keys() {
        let m = json!([{"role":"user","content":"x"}]);
        let run = |extra: Value| -> Value {
            let mut req = json!({"model": "smart", "messages": m});
            if let Some(obj) = extra.as_object() {
                for (k, v) in obj {
                    req[k] = v.clone();
                }
            }
            let cat = Catalog {
                served: vec!["qa-local-a".to_owned()],
                providers: Vec::new(),
                providers_allowed: false,
                embed: false,
            };
            let p = plan(&roles(), &cat, &body(req)).unwrap();
            serde_json::from_slice(&p.body).unwrap()
        };

        // Valid boolean enable_thinking + valid reasoning_effort survive; unknown & nested junk are dropped.
        let sent = run(json!({
            "chat_template_kwargs": {
                "enable_thinking": false,
                "reasoning_effort": "low",
                "add_generation_prompt": true,
                "nested": {"enable_thinking": true, "arr": [1, 2]},
                "prompt": "inject"
            }
        }));
        assert_eq!(
            sent["chat_template_kwargs"],
            json!({"enable_thinking": false, "reasoning_effort": "low"})
        );

        // enable_thinking: true also forwards cleanly.
        let sent_on = run(json!({"chat_template_kwargs": {"enable_thinking": true}}));
        assert_eq!(
            sent_on["chat_template_kwargs"],
            json!({"enable_thinking": true})
        );

        // Wrong types, invalid enum values, unknown keys, and non-objects are dropped completely (no empty object).
        for junk in [
            json!({"enable_thinking": "false"}),
            json!({"enable_thinking": 0}),
            json!({"enable_thinking": null}),
            json!({"reasoning_effort": "HIGH"}),
            json!({"reasoning_effort": "unlimited"}),
            json!({"reasoning_effort": {"level": "low"}}),
            json!({"unknown_key": true, "nested": {"x": 1}}),
            json!({}),
            json!(["enable_thinking"]),
            json!("enable_thinking=false"),
            json!(null),
            json!(42),
        ] {
            let sent_junk = run(json!({"chat_template_kwargs": junk}));
            assert!(
                sent_junk.get("chat_template_kwargs").is_none(),
                "expected chat_template_kwargs to be omitted for junk={junk}, got {sent_junk}"
            );
        }
    }

    #[tokio::test]
    async fn fetch_effort_caps_respects_short_budget_and_skips_negcache_when_unloaded() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::AsyncWriteExt;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let hc = Arc::clone(&hits_srv);
                tokio::spawn(async move {
                    hc.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    let _ = s
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        )
                        .await;
                });
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let router_url = format!("http://{addr}");
        let config = crate::config::Config::from_lookup(|key| match key {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(dir.path().to_string_lossy().into_owned()),
            "NOEVIA_START_ID" => Some("11111111111111111111111111111111".into()),
            "PUBLIC_ORIGIN" => Some("https://noevia.example.test".into()),
            "MODEL_MANAGER_KIND" => Some("llamacpp".into()),
            "MODEL_MANAGER_BASE_URL" => Some(router_url.clone()),
            _ => None,
        })
        .unwrap();
        let app = crate::App::new(config);
        assert!(
            app.config.maint.router.is_some(),
            "maint.router must be configured so /props probe reaches the mock"
        );
        // Unloaded model must return None without inserting a negative cache entry or hitting mock.
        let empty = std::collections::HashSet::new();
        assert!(
            fetch_effort_caps(&app, "qa-model", Some(&empty), Duration::from_millis(200))
                .await
                .is_none()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(
            app.gateway.effort_caps.lookup("qa-model"),
            chat_template_caps::reasoning_effort::CacheLookup::Miss
        );
        // Loaded model with slow /props must hit mock once and return within the 80ms budget (kills N8).
        let mut loaded = std::collections::HashSet::new();
        loaded.insert("qa-model".to_owned());
        let t0 = Instant::now();
        assert!(
            fetch_effort_caps(&app, "qa-model", Some(&loaded), Duration::from_millis(80))
                .await
                .is_none()
        );
        assert!(
            t0.elapsed() < Duration::from_millis(300),
            "probe exceeded short budget: {:?}",
            t0.elapsed()
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "expected slow /props mock to be hit exactly once"
        );
        assert_eq!(
            app.gateway.effort_caps.lookup("qa-model"),
            chat_template_caps::reasoning_effort::CacheLookup::NegativeHit
        );
    }
}
