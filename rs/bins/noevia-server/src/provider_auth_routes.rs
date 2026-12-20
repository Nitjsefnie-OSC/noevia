//! Generic provider authentication flow contract and OpenRouter OAuth PKCE (#3503 Item 4).
//!
//! Endpoints (reached through `provider_routes::serve` under `Native::Providers`):
//! - `POST /api/providers/{kind}/auth/start`
//!   -> `{ flowId, interaction: { type: "browser", url } | { type: "deviceCode", url, userCode, interval } }`
//! - `POST /api/providers/{kind}/auth/poll` (body `{ flowId }`)
//!   -> `{ state: "waiting" | "connected" | "expired" | "failed", code?, providerId?, account? }`
//! - `POST /api/providers/{kind}/auth/cancel` (body `{ flowId }`)
//!   -> `{ ok: true }`
//! - `GET  /api/providers/{kind}/auth/callback?code=...&state=...`
//!   (OpenRouter OAuth PKCE callback only; exchanges `code` + PKCE `code_verifier` (S256)
//!   at hardcoded `https://openrouter.ai/api/v1/auth/keys` over `Scope::OpenRouterApi`.)
//!
//! Supported kinds:
//! - `"openrouter"`: OAuth PKCE browser flow yielding an encrypted user-scoped API key.
//! - `"chatgpt-oauth"`: delegates to the existing ChatGPT device-code broker (preserving
//!   `/api/providers/chatgpt/*` untouched).
//!
//! Security invariants:
//! - Consumer Claude.ai and Gemini app subscription logins are NEVER reused here.
//!   API-key-only kinds (`anthropic`, `google`, `openai`, `openai-compatible`) return `400`.
//!   Unknown kinds (including CLI row ids) return `404`.
//! - Every endpoint requires authentication (and CSRF via `gate_blocking` on POSTs), plus a
//!   browser session (`Credential::Session`) so device/service tokens cannot bind accounts.
//! - Per-user flow isolation: constant-time `flowId` / `state` matching and constant-time
//!   owner check (`server_auth::js::ct_eq`). Cross-user poll/cancel/callback returns `403`
//!   without mutating or leaking the owner's flow.
//! - Bounded in-memory store: 10 min TTL, max 5 concurrent flows per user, max 500 total flows.
//! - PKCE `code_verifier`, authorization `code`, and returned API key are held in `Zeroizing`
//!   and wiped immediately on exchange, cancel, expire, or drop. Zero secret logging.

use crate::provider_deployment::load_keys;
use crate::provider_files::CHATGPT_KIND;
use crate::provider_probe::{self, Probe, Refusal};
use crate::provider_routes::{
    extract_openrouter_account, is_browser, save_openrouter_row, KIND_ANTHROPIC, KIND_GOOGLE,
    KIND_OPENAI, KIND_OPENAI_COMPATIBLE, KIND_OPENROUTER,
};
use crate::provider_test_routes::{endpoint_approved, read_body, BodyError, NOT_APPROVED};
use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use base64::Engine as _;
use js_json::{wtf16, JValue};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

pub(crate) const FLOW_TTL_MS: i64 = 10 * 60 * 1000;
const TERMINAL_TTL_MS: i64 = 5 * 60 * 1000;
const MAX_FLOWS_PER_USER: usize = 5;
const MAX_TERMINAL_FLOWS_PER_USER: usize = 10;
const MAX_TOTAL_FLOWS: usize = 500;
const MAX_FLOW_ID_LEN: usize = 256;
const MAX_STATE_LEN: usize = 256;
const MAX_CODE_LEN: usize = 1024;
const CREDENTIALS_UNAVAILABLE: &str = "The credential store is unavailable. Try again shortly.";
const CHATGPT_OFF_MESSAGE: &str = "Sign in with ChatGPT is turned off on this server.";
const API_KEY_ONLY_MESSAGE: &str = "This provider uses API key sign-in only.";
const UNKNOWN_KIND_MESSAGE: &str = "Unknown provider sign-in kind.";
const CALLBACK_URL_UNSET_MESSAGE: &str =
    "Set this server's web address (Settings -> Web address) before signing in to OpenRouter.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthOp {
    Start,
    Poll,
    Cancel,
    Callback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedRoute {
    kind: String,
    op: AuthOp,
}

fn parse_route(path: &str) -> Option<ParsedRoute> {
    let rest = path.strip_prefix("/api/providers/")?;
    let mut parts = rest.split('/');
    let kind = parts.next()?;
    let auth = parts.next()?;
    let action = parts.next()?;
    if parts.next().is_some() || kind.is_empty() || auth != "auth" {
        return None;
    }
    let op = match action {
        "start" => AuthOp::Start,
        "poll" => AuthOp::Poll,
        "cancel" => AuthOp::Cancel,
        "callback" => AuthOp::Callback,
        _ => return None,
    };
    Some(ParsedRoute {
        kind: kind.to_owned(),
        op,
    })
}

pub(crate) fn owns(path: &str) -> bool {
    parse_route(path).is_some()
}

fn method_allowed(op: AuthOp, method: &Method) -> bool {
    match op {
        AuthOp::Start | AuthOp::Poll | AuthOp::Cancel => *method == Method::POST,
        AuthOp::Callback => *method == Method::GET,
    }
}

fn allow_header(op: AuthOp) -> &'static str {
    match op {
        AuthOp::Start | AuthOp::Poll | AuthOp::Cancel => "POST",
        AuthOp::Callback => "GET",
    }
}

fn json_answer(status: u16, body: &JValue) -> Response<Body> {
    reply::json_text(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        wtf16::stringify(body).unwrap_or_default(),
        true,
    )
}

fn json_error(status: u16, message: &str) -> Response<Body> {
    json_answer(
        status,
        &JValue::obj([("error", JValue::Str(message.into()))]),
    )
}

fn method_not_allowed(allow: &'static str) -> Response<Body> {
    let mut res = json_error(405, "Method not allowed");
    res.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    res
}

fn html_page(status: u16, ok: bool, message: &str) -> Response<Body> {
    let escaped: String = message
        .chars()
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            '\'' => "&#39;".to_owned(),
            c => c.to_string(),
        })
        .collect();
    let heading = if ok {
        "Signed in"
    } else {
        "Sign-in did not finish"
    };
    let html = format!(
        "<!doctype html><meta name=\"viewport\" content=\"width=device-width\"><title>noevia sign-in</title><body style=\"font:16px system-ui;padding:32px;max-width:32em\"><h1 style=\"font-size:20px\">{heading}</h1><p>{escaped}</p><p>You can close this tab and return to noevia.</p></body>"
    );
    let mut res = Response::new(Body::from(html));
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
    let h = res.headers_mut();
    reply::security_headers(h, true);
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"),
    );
    res
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// RFC 7636 S256 PKCE code challenge: `BASE64URL_NO_PAD(SHA256(verifier))`.
pub(crate) fn pkce_challenge_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn openrouter_authorize_url(callback_url: &str, challenge: &str, state: &str) -> String {
    let mut url = url::Url::parse(provider_probe::OPENROUTER_AUTHORIZE_URL).unwrap_or_else(|_| {
        url::Url::parse("https://openrouter.ai/auth").unwrap_or_else(|_| unreachable!())
    });
    url.query_pairs_mut()
        .append_pair("callback_url", callback_url)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state);
    url.into()
}

fn validate_callback_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let host = parsed.host_str()?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    let scheme_ok = parsed.scheme() == "https" || (parsed.scheme() == "http" && is_loopback);
    if !scheme_ok {
        return None;
    }
    let path = parsed.path();
    if path != "/" && !path.is_empty() {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

fn configured_public_origin(app: &App) -> Option<String> {
    let env_origin = app
        .config
        .account
        .as_ref()
        .map(|a| a.public_origin.as_str())
        .unwrap_or("");
    let setting = |key: &str| -> Option<String> {
        let store = app.identity.store_blocking().ok()?;
        store
            .read(|r| {
                r.row("SELECT value FROM settings WHERE key=?1", [key], |row| {
                    row.get::<_, String>(0)
                })
            })
            .ok()
            .flatten()
            .filter(|v| !v.is_empty())
    };
    let raw = setting("public_origin_admin")
        .or_else(|| (!env_origin.is_empty()).then(|| env_origin.to_owned()))
        .or_else(|| setting("public_origin"))?;
    validate_callback_origin(&raw)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FlowState {
    Waiting,
    Exchanging,
    Connected { provider_id: String },
    Expired,
    Failed { code: &'static str },
}

impl FlowState {
    fn is_active(&self) -> bool {
        matches!(self, Self::Waiting | Self::Exchanging)
    }

    fn is_terminal(&self) -> bool {
        !self.is_active()
    }
}

struct FlowEntry {
    flow_id: String,
    state_token: String,
    user_id: String,
    code_verifier: Zeroizing<String>,
    state: FlowState,
    created_at_ms: i64,
    expires_at_ms: i64,
    terminal_at_ms: Option<i64>,
}

impl FlowEntry {
    fn wipe_verifier(&mut self) {
        self.code_verifier = Zeroizing::new(String::new());
    }

    fn mark_terminal(&mut self, next: FlowState, now_ms: i64) {
        self.wipe_verifier();
        self.state = next;
        self.terminal_at_ms = Some(now_ms);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum FlowLookupError {
    NotFound,
    WrongUser,
    Expired,
    NotWaiting,
    TooManyForUser,
    StoreFull,
}

#[derive(Debug, PartialEq, Eq)]
enum PollResult {
    Waiting,
    Connected { provider_id: String },
    Expired,
    Failed { code: &'static str },
}

/// Bounded in-memory store for in-progress OpenRouter OAuth PKCE flows.
#[derive(Default)]
pub struct FlowStore {
    flows: Mutex<Vec<FlowEntry>>,
    /// Serializes final cancel-vs-commit ordering for persistence.
    commit_fence: tokio::sync::Mutex<()>,
}

impl FlowStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<FlowEntry>> {
        self.flows.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn prune(entries: &mut Vec<FlowEntry>, now_ms: i64) {
        for entry in entries.iter_mut() {
            if entry.state.is_active() && now_ms >= entry.expires_at_ms {
                entry.mark_terminal(FlowState::Expired, now_ms);
            }
        }
        entries.retain(|entry| match entry.terminal_at_ms {
            Some(at) => now_ms < at.saturating_add(TERMINAL_TTL_MS),
            None => true,
        });
    }

    /// Constant-time scan over `flow_id`. Never short-circuits on mismatch.
    fn find_by_flow_id_ct(entries: &[FlowEntry], candidate: &str) -> Option<usize> {
        let mut found: Option<usize> = None;
        for (idx, entry) in entries.iter().enumerate() {
            if server_auth::js::ct_eq(&entry.flow_id, candidate) {
                found = Some(idx);
            }
        }
        found
    }

    /// Constant-time scan over `state_token`. Never short-circuits on mismatch.
    fn find_by_state_ct(entries: &[FlowEntry], candidate: &str) -> Option<usize> {
        let mut found: Option<usize> = None;
        for (idx, entry) in entries.iter().enumerate() {
            if server_auth::js::ct_eq(&entry.state_token, candidate) {
                found = Some(idx);
            }
        }
        found
    }

    /// Serializes cancellation against `persist_openrouter_key` under `commit_fence` (F1).
    async fn cancel_fenced(
        &self,
        user_id: &str,
        flow_id: &str,
        now_ms: i64,
    ) -> Result<bool, FlowLookupError> {
        let _fence = self.commit_fence.lock().await;
        self.cancel(user_id, flow_id, now_ms)
    }

    /// Starts a new OpenRouter PKCE flow. Returns `(flow_id, state_token, code_challenge)`.
    fn start(
        &self,
        user_id: &str,
        now_ms: i64,
    ) -> Result<(String, String, String), FlowLookupError> {
        let mut entries = self.lock();
        Self::prune(&mut entries, now_ms);

        let user_active = entries
            .iter()
            .filter(|e| e.state.is_active() && server_auth::js::ct_eq(&e.user_id, user_id))
            .count();
        if user_active >= MAX_FLOWS_PER_USER {
            return Err(FlowLookupError::TooManyForUser);
        }

        // N1: cap terminal entries per user and only evict the caller's own oldest terminal
        // entry, never another user's recently completed Connected entry.
        let mut user_terminal = entries
            .iter()
            .filter(|e| e.state.is_terminal() && server_auth::js::ct_eq(&e.user_id, user_id))
            .count();
        while user_terminal >= MAX_TERMINAL_FLOWS_PER_USER {
            if let Some((pos, _)) = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    e.state.is_terminal() && server_auth::js::ct_eq(&e.user_id, user_id)
                })
                .min_by_key(|(_, e)| e.terminal_at_ms.unwrap_or(e.created_at_ms))
            {
                entries.remove(pos);
                user_terminal -= 1;
            } else {
                break;
            }
        }

        if entries.len() >= MAX_TOTAL_FLOWS {
            if let Some((pos, _)) = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    e.state.is_terminal() && server_auth::js::ct_eq(&e.user_id, user_id)
                })
                .min_by_key(|(_, e)| e.terminal_at_ms.unwrap_or(e.created_at_ms))
            {
                entries.remove(pos);
            } else {
                return Err(FlowLookupError::StoreFull);
            }
        }

        let flow_id = random_token();
        let state_token = random_token();
        let code_verifier = Zeroizing::new(random_token());
        let challenge = pkce_challenge_s256(&code_verifier);
        entries.push(FlowEntry {
            flow_id: flow_id.clone(),
            state_token: state_token.clone(),
            user_id: user_id.to_owned(),
            code_verifier,
            state: FlowState::Waiting,
            created_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(FLOW_TTL_MS),
            terminal_at_ms: None,
        });
        Ok((flow_id, state_token, challenge))
    }

    fn poll(
        &self,
        user_id: &str,
        flow_id: &str,
        now_ms: i64,
    ) -> Result<PollResult, FlowLookupError> {
        let mut entries = self.lock();
        Self::prune(&mut entries, now_ms);
        let idx = Self::find_by_flow_id_ct(&entries, flow_id).ok_or(FlowLookupError::NotFound)?;
        let Some(entry) = entries.get_mut(idx) else {
            return Err(FlowLookupError::NotFound);
        };
        if !server_auth::js::ct_eq(&entry.user_id, user_id) {
            return Err(FlowLookupError::WrongUser);
        }
        Ok(match &entry.state {
            FlowState::Waiting | FlowState::Exchanging => PollResult::Waiting,
            FlowState::Connected { provider_id } => PollResult::Connected {
                provider_id: provider_id.clone(),
            },
            FlowState::Expired => PollResult::Expired,
            FlowState::Failed { code } => PollResult::Failed { code },
        })
    }

    fn cancel(&self, user_id: &str, flow_id: &str, now_ms: i64) -> Result<bool, FlowLookupError> {
        let mut entries = self.lock();
        Self::prune(&mut entries, now_ms);
        let Some(idx) = Self::find_by_flow_id_ct(&entries, flow_id) else {
            return Ok(false);
        };
        let Some(entry) = entries.get_mut(idx) else {
            return Ok(false);
        };
        if !server_auth::js::ct_eq(&entry.user_id, user_id) {
            return Err(FlowLookupError::WrongUser);
        }
        if entry.state.is_active() {
            entry.mark_terminal(FlowState::Failed { code: "cancelled" }, now_ms);
            return Ok(true);
        }
        Ok(false)
    }

    fn begin_exchange(
        &self,
        user_id: &str,
        state_token: &str,
        now_ms: i64,
    ) -> Result<(String, Zeroizing<String>), FlowLookupError> {
        let mut entries = self.lock();
        Self::prune(&mut entries, now_ms);
        let idx = Self::find_by_state_ct(&entries, state_token).ok_or(FlowLookupError::NotFound)?;
        let Some(entry) = entries.get_mut(idx) else {
            return Err(FlowLookupError::NotFound);
        };
        if !server_auth::js::ct_eq(&entry.user_id, user_id) {
            return Err(FlowLookupError::WrongUser);
        }
        if now_ms >= entry.expires_at_ms {
            entry.mark_terminal(FlowState::Expired, now_ms);
            return Err(FlowLookupError::Expired);
        }
        if entry.state != FlowState::Waiting {
            return Err(FlowLookupError::NotWaiting);
        }
        entry.state = FlowState::Exchanging;
        let verifier = std::mem::replace(&mut entry.code_verifier, Zeroizing::new(String::new()));
        Ok((entry.flow_id.clone(), verifier))
    }

    fn fail_by_state(
        &self,
        user_id: &str,
        state_token: &str,
        code: &'static str,
        now_ms: i64,
    ) -> Result<(), FlowLookupError> {
        let mut entries = self.lock();
        Self::prune(&mut entries, now_ms);
        let idx = Self::find_by_state_ct(&entries, state_token).ok_or(FlowLookupError::NotFound)?;
        let Some(entry) = entries.get_mut(idx) else {
            return Err(FlowLookupError::NotFound);
        };
        if !server_auth::js::ct_eq(&entry.user_id, user_id) {
            return Err(FlowLookupError::WrongUser);
        }
        if entry.state.is_active() {
            entry.mark_terminal(FlowState::Failed { code }, now_ms);
        }
        Ok(())
    }

    fn fail_by_flow_id(&self, user_id: &str, flow_id: &str, code: &'static str, now_ms: i64) {
        let mut entries = self.lock();
        Self::prune(&mut entries, now_ms);
        let Some(idx) = Self::find_by_flow_id_ct(&entries, flow_id) else {
            return;
        };
        let Some(entry) = entries.get_mut(idx) else {
            return;
        };
        if server_auth::js::ct_eq(&entry.user_id, user_id) && entry.state.is_active() {
            entry.mark_terminal(FlowState::Failed { code }, now_ms);
        }
    }

    fn can_commit(&self, user_id: &str, flow_id: &str, now_ms: i64) -> bool {
        let mut entries = self.lock();
        Self::prune(&mut entries, now_ms);
        let Some(idx) = Self::find_by_flow_id_ct(&entries, flow_id) else {
            return false;
        };
        let Some(entry) = entries.get(idx) else {
            return false;
        };
        server_auth::js::ct_eq(&entry.user_id, user_id) && entry.state == FlowState::Exchanging
    }

    fn mark_connected(
        &self,
        user_id: &str,
        flow_id: &str,
        provider_id: String,
        now_ms: i64,
    ) -> bool {
        let mut entries = self.lock();
        Self::prune(&mut entries, now_ms);
        let Some(idx) = Self::find_by_flow_id_ct(&entries, flow_id) else {
            return false;
        };
        let Some(entry) = entries.get_mut(idx) else {
            return false;
        };
        if !server_auth::js::ct_eq(&entry.user_id, user_id) || entry.state != FlowState::Exchanging
        {
            return false;
        }
        entry.mark_terminal(FlowState::Connected { provider_id }, now_ms);
        true
    }
}

fn validate_kind(kind: &str) -> Result<KindDispatch, Box<Response<Body>>> {
    match kind {
        KIND_OPENROUTER => Ok(KindDispatch::OpenRouter),
        CHATGPT_KIND => Ok(KindDispatch::ChatGpt),
        KIND_ANTHROPIC | KIND_GOOGLE | KIND_OPENAI | KIND_OPENAI_COMPATIBLE => {
            Err(Box::new(json_error(400, API_KEY_ONLY_MESSAGE)))
        }
        _ => Err(Box::new(json_error(404, UNKNOWN_KIND_MESSAGE))),
    }
}

enum KindDispatch {
    OpenRouter,
    ChatGpt,
}

async fn read_flow_id(body: Body) -> Result<String, Box<Response<Body>>> {
    let raw = match read_body(body).await {
        Ok(b) => b,
        Err(BodyError::TooLarge) => {
            return Err(Box::new(json_error(413, "Request exceeds size limit")))
        }
        Err(BodyError::Failed) => return Err(Box::new(json_error(400, "invalid JSON"))),
    };
    let parsed = wtf16::parse(&String::from_utf8_lossy(&raw))
        .map_err(|_| Box::new(json_error(400, "invalid JSON")))?;
    let Some(flow_id) = parsed.get("flowId").as_str() else {
        return Err(Box::new(json_error(400, "flowId required")));
    };
    let trimmed = flow_id.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_FLOW_ID_LEN {
        return Err(Box::new(json_error(400, "flowId required")));
    }
    Ok(trimmed.to_owned())
}

fn extract_exchanged_key(body: &JValue) -> Option<Zeroizing<String>> {
    let raw = match body.get("key") {
        JValue::Str(s) => Some(s.as_str()),
        _ => body.get("data").get("key").as_str(),
    }?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    Some(Zeroizing::new(trimmed.to_owned()))
}

fn poll_json(result: PollResult) -> JValue {
    match result {
        PollResult::Waiting => JValue::obj([("state", JValue::Str("waiting".into()))]),
        PollResult::Connected { provider_id } => JValue::obj([
            ("state", JValue::Str("connected".into())),
            ("providerId", JValue::Str(provider_id)),
        ]),
        PollResult::Expired => JValue::obj([("state", JValue::Str("expired".into()))]),
        PollResult::Failed { code } => JValue::obj([
            ("state", JValue::Str("failed".into())),
            ("code", JValue::Str(code.into())),
        ]),
    }
}

#[cfg(feature = "rust-chatgpt-status")]
fn map_chatgpt_poll(body: &JValue) -> JValue {
    let raw_state = body.get("state").as_str().unwrap_or("failed");
    match raw_state {
        "pending" | "waiting" | "slow_down" => {
            JValue::obj([("state", JValue::Str("waiting".into()))])
        }
        "connected" => {
            let mut pairs = vec![
                ("state".to_owned(), JValue::Str("connected".into())),
                ("providerId".to_owned(), JValue::Str("chatgpt-oauth".into())),
            ];
            let acct = body.get("account");
            if matches!(acct, JValue::Obj(_)) {
                pairs.push(("account".to_owned(), acct.clone()));
            }
            JValue::Obj(pairs)
        }
        "expired" => JValue::obj([("state", JValue::Str("expired".into()))]),
        "cancelled" => JValue::obj([
            ("state", JValue::Str("failed".into())),
            ("code", JValue::Str("cancelled".into())),
        ]),
        other => JValue::obj([
            ("state", JValue::Str("failed".into())),
            ("code", JValue::Str(other.into())),
        ]),
    }
}

pub async fn serve(
    app: &Arc<App>,
    conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    let Some(route) = parse_route(&path) else {
        return app.proxy.forward(conn.peer, req).await;
    };
    if !method_allowed(route.op, req.method()) {
        return method_not_allowed(allow_header(route.op));
    }
    let Some(data_dir) = app.config.data_dir.clone() else {
        return json_error(503, CREDENTIALS_UNAVAILABLE);
    };
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gate_path = path.clone();
    let regate_creds = creds.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gate_path, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if !is_browser(&id.credential) {
        if route.op == AuthOp::Callback {
            return html_page(403, false, "Browser session required to finish sign-in.");
        }
        return json_error(403, "Browser session required for provider sign-in.");
    }
    let kind_dispatch = match validate_kind(&route.kind) {
        Ok(k) => k,
        Err(res) => {
            return if route.op == AuthOp::Callback {
                html_page(404, false, UNKNOWN_KIND_MESSAGE)
            } else {
                *res
            };
        }
    };
    let user = id.user.id.clone();
    let admin = id.user.role == server_auth::Role::Admin;
    let account_admin = id.account_role == server_auth::Role::Admin;

    match (kind_dispatch, route.op) {
        (KindDispatch::OpenRouter, AuthOp::Start) => {
            start_openrouter(app, &data_dir, &user, admin).await
        }
        (KindDispatch::OpenRouter, AuthOp::Poll) => poll_openrouter(app, &user, body).await,
        (KindDispatch::OpenRouter, AuthOp::Cancel) => cancel_openrouter(app, &user, body).await,
        (KindDispatch::OpenRouter, AuthOp::Callback) => {
            let query = parts.uri.query().unwrap_or("").to_owned();
            callback_openrouter(
                app,
                data_dir,
                regate_creds,
                path,
                &user,
                admin,
                account_admin,
                &query,
            )
            .await
        }
        (KindDispatch::ChatGpt, AuthOp::Start) => start_chatgpt(app, &user).await,
        (KindDispatch::ChatGpt, AuthOp::Poll) => poll_chatgpt(app, &user, body).await,
        (KindDispatch::ChatGpt, AuthOp::Cancel) => cancel_chatgpt(app, &user, body).await,
        (KindDispatch::ChatGpt, AuthOp::Callback) => html_page(404, false, UNKNOWN_KIND_MESSAGE),
    }
}

async fn start_openrouter(
    app: &Arc<App>,
    data_dir: &std::path::Path,
    user: &str,
    admin: bool,
) -> Response<Body> {
    if !endpoint_approved(admin, provider_probe::OPENROUTER_DEFAULT_BASE) {
        return json_error(400, NOT_APPROVED);
    }
    let dir = data_dir.to_owned();
    let has_keys = tokio::task::spawn_blocking(move || load_keys(&dir).is_some())
        .await
        .unwrap_or(false);
    if !has_keys {
        return json_error(503, CREDENTIALS_UNAVAILABLE);
    }
    let app_for_origin = Arc::clone(app);
    let origin = tokio::task::spawn_blocking(move || configured_public_origin(&app_for_origin))
        .await
        .ok()
        .flatten();
    let Some(origin) = origin else {
        return json_error(409, CALLBACK_URL_UNSET_MESSAGE);
    };
    let (flow_id, state_token, challenge) = match app.provider_auth.start(user, identity::now_ms())
    {
        Ok(tuple) => tuple,
        Err(FlowLookupError::TooManyForUser) => {
            return json_error(
                429,
                "Too many sign-in attempts in progress. Cancel one or wait a moment.",
            );
        }
        Err(_) => {
            return json_error(
                503,
                "Provider sign-in is temporarily busy. Try again shortly.",
            );
        }
    };
    let callback_url = format!("{origin}/api/providers/openrouter/auth/callback");
    let authorize_url = openrouter_authorize_url(&callback_url, &challenge, &state_token);
    json_answer(
        200,
        &JValue::obj([
            ("flowId", JValue::Str(flow_id)),
            (
                "interaction",
                JValue::obj([
                    ("type", JValue::Str("browser".into())),
                    ("url", JValue::Str(authorize_url)),
                ]),
            ),
        ]),
    )
}

async fn poll_openrouter(app: &Arc<App>, user: &str, body: Body) -> Response<Body> {
    let flow_id = match read_flow_id(body).await {
        Ok(id) => id,
        Err(res) => return *res,
    };
    match app.provider_auth.poll(user, &flow_id, identity::now_ms()) {
        Ok(result) => json_answer(200, &poll_json(result)),
        Err(FlowLookupError::WrongUser) => {
            json_error(403, "This sign-in was started by a different account.")
        }
        Err(FlowLookupError::NotFound) => json_error(404, "Sign-in flow not found."),
        Err(_) => json_error(400, "Sign-in flow could not be read."),
    }
}

async fn cancel_openrouter(app: &Arc<App>, user: &str, body: Body) -> Response<Body> {
    let flow_id = match read_flow_id(body).await {
        Ok(id) => id,
        Err(res) => return *res,
    };
    match app
        .provider_auth
        .cancel_fenced(user, &flow_id, identity::now_ms())
        .await
    {
        Ok(_) => json_answer(200, &JValue::obj([("ok", JValue::Bool(true))])),
        Err(FlowLookupError::WrongUser) => {
            json_error(403, "This sign-in was started by a different account.")
        }
        Err(_) => json_error(400, "Sign-in flow could not be cancelled."),
    }
}

#[allow(clippy::too_many_arguments)]
async fn persist_openrouter_key(
    app: &Arc<App>,
    data_dir: &std::path::Path,
    creds: &server_auth::Creds,
    path: &str,
    user: &str,
    account_admin: bool,
    flow_id: &str,
    api_key: Zeroizing<String>,
    account: Option<JValue>,
) -> Result<String, (u16, &'static str)> {
    let _fence = app.provider_auth.commit_fence.lock().await;
    let now = identity::now_ms();
    if !app.provider_auth.can_commit(user, flow_id, now) {
        return Err((400, "This sign-in was cancelled or expired. Start again."));
    }
    if crate::project_routes::ensure_account(app, data_dir, creds, path, now, user, account_admin)
        .await
        .is_err()
    {
        app.provider_auth
            .fail_by_flow_id(user, flow_id, "store_failed", identity::now_ms());
        return Err((503, CREDENTIALS_UNAVAILABLE));
    }
    let d = data_dir.to_owned();
    let u = user.to_owned();
    let ai_providers = app.config.ai_providers;
    let saved = tokio::task::spawn_blocking(move || {
        save_openrouter_row(&d, &u, &api_key, account, ai_providers)
    })
    .await;
    match saved {
        Ok(Ok(provider_id)) => {
            if ai_providers {
                app.provider_status.invalidate(Some(user), &provider_id);
            }
            if !app.provider_auth.mark_connected(
                user,
                flow_id,
                provider_id.clone(),
                identity::now_ms(),
            ) {
                return Err((400, "This sign-in was cancelled or expired. Start again."));
            }
            Ok(provider_id)
        }
        Ok(Err(e)) => {
            app.provider_auth
                .fail_by_flow_id(user, flow_id, "store_failed", identity::now_ms());
            Err(e)
        }
        Err(_) => {
            app.provider_auth
                .fail_by_flow_id(user, flow_id, "store_failed", identity::now_ms());
            Err((500, "Internal error"))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn callback_openrouter(
    app: &Arc<App>,
    data_dir: std::path::PathBuf,
    creds: server_auth::Creds,
    path: String,
    user: &str,
    admin: bool,
    account_admin: bool,
    query: &str,
) -> Response<Body> {
    let param = |name: &str| -> Option<String> {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let state = param("state").unwrap_or_default();
    if state.is_empty() || state.len() > MAX_STATE_LEN {
        return html_page(
            400,
            false,
            "This sign-in is missing its state token. Start again.",
        );
    }
    let now = identity::now_ms();
    if param("error").is_some_and(|e| !e.is_empty()) {
        return match app.provider_auth.fail_by_state(user, &state, "denied", now) {
            Ok(()) => html_page(400, false, "OpenRouter sign-in was cancelled or denied."),
            Err(FlowLookupError::WrongUser) => html_page(
                403,
                false,
                "This sign-in was started by a different account.",
            ),
            Err(_) => html_page(
                400,
                false,
                "This sign-in expired or was already used. Start again.",
            ),
        };
    }
    let code = Zeroizing::new(param("code").unwrap_or_default());
    if code.is_empty() || code.len() > MAX_CODE_LEN {
        return html_page(
            400,
            false,
            "The sign-in service did not send a valid code. Start again.",
        );
    }
    // N2: re-check origin approval right before exchange in case role or MEMBER_OUTBOUND_ORIGINS
    // changed while the user was authorizing on OpenRouter.
    if !endpoint_approved(admin, provider_probe::OPENROUTER_DEFAULT_BASE) {
        let _ = app
            .provider_auth
            .fail_by_state(user, &state, "not_approved", now);
        return html_page(403, false, NOT_APPROVED);
    }
    let (flow_id, verifier) = match app.provider_auth.begin_exchange(user, &state, now) {
        Ok(pair) => pair,
        Err(FlowLookupError::WrongUser) => {
            return html_page(
                403,
                false,
                "This sign-in was started by a different account.",
            );
        }
        Err(FlowLookupError::Expired) => {
            return html_page(400, false, "This sign-in expired. Start again.");
        }
        Err(_) => {
            return html_page(
                400,
                false,
                "This sign-in expired or was already used. Start again.",
            );
        }
    };
    let exchange = provider_probe::exchange_openrouter_pkce_code(
        app,
        &code,
        &verifier,
        provider_probe::DEADLINE,
    )
    .await;
    drop(code);
    drop(verifier);

    let api_key = match exchange {
        Ok(Probe::Reply { ok: true, body, .. }) => match extract_exchanged_key(&body) {
            Some(k) => k,
            None => {
                app.provider_auth.fail_by_flow_id(
                    user,
                    &flow_id,
                    "exchange_failed",
                    identity::now_ms(),
                );
                return html_page(
                    502,
                    false,
                    "OpenRouter did not return a usable API key. Start again.",
                );
            }
        },
        Ok(Probe::Reply { .. }) | Ok(Probe::Thrown(_)) | Err(Refusal::Unresolved) => {
            app.provider_auth.fail_by_flow_id(
                user,
                &flow_id,
                "exchange_failed",
                identity::now_ms(),
            );
            return html_page(
                502,
                false,
                "OpenRouter sign-in could not be completed. Start again.",
            );
        }
        Err(Refusal::NotAllowed) | Err(Refusal::Invalid) => {
            app.provider_auth.fail_by_flow_id(
                user,
                &flow_id,
                "exchange_failed",
                identity::now_ms(),
            );
            return html_page(
                400,
                false,
                "OpenRouter sign-in was refused by network policy.",
            );
        }
    };

    // Best-effort account identity lookup (fail open cleanly).
    let account =
        match provider_probe::probe_openrouter_key_info(app, &api_key, provider_probe::DEADLINE)
            .await
        {
            Ok(Probe::Reply { ok: true, body, .. }) => extract_openrouter_account(&body, &api_key),
            _ => None,
        };

    match persist_openrouter_key(
        app,
        &data_dir,
        &creds,
        &path,
        user,
        account_admin,
        &flow_id,
        api_key,
        account,
    )
    .await
    {
        Ok(_) => html_page(
            200,
            true,
            "OpenRouter is connected. Return to noevia to use it.",
        ),
        Err((status, msg)) => html_page(status, false, msg),
    }
}

#[cfg(feature = "rust-chatgpt-status")]
async fn chatgpt_broker(
    app: &Arc<App>,
) -> Result<Arc<crate::chatgpt_oauth_routes::Broker>, Box<Response<Body>>> {
    let Some(broker) = app.chatgpt_oauth.as_ref().map(Arc::clone) else {
        return Err(Box::new(json_error(404, CHATGPT_OFF_MESSAGE)));
    };
    let (a, b) = (Arc::clone(app), Arc::clone(&broker));
    match tokio::task::spawn_blocking(move || b.flag(&a)).await {
        Ok(Ok(true)) => Ok(broker),
        Ok(Ok(false)) => Err(Box::new(json_error(404, CHATGPT_OFF_MESSAGE))),
        _ => Err(Box::new(json_error(502, "ChatGPT sign-in failed."))),
    }
}

#[cfg(feature = "rust-chatgpt-status")]
async fn start_chatgpt(app: &Arc<App>, user: &str) -> Response<Body> {
    let broker = match chatgpt_broker(app).await {
        Ok(b) => b,
        Err(res) => return *res,
    };
    match broker.start(app, user).await {
        Ok(body) => {
            let flow_id = body.get("loginId").as_str().unwrap_or("").to_owned();
            let url = body
                .get("verificationUrl")
                .as_str()
                .unwrap_or("")
                .to_owned();
            let user_code = body.get("userCode").as_str().unwrap_or("").to_owned();
            let interval = body.get("interval").clone();
            if flow_id.is_empty() || url.is_empty() || user_code.is_empty() {
                return json_error(502, "ChatGPT sign-in returned an incomplete response.");
            }
            json_answer(
                200,
                &JValue::obj([
                    ("flowId", JValue::Str(flow_id)),
                    (
                        "interaction",
                        JValue::obj([
                            ("type", JValue::Str("deviceCode".into())),
                            ("url", JValue::Str(url)),
                            ("userCode", JValue::Str(user_code)),
                            ("interval", interval),
                        ]),
                    ),
                ]),
            )
        }
        Err(e) => json_error(e.status, &e.message),
    }
}

#[cfg(not(feature = "rust-chatgpt-status"))]
async fn start_chatgpt(_app: &Arc<App>, _user: &str) -> Response<Body> {
    json_error(404, CHATGPT_OFF_MESSAGE)
}

#[cfg(feature = "rust-chatgpt-status")]
async fn poll_chatgpt(app: &Arc<App>, user: &str, body: Body) -> Response<Body> {
    let broker = match chatgpt_broker(app).await {
        Ok(b) => b,
        Err(res) => return *res,
    };
    let flow_id = match read_flow_id(body).await {
        Ok(id) => id,
        Err(res) => return *res,
    };
    match broker.poll(app, user, &flow_id).await {
        Ok(resp) => json_answer(200, &map_chatgpt_poll(&resp)),
        Err(e) => json_error(e.status, &e.message),
    }
}

#[cfg(not(feature = "rust-chatgpt-status"))]
async fn poll_chatgpt(_app: &Arc<App>, _user: &str, _body: Body) -> Response<Body> {
    json_error(404, CHATGPT_OFF_MESSAGE)
}

#[cfg(feature = "rust-chatgpt-status")]
async fn cancel_chatgpt(app: &Arc<App>, user: &str, body: Body) -> Response<Body> {
    let broker = match chatgpt_broker(app).await {
        Ok(b) => b,
        Err(res) => return *res,
    };
    let flow_id = match read_flow_id(body).await {
        Ok(id) => id,
        Err(res) => return *res,
    };
    match broker.cancel(user, &flow_id) {
        Ok(_) => json_answer(200, &JValue::obj([("ok", JValue::Bool(true))])),
        Err(e) => json_error(e.status, &e.message),
    }
}

#[cfg(not(feature = "rust-chatgpt-status"))]
async fn cancel_chatgpt(_app: &Arc<App>, _user: &str, _body: Body) -> Response<Body> {
    json_error(404, CHATGPT_OFF_MESSAGE)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_rfc7636_s256_vector() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_challenge_s256(verifier), expected);
    }

    #[test]
    fn authorize_url_sets_canonical_openrouter_endpoint_and_pkce_params() {
        let cb = "https://noevia.example/api/providers/openrouter/auth/callback";
        let challenge = "abcDEF123_-";
        let state = "state-token-xyz";
        let built = openrouter_authorize_url(cb, challenge, state);
        let parsed = url::Url::parse(&built).unwrap();
        assert_eq!(parsed.scheme(), "https");
        assert_eq!(parsed.host_str(), Some("openrouter.ai"));
        assert_eq!(parsed.path(), "/auth");
        let params: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
        assert!(params.contains(&("callback_url".into(), cb.into())));
        assert!(params.contains(&("code_challenge".into(), challenge.into())));
        assert!(params.contains(&("code_challenge_method".into(), "S256".into())));
        assert!(params.contains(&("state".into(), state.into())));
    }

    #[test]
    fn callback_origin_validation_accepts_https_and_loopback_only() {
        assert_eq!(
            validate_callback_origin("https://noevia.example/").as_deref(),
            Some("https://noevia.example")
        );
        assert_eq!(
            validate_callback_origin("http://127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            validate_callback_origin("http://localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(validate_callback_origin("http://noevia.example"), None);
        assert_eq!(validate_callback_origin("https://u:p@noevia.example"), None);
        assert_eq!(validate_callback_origin("https://noevia.example?x=1"), None);
        assert_eq!(validate_callback_origin("https://noevia.example/sub"), None);
    }

    #[test]
    fn flow_store_enforces_isolation_single_use_expiry_cancel_and_limits() {
        let store = FlowStore::new();
        let t0 = 1_000_000;

        let (flow_id, state, challenge) = store.start("user-a", t0).unwrap();
        assert!(!flow_id.is_empty());
        assert!(!state.is_empty());
        assert!(!challenge.is_empty());
        assert_ne!(flow_id, state);

        // Waiting for owner.
        assert_eq!(
            store.poll("user-a", &flow_id, t0 + 1),
            Ok(PollResult::Waiting)
        );
        // Cross-user isolation on poll, cancel, callback.
        assert_eq!(
            store.poll("user-b", &flow_id, t0 + 1),
            Err(FlowLookupError::WrongUser)
        );
        assert_eq!(
            store.cancel("user-b", &flow_id, t0 + 1),
            Err(FlowLookupError::WrongUser)
        );
        assert_eq!(
            store.begin_exchange("user-b", &state, t0 + 1),
            Err(FlowLookupError::WrongUser)
        );
        assert_eq!(
            store.fail_by_state("user-b", &state, "denied", t0 + 1),
            Err(FlowLookupError::WrongUser)
        );
        // State mismatch fails closed.
        assert_eq!(
            store.begin_exchange("user-a", "wrong-state", t0 + 1),
            Err(FlowLookupError::NotFound)
        );

        // Owner begins exchange: verifier is taken once and matches challenge.
        let (ex_flow, verifier) = store.begin_exchange("user-a", &state, t0 + 2).unwrap();
        assert_eq!(ex_flow, flow_id);
        assert_eq!(pkce_challenge_s256(&verifier), challenge);
        // Second exchange attempt with same state fails (single-use).
        assert_eq!(
            store.begin_exchange("user-a", &state, t0 + 3),
            Err(FlowLookupError::NotWaiting)
        );
        // Cancel while exchanging prevents commit.
        assert_eq!(store.cancel("user-a", &flow_id, t0 + 4), Ok(true));
        assert!(!store.can_commit("user-a", &flow_id, t0 + 5));
        assert!(!store.mark_connected("user-a", &flow_id, "prov-1".into(), t0 + 5));
        assert_eq!(
            store.poll("user-a", &flow_id, t0 + 5),
            Ok(PollResult::Failed { code: "cancelled" })
        );

        // Expiry wipes verifier and reports expired.
        let (exp_id, exp_state, _) = store.start("user-a", t0 + 10).unwrap();
        assert_eq!(
            store.poll("user-a", &exp_id, t0 + 10 + FLOW_TTL_MS),
            Ok(PollResult::Expired)
        );
        assert_eq!(
            store.begin_exchange("user-a", &exp_state, t0 + 10 + FLOW_TTL_MS),
            Err(FlowLookupError::Expired)
        );

        // Happy-path connected transition.
        let (ok_id, ok_state, _) = store.start("user-a", t0 + 20).unwrap();
        assert!(store.begin_exchange("user-a", &ok_state, t0 + 21).is_ok());
        assert!(store.can_commit("user-a", &ok_id, t0 + 22));
        assert!(store.mark_connected("user-a", &ok_id, "prov-42".into(), t0 + 22));
        assert_eq!(
            store.poll("user-a", &ok_id, t0 + 23),
            Ok(PollResult::Connected {
                provider_id: "prov-42".into()
            })
        );

        // Concurrency cap per user.
        let t_cap = t0 + 100;
        for _ in 0..MAX_FLOWS_PER_USER {
            store.start("user-cap", t_cap).unwrap();
        }
        assert_eq!(
            store.start("user-cap", t_cap + 1),
            Err(FlowLookupError::TooManyForUser)
        );
        // Different user is unaffected.
        assert!(store.start("user-other", t_cap + 1).is_ok());
    }

    #[test]
    fn route_parser_handles_auth_paths_strictly() {
        assert_eq!(
            parse_route("/api/providers/openrouter/auth/start"),
            Some(ParsedRoute {
                kind: "openrouter".into(),
                op: AuthOp::Start
            })
        );
        assert_eq!(
            parse_route("/api/providers/chatgpt-oauth/auth/poll"),
            Some(ParsedRoute {
                kind: "chatgpt-oauth".into(),
                op: AuthOp::Poll
            })
        );
        assert_eq!(
            parse_route("/api/providers/openrouter/auth/cancel"),
            Some(ParsedRoute {
                kind: "openrouter".into(),
                op: AuthOp::Cancel
            })
        );
        assert_eq!(
            parse_route("/api/providers/openrouter/auth/callback"),
            Some(ParsedRoute {
                kind: "openrouter".into(),
                op: AuthOp::Callback
            })
        );
        assert_eq!(parse_route("/api/providers/openrouter/auth/extra"), None);
        assert_eq!(parse_route("/api/providers/openrouter/auth/start/"), None);
        assert_eq!(parse_route("/api/providers//auth/start"), None);
        assert_eq!(parse_route("/api/providers/openrouter/models"), None);
    }

    #[test]
    fn extract_exchanged_key_accepts_top_level_or_data_and_rejects_control_chars() {
        assert_eq!(
            extract_exchanged_key(&js_json::parse(r#"{"key":"sk-or-v1-test-key"}"#).unwrap())
                .as_deref()
                .map(String::as_str),
            Some("sk-or-v1-test-key")
        );
        assert_eq!(
            extract_exchanged_key(
                &js_json::parse(r#"{"data":{"key":"sk-or-v1-nested-key"}}"#).unwrap()
            )
            .as_deref()
            .map(String::as_str),
            Some("sk-or-v1-nested-key")
        );
        assert!(
            extract_exchanged_key(&js_json::parse(r#"{"key":"sk-or-v1-bad\nkey"}"#).unwrap())
                .is_none()
        );
        assert!(extract_exchanged_key(&js_json::parse(r#"{"key":""}"#).unwrap()).is_none());
        assert!(extract_exchanged_key(&js_json::parse(r#"{"other":"x"}"#).unwrap()).is_none());
    }

    #[tokio::test]
    async fn cancel_and_persist_serialize_under_commit_fence() {
        // Case 1: commit holds commit_fence -> concurrent cancel waits until commit finishes,
        // so the flow stays Connected and cancel never produces a 400 with an orphaned key.
        let store = Arc::new(FlowStore::new());
        let t0 = 2_000_000;
        let (flow1, state1, _) = store.start("user-a", t0).unwrap();
        assert!(store.begin_exchange("user-a", &state1, t0 + 1).is_ok());

        let fence = store.commit_fence.lock().await;
        assert!(store.can_commit("user-a", &flow1, t0 + 2));

        let store_bg = Arc::clone(&store);
        let flow1_bg = flow1.clone();
        let cancel_task =
            tokio::spawn(async move { store_bg.cancel_fenced("user-a", &flow1_bg, t0 + 3).await });

        tokio::task::yield_now().await;
        assert!(
            !cancel_task.is_finished(),
            "cancel must wait on commit_fence while persist is in progress"
        );
        assert!(store.mark_connected("user-a", &flow1, "prov-1".into(), t0 + 2));
        drop(fence);

        assert_eq!(cancel_task.await.unwrap(), Ok(false));
        assert_eq!(
            store.poll("user-a", &flow1, t0 + 4),
            Ok(PollResult::Connected {
                provider_id: "prov-1".into()
            })
        );

        // Case 2: cancel wins commit_fence first -> subsequent persist sees !can_commit and writes nothing.
        let dir = tempfile::tempdir().unwrap();
        let user = "11111111-2222-4333-8444-555555555555";
        std::fs::create_dir_all(dir.path().join("users").join(user)).unwrap();
        std::fs::write(dir.path().join("secrets.key"), [5u8; 32]).unwrap();
        let (flow2, state2, _) = store.start(user, t0 + 10).unwrap();
        assert!(store.begin_exchange(user, &state2, t0 + 11).is_ok());

        assert_eq!(store.cancel_fenced(user, &flow2, t0 + 12).await, Ok(true));
        let _fence = store.commit_fence.lock().await;
        assert!(!store.can_commit(user, &flow2, t0 + 13));
        assert!(!dir
            .path()
            .join("users")
            .join(user)
            .join("providers.json")
            .exists());
    }

    #[test]
    fn noisy_user_cannot_evict_another_users_connected_terminal_flow() {
        let store = FlowStore::new();
        let t0 = 3_000_000;

        let (victim_flow, victim_state, _) = store.start("victim", t0).unwrap();
        assert!(store
            .begin_exchange("victim", &victim_state, t0 + 1)
            .is_ok());
        assert!(store.mark_connected("victim", &victim_flow, "prov-v".into(), t0 + 2));

        // Attacker churns start + cancel far past MAX_TERMINAL_FLOWS_PER_USER and MAX_TOTAL_FLOWS.
        for i in 0..(MAX_TOTAL_FLOWS + 50) {
            let now = t0 + 10 + i as i64;
            let (fid, _, _) = store.start("noisy", now).unwrap();
            assert_eq!(store.cancel("noisy", &fid, now), Ok(true));
        }

        // Noisy user's terminal entries are bounded; victim's Connected flow is still intact.
        let noisy_count = store.lock().iter().filter(|e| e.user_id == "noisy").count();
        assert!(
            noisy_count <= MAX_TERMINAL_FLOWS_PER_USER,
            "noisy_count={noisy_count}"
        );
        assert_eq!(
            store.poll("victim", &victim_flow, t0 + 1000),
            Ok(PollResult::Connected {
                provider_id: "prov-v".into()
            })
        );
    }
}
