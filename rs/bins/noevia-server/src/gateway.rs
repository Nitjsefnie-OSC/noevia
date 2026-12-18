//! The inbound OpenAI-compatible gateway (`/v1/*`), so n8n, Hermes, T3 and scripts can use Noevia as
//! their one model endpoint (plan: noevia-gateway.md, step B). Behind `NOEVIA_GATEWAY=1` (strict 0/1,
//! default off): off, `/v1/*` is not this front's and nothing here runs.
//!
//! What this step does: the bearer check (a service token with the `inference` scope, L8's
//! `verify_service_bearer`), OpenAI-shaped errors, a per-token request rate limit, and `GET /v1/models`
//! (the account's configured roles and `auto`; never a model name, file, path or machine). Chat
//! completions and embeddings are answered by gateway_chat.rs and gateway_embed.rs.
//!
//! The token's account is the account whose roles are listed. No request body is read or logged here.
//!
//! Key rules (verify_service_bearer): the header may carry the token with or without the `Bearer ` prefix
//! (a bare `Authorization: nvs_...` works); missing, malformed, unknown, revoked-grant and disabled-account
//! tokens all return the exact same 401 body and headers (403 is only for a live token that lacks the scope
//! or is expired).
//! `/v1/models` has no `auto` entry when the account has no role configured (an empty list).

use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, Response, StatusCode};
use js_json::JValue;
use serde_json::json;
use server_auth::service::{verify_service_bearer, Scope, ServiceTokenDenied, ServiceTokenInfo};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The switch (strict: unset, empty or `0` is off, `1` is on, anything else refuses startup).
pub const SWITCH: &str = "NOEVIA_GATEWAY";
/// Requests a minute one token may make (default [`DEFAULT_RPM`]).
pub const RPM: &str = "NOEVIA_GATEWAY_RPM";
pub const DEFAULT_RPM: u32 = 120;

/// The chat roles a request may name as a model, in the order the app lists them.
const ROLES: [&str; 5] = ["fast", "smart", "code", "creative", "vision"];

pub fn parse_switch(raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{SWITCH} must be unset, 0 or 1")),
    }
}

pub fn parse_rpm(raw: Option<&str>) -> Result<u32, String> {
    match raw.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(DEFAULT_RPM),
        Some(v) => v
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=100_000).contains(n))
            .ok_or_else(|| format!("{RPM} must be a number from 1 to 100000")),
    }
}

/// Whether this front answers `path` as the gateway.
pub fn owns(app: &App, path: &str) -> bool {
    app.config.gateway && (path == "/v1" || path.starts_with("/v1/"))
}

/// An OpenAI-shaped error: `{"error":{"message","type","code"}}`.
pub(crate) fn error(status: StatusCode, kind: &str, code: &str, message: &str) -> Response<Body> {
    reply::json(
        status,
        &json!({"error": {"message": message, "type": kind, "code": code}}),
        true,
    )
}

fn denied(why: ServiceTokenDenied) -> Response<Body> {
    match why {
        ServiceTokenDenied::Missing | ServiceTokenDenied::Invalid | ServiceTokenDenied::Revoked => {
            error(
                StatusCode::UNAUTHORIZED,
                "invalid_request_error",
                "invalid_api_key",
                "Invalid or missing API key.",
            )
        }
        ServiceTokenDenied::WrongScope | ServiceTokenDenied::Expired => error(
            StatusCode::FORBIDDEN,
            "permission_error",
            "permission_denied",
            "This key may not use the inference endpoint.",
        ),
        ServiceTokenDenied::Unavailable => unavailable(),
    }
}

pub(crate) fn unavailable() -> Response<Body> {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "server_error",
        "service_unavailable",
        "The endpoint is not available right now.",
    )
}

/// The most tokens whose windows are kept at once. A token seen when the table is full and nothing has
/// expired is refused (429) until a window ends: the table never grows past this, and a lookup is one hash.
const MAX_TOKENS: usize = 4096;
const WINDOW_MS: i64 = 60_000;
/// Expired windows are swept at most this often, only when the table is full.
const SWEEP_MS: i64 = 1_000;

/// The per-token request counts: fixed one-minute windows.
#[derive(Default)]
struct Windows {
    map: HashMap<String, (i64, u32)>,
    last_sweep: i64,
}

/// The gateway's counters, one set per running front: per-token and per-account windows, and the requests each
/// account has running.
#[derive(Default)]
pub struct State {
    tokens: Mutex<Windows>,
    accounts: Mutex<Windows>,
    pub live: Arc<crate::gateway_chat::Live>,
    pub effort_caps: chat_template_caps::reasoning_effort::EffortCapsCache,
}

/// `Ok` when `token` may make a request at `now_ms`; `Err(seconds)` to wait otherwise (its rate is spent, or the
/// table is full of live windows and this token has none yet).
fn take(w: &mut Windows, token: &str, rpm: u32, now_ms: i64) -> Result<(), u64> {
    if !w.map.contains_key(token) && w.map.len() >= MAX_TOKENS {
        if now_ms.saturating_sub(w.last_sweep) >= SWEEP_MS || now_ms < w.last_sweep {
            w.last_sweep = now_ms;
            w.map
                .retain(|_, (start, _)| now_ms.saturating_sub(*start) < WINDOW_MS);
        }
        if w.map.len() >= MAX_TOKENS {
            return Err(60);
        }
    }
    let entry = w.map.entry(token.to_owned()).or_insert((now_ms, 0));
    if now_ms.saturating_sub(entry.0) >= WINDOW_MS || now_ms < entry.0 {
        *entry = (now_ms, 0);
    }
    if entry.1 >= rpm {
        let left = WINDOW_MS.saturating_sub(now_ms.saturating_sub(entry.0));
        return Err(u64::try_from(left.saturating_add(999) / 1000).unwrap_or(60));
    }
    entry.1 = entry.1.saturating_add(1);
    Ok(())
}

fn too_many(retry_after: u64) -> Response<Body> {
    let mut res = error(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limit_error",
        "rate_limit_exceeded",
        "Too many requests for this key. Retry after the time in `Retry-After`.",
    );
    if let Ok(v) = HeaderValue::from_str(&retry_after.to_string()) {
        res.headers_mut().insert(header::RETRY_AFTER, v);
    }
    res
}

/// Checks the bearer: the token is looked up on a reader connection and takes the writer only to stamp its use.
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
        verify_service_bearer(
            &store,
            &writer,
            &bearer,
            Scope::Inference,
            identity::now_ms(),
        )
    })
    .await
    .unwrap_or(Err(ServiceTokenDenied::Unavailable))
}

/// What a caller may name besides the roles: the served local models and, for a full `inference` token only, the
/// models of the account's connected cloud providers. Built for each request from what is installed and connected
/// then, never kept.
#[derive(Debug, Default, Clone)]
pub struct Catalog {
    /// Names of the served local chat models (an id is `local:<name>`).
    pub served: Vec<String>,
    /// `(row id, model id)` of connected providers' chat models (an id is `provider:<row>/<model>`).
    pub providers: Vec<(String, String)>,
    /// Whether the token's scope permits provider models (`Scope::Inference`, not `inference:local`).
    pub providers_allowed: bool,
    /// An embedding model is configured and answering: the `embed` id is listed.
    pub embed: bool,
}

/// Whether `name` is safe to publish as an id: a plain model name, not a path, file name or odd text.
pub fn public_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 120
        && !name.contains(['/', '\\'])
        && !name.to_ascii_lowercase().ends_with(".gguf")
        && !name.chars().any(|c| c.is_control())
}

fn row_id_ok(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id != "."
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Reads the catalogue for `info`'s account. Local chat models come from `auto_roles_routes::read_published`
/// (native engine listing when `NOEVIA_RUST_AUTO_ROLES_NATIVE=1`, or demand-refreshed snapshot otherwise);
/// a `provider` entry comes only from the status cache, for a full `inference` token and only when the
/// providers flag is on; the front's own engine row is never one.
pub async fn catalog(app: &Arc<App>, info: &ServiceTokenInfo) -> Catalog {
    catalog_inner(app, info, true).await
}

async fn catalog_inner(app: &Arc<App>, info: &ServiceTokenInfo, need_local: bool) -> Catalog {
    let mut out = Catalog::default();
    let Some(data) = app.config.data_dir.clone() else {
        return out;
    };
    out.embed = crate::chat_framing_suggest_native::embedding_ready(app).await;
    let local = if need_local {
        crate::auto_roles_routes::read_published(app, &data)
            .await
            .catalogue
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    out.served = local
        .into_iter()
        .filter(|n| public_name_ok(n))
        // Embedders and rerankers are not chat models: they appear only under their own endpoints.
        .filter(|n| {
            crate::model_header_kind::cached_row_kind(n).is_none_or(|k| k.as_str() == "chat")
        })
        .collect();
    out.served.sort();
    out.served.dedup();
    out.providers_allowed = info.scopes.contains(&Scope::Inference);
    #[cfg(feature = "rust-storage-reads")]
    if out.providers_allowed && app.config.ai_providers {
        out.providers = cached_provider_models(app, data, &info.user_id).await;
    }
    out
}

/// A provider-supplied model id is published only when it is plain: `[A-Za-z0-9._:/-]`, at most 128, and nothing that
/// reads as a URL or a path (`://`, `//`, a leading `/`, `..`).
pub fn provider_model_ok(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 128
        && m.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
        && !m.starts_with('/')
        && !m.contains("//")
        && !m.contains("..")
}

/// A provider row id as it may appear in a public id.
pub fn row_id_public_ok(id: &str) -> bool {
    row_id_ok(id)
}

/// Strips a leading `provider:` prefix (ASCII case-insensitive, after trimming surrounding whitespace).
pub(crate) fn strip_provider_prefix(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    let prefix = trimmed.get(..9)?;
    if prefix.eq_ignore_ascii_case("provider:") {
        trimmed.get(9..)
    } else {
        None
    }
}

/// Whether `s` names a provider model (`provider:` prefix, ASCII case-insensitive, after trim).
pub(crate) fn is_provider_ref(s: &str) -> bool {
    strip_provider_prefix(s).is_some()
}

/// `provider:<row>/<model>` taken apart strictly (the part after `provider:`): both halves must pass their checks.
pub fn parse_provider_id(rest: &str) -> Option<(&str, &str)> {
    let (row, model) = rest.split_once('/')?;
    (row_id_ok(row) && provider_model_ok(model)).then_some((row, model))
}

/// The chat models of one provider row's CACHED status: ready, chat kind, not failed, plain ids.
#[cfg(feature = "rust-storage-reads")]
pub fn models_of(
    row_id: &str,
    status: &crate::provider_status::CachedStatus,
) -> Vec<(String, String)> {
    if status.status != "ready" {
        return Vec::new();
    }
    status
        .models
        .iter()
        .filter(|m| m.kind == "chat" && m.failed_reason.is_none() && provider_model_ok(&m.id))
        .map(|m| (row_id.to_owned(), m.id.clone()))
        .collect()
}

/// Provider models from what the front already knows: the account's rows and the status cache. It NEVER probes a
/// provider; a row that has no cached status is simply not listed (the app's own providers page fills the cache).
#[cfg(feature = "rust-storage-reads")]
async fn cached_provider_models(
    app: &Arc<App>,
    data: std::path::PathBuf,
    user: &str,
) -> Vec<(String, String)> {
    let app = Arc::clone(app);
    let user = user.to_owned();
    tokio::task::spawn_blocking(move || {
        let dep = crate::provider_routes::deployment();
        let mut out = Vec::new();
        for row in crate::provider_routes::view(&data, &user, None, &dep) {
            let id = row.raw.get("id").as_str().unwrap_or("").to_owned();
            if id == dep.id || !row_id_ok(&id) || crate::provider_routes::is_sign_in_row(&row.raw) {
                continue;
            }
            if !server_reasoning_settings::read::is_provider_enabled(
                &row.raw,
                app.config.ai_providers,
            ) {
                continue;
            }
            let owner = if crate::provider_routes::is_shared(&row) {
                None
            } else {
                Some(user.as_str())
            };
            if let Some(cached) = app.provider_status.get(owner, &id) {
                out.extend(models_of(&id, &cached));
            }
        }
        out
    })
    .await
    .unwrap_or_default()
}

/// `GET /v1/models`: `auto`, every role the account has configured, every served local model and (full token only)
/// every connected provider model. Each entry says what it can do; none names a file, a path, a machine, a key or a
/// provider's address.
pub fn models_body(roles: &JValue, catalog: &Catalog) -> serde_json::Value {
    let configured: Vec<&str> = ROLES
        .iter()
        .copied()
        .filter(|r| {
            roles.get(r).as_str().is_some_and(|m| {
                !m.trim().is_empty() && (catalog.providers_allowed || !is_provider_ref(m))
            })
        })
        .collect();
    let entry = |id: &str, capabilities: &[&str]| {
        json!({
            "id": id,
            "object": "model",
            "created": 0,
            "owned_by": "noevia",
            "noevia": {"kind": "role", "capabilities": capabilities},
        })
    };
    let mut data = Vec::new();
    let auto_visible = !configured.is_empty()
        && crate::gateway_chat::resolve(roles, "auto")
            .is_none_or(|m| catalog.providers_allowed || !is_provider_ref(&m));
    if auto_visible {
        data.push(entry("auto", &["chat", "tools", "streaming"]));
    }
    for role in configured {
        let capabilities: &[&str] = if role == "vision" {
            &["chat", "vision", "streaming"]
        } else {
            &["chat", "tools", "streaming"]
        };
        data.push(entry(role, capabilities));
    }
    if catalog.embed {
        data.push(json!({
            "id": "embed",
            "object": "model",
            "created": 0,
            "owned_by": "noevia",
            "noevia": {"kind": "role", "capabilities": ["embeddings"]},
        }));
    }
    for name in &catalog.served {
        data.push(json!({
            "id": format!("local:{name}"),
            "object": "model",
            "created": 0,
            "owned_by": "noevia",
            "noevia": {"kind": "local", "capabilities": ["chat", "tools", "streaming"]},
        }));
    }
    for (row, model) in &catalog.providers {
        data.push(json!({
            "id": format!("provider:{row}/{model}"),
            "object": "model",
            "created": 0,
            "owned_by": "provider",
            "noevia": {"kind": "provider", "capabilities": ["chat", "streaming"]},
        }));
    }
    json!({"object": "list", "data": data})
}

async fn roles_of(app: &Arc<App>, info: &ServiceTokenInfo) -> Option<JValue> {
    let data = app.config.data_dir.clone()?;
    let user = info.user_id.clone();
    tokio::task::spawn_blocking(move || {
        let dir = server_projects::store::user_dir(&data, &user).ok()?;
        Some(crate::auto_roles_routes::read_effective_roles(&dir))
    })
    .await
    .ok()
    .flatten()
}

fn not_found(what: &str) -> Response<Body> {
    error(
        StatusCode::NOT_FOUND,
        "invalid_request_error",
        "not_found",
        &format!("{what} is not an endpoint of this server."),
    )
}

fn method_not_allowed(allow: &'static str) -> Response<Body> {
    let mut res = error(
        StatusCode::METHOD_NOT_ALLOWED,
        "invalid_request_error",
        "method_not_allowed",
        "This method is not allowed here.",
    );
    res.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    res
}

/// The `Authorization` header's text (empty when there is none or it is not text).
pub fn bearer_of(req: &Request<Body>) -> String {
    req.headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

/// Whether this request carries a body the gateway reads (only the chat call does).
pub fn wants_body(method: &Method, path: &str) -> bool {
    *method == Method::POST
        && matches!(
            path.trim_end_matches('/'),
            "/v1/chat/completions" | "/v1/embeddings" | "/v1/diary-bridge/lease"
        )
}

/// A request body past the cap.
pub fn too_large() -> Response<Body> {
    error(
        StatusCode::PAYLOAD_TOO_LARGE,
        "invalid_request_error",
        "request_too_large",
        "The request body is too large.",
    )
}

/// The chat limits of a gateway that is on: `(max wait s, keep-alive ms, streams per account, account RPM)`.
pub const DEFAULT_MAX_WAIT_S: u64 = 300;
pub const DEFAULT_KEEPALIVE_MS: u64 = 10_000;
pub const DEFAULT_STREAMS: u32 = 4;
pub const DEFAULT_ACCOUNT_RPM: u32 = 60;

pub fn default_chat_limits() -> (u64, u64, u32, u32) {
    (
        DEFAULT_MAX_WAIT_S,
        DEFAULT_KEEPALIVE_MS,
        DEFAULT_STREAMS,
        DEFAULT_ACCOUNT_RPM,
    )
}

/// `NOEVIA_GATEWAY_TOTAL_S` (a whole stream, 1..=7200, default 1800) and `NOEVIA_GATEWAY_IDLE_S` (silence from the
/// engine, 1..=3600, default 120).
pub fn parse_deadlines(get: &impl Fn(&str) -> Option<String>) -> Result<(u64, u64), String> {
    Ok((
        bounded(get, "NOEVIA_GATEWAY_TOTAL_S", 1800, 1, 7200)?,
        bounded(get, "NOEVIA_GATEWAY_IDLE_S", 120, 1, 3600)?,
    ))
}

fn bounded<T: std::str::FromStr + PartialOrd + Copy>(
    get: &impl Fn(&str) -> Option<String>,
    name: &str,
    default: T,
    lo: T,
    hi: T,
) -> Result<T, String> {
    match get(name)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        None => Ok(default),
        Some(v) => v
            .parse::<T>()
            .ok()
            .filter(|n| *n >= lo && *n <= hi)
            .ok_or_else(|| format!("{name} must be a whole number in its allowed range")),
    }
}

/// Reads the chat limits (only when the gateway is on): `NOEVIA_GATEWAY_MAX_WAIT_S` 1..=3600,
/// `NOEVIA_GATEWAY_KEEPALIVE_MS` 1000..=60000, `NOEVIA_GATEWAY_STREAMS` 1..=64, `NOEVIA_GATEWAY_ACCOUNT_RPM` 1..=100000.
pub fn parse_chat_limits(
    get: &impl Fn(&str) -> Option<String>,
) -> Result<(u64, u64, u32, u32), String> {
    Ok((
        bounded(
            get,
            "NOEVIA_GATEWAY_MAX_WAIT_S",
            DEFAULT_MAX_WAIT_S,
            1,
            3600,
        )?,
        bounded(
            get,
            "NOEVIA_GATEWAY_KEEPALIVE_MS",
            DEFAULT_KEEPALIVE_MS,
            1000,
            60_000,
        )?,
        bounded(get, "NOEVIA_GATEWAY_STREAMS", DEFAULT_STREAMS, 1, 64)?,
        bounded(
            get,
            "NOEVIA_GATEWAY_ACCOUNT_RPM",
            DEFAULT_ACCOUNT_RPM,
            1,
            100_000,
        )?,
    ))
}

/// The key, then the per-token rate: `Ok(token info)` for a caller let in. A poisoned limiter fails closed.
pub async fn admit(
    app: &Arc<App>,
    bearer: String,
) -> Result<ServiceTokenInfo, Box<Response<Body>>> {
    let info = authenticate(app, bearer)
        .await
        .map_err(|why| Box::new(denied(why)))?;
    let verdict = match app.gateway.tokens.lock() {
        Ok(mut w) => take(
            &mut w,
            &info.token_id,
            app.config.gateway_rpm,
            identity::now_ms(),
        ),
        Err(_) => return Err(Box::new(unavailable())),
    };
    verdict.map_err(|wait| Box::new(too_many(wait)))?;
    Ok(info)
}

/// The inference-gate priority lane for a verified gateway token.
/// Derived solely from the token record (`inference:owner` on an active administrator account gives
/// `Lane::User`; ordinary `inference` / `inference:local` tokens get `Lane::Agent`), never from
/// client request headers.
pub(crate) fn lane_of(info: &ServiceTokenInfo) -> crate::inference_queue::Lane {
    if info.is_owner_inference() {
        crate::inference_queue::Lane::User
    } else {
        crate::inference_queue::Lane::Agent
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiaryBridgeLeaseReq {
    hermes_session_id: String,
    model: String,
    provider_id: Option<String>,
}

async fn mint_diary_bridge_lease(
    app: &Arc<App>,
    info: &ServiceTokenInfo,
    body: &bytes::Bytes,
) -> Response<Body> {
    if app.config.hermes_diary_bridge.is_none() {
        return not_found("This path");
    }
    let req: DiaryBridgeLeaseReq = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(_) => {
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "invalid_lease_request",
                "Lease request must specify hermesSessionId and model.",
            );
        }
    };
    let sid = req.hermes_session_id.trim();
    let requested = req.model.trim();
    if !crate::hermes_diary_bridge::is_safe_ascii_id(sid) || requested.is_empty() {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_lease_request",
            "Invalid hermesSessionId or model.",
        );
    }
    // Never issue a Diary bridge lease for any external `provider:*` model or role pointing to one.
    if is_provider_ref(requested) {
        return error(
            StatusCode::FORBIDDEN,
            "permission_error",
            "local_model_required",
            "Hermes Diary bridge leases are restricted to local models.",
        );
    }
    let Some(roles) = roles_of(app, info).await else {
        return unavailable();
    };
    let resolved_model = if let Some(local_name) = requested.strip_prefix("local:") {
        if !public_name_ok(local_name) {
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "invalid_model",
                "Invalid local model name.",
            );
        }
        local_name.to_owned()
    } else if let Some(m) = crate::gateway_chat::resolve(&roles, requested) {
        if is_provider_ref(&m) {
            return error(
                StatusCode::FORBIDDEN,
                "permission_error",
                "local_model_required",
                "That role routes to an external provider and cannot be used with the Diary bridge.",
            );
        }
        m
    } else {
        return error(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "model_not_found",
            "No such local model or role.",
        );
    };
    let Some(data_dir) = app.config.data_dir.clone() else {
        return unavailable();
    };
    let uid = info.user_id.clone();
    let pid_opt = req.provider_id.clone();
    let verified_pid = tokio::task::spawn_blocking(move || {
        crate::hermes_diary_bridge::resolve_and_verify_local_provider_row(
            &data_dir,
            &uid,
            pid_opt.as_deref(),
        )
    })
    .await
    .unwrap_or(Err("local_model_required"));
    let provider_id = match verified_pid {
        Ok(pid) => pid,
        Err(code) => {
            return error(
                StatusCode::FORBIDDEN,
                "permission_error",
                code,
                "Provider row is external or unrecognized under provider_egress op 7.",
            );
        }
    };
    match crate::hermes_diary_bridge::mint_gateway_turn_lease(
        app,
        &info.user_id,
        sid,
        &resolved_model,
        &provider_id,
    ) {
        Ok(val) => {
            let mut res = reply::json(StatusCode::OK, &val, true);
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            res
        }
        Err("cross_tenant_forbidden") => error(
            StatusCode::FORBIDDEN,
            "permission_error",
            "cross_tenant_forbidden",
            "Session belongs to another tenant.",
        ),
        Err(code) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            code,
            "Could not mint local-turn lease.",
        ),
    }
}

/// Answers a checked request under `/v1/`. `info` is the token `admit` let in; `body` is empty except for chat.
pub async fn serve(
    app: &Arc<App>,
    info: &ServiceTokenInfo,
    method: Method,
    path: String,
    body: bytes::Bytes,
    hermes_sid: Option<String>,
) -> Response<Body> {
    let path = path.trim_end_matches('/').to_owned();
    let diary_tainted = hermes_sid.as_deref().is_some_and(|sid| {
        app.hermes_diary_bridge.is_session_tainted(
            app.config.data_dir.as_deref(),
            &info.user_id,
            sid,
        )
    });
    match (method, path.as_str()) {
        (Method::GET, "/v1/models") => match roles_of(app, info).await {
            Some(roles) => {
                let mut catalog = catalog(app, info).await;
                if diary_tainted {
                    catalog.providers_allowed = false;
                    catalog.providers.clear();
                }
                reply::json(StatusCode::OK, &models_body(&roles, &catalog), true)
            }
            None => unavailable(),
        },
        (_, "/v1/models") => method_not_allowed("GET"),
        // What the presented token may do, and nothing else about it. A caller that must be
        // limited to local models (the sandbox model proxy) checks this before it forwards anything.
        (Method::GET, "/v1/token") => {
            let mut scopes: Vec<&str> = info.scopes.iter().map(|s| s.as_str()).collect();
            scopes.sort_unstable();
            let body = serde_json::json!({ "object": "token", "scopes": scopes });
            reply::json(StatusCode::OK, &body, true)
        }
        (_, "/v1/token") => method_not_allowed("GET"),
        (Method::GET, p) if p.starts_with("/v1/models/") => {
            let id = p.strip_prefix("/v1/models/").unwrap_or("");
            let Some(roles) = roles_of(app, info).await else {
                return unavailable();
            };
            let mut catalog = catalog_inner(app, info, id.starts_with("local:")).await;
            if diary_tainted {
                catalog.providers_allowed = false;
                catalog.providers.clear();
            }
            let body = models_body(&roles, &catalog);
            let found = body
                .get("data")
                .and_then(|d| d.as_array())
                .and_then(|list| {
                    list.iter()
                        .find(|m| m.get("id").and_then(|i| i.as_str()) == Some(id))
                })
                .cloned();
            match found {
                Some(model) => reply::json(StatusCode::OK, &model, true),
                None => error(
                    StatusCode::NOT_FOUND,
                    "invalid_request_error",
                    "model_not_found",
                    "No such model.",
                ),
            }
        }
        (Method::POST, "/v1/chat/completions") => {
            // Per ACCOUNT, across all its tokens, on top of the per-token rate; closed when the table is poisoned.
            let verdict = match app.gateway.accounts.lock() {
                Ok(mut w) => take(
                    &mut w,
                    &format!("acct:{}", info.user_id),
                    app.config.gateway_account_rpm,
                    identity::now_ms(),
                ),
                Err(_) => return unavailable(),
            };
            if let Err(wait) = verdict {
                return too_many(wait);
            }
            let Some(roles) = roles_of(app, info).await else {
                return unavailable();
            };
            let requested_model = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("model")?.as_str().map(str::to_owned));
            if diary_tainted {
                if let Some(req_m) = requested_model.as_deref() {
                    let resolves_external = is_provider_ref(req_m)
                        || crate::gateway_chat::resolve(&roles, req_m)
                            .is_some_and(|m| is_provider_ref(&m));
                    if resolves_external {
                        return error(
                            StatusCode::FORBIDDEN,
                            "permission_error",
                            "diary_tainted_external_refused",
                            "This session is Diary-tainted and may only use local models.",
                        );
                    }
                }
            }
            let need_local = requested_model
                .as_deref()
                .is_some_and(|m| m.starts_with("local:"));
            let mut catalog = catalog_inner(app, info, need_local).await;
            if diary_tainted {
                catalog.providers_allowed = false;
                catalog.providers.clear();
            }
            let swap = info.scopes.contains(&Scope::InferenceSwap);
            let allow_above_high = info.scopes.contains(&Scope::InferenceOwner);
            let lane = lane_of(info);
            crate::gateway_chat::chat(
                app,
                &info.user_id,
                &roles,
                &catalog,
                swap,
                allow_above_high,
                lane,
                &body,
            )
            .await
        }
        (Method::POST, "/v1/embeddings") => {
            let verdict = match app.gateway.accounts.lock() {
                Ok(mut w) => take(
                    &mut w,
                    &format!("acct:{}", info.user_id),
                    app.config.gateway_account_rpm,
                    identity::now_ms(),
                ),
                Err(_) => return unavailable(),
            };
            if let Err(wait) = verdict {
                return too_many(wait);
            }
            let lane = lane_of(info);
            crate::gateway_embed::embed(app, &info.user_id, lane, &body).await
        }
        (Method::POST, "/v1/diary-bridge/lease") => mint_diary_bridge_lease(app, info, &body).await,
        (_, "/v1/chat/completions" | "/v1/embeddings" | "/v1/diary-bridge/lease") => {
            method_not_allowed("POST")
        }
        _ => not_found("This path"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn denied_401_cases_share_identical_body_and_headers() {
        let collect = |why: ServiceTokenDenied| async move {
            let res = denied(why);
            let status = res.status();
            let mut headers: Vec<(String, Vec<u8>)> = res
                .headers()
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.as_bytes().to_vec()))
                .collect();
            headers.sort();
            let body = axum::body::to_bytes(res.into_body(), 4096)
                .await
                .unwrap()
                .to_vec();
            (status, headers, body)
        };
        let missing = collect(ServiceTokenDenied::Missing).await;
        let invalid = collect(ServiceTokenDenied::Invalid).await;
        let revoked = collect(ServiceTokenDenied::Revoked).await;
        assert_eq!(missing.0, StatusCode::UNAUTHORIZED);
        assert_eq!(invalid, missing);
        assert_eq!(revoked, missing);
        let parsed: serde_json::Value = serde_json::from_slice(&missing.2).unwrap();
        assert_eq!(parsed["error"]["code"], "invalid_api_key");
        assert_eq!(parsed["error"]["type"], "invalid_request_error");
        assert!(parsed["error"]["message"].is_string());
    }

    #[test]
    fn the_switch_is_strict() {
        assert_eq!(parse_switch(None), Ok(false));
        assert_eq!(parse_switch(Some("")), Ok(false));
        assert_eq!(parse_switch(Some("0")), Ok(false));
        assert_eq!(parse_switch(Some("1")), Ok(true));
        for bad in ["true", "2", " 1", "yes"] {
            assert!(parse_switch(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_rate_is_a_bounded_number() {
        assert_eq!(parse_rpm(None), Ok(DEFAULT_RPM));
        assert_eq!(parse_rpm(Some(" 30 ")), Ok(30));
        for bad in ["0", "-1", "abc", "100001", "1.5"] {
            assert!(parse_rpm(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_token_gets_its_rate_a_minute_and_a_new_window_after() {
        let mut w = Windows::default();
        for _ in 0..3 {
            assert!(take(&mut w, "a", 3, 1_000).is_ok());
        }
        // The fourth is refused until the window ends; another token is not held up.
        assert_eq!(take(&mut w, "a", 3, 1_000), Err(60));
        assert_eq!(take(&mut w, "a", 3, 31_000), Err(30));
        assert!(take(&mut w, "b", 3, 1_000).is_ok());
        assert!(take(&mut w, "a", 3, 61_000).is_ok());
    }

    #[test]
    fn the_table_never_grows_past_its_cap_and_new_tokens_wait_when_it_is_full_of_live_windows() {
        let mut w = Windows::default();
        for i in 0..MAX_TOKENS {
            assert!(take(&mut w, &format!("t{i}"), 5, 1_000).is_ok());
        }
        // Full of live windows: a new token waits, a known one still counts.
        assert_eq!(take(&mut w, "new", 5, 2_000), Err(60));
        assert!(take(&mut w, "t0", 5, 2_000).is_ok());
        assert_eq!(w.map.len(), MAX_TOKENS);
        // Once the windows have ended, the table is swept and the new token is let in.
        assert!(take(&mut w, "new", 5, 61_001).is_ok());
        assert!(w.map.len() <= MAX_TOKENS);
        // Sweeps are at most once a second: a new token right after finds the room the sweep made.
        assert!(take(&mut w, "another", 5, 61_002).is_ok());
    }

    fn roles(pairs: &[(&str, &str)]) -> JValue {
        JValue::Obj(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), JValue::from(*v)))
                .collect(),
        )
    }

    #[test]
    fn the_list_has_auto_and_the_configured_roles_and_names_no_model() {
        let body = models_body(
            &roles(&[
                ("fast", "qa-secret-model-a.gguf"),
                ("smart", ""),
                ("vision", "qa-secret-model-b"),
            ]),
            &Catalog::default(),
        );
        let ids: Vec<&str> = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["auto", "fast", "vision"]);
        let text = body.to_string();
        assert!(!text.contains("qa-secret"), "{text}");
        assert!(!text.contains(".gguf"));
        assert_eq!(body["object"], "list");
        assert_eq!(body["data"][2]["noevia"]["capabilities"][1], "vision");
    }

    #[test]
    fn with_no_role_set_the_list_is_empty() {
        assert_eq!(
            models_body(&roles(&[]), &Catalog::default())["data"],
            json!([])
        );
    }

    #[test]
    fn local_and_provider_models_are_listed_by_stable_ids_and_never_by_path_or_address() {
        let catalog = Catalog {
            served: vec!["qa-local-a".into(), "qa-local-b".into()],
            providers: vec![("qa-row".into(), "qa-vendor/model-1".into())],
            providers_allowed: true,
            embed: false,
        };
        let body = models_body(&roles(&[("fast", "qa-local-a")]), &catalog);
        let ids: Vec<&str> = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "auto",
                "fast",
                "local:qa-local-a",
                "local:qa-local-b",
                "provider:qa-row/qa-vendor/model-1"
            ]
        );
        assert_eq!(body["data"][4]["owned_by"], "provider");
        // Names that are paths or files are not published.
        for bad in ["/srv/models/x", "a\\b", "qwen.GGUF", "", "x\ny"] {
            assert!(!public_name_ok(bad), "{bad:?}");
        }
        assert!(public_name_ok("qwen-3.5-35b-a3b"));
    }

    #[test]
    fn provider_ids_are_plain_text_or_not_published() {
        for ok in ["gpt-4o", "anthropic/claude-3.5", "m:latest", "a.b_c-d"] {
            assert!(provider_model_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "http://x/y",
            "a//b",
            "a/../b",
            "m with space",
            "m\u{e9}",
            &"x".repeat(129),
            "m?x=1",
            "m#frag",
        ] {
            assert!(!provider_model_ok(bad), "{bad:?}");
        }
        assert_eq!(parse_provider_id("r1/vendor/m"), Some(("r1", "vendor/m")));
        for bad in ["", "r1", "r1/", "/m", "r 1/m", "r1/../m", "../m", "./m"] {
            assert_eq!(parse_provider_id(bad), None, "{bad:?}");
        }
    }

    #[cfg(feature = "rust-storage-reads")]
    #[test]
    fn only_a_ready_cached_status_lists_its_chat_models() {
        use crate::provider_status::{CachedStatus, ModelStatus};
        let model = |id: &str, kind: &'static str, failed: bool| ModelStatus {
            id: id.into(),
            kind,
            failed_reason: failed.then(|| "x".to_owned()),
        };
        let status = |s: &'static str| CachedStatus {
            id: "r".into(),
            status: s,
            reason: None,
            checked_at: 0,
            version: None,
            models: vec![
                model("good", "chat", false),
                model("emb", "embedding", false),
                model("broken", "chat", true),
                model("http://evil/x", "chat", false),
            ],
            error: None,
        };
        assert_eq!(
            models_of("r", &status("ready")),
            vec![("r".to_owned(), "good".to_owned())]
        );
        assert!(models_of("r", &status("error")).is_empty());
        assert!(models_of("r", &status("disabled")).is_empty());
    }

    #[test]
    fn models_body_hides_roles_resolving_to_provider_ids_for_local_only_tokens() {
        let local_catalog = Catalog {
            served: vec!["qa-local-a".into()],
            providers: Vec::new(),
            providers_allowed: false,
            embed: false,
        };
        let mixed = roles(&[
            ("smart", "provider:qa-row/qa-model"),
            ("fast", "  PROVIDER:qa-row/vendor/model  "),
            ("code", "qa-local-code"),
        ]);
        let body = models_body(&mixed, &local_catalog);
        let ids: Vec<&str> = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert!(
            !ids.contains(&"smart"),
            "provider role smart leaked: {ids:?}"
        );
        assert!(!ids.contains(&"fast"), "provider role fast leaked: {ids:?}");
        assert!(
            !ids.contains(&"auto"),
            "auto resolving to provider role leaked: {ids:?}"
        );
        assert!(
            ids.contains(&"code"),
            "local role code should remain: {ids:?}"
        );

        let only_provider = roles(&[("smart", "provider:qa-row/qa-model")]);
        let body_only = models_body(&only_provider, &Catalog::default());
        assert_eq!(body_only["data"], json!([]));

        let full_catalog = Catalog {
            served: vec!["qa-local-a".into()],
            providers: vec![("qa-row".into(), "qa-model".into())],
            providers_allowed: true,
            embed: false,
        };
        let full_body = models_body(&mixed, &full_catalog);
        let full_ids: Vec<&str> = full_body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert!(full_ids.contains(&"auto"), "{full_ids:?}");
        assert!(full_ids.contains(&"smart"), "{full_ids:?}");
        assert!(full_ids.contains(&"fast"), "{full_ids:?}");
        assert!(full_ids.contains(&"code"), "{full_ids:?}");
    }
}
