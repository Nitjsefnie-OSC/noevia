//! The inference gate's maintenance hold, from the Rust front's side (core
//! `inference-gate-client.cjs` `holdMaintenance` / `renewMaintenance` / `releaseMaintenance` and
//! `inference-maintenance.cjs`, sbstndalton/noevia#2187). The gate (`bins/noevia-inference-gate`)
//! is the one maintenance authority: a hold taken here is seen by every client of the router, Node
//! included, and Node's chat, which goes through the gate, waits for its end.
//!
//! A [`Hold`] always has an absolute deadline. While it lasts a task renews the gate's hold every
//! third of its idle limit (the gate ends a hold nobody renews), takes it again if the gate lost
//! it, and gives it back at the deadline. A hold dropped without [`Hold::release`] (a panic, a
//! cancelled task) gives its token back from `Drop`; if even that cannot run, the gate ends the
//! hold by itself after its idle limit. A dropped HTTP client never reaches this: the work runs on
//! its own spawned task, which owns the hold.
//!
//! Without an admin token, or when nothing at the engine address knows the hold (404), a hold is a
//! lease on Node's own maintenance gate instead ([`node_lease`](super::node_lease)): renewed the same
//! way, but a lease that ends is never taken again: [`Hold::may_start`] stops the work before any step
//! the lease is not sure to outlast, because Node's work may run once it ends.

use super::lease;
use super::node_lease::{LeaseGrant, NodeLeases};
use super::recovery::{Registry, SETTLE};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ADMIN_HEADER: &str = "x-noevia-gate-admin";
const CLIENT_HEADER: &str = "x-noevia-client";
/// `RELEASE_TIMEOUT_MS`.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// A gate found without the hold API is asked again after this.
const REPROBE: Duration = Duration::from_secs(5 * 60);
/// How long a renewal that finds the hold gone waits for the engine when it takes the hold again.
const RETAKE_WAIT: Duration = Duration::from_secs(10);
const MAX_WAIT: Duration = Duration::from_secs(600);

/// A hold the gate granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub token: String,
    pub idle_ttl: Duration,
}

/// Why the gate gave no hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateFault {
    /// The gate answered with a refusal of its own (`gate_error`): HTTP status, code, text.
    Refused {
        status: u16,
        code: String,
        message: String,
    },
    /// No (usable) answer: `engine_unavailable`, 502.
    Unavailable,
}

impl GateFault {
    /// 409 `engine_busy` and 503 `maintenance_held`: work is running or another client holds it.
    pub fn busy(&self) -> bool {
        matches!(self, GateFault::Refused { status, code, .. }
            if (*status == 409 && code != "automated_load_denied")
                || code == "engine_busy"
                || code == "maintenance_held")
    }
    pub fn status(&self) -> u16 {
        match self {
            GateFault::Refused { status, .. } => *status,
            GateFault::Unavailable => 502,
        }
    }
    /// The gate's refusal code (`engine_unavailable` when it gave no usable answer).
    pub fn code(&self) -> String {
        match self {
            GateFault::Refused { code, .. } => code.clone(),
            GateFault::Unavailable => "engine_unavailable".into(),
        }
    }
    pub fn message(&self) -> String {
        match self {
            GateFault::Refused { message, .. } => message.clone(),
            GateFault::Unavailable => {
                "The local model engine is not answering. Try again shortly.".into()
            }
        }
    }
}

fn is_token(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

pub struct Gate {
    client: crate::egress::Client,
    base: String,
    token: Option<zeroize::Zeroizing<String>>,
    /// `INFERENCE_GATE_USER_TOKEN` and `INFERENCE_GATE_AGENT_TOKEN`: the secrets the gate wants
    /// beside a `user` or an `agent` class. A lane is sent only with its own secret.
    user_token: Option<String>,
    agent_token: Option<String>,
    /// Optional `INFERENCE_GATE_BACKGROUND_TOKEN`, zeroized on drop and redacted from `Debug`.
    /// When unset, `Lane::Background` falls back to `agent_token` (never the admin token).
    background_token: Option<zeroize::Zeroizing<String>>,
    /// The engine key, sent as the bearer on gateway chat calls (never logged).
    api_key: Option<String>,
    absent_at: Mutex<Option<Instant>>,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gate")
            .field("base", &self.base)
            .field("admin", &self.token.is_some())
            .field("user_token", &self.user_token.is_some())
            .field("agent_token", &self.agent_token.is_some())
            .field("background_token", &self.background_token.is_some())
            .finish_non_exhaustive()
    }
}

/// The whole body of `res` when it ends within `cap` bytes; `None` when it breaks off, cannot be read or is
/// longer (reading stops at the cap, so a long reply is never buffered whole).
pub(super) async fn read_capped(res: &mut reqwest::Response, cap: usize) -> Option<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        match res.chunk().await {
            Ok(Some(chunk)) => {
                if bytes.len() + chunk.len() > cap {
                    return None;
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => return Some(bytes),
            Err(_) => return None,
        }
    }
}

impl Gate {
    pub fn new(base: &str, admin_token: Option<&str>) -> Result<Gate, String> {
        let client = crate::egress::Client::builder()
            .no_redirects()
            .no_proxy()
            .build()
            .map_err(|e| format!("inference gate client: {e}"))?;
        Ok(Gate {
            client,
            base: base.to_owned(),
            token: admin_token
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|token| zeroize::Zeroizing::new(token.to_owned())),
            user_token: None,
            agent_token: None,
            background_token: None,
            api_key: None,
            absent_at: Mutex::new(None),
        })
    }

    /// The gate's lane secrets (`INFERENCE_GATE_USER_TOKEN`, `INFERENCE_GATE_AGENT_TOKEN`), each
    /// sent only beside its own lane. Blank is none. Never logged or shown.
    #[must_use]
    pub fn with_lane_tokens(mut self, user: Option<&str>, agent: Option<&str>) -> Self {
        let clean = |t: Option<&str>| {
            t.map(str::trim)
                .filter(|t| {
                    !t.is_empty()
                        && !self
                            .token
                            .as_deref()
                            .is_some_and(|admin| server_auth::js::ct_eq(admin, t))
                })
                .map(str::to_owned)
        };
        self.user_token = clean(user);
        self.agent_token = clean(agent);
        self
    }

    /// Optional dedicated secret (`INFERENCE_GATE_BACKGROUND_TOKEN`) for `Lane::Background`.
    /// Blank is none (falls back to `agent_token`). Zeroized on drop, never logged, and never
    /// sent if equal to the admin token.
    #[must_use]
    pub fn with_background_token(mut self, background: Option<&str>) -> Self {
        self.background_token = background
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| zeroize::Zeroizing::new(t.to_owned()));
        self
    }

    /// The lane token for `Lane::Background`: dedicated background token if configured, else
    /// `agent_token` (the gate caps upward by token ceiling, so an agent token can request
    /// `background` class). Never returns the admin token.
    fn background_token(&self) -> Option<&str> {
        let candidate = self
            .background_token
            .as_deref()
            .map(String::as_str)
            .or(self.agent_token.as_deref())?;
        if self
            .token
            .as_deref()
            .is_some_and(|admin| server_auth::js::ct_eq(admin, candidate))
        {
            return None;
        }
        Some(candidate)
    }

    /// The inference gate's base URL.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// True iff `url` parses as HTTP(S) and has the exact same origin (scheme, host, port) as this
    /// gate's `base` URL. Used to guarantee `INFERENCE_GATE_USER_TOKEN` is never sent externally.
    pub fn same_origin(&self, url: &str) -> bool {
        let (Ok(a), Ok(b)) = (reqwest::Url::parse(&self.base), reqwest::Url::parse(url)) else {
            return false;
        };
        matches!(b.scheme(), "http" | "https") && a.origin() == b.origin()
    }

    /// User-lane headers (`x-noevia-class: user`, `x-noevia-class-token`, `x-noevia-ticket`) for
    /// local-gate calls that authenticate on the interactive user lane (e.g. native auto-router).
    pub fn user_lane_headers(&self, ticket: &str) -> Vec<(&'static str, HeaderValue)> {
        self.lane_headers(crate::inference_queue::Lane::User, ticket)
    }

    /// Whether the user lane's own secret is set and valid as an HTTP header value.
    pub fn has_user_token(&self) -> bool {
        self.user_token
            .as_deref()
            .is_some_and(|t| HeaderValue::from_str(t).is_ok())
    }

    /// Whether the agent lane's own secret is set and valid as an HTTP header value.
    pub fn has_agent_token(&self) -> bool {
        self.agent_token
            .as_deref()
            .is_some_and(|t| HeaderValue::from_str(t).is_ok())
    }

    /// Whether the required lane secret for `lane` is configured (`user` needs
    /// `INFERENCE_GATE_USER_TOKEN`, `agent` needs `INFERENCE_GATE_AGENT_TOKEN`).
    pub fn has_lane_token(&self, lane: crate::inference_queue::Lane) -> bool {
        match lane {
            crate::inference_queue::Lane::User => self.has_user_token(),
            crate::inference_queue::Lane::Agent => self.has_agent_token(),
            crate::inference_queue::Lane::Background => true,
        }
    }

    /// The engine key sent as the bearer of [`Gate::chat_completions`]. Blank is none.
    #[must_use]
    pub fn with_api_key(mut self, key: Option<&str>) -> Self {
        self.api_key = key
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_owned);
        self
    }

    /// The class, client-label, class-secret and ticket headers for `lane`, shared by web
    /// interactive chat leases (`queue_headers`), user-lane local callers (`user_lane_headers`),
    /// and inbound gateway calls (`chat_completions`) so every caller follows the exact same gate
    /// header contract. Each lane carries only its own secret.
    fn lane_headers(
        &self,
        lane: crate::inference_queue::Lane,
        ticket: &str,
    ) -> Vec<(&'static str, HeaderValue)> {
        let mut out = vec![
            ("x-noevia-class", HeaderValue::from_static(lane.as_str())),
            (CLIENT_HEADER, HeaderValue::from_static("front")),
        ];
        let secret = match lane {
            crate::inference_queue::Lane::User => self.user_token.as_deref(),
            crate::inference_queue::Lane::Agent => self.agent_token.as_deref(),
            crate::inference_queue::Lane::Background => self.background_token(),
        };
        if let Some(mut token) = secret.and_then(|t| HeaderValue::from_str(t).ok()) {
            token.set_sensitive(true);
            out.push(("x-noevia-class-token", token));
        }
        if let Ok(ticket) = HeaderValue::from_str(ticket) {
            out.push(("x-noevia-ticket", ticket));
        }
        out
    }

    /// One `POST /v1/chat/completions` through the gate on `lane` (`Lane::User` only for an
    /// admin-issued owner-class token, `Lane::Agent` for ordinary gateway tokens), with its own
    /// ticket. There is no overall timeout: the reply may wait in the queue or for a swap, and a
    /// caller that drops this future leaves the queue. Returns the response when its headers arrive.
    pub async fn chat_completions(
        &self,
        body: Vec<u8>,
        lane: crate::inference_queue::Lane,
        ticket: &str,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let mut req = self
            .client
            .post(format!("{}/v1/chat/completions", self.base))
            .header(CONTENT_TYPE, "application/json");
        for (name, value) in self.lane_headers(lane, ticket) {
            req = req.header(name, value);
        }
        if let Some(k) = self.api_key.as_deref().and_then(crate::bearer::bearer) {
            req = req.header(reqwest::header::AUTHORIZATION, k);
        }
        req.body(body).send().await
    }

    /// The class headers of the request being made in this task, if it set a lane
    /// (`inference_queue::QUEUED`): class, ticket and, when one is configured, the class secret.
    fn queue_headers(&self) -> Vec<(&'static str, HeaderValue)> {
        let Ok(queued) = crate::inference_queue::QUEUED.try_with(Clone::clone) else {
            return Vec::new();
        };
        self.lane_headers(queued.lane, &queued.ticket)
    }

    /// One read of a gate route that answers JSON: the body of a 200, `None` for anything else (no
    /// such route, an error, no answer, an oversized or non-JSON body).
    async fn read_json(&self, path_and_query: &str) -> Option<Value> {
        let mut request = self
            .client
            .get(format!("{}{path_and_query}", self.base))
            .header(CLIENT_HEADER, "front")
            .timeout(CALL_TIMEOUT);
        // The queue routes want the gate's service token.
        if let Some((name, value)) = self.admin_header() {
            request = request.header(name, value);
        }
        let mut res = request.send().await.ok()?;
        if res.status().as_u16() != 200 {
            return None;
        }
        let bytes = read_capped(&mut res, 16 * 1024).await?;
        serde_json::from_slice(&bytes).ok()
    }

    /// `GET /internal/queue?ticket=<id>`: where one waiting request stands. `None`: the gate has no
    /// such route, does not know the ticket (it runs or is done) or does not answer.
    pub async fn queue_ticket(&self, ticket: &str) -> Option<Value> {
        let ok = !ticket.is_empty()
            && ticket.len() <= 64
            && ticket
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !ok {
            return None;
        }
        self.read_json(&format!("/internal/queue?ticket={ticket}"))
            .await
    }

    /// `GET /gate/v1/events`: the feed of the user lane's request (or lease) with this ticket, once the gate has it
    /// (it waits a while for a request not yet there). `None`: no such feed or route, too many feeds, no answer.
    /// The lane's own secret opens it, never the admin token; without one there is no feed.
    pub(crate) async fn events(&self, ticket: &str) -> Option<reqwest::Response> {
        if !self.has_user_token() {
            return None;
        }
        let mut request = self
            .client
            .get(format!("{}/gate/v1/events", self.base))
            .header(reqwest::header::ACCEPT, "text/event-stream");
        for (name, value) in self.user_lane_headers(ticket) {
            request = request.header(name, value);
        }
        // The gate waits 10 s for a ticket it does not know yet.
        let sent = tokio::time::timeout(Duration::from_secs(15), request.send()).await;
        let res = sent.ok()?.ok()?;
        let stream = res
            .headers()
            .get(CONTENT_TYPE)
            .is_some_and(|t| t.as_bytes().starts_with(b"text/event-stream"));
        (res.status().as_u16() == 200 && stream).then_some(res)
    }

    /// `GET /internal/queue`: the gate's counts for every lane. `None`: no such route or no answer.
    pub async fn queue_global(&self) -> Option<Value> {
        self.read_json("/internal/queue").await
    }

    /// `GET /gate/v1/agent-status`: the always-online agent's status as the gate rebuilt it (admin
    /// token). `Absent`: no admin token here to ask with, or the gate has no such route (404, or
    /// 403 on a gate that is told not to serve it); `Unavailable`: the route is there but gave no
    /// usable body.
    pub async fn agent_status(&self) -> crate::agent_status_routes::Read {
        use crate::agent_status_routes::Read;
        let Some((name, value)) = self.admin_header() else {
            return Read::Absent;
        };
        let sent = self
            .client
            .get(format!("{}/gate/v1/agent-status", self.base))
            .header(CLIENT_HEADER, "front")
            .header(name, value)
            .timeout(CALL_TIMEOUT)
            .send()
            .await;
        let Ok(mut res) = sent else {
            return Read::Unavailable;
        };
        match res.status().as_u16() {
            200 => {}
            404 => return Read::Absent,
            _ => return Read::Unavailable,
        }
        let Some(bytes) = read_capped(&mut res, agent_status::MAX_DOCUMENT_BYTES).await else {
            return Read::Unavailable;
        };
        serde_json::from_slice(&bytes).map_or(Read::Unavailable, Read::Body)
    }

    /// Whether this process can ask for holds at all (an admin token is set).
    pub fn has_admin(&self) -> bool {
        self.token.is_some()
    }

    fn absent(&self) -> bool {
        self.absent_at
            .lock()
            .map(|a| a.is_some_and(|t| t.elapsed() < REPROBE))
            .unwrap_or(false)
    }

    fn mark_absent(&self, absent: bool) {
        if let Ok(mut a) = self.absent_at.lock() {
            *a = absent.then(Instant::now);
        }
    }

    /// A JSON answer of the gate's own endpoints: (status, body when JSON).
    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<(u16, Option<Value>), GateFault> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            HeaderName::from_static(CLIENT_HEADER),
            HeaderValue::from_static("front"),
        );
        if let Some(t) = self
            .token
            .as_deref()
            .and_then(|t| HeaderValue::from_str(t).ok())
        {
            let mut t = t;
            t.set_sensitive(true);
            headers.insert(HeaderName::from_static(ADMIN_HEADER), t);
        }
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.base))
            .headers(headers)
            .timeout(timeout);
        if let Some(b) = body {
            req = req.body(b.to_string());
        }
        let res = req.send().await.map_err(|_| GateFault::Unavailable)?;
        let status = res.status().as_u16();
        // The gate's answers are small; a larger one is not the gate's.
        let bytes = res.bytes().await.map_err(|_| GateFault::Unavailable)?;
        if bytes.len() > 16 * 1024 {
            return Err(GateFault::Unavailable);
        }
        Ok((status, serde_json::from_slice(&bytes).ok()))
    }

    /// `refusalOf(status, body)`: the gate's own refusal, when the body is one.
    fn refusal(status: u16, body: &Option<Value>) -> Option<GateFault> {
        let e = body.as_ref()?.get("error")?;
        if e.get("type")?.as_str()? != "gate_error" {
            return None;
        }
        let code = e.get("code")?.as_str()?.to_owned();
        let message = e
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(|m| clip(m, 300))
            .unwrap_or_else(|| "The inference gate refused the request.".into());
        Some(GateFault::Refused {
            status,
            code,
            message,
        })
    }

    /// Takes the gate's maintenance hold, waiting up to `wait` for the engine to be idle.
    /// `Ok(None)`: no admin token, or nothing at the engine address knows the hold.
    pub async fn hold(&self, reason: &str, wait: Duration) -> Result<Option<Grant>, GateFault> {
        if self.token.is_none() || self.absent() {
            return Ok(None);
        }
        let wait = wait.min(MAX_WAIT);
        let wait_ms = u64::try_from(wait.as_millis()).unwrap_or(0);
        let (status, body) = self
            .call(
                reqwest::Method::POST,
                "/gate/v1/maintenance",
                Some(serde_json::json!({ "reason": clip(reason, 300), "wait_ms": wait_ms })),
                wait + Duration::from_secs(10),
            )
            .await?;
        if status != 404 {
            self.mark_absent(false);
        }
        if status == 201 {
            if let Some(token) = body
                .as_ref()
                .and_then(|b| b.get("hold"))
                .and_then(Value::as_str)
                .filter(|t| is_token(t))
            {
                let ttl = body
                    .as_ref()
                    .and_then(|b| b.get("idle_ttl_ms"))
                    .and_then(Value::as_u64)
                    .filter(|v| *v > 0)
                    .unwrap_or(60_000);
                return Ok(Some(Grant {
                    token: token.to_owned(),
                    idle_ttl: Duration::from_millis(ttl),
                }));
            }
        }
        let refusal = Self::refusal(status, &body);
        if status == 404
            && refusal
                .as_ref()
                .is_none_or(|r| matches!(r, GateFault::Refused { code, .. } if code == "not_found"))
        {
            self.mark_absent(true);
            return Ok(None);
        }
        Err(refusal.unwrap_or(GateFault::Unavailable))
    }

    /// Keeps the hold from expiring. `Some(true)`: renewed; `Some(false)`: it has ended; `None`: no answer.
    pub async fn renew(&self, token: &str, reason: Option<&str>) -> Option<bool> {
        if !is_token(token) {
            return Some(false);
        }
        let body = reason
            .map(|r| serde_json::json!({ "reason": clip(r, 300) }))
            .unwrap_or_else(|| serde_json::json!({}));
        match self
            .call(
                reqwest::Method::POST,
                &format!("/gate/v1/maintenance/{token}/renew"),
                Some(body),
                CALL_TIMEOUT,
            )
            .await
        {
            Ok((200, _)) => Some(true),
            Ok((404, _)) => Some(false),
            _ => None,
        }
    }

    /// Gives the hold back; best effort (the gate ends an unrenewed hold by itself).
    pub async fn release(&self, token: &str) {
        if is_token(token) {
            let _ = self
                .call(
                    reqwest::Method::DELETE,
                    &format!("/gate/v1/maintenance/{token}"),
                    None,
                    CALL_TIMEOUT,
                )
                .await;
        }
    }

    /// The admin header (`inference-gate-client.cjs` `adminHeaders()`), when a token is set: what a
    /// forced unload that may end a request in progress carries.
    pub fn admin_header(&self) -> Option<(HeaderName, HeaderValue)> {
        let mut value = HeaderValue::from_str(self.token.as_deref()?).ok()?;
        value.set_sensitive(true);
        Some((HeaderName::from_static(ADMIN_HEADER), value))
    }

    /// Whether any client holds the gate's maintenance hold now (`GET /gate/v1/status`).
    pub async fn held(&self) -> Option<bool> {
        match self
            .call(reqwest::Method::GET, "/gate/v1/status", None, CALL_TIMEOUT)
            .await
        {
            Ok((200, Some(b))) => b
                .get("maintenance")
                .and_then(|m| m.get("held"))
                .and_then(Value::as_bool),
            _ => None,
        }
    }
}

/// `X-Noevia-Lease`: the header a request carries to run under a lease.
pub const LEASE_HEADER: &str = "x-noevia-lease";
/// The gate's event stream is not larger than this per event (`MAX_EVENT_BYTES`); a longer one is not the gate's.
const MAX_EVENT_BYTES: usize = 16 * 1024;
/// The longest a lease request is left open (the gate's own queue limit ends it sooner).
const LEASE_WAIT: Duration = Duration::from_secs(15 * 60);

/// A refusal of a lease (`GateError`): the gate's own, or the engine not answering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRefusal {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

impl LeaseRefusal {
    pub(super) fn unavailable() -> Self {
        LeaseRefusal {
            status: 502,
            code: "engine_unavailable".into(),
            message: "The local model engine is not answering. Try again shortly.".into(),
            retryable: true,
        }
    }
}

/// A lease the gate granted on a model: requests under it carry [`LEASE_HEADER`]. It is given back by
/// [`Lease::release`], or in the background when it is dropped (a client that left, a failed step).
pub struct Lease {
    gate: Arc<Gate>,
    token: String,
    /// The model the gate's grant names, when it names one.
    model: Option<String>,
    released: bool,
}

impl Lease {
    /// The one model this lease holds, in the gate's own words (its `granted` event). The gate runs no
    /// request for another model under it (`lease_model_mismatch`).
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn header(&self) -> (HeaderName, HeaderValue) {
        (
            HeaderName::from_static(LEASE_HEADER),
            HeaderValue::from_str(&self.token).unwrap_or_else(|_| HeaderValue::from_static("")),
        )
    }

    /// Gives the lease back (best effort: the gate ends an idle lease on its own).
    pub async fn release(mut self) {
        self.released = true;
        self.gate.release_lease(&self.token).await;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (gate, token) = (Arc::clone(&self.gate), self.token.clone());
            rt.spawn(async move { gate.release_lease(&token).await });
        }
    }
}

impl Gate {
    /// `acquire(model)`: waits in the gate's queue for a lease on `model`. `Ok(None)`: no gate answers at the engine
    /// address (404 without a refusal), so the work runs without a lease. Dropping this future leaves the queue (the
    /// stream is closed), which is how a client that goes away starts no switch.
    pub async fn lease(self: &Arc<Self>, model: &str) -> Result<Option<Lease>, LeaseRefusal> {
        let queue_headers = self.queue_headers();
        let mut asking = self
            .client
            .post(format!("{}/gate/v1/leases", self.base))
            .header(CONTENT_TYPE, "application/json");
        if !queue_headers.iter().any(|(name, _)| *name == CLIENT_HEADER) {
            asking = asking.header(CLIENT_HEADER, "front");
        }
        for (name, value) in queue_headers {
            asking = asking.header(name, value);
        }
        let mut res = asking
            .timeout(LEASE_WAIT)
            .body(serde_json::json!({ "model": model, "holder": "front" }).to_string())
            .send()
            .await
            .map_err(|_| LeaseRefusal::unavailable())?;
        let status = res.status().as_u16();
        let stream = res.status().is_success()
            && res
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|t| t.starts_with("text/event-stream"));
        if !stream {
            // `None`: the reply broke off, could not be read or ran past the cap; only a whole
            // reply can say that no gate is there.
            let bytes = read_capped(&mut res, MAX_EVENT_BYTES).await;
            let body: Option<Value> = bytes
                .as_deref()
                .and_then(|b| serde_json::from_slice(b).ok());
            if let Some(e) = body
                .as_ref()
                .and_then(|b| b.get("error"))
                .filter(|e| e.get("type").and_then(Value::as_str) == Some("gate_error"))
            {
                // A gate error without a usable code is still the gate answering: fail closed.
                let Some(code) = e.get("code").and_then(Value::as_str).filter(|c| {
                    (1..=64).contains(&c.len())
                        && c.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                }) else {
                    return Err(LeaseRefusal::unavailable());
                };
                return Err(LeaseRefusal {
                    status,
                    code: code.to_owned(),
                    message: e
                        .get("message")
                        .and_then(Value::as_str)
                        .filter(|m| !m.is_empty())
                        .map(|m| clip(m, 300))
                        .unwrap_or_else(|| "The inference gate refused the request.".into()),
                    retryable: e.get("retryable") == Some(&Value::Bool(true)),
                });
            }
            return if status == 404 && bytes.is_some() {
                Ok(None)
            } else {
                Err(LeaseRefusal::unavailable())
            };
        }
        let mut buffer = String::new();
        loop {
            let chunk = match res.chunk().await {
                Ok(Some(c)) => c,
                _ => return Err(LeaseRefusal::unavailable()),
            };
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(end) = buffer.find("\n\n") {
                // The event's bytes, its blank line included, are bounded before the event is copied or
                // parsed: an oversize event is not the gate's, so the lease fails closed (#3145).
                if end + 2 > MAX_EVENT_BYTES {
                    return Err(LeaseRefusal::unavailable());
                }
                let block: String = buffer.drain(..end + 2).collect();
                let (mut event, mut data) = ("message", String::new());
                for line in block.split('\n') {
                    if let Some(e) = line.strip_prefix("event:") {
                        event = e.trim();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        data.push_str(d.trim());
                    }
                }
                let data: Option<Value> = serde_json::from_str(&data).ok();
                match event {
                    "granted" => {
                        let token = data
                            .as_ref()
                            .and_then(|d| d.get("lease"))
                            .and_then(Value::as_str)
                            .filter(|t| is_token(t))
                            .ok_or_else(LeaseRefusal::unavailable)?;
                        return Ok(Some(Lease {
                            gate: Arc::clone(self),
                            token: token.to_owned(),
                            model: data
                                .as_ref()
                                .and_then(|d| d.get("model"))
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            released: false,
                        }));
                    }
                    "error" => {
                        let d = data.as_ref();
                        return Err(LeaseRefusal {
                            status: 503,
                            code: d
                                .and_then(|d| d.get("code"))
                                .and_then(Value::as_str)
                                .unwrap_or("gate_error")
                                .to_owned(),
                            message: d
                                .and_then(|d| d.get("message"))
                                .and_then(Value::as_str)
                                .filter(|m| !m.is_empty())
                                .map(|m| clip(m, 300))
                                .unwrap_or_else(|| {
                                    "The inference gate refused the request.".into()
                                }),
                            retryable: d.and_then(|d| d.get("retryable"))
                                == Some(&Value::Bool(true)),
                        });
                    }
                    _ => {}
                }
            }
            if buffer.len() > MAX_EVENT_BYTES {
                return Err(LeaseRefusal::unavailable());
            }
        }
    }

    async fn release_lease(&self, token: &str) {
        let _ = self
            .client
            .delete(format!("{}/gate/v1/leases/{token}", self.base))
            .timeout(CALL_TIMEOUT)
            .send()
            .await;
    }
}

/// Added to a step's limit for what it does around its router call (reading models.ini).
const STEP_MARGIN: Duration = Duration::from_secs(15);

const RELEASE_LIMIT: Duration = Duration::from_secs(30);
const EXPIRY_MARGIN: Duration = Duration::from_millis(100);

/// sbstndalton/noevia#2641: how a lease on Node's gate is covered. With `node`
/// (`NOEVIA_RUST_LEASE_COVERAGE=node`) a lease follows Node's own lifecycle for one
/// (inference-maintenance.cjs `nativeHolding`/`lose`, `assertCovered`, `dispatchSignal`): a renewal
/// lapsing within `margin`, the hard limit within it, or an ended lease is the loss, which ends the
/// calls in flight ([`Hold::lost_wait`]) and gives the lease back owing the recovery; a step starts
/// while it is covered by renewal ([`Hold::assert_covered`]), not only when one confirmation outlasts
/// it. Off (the default) every hold behaves exactly as before.
#[derive(Debug, Clone)]
pub struct Coverage {
    pub node: bool,
    /// Node's `coverageMarginMs`.
    pub margin: Duration,
    /// Where a lost hold without a repair worker of its own owes its settle (Node's `recoveries`).
    pub recoveries: Arc<Registry>,
}

impl Default for Coverage {
    fn default() -> Self {
        Coverage {
            node: false,
            margin: STEP_MARGIN,
            recoveries: Arc::new(Registry::default()),
        }
    }
}

/// Node's reasons a lease is lost or does not cover a step (`lose(why)`, `coverageError(why)`).
pub(crate) const PASSED: &str = "passed its limit";
pub(crate) const NOT_RENEWED: &str = "could not be renewed";
pub(crate) const ENDED: &str = "was ended by the lease authority";
const CANNOT_COVER: &str = "cannot cover the next step";
/// sbstndalton/noevia#2356: the memory watchdog preempted the hold before its forced unload.
pub(crate) const PREEMPTED: &str = "was preempted by the memory watchdog";

/// Node's `coverageError(why)` text (503, `maintenanceCoverageLost`).
pub fn coverage_message(why: &str) -> String {
    format!("The maintenance lease {why}, so this work stopped before changing anything else.")
}

/// The line Node's `lose(why)` logs.
fn loss_line(why: &str) -> String {
    format!("[models] this process's maintenance lease {why}; its work stops before its next step, and chat stays paused until it ends")
}

#[derive(Clone, Copy, PartialEq)]
enum ReleaseState {
    Idle,
    Pending,
    Acknowledged,
    Expired,
    Unconfirmed,
}

struct Shared {
    /// The gate's hold token, or the id of Node's lease.
    token: Mutex<Option<String>>,
    released: AtomicBool,
    /// Wakes the renewer when the hold ends, so it stops by itself (and gives back a hold it was
    /// retaking at that moment) rather than being aborted mid-call.
    wake: tokio::sync::Notify,
    deadline: Mutex<Instant>,
    /// Node's lease only: when Node last confirmed it, and how long that confirmation lasts.
    confirmed: Mutex<Instant>,
    lease_ttl: Option<Duration>,
    /// When Node ends the lease whatever happens.
    lease_end: Option<Instant>,
    lost: AtomicBool,
    // Independent lease identity: taking the renewal token never proves DELETE completed.
    lease_id: Option<String>,
    node_generation: u64,
    // Upper bound measured after the grant arrived, unlike confirmed/lease_end (lower bounds).
    expires_by: Option<Instant>,
    release: Mutex<ReleaseState>,
    release_wake: tokio::sync::Notify,
    /// The authority's lease this hold is (row J): its fence. `None` for the gate's hold.
    auth: Option<(lease::Authority, lease::Grant)>,
    /// #2641 ([`Coverage`]): Node's lifecycle for this lease, its margin, why it was lost, the
    /// in-flight calls' wake, and where it owes its settle when let go after a loss.
    node: bool,
    margin: Duration,
    why: Mutex<Option<&'static str>>,
    lost_wake: tokio::sync::Notify,
    settle: Option<Arc<Registry>>,
    /// The release found the recovery required (decided under the release lock): letting the hold
    /// go owes the settle even without a loss of its own (a fenced or already-owed lease).
    owes_settle: AtomicBool,
    /// `let_go` ran (Node's release is idempotent: `if(released)return`).
    let_go_done: AtomicBool,
    /// #2356: the memory watchdog preempted this hold ([`Shared::preempt`]): it is lost, whatever its
    /// kind (the gate's hold too, which otherwise goes on when its token is lost).
    preempted: AtomicBool,
}

impl Shared {
    fn new(
        token: Option<String>,
        deadline: Instant,
        lease_ttl: Option<Duration>,
        lease_end: Option<Instant>,
        expires_by: Option<Instant>,
    ) -> Arc<Shared> {
        Arc::new(Shared {
            lease_id: lease_ttl.and(token.clone()),
            node_generation: 0,
            expires_by,
            release: Mutex::new(ReleaseState::Idle),
            release_wake: tokio::sync::Notify::new(),
            token: Mutex::new(token),
            released: AtomicBool::new(false),
            wake: tokio::sync::Notify::new(),
            deadline: Mutex::new(deadline),
            confirmed: Mutex::new(Instant::now()),
            lease_ttl,
            lease_end,
            lost: AtomicBool::new(false),
            auth: None,
            node: false,
            margin: STEP_MARGIN,
            why: Mutex::new(None),
            lost_wake: tokio::sync::Notify::new(),
            settle: None,
            owes_settle: AtomicBool::new(false),
            let_go_done: AtomicBool::new(false),
            preempted: AtomicBool::new(false),
        })
    }

    /// Whether the authority still holds this lease, covering `step` from now (no authority: true).
    fn fenced(&self, step: Duration) -> bool {
        self.auth
            .as_ref()
            .is_none_or(|(a, g)| a.covers(&g.id, g.generation, step))
    }

    /// inference-maintenance.cjs `assertCovered(step)` (Delta review P2): not lost, the last
    /// confirmation (and the authority's lease) not lapsing within the margin, and the step plus the
    /// margin inside the hard limit. A long step is covered by renewal, not by its whole length
    /// fitting one confirmation. A lapse within the margin or a passed hard limit is the loss itself
    /// (Node's `c.lose()`): sticky, so the release owes the settle; a step that merely does not fit
    /// is refused without it (`lose`: whether this check may mark the loss). Always true for the
    /// gate's hold.
    fn covers(&self, step: Duration, lose: bool) -> bool {
        let Some(ttl) = self.lease_ttl else {
            return true;
        };
        if self.lost.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        let alive =
            self.auth.as_ref().is_none_or(|(a, g)| {
                a.covers_step(&g.id, g.generation, STEP_MARGIN, Duration::ZERO)
            }) && self
                .confirmed
                .lock()
                .is_ok_and(|at| now + STEP_MARGIN < *at + ttl)
                && self.lease_end.is_none_or(|end| now + STEP_MARGIN < end);
        if !alive {
            if lose {
                self.lose_at_margin();
            }
            return false;
        }
        self.auth
            .as_ref()
            .is_none_or(|(a, g)| a.covers_step(&g.id, g.generation, STEP_MARGIN, step))
            && self
                .lease_end
                .is_none_or(|end| now + step + STEP_MARGIN < end)
    }

    /// #2356: the memory watchdog's preemption, before its forced unload. Synchronous, it never waits:
    /// the hold is lost as preempted, so every coverage check and write fence refuses from now on, the
    /// calls in flight end ([`Hold::lost_wait`]) and the work is told why ([`PREEMPTED`]). With Node's
    /// lifecycle this is Node's `lose()` (the renewer gives the lease back owing the recovery); the
    /// gate's hold and a plain lease keep excluding until the work lets them go. False for a hold
    /// already let go, being given back, or lost for another reason.
    fn preempt(&self) -> bool {
        let state = self.release.lock().unwrap_or_else(|p| p.into_inner());
        if *state != ReleaseState::Idle
            || self.released.load(Ordering::Acquire)
            || self.lost.load(Ordering::Acquire)
        {
            return false;
        }
        self.preempted.store(true, Ordering::Release);
        {
            let mut why = self.why.lock().unwrap_or_else(|p| p.into_inner());
            why.get_or_insert(PREEMPTED);
        }
        self.lost.store(true, Ordering::Release);
        drop(state);
        eprintln!("{}", loss_line(PREEMPTED));
        self.lost_wake.notify_waiters();
        if self.node {
            // Node's lifecycle: the renewer gives the lease back now. Any other hold keeps renewing,
            // so it excludes until the work lets it go.
            self.wake.notify_one();
        }
        true
    }

    /// Node's `lose()` from a coverage check: only while the hold is not being given back.
    fn lose_at_margin(&self) {
        let state = self.release.lock().unwrap_or_else(|p| p.into_inner());
        if *state == ReleaseState::Idle && !self.lost.swap(true, Ordering::AcqRel) {
            eprintln!("[models] this front's maintenance lease could not be renewed in time; the work stops before its next step");
        }
    }

    /// Gives the authority's lease back at once; idempotent, synchronous.
    fn release_authority(&self) {
        if let Some((a, g)) = self.auth.as_ref() {
            a.release(&g.id, Some(g.generation));
        }
    }

    fn deadline(&self) -> Instant {
        self.deadline
            .lock()
            .map(|d| *d)
            .unwrap_or_else(|_| Instant::now())
    }

    /// Sleeps `every` or to the deadline, or until the hold ends. False when it has ended.
    async fn pause(&self, every: Duration) -> bool {
        let left = self.deadline().saturating_duration_since(Instant::now());
        tokio::select! {
            () = tokio::time::sleep(every.min(left)) => {}
            () = self.wake.notified() => {}
        }
        !self.released.load(Ordering::Acquire)
    }
}

/// #2641: Node's lifecycle of a native lease (inference-maintenance.cjs `nativeHolding`), for a
/// hold with [`Coverage::node`]. Every decision takes `now`, so the recordings of Node replay on it.
impl Shared {
    fn lost_why(&self) -> Option<&'static str> {
        *self.why.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn confirmed_at(&self) -> Instant {
        *self.confirmed.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Node's `lose(why)`: once, and only while the hold is neither let go nor being given back.
    /// The calls in flight end ([`Self::lost_wait`]) and the renewer gives the lease back, owing the
    /// recovery. The line it logged, if it lost the hold.
    fn lose(&self, why: &'static str) -> Option<String> {
        let state = self.release.lock().unwrap_or_else(|p| p.into_inner());
        if *state != ReleaseState::Idle || self.released.load(Ordering::Acquire) {
            return None;
        }
        let mut slot = self.why.lock().unwrap_or_else(|p| p.into_inner());
        if slot.is_some() {
            return None;
        }
        *slot = Some(why);
        self.lost.store(true, Ordering::Release);
        drop(slot);
        drop(state);
        let line = loss_line(why);
        eprintln!("{line}");
        self.lost_wake.notify_waiters();
        self.wake.notify_one();
        Some(line)
    }

    /// Node's `assertCovered(step)` at `now`: `Err(why)`. A lapse within the margin (Node's last
    /// confirmation or the authority's lease), the hard limit within it and an ended authority lease
    /// are the loss itself; a step that merely does not fit before the hard limit is refused without
    /// it. Always covered for the gate's hold.
    fn assert_covered_at(&self, now: Instant, step: Duration) -> Result<(), &'static str> {
        let Some(ttl) = self.lease_ttl else {
            return Ok(());
        };
        if self.lost.load(Ordering::Acquire) {
            return Err(self.lost_why().unwrap_or(ENDED));
        }
        let m = self.margin;
        let lost = |why: &'static str| {
            self.lose(why);
            Err(why)
        };
        if now + m >= self.confirmed_at() + ttl {
            return lost(NOT_RENEWED);
        }
        if self.lease_end.is_some_and(|end| now + m >= end) {
            return lost(PASSED);
        }
        if let Some((a, g)) = self.auth.as_ref() {
            if !a.covers(&g.id, g.generation, Duration::ZERO) {
                return lost(ENDED);
            }
            if !a.covers_step(&g.id, g.generation, m, Duration::ZERO) {
                return lost(NOT_RENEWED);
            }
            if !a.covers_step(&g.id, g.generation, m, step) {
                return Err(CANNOT_COVER);
            }
        }
        if self.lease_end.is_some_and(|end| now + step + m >= end) {
            return Err(CANNOT_COVER);
        }
        Ok(())
    }

    /// Node's renewal tick before it renews: false when the hold has ended, or when its hard limit
    /// is within the margin (`lose('passed its limit')`).
    fn tick_at(&self, now: Instant) -> bool {
        if self.lost.load(Ordering::Acquire) || self.released.load(Ordering::Acquire) {
            return false;
        }
        if self.lease_end.is_some_and(|end| now + self.margin >= end) {
            self.lose(PASSED);
            return false;
        }
        true
    }

    /// The renewal's answer, asked at `asked` and come at `now` (true / false: ended / none): false
    /// when the hold has ended, Node answered that it ended, or the last confirmation lapses within
    /// the margin. A late answer after the loss changes nothing.
    fn renewed_at(&self, asked: Instant, now: Instant, answer: Option<bool>) -> bool {
        if self.lost.load(Ordering::Acquire) || self.released.load(Ordering::Acquire) {
            return false;
        }
        let Some(ttl) = self.lease_ttl else {
            return true;
        };
        match answer {
            Some(true) => {
                *self.confirmed.lock().unwrap_or_else(|p| p.into_inner()) = asked;
                true
            }
            Some(false) => {
                self.lose(ENDED);
                false
            }
            None if now + self.margin >= self.confirmed_at() + ttl => {
                self.lose(NOT_RENEWED);
                false
            }
            None => true,
        }
    }

    /// Node's `release()`: the hold is let go (under the same lock as a loss, so a loss is either
    /// seen here or never happens), and a lost one, or one whose release found the recovery
    /// required, owes `settle`.
    /// Once only (true the first time): a second call (the `Drop` after `release`) owes nothing again.
    fn let_go(&self) -> bool {
        let state = self.release.lock().unwrap_or_else(|p| p.into_inner());
        if self.let_go_done.swap(true, Ordering::AcqRel) {
            return false;
        }
        self.released.store(true, Ordering::Release);
        let owes = self.lost.load(Ordering::Acquire) || self.owes_settle.load(Ordering::Acquire);
        drop(state);
        self.wake.notify_one();
        if let (true, Some(r)) = (owes, self.settle.as_ref()) {
            r.require(SETTLE, None);
        }
        true
    }

    /// The release's `if(recoveries.size)scheduleRecovery(0)`, once this process's admission is back.
    fn kick_owed(&self) {
        if let Some(r) = self.settle.as_ref().filter(|r| r.pending()) {
            r.kick();
        }
    }

    /// Resolves once the hold is lost: the loss itself, or a coverage check at the point its last
    /// confirmation (or hard limit) comes within the margin, which is the loss (Node's
    /// `dispatchSignal`). Checked at least every second, for the authority's own end.
    async fn lost_wait(&self) {
        loop {
            let lost = self.lost_wake.notified();
            tokio::pin!(lost);
            lost.as_mut().enable();
            if self.lost.load(Ordering::Acquire) {
                return;
            }
            let now = Instant::now();
            let mut at = now + Duration::from_secs(1);
            if let Some(ttl) = self.lease_ttl {
                let lapse = self.confirmed_at() + ttl;
                at = at.min(lapse.checked_sub(self.margin).unwrap_or(now));
            }
            if let Some(end) = self.lease_end {
                at = at.min(end.checked_sub(self.margin).unwrap_or(now));
            }
            tokio::select! {
                () = lost => {}
                () = tokio::time::sleep_until(at.into()) => {
                    if Instant::now() < at {
                        // The tokio clock ran ahead of the std clock this hold keeps its times on
                        // (a paused test clock): no coverage check can fall due, only the loss
                        // itself ends the wait (no spin). Production runs on the real clock.
                        lost_signal(self).await;
                        return;
                    }
                    if self.assert_covered_at(Instant::now(), Duration::ZERO).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

impl Shared {
    // Serialize renewal/loss decisions with the transition to intentional release.
    // None means release has started; it must not turn a completed run into a loss.
    fn renew_authority(&self) -> Option<bool> {
        let state = self.release.lock().unwrap_or_else(|p| p.into_inner());
        if *state != ReleaseState::Idle {
            return None;
        }
        let overdue = Instant::now() >= self.deadline();
        let live = !overdue
            && self
                .auth
                .as_ref()
                .is_none_or(|(a, g)| a.renew(&g.id, Some(g.generation)));
        if !live && self.node {
            drop(state);
            self.lose(if overdue { PASSED } else { ENDED });
            return Some(false);
        }
        if !live {
            self.lost.store(true, Ordering::Release);
            eprintln!("[models] the maintenance lease authority ended this front's lease; the work stops before its next step");
        }
        Some(live)
    }

    fn node_renewal_refused(&self) {
        if self.node {
            self.lose(ENDED);
            return;
        }
        let state = self.release.lock().unwrap_or_else(|p| p.into_inner());
        if *state == ReleaseState::Idle {
            self.lost.store(true, Ordering::Release);
            eprintln!("[models] Node ended this front's maintenance lease; the work stops before its next step");
        }
    }

    fn start_release(self: &Arc<Self>, node: Arc<NodeLeases>) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let needs = || {
            self.lost.load(Ordering::Acquire)
                || !self.fenced(Duration::ZERO)
                || self
                    .auth
                    .as_ref()
                    .is_some_and(|(a, _)| a.recovery_pending())
        };
        let require = || {
            self.auth.as_ref().map_or_else(
                || self.lease_id.clone().unwrap_or_default(),
                |(a, _)| a.require_recovery(),
            )
        };
        let mut decided = None;
        {
            let mut state = match self.release.lock() {
                Ok(s) => s,
                Err(p) => p.into_inner(),
            };
            if *state != ReleaseState::Idle {
                return;
            }
            *state = ReleaseState::Pending;
            // #2641: the recovery is required before anyone can see the hold let go (`let_go` takes
            // this lock), so the settle driver never finds a lost hold's recovery not yet owed.
            if self.node {
                let needs_recovery = needs();
                if needs_recovery {
                    self.owes_settle.store(true, Ordering::Release);
                }
                decided = Some((needs_recovery, needs_recovery.then(require)));
            }
        }
        let (needs_recovery, recovery_ticket) = decided.unwrap_or_else(|| {
            let needs_recovery = needs();
            (needs_recovery, needs_recovery.then(require))
        });
        self.release_authority();
        self.released.store(true, Ordering::Release);
        self.wake.notify_one();
        let shared = Arc::clone(self);
        rt.spawn(async move {
            let until = Instant::now() + RELEASE_LIMIT;
            let mut wait = Duration::from_millis(100);
            let outcome = loop {
                let now = Instant::now();
                // Acknowledged barrier precedes relinquishing the old latch. If Node is down,
                // authority registration reconstructs exclusion; retry without opening admission.
                let still_required = shared
                    .auth
                    .as_ref()
                    .is_none_or(|(a, _)| a.recovery_pending());
                if now >= until {
                    break ReleaseState::Unconfirmed;
                }
                if needs_recovery
                    && still_required
                    && !node
                        .recovery_barrier(true, recovery_ticket.as_deref().unwrap_or_default())
                        .await
                {
                    tokio::time::sleep(wait).await;
                    continue;
                }
                if shared.expires_by.is_some_and(|at| now >= at) {
                    break ReleaseState::Expired;
                }
                if now >= until {
                    break ReleaseState::Unconfirmed;
                }
                let Some(id) = shared.lease_id.as_deref() else {
                    break ReleaseState::Unconfirmed;
                };
                let end = shared.expires_by.map_or(until, |at| at.min(until));
                if tokio::time::timeout_at(end.into(), node.release_confirmed(id))
                    .await
                    .is_ok_and(|ack| ack)
                {
                    break ReleaseState::Acknowledged;
                }
                tokio::time::sleep(wait.min(end.saturating_duration_since(Instant::now()))).await;
                wait = (wait * 2).min(Duration::from_secs(1));
            };
            match shared.release.lock() {
                Ok(mut s) => *s = outcome,
                Err(p) => *p.into_inner() = outcome,
            }
            shared.release_wake.notify_waiters();
        });
    }
}

/// Local admission transferred to a durable finalization fence. Dropping a task must not
/// clear it: only verified finalization/recovery explicitly releases this reservation.
pub(crate) struct AdmissionFence {
    local: Arc<AtomicBool>,
}
impl AdmissionFence {
    pub(super) fn reserve(local: Arc<AtomicBool>) -> Option<Self> {
        local
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(Self { local })
    }
    pub(crate) fn release(self) {
        self.local.store(false, Ordering::Release);
    }
}

/// sbstndalton/noevia#2356: the holds this front's maintenance work holds, which the memory watchdog
/// preempts before its forced unload ([`super::Maint::preempt_maintenance`]). Weak: a hold let go is
/// not kept by it.
#[derive(Default)]
pub(crate) struct Preemptible(Mutex<Vec<std::sync::Weak<Shared>>>);

impl Preemptible {
    pub(super) fn track(&self, hold: &Hold) {
        let mut holds = self.0.lock().unwrap_or_else(|p| p.into_inner());
        holds.retain(|w| {
            w.upgrade()
                .is_some_and(|s| !s.released.load(Ordering::Acquire))
        });
        holds.push(Arc::downgrade(&hold.shared));
    }

    /// Preempts every hold still held; how many were. Never waits.
    pub(super) fn preempt(&self) -> usize {
        let holds: Vec<Arc<Shared>> = self
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .collect();
        holds.iter().filter(|s| s.preempt()).count()
    }
}

/// A maintenance hold. Always bounded by a deadline; `release().await` ends it, `Drop` ends it too.
pub struct Hold {
    shared: Arc<Shared>,
    gate: Option<Arc<Gate>>,
    node: Option<Arc<NodeLeases>>,
    local: Arc<AtomicBool>,
    reason: String,
    local_finished: bool,
}

impl std::fmt::Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hold")
            .field("gate", &self.token().is_some())
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

impl Hold {
    pub(crate) fn recovery_proof(&self) -> Option<(&str, u64)> {
        self.shared
            .lease_id
            .as_deref()
            .map(|id| (id, self.shared.node_generation))
    }

    pub(crate) fn defer_local_release(&mut self) -> AdmissionFence {
        self.local_finished = true;
        AdmissionFence {
            local: Arc::clone(&self.local),
        }
    }

    /// A lease on Node's gate, renewed until `deadline`. `coverage`: Node's lifecycle when it is on;
    /// then every hold (a recovery's too: Node's release re-adds the settle) owes the settle when it
    /// is let go after a loss.
    pub(super) fn leased(
        local: Arc<AtomicBool>,
        node: Arc<NodeLeases>,
        grant: LeaseGrant,
        auth: Option<(lease::Authority, lease::Grant)>,
        reason: &str,
        deadline: Instant,
        coverage: Option<&Coverage>,
    ) -> Hold {
        let mut shared = Shared::new(
            Some(grant.id),
            deadline,
            Some(grant.ttl),
            Some(grant.asked + grant.hard),
            Some(Instant::now() + grant.hard + EXPIRY_MARGIN),
        );
        if let Some(inner) = Arc::get_mut(&mut shared) {
            inner.auth = auth;
            inner.node_generation = grant.generation;
            if let Some(c) = coverage.filter(|c| c.node) {
                inner.node = true;
                inner.margin = c.margin;
                inner.settle = Some(Arc::clone(&c.recoveries));
            }
        }
        if let Ok(mut at) = shared.confirmed.lock() {
            *at = grant.asked;
        }
        let every = grant.renew_every;
        tokio::spawn(lease_loop(Arc::clone(&shared), Arc::clone(&node), every));
        Hold {
            shared,
            gate: None,
            node: Some(node),
            local,
            reason: reason.to_owned(),
            local_finished: false,
        }
    }

    /// A hold on the gate's grant, renewed until `deadline`.
    pub(super) fn gated(
        local: Arc<AtomicBool>,
        gate: Arc<Gate>,
        grant: Grant,
        reason: &str,
        deadline: Instant,
    ) -> Hold {
        let shared = Shared::new(Some(grant.token), deadline, None, None, None);
        let every = (grant.idle_ttl / 3).max(Duration::from_secs(1));
        tokio::spawn(renew_loop(
            Arc::clone(&shared),
            Arc::clone(&gate),
            every,
            reason.to_owned(),
        ));
        Hold {
            shared,
            gate: Some(gate),
            node: None,
            local,
            reason: reason.to_owned(),
            local_finished: false,
        }
    }

    /// The gate's hold token, while there is one: the header this process's requests to the
    /// engine carry (`X-Noevia-Maintenance`).
    pub fn token(&self) -> Option<String> {
        if self.node.is_some() {
            return None;
        }
        self.shared.token.lock().ok().and_then(|t| t.clone())
    }

    /// May a step of at most `limit` start? For Node's lease: only if it has not ended and is sure to
    /// outlast the step: Node's last confirmation and its hard limit both cover it, so the lease cannot
    /// end under a call in flight, even if Node stops hearing renewals now. Always true for the gate's
    /// hold, which goes on as it always did.
    pub fn may_start(&self, limit: Duration) -> bool {
        if self.preempted() {
            return false;
        }
        let Some(ttl) = self.shared.lease_ttl else {
            return true;
        };
        let covered = |until: Instant| Instant::now() + limit + STEP_MARGIN < until;
        !self.shared.lost.load(Ordering::Acquire)
            && self.shared.fenced(limit + STEP_MARGIN)
            && self
                .shared
                .confirmed
                .lock()
                .is_ok_and(|at| covered(*at + ttl))
            && self.shared.lease_end.is_none_or(covered)
    }

    /// Node's `assertCovered(step)` ([`Shared::covers`]): the rule for a step whose calls end when
    /// the hold stops covering even a zero-length step (`!covers(ZERO)`: Node's `lose()` at the
    /// margin), as the native auto-tune runner's calls do. A call that cannot be ended that way
    /// must use the stricter [`Hold::may_start`] (sbstndalton/noevia#2641).
    pub fn covers(&self, step: Duration) -> bool {
        if self.shared.node {
            return self.assert_covered(step).is_ok();
        }
        !self.shared.released.load(Ordering::Acquire)
            && !self.preempted()
            && self.shared.covers(step, true)
    }

    /// #2641, Node's `assertCovered(step)` ([`Coverage::node`]): `Err` with Node's coverage error
    /// text. A lapse within the margin is the loss (the calls in flight end, the release owes the
    /// recovery). Without Node's lifecycle: [`Self::covers`], with the same text on a refusal.
    pub fn assert_covered(&self, step: Duration) -> Result<(), String> {
        if !self.shared.node {
            return if self.covers(step) {
                Ok(())
            } else {
                Err(coverage_message(
                    self.shared.lost_why().unwrap_or(NOT_RENEWED),
                ))
            };
        }
        if self.shared.released.load(Ordering::Acquire) {
            return Err(coverage_message(self.shared.lost_why().unwrap_or(ENDED)));
        }
        self.shared
            .assert_covered_at(Instant::now(), step)
            .map_err(coverage_message)
    }

    /// Whether the hold follows Node's lifecycle ([`Coverage::node`]).
    pub fn node_coverage(&self) -> bool {
        self.shared.node
    }

    /// sbstndalton/noevia#2356: whether the memory watchdog preempted this hold (it is then lost, and
    /// [`Self::coverage_error`] says so).
    pub fn preempted(&self) -> bool {
        self.shared.preempted.load(Ordering::Acquire)
    }

    /// #2641, Node's `dispatchSignal`: resolves once the hold is lost (with [`Coverage::node`]; never
    /// otherwise), so a call in flight ends with [`Self::coverage_error`].
    pub async fn lost_wait(&self) {
        if self.shared.node {
            self.shared.lost_wait().await;
        } else {
            std::future::pending::<()>().await;
        }
    }

    /// Node's coverage error for a lost hold (`The maintenance lease <why>, so ...`).
    pub fn coverage_error(&self) -> String {
        coverage_message(self.shared.lost_why().unwrap_or(NOT_RENEWED))
    }

    /// Node's rule without marking a loss: for a check whose caller cannot drive the settle a
    /// lost hold owes (the public calibration worker, until sbstndalton/noevia#2641).
    pub fn fits(&self, step: Duration) -> bool {
        // With Node's lifecycle a lost hold's settle is driven, so the check is Node's own.
        if self.shared.node {
            return self.covers(step);
        }
        !self.shared.released.load(Ordering::Acquire)
            && !self.preempted()
            && self.shared.covers(step, false)
    }

    /// Whether the hold still excludes everyone else: not lost, and for Node's lease, Node's last
    /// confirmation still covers now (an unconfirmed lease may already have ended at Node).
    pub fn excluded(&self) -> bool {
        if self.shared.lost.load(Ordering::Acquire) || self.shared.released.load(Ordering::Acquire)
        {
            return false;
        }
        if self.shared.node {
            return self.covers(Duration::ZERO);
        }
        let Some(ttl) = self.shared.lease_ttl else {
            return true;
        };
        let now = Instant::now();
        self.shared.fenced(Duration::ZERO)
            && self.shared.confirmed.lock().is_ok_and(|at| now < *at + ttl)
            && self.shared.lease_end.is_none_or(|end| now < end)
    }

    /// Owned exact-hold fence for asynchronous CAS resolvers. It never follows a replacement lease.
    pub(crate) fn write_fence(&self) -> super::ini::WriteAllowed {
        let shared = Arc::clone(&self.shared);
        Arc::new(move || {
            if shared.node {
                return !shared.released.load(Ordering::Acquire)
                    && shared
                        .assert_covered_at(Instant::now(), Duration::ZERO)
                        .is_ok();
            }
            !shared.lost.load(Ordering::Acquire)
                && !shared.released.load(Ordering::Acquire)
                && shared.fenced(Duration::ZERO)
                && shared.lease_ttl.is_none_or(|ttl| {
                    shared
                        .confirmed
                        .lock()
                        .is_ok_and(|at| Instant::now() < *at + ttl)
                })
                && shared.lease_end.is_none_or(|end| Instant::now() < end)
        })
    }

    /// Makes the deadline at least `needed` from now: the work has found out how long it may take.
    pub fn cover(&self, needed: Duration) {
        if let Ok(mut d) = self.shared.deadline.lock() {
            *d = (*d).max(Instant::now() + needed);
        }
    }

    /// Whether the gate (not just this process) holds the engine.
    pub fn gated_now(&self) -> bool {
        self.token().is_some()
    }

    /// Updates the reason the gate shows people.
    pub async fn set_reason(&self, reason: &str) {
        if let (Some(gate), Some(token)) = (self.gate.as_ref(), self.token()) {
            let _ = gate.renew(&token, Some(reason)).await;
        }
    }

    /// Join the same release operation as the deadline renewer. An absent renewal token is
    /// not an acknowledgment; only DELETE204 or the grant's conservative hard-expiry bound is.
    pub(super) async fn release_node_lease(&mut self) {
        let Some(node) = self.node.as_ref() else {
            return;
        };
        self.shared.start_release(Arc::clone(node));
        let until = Instant::now() + RELEASE_LIMIT;
        loop {
            let notified = self.shared.release_wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let state = self
                .shared
                .release
                .lock()
                .map(|s| *s)
                .unwrap_or(ReleaseState::Unconfirmed);
            if !matches!(state, ReleaseState::Idle | ReleaseState::Pending) {
                return;
            }
            let wake = self
                .shared
                .expires_by
                .map_or(until, |expiry| expiry.min(until));
            if tokio::time::timeout_at(wake.into(), notified)
                .await
                .is_err()
            {
                return;
            }
        }
    }

    pub(super) fn node_release_confirmed(&self) -> bool {
        self.node.is_none()
            || self
                .shared
                .expires_by
                .is_some_and(|end| Instant::now() >= end)
            || self
                .shared
                .release
                .lock()
                .is_ok_and(|s| matches!(*s, ReleaseState::Acknowledged | ReleaseState::Expired))
    }

    pub(super) fn lost(&self) -> bool {
        self.shared.lost.load(Ordering::Acquire)
    }

    /// Ends the hold: the gate's token is given back, the local flag cleared.
    pub async fn release(mut self) {
        if self.shared.node {
            // #2641: the recovery is required first, then the hold is let go, then the driver kicked.
            if let Some(node) = self.node.as_ref() {
                self.shared.start_release(Arc::clone(node));
            }
            self.finish();
            self.release_node_lease().await;
            return;
        }
        self.finish();
        let token = self.shared.token.lock().ok().and_then(|mut t| t.take());
        if let (Some(gate), Some(token)) = (self.gate.as_ref(), token.as_ref()) {
            gate.release(token).await;
        }
        if self.node.is_some() {
            self.release_node_lease().await;
        }
    }

    fn finish(&mut self) {
        let mut first = false;
        if self.shared.node {
            first = self.shared.let_go();
        } else {
            self.shared.released.store(true, Ordering::Release);
            self.shared.wake.notify_one();
        }
        if !self.local_finished {
            self.local.store(false, Ordering::Release);
            self.local_finished = true;
        }
        if first {
            self.shared.kick_owed();
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if self.shared.node {
            if let Some(node) = self.node.take() {
                self.shared.start_release(node);
            }
            self.finish();
            return;
        }
        self.finish();
        if let Some(node) = self.node.take() {
            self.shared.start_release(node);
            return;
        }
        let token = self.shared.token.lock().ok().and_then(|mut t| t.take());
        let Some(token) = token else {
            return;
        };
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if let Some(gate) = self.gate.take() {
            rt.spawn(async move { gate.release(&token).await });
        }
    }
}

async fn renew_loop(shared: Arc<Shared>, gate: Arc<Gate>, every: Duration, reason: String) {
    loop {
        if Instant::now() >= shared.deadline() {
            break;
        }
        if !shared.pause(every).await {
            return;
        }
        // A later `cover` may have moved it.
        if Instant::now() >= shared.deadline() {
            break;
        }
        let Some(token) = shared.token.lock().ok().and_then(|t| t.clone()) else {
            return;
        };
        if gate.renew(&token, None).await == Some(false) {
            // The gate has forgotten the hold: take it again, briefly waiting for the engine.
            match gate.hold(&reason, RETAKE_WAIT).await {
                Ok(Some(g)) => {
                    if shared.released.load(Ordering::Acquire) {
                        gate.release(&g.token).await;
                        return;
                    }
                    if let Ok(mut t) = shared.token.lock() {
                        *t = Some(g.token);
                    }
                    eprintln!("[inference-gate] the gate had lost this process's maintenance hold; it was taken again");
                }
                _ => {
                    if let Ok(mut t) = shared.token.lock() {
                        *t = None;
                    }
                    shared.lost.store(true, Ordering::Release);
                    eprintln!("[inference-gate] the gate lost this process's maintenance hold and it could not be taken again; this work goes on without it, so other clients may use the engine until it ends");
                    return;
                }
            }
        }
    }
    // The deadline: the work is overdue. The hold is given back so it cannot outlive its work.
    shared.lost.store(true, Ordering::Release);
    let token = shared.token.lock().ok().and_then(|mut t| t.take());
    if let Some(token) = token {
        eprintln!("[inference-gate] a maintenance hold passed its deadline and was given back");
        gate.release(&token).await;
    }
}

async fn lease_loop(shared: Arc<Shared>, node: Arc<NodeLeases>, every: Duration) {
    if shared.node {
        return node_lease_loop(shared, node, every).await;
    }
    loop {
        if !shared.pause(every).await {
            return;
        }
        match shared.renew_authority() {
            None => return,
            Some(false) => break,
            Some(true) => {}
        }
        let Some(id) = shared.token.lock().ok().and_then(|t| t.clone()) else {
            return;
        };
        let asked = Instant::now();
        match node.renew(&id).await {
            Some(true) => {
                if let Ok(mut at) = shared.confirmed.lock() {
                    *at = asked;
                }
            }
            Some(false) => {
                shared.node_renewal_refused();
                return;
            }
            // Not answered: `Hold::may_start` refuses once the last confirmation cannot cover a step.
            None => {}
        }
    }
    shared.start_release(node);
}

/// #2641: Node's renewal tick for a native lease (`nativeHolding` `tick`). A loss (here, or from a
/// coverage check meanwhile) gives the lease back at once, owing the recovery (Node's `lose()` releases
/// its token), while the hold keeps this process's own admission until the work lets it go.
async fn node_lease_loop(shared: Arc<Shared>, node: Arc<NodeLeases>, every: Duration) {
    loop {
        if !shared.pause(every).await {
            return;
        }
        if shared.lost.load(Ordering::Acquire) || !shared.tick_at(Instant::now()) {
            break;
        }
        match shared.renew_authority() {
            None => return,
            Some(false) => break,
            Some(true) => {}
        }
        let Some(id) = shared.token.lock().ok().and_then(|t| t.clone()) else {
            return;
        };
        let asked = Instant::now();
        let answer = tokio::select! {
            answer = node.renew(&id) => answer,
            () = lost_signal(&shared) => break,
        };
        if !shared.renewed_at(asked, Instant::now(), answer) {
            break;
        }
    }
    if shared.released.load(Ordering::Acquire) && !shared.lost.load(Ordering::Acquire) {
        // Let go meanwhile: its own release gives the lease back.
        return;
    }
    shared.start_release(node);
}

/// Resolves once the hold is marked lost (no coverage check of its own).
async fn lost_signal(shared: &Shared) {
    loop {
        let lost = shared.lost_wake.notified();
        tokio::pin!(lost);
        lost.as_mut().enable();
        if shared.lost.load(Ordering::Acquire) {
            return;
        }
        lost.await;
    }
}

#[cfg(test)]
#[path = "gate_replay.rs"]
mod replay;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // REVIEW_RELEASE_TESTS_BEGIN
    async fn review_release_hold(
        hard: Duration,
        deadline: Duration,
    ) -> (
        Hold,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
        Arc<AtomicBool>,
    ) {
        use axum::{
            body::Body,
            http::{Request, Response},
        };
        let seen = Arc::new(tokio::sync::Notify::new());
        let proceed = Arc::new(tokio::sync::Notify::new());
        let ack = Arc::new(AtomicBool::new(false));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (a, b, c) = (Arc::clone(&seen), Arc::clone(&proceed), Arc::clone(&ack));
        let app = axum::Router::new().fallback(move |r: Request<Body>| {
            let (seen, proceed, ack) = (Arc::clone(&a), Arc::clone(&b), Arc::clone(&c));
            async move {
                if r.uri().path().contains("/recovery/") {
                    Response::builder().status(204).body(Body::empty()).unwrap()
                } else if r.method() == "DELETE" {
                    seen.notify_one();
                    proceed.notified().await;
                    ack.store(true, Ordering::Release);
                    Response::builder().status(204).body(Body::empty()).unwrap()
                } else {
                    Response::builder()
                        .status(200)
                        .body(Body::from("{}"))
                        .unwrap()
                }
            }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let node = Arc::new(
            NodeLeases::new(Some(&format!("http://127.0.0.1:{port}")), Some("synthetic")).unwrap(),
        );
        let hold = Hold::leased(
            Arc::new(AtomicBool::new(true)),
            node,
            LeaseGrant {
                id: "fedcba9876543210fedcba9876543210".into(),
                generation: 1,
                ttl: hard,
                renew_every: Duration::from_millis(5),
                hard,
                asked: Instant::now(),
            },
            None,
            "synthetic",
            Instant::now() + deadline,
            None,
        );
        (hold, seen, proceed, ack)
    }

    #[tokio::test]
    async fn review_deadline_delete_is_joined_before_completion() {
        let (mut hold, seen, proceed, ack) =
            review_release_hold(Duration::from_secs(5), Duration::from_millis(10)).await;
        tokio::time::timeout(Duration::from_secs(1), seen.notified())
            .await
            .unwrap();
        let join = tokio::spawn(async move {
            hold.release_node_lease().await;
            hold
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!join.is_finished(), "deadline DELETE is still in flight");
        proceed.notify_one();
        let _hold = tokio::time::timeout(Duration::from_secs(1), join)
            .await
            .unwrap()
            .unwrap();
        assert!(ack.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn review_confirmed_hard_expiry_ends_delete_wait() {
        let (mut hold, _seen, _proceed, ack) =
            review_release_hold(Duration::from_millis(30), Duration::from_secs(1)).await;
        let started = Instant::now();
        tokio::time::timeout(Duration::from_millis(500), hold.release_node_lease())
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(30));
        assert!(!ack.load(Ordering::Acquire));
    }
    #[tokio::test]
    async fn intentional_release_cannot_be_reclassified_by_a_late_renewal() {
        let (mut hold, seen, proceed, ack) =
            review_release_hold(Duration::from_secs(5), Duration::from_secs(2)).await;
        let shared = Arc::clone(&hold.shared);
        let join = tokio::spawn(async move {
            hold.release_node_lease().await;
            hold
        });
        tokio::time::timeout(Duration::from_secs(1), seen.notified())
            .await
            .unwrap();
        // DELETE is pending: neither an authority renewal nor an in-flight Node
        // renewal's 404 may classify this intentional release as a lost lease.
        assert_eq!(shared.renew_authority(), None);
        shared.node_renewal_refused();
        assert!(!shared.lost.load(Ordering::Acquire));
        assert!(!ack.load(Ordering::Acquire));
        assert!(*shared.release.lock().unwrap() == ReleaseState::Pending);
        proceed.notify_one();
        let hold = tokio::time::timeout(Duration::from_secs(1), join)
            .await
            .unwrap()
            .unwrap();
        assert!(hold.node_release_confirmed());
        assert!(!hold.lost());
    }

    #[test]
    fn an_active_lease_still_records_authority_and_node_loss() {
        let authority = lease::Authority::default();
        let grant = authority
            .try_acquire(lease::Origin::Front, None, "synthetic")
            .unwrap();
        let mut shared = Shared::new(
            None,
            Instant::now() + Duration::from_secs(5),
            None,
            None,
            None,
        );
        Arc::get_mut(&mut shared).unwrap().auth = Some((authority.clone(), grant.clone()));
        assert_eq!(shared.renew_authority(), Some(true));
        authority.release(&grant.id, Some(grant.generation));
        assert_eq!(shared.renew_authority(), Some(false));
        assert!(shared.lost.load(Ordering::Acquire));
        let shared = Shared::new(
            None,
            Instant::now() + Duration::from_secs(5),
            None,
            None,
            None,
        );
        shared.node_renewal_refused();
        assert!(shared.lost.load(Ordering::Acquire));
    }

    /// #2550: Node's `assertCovered(step)` rule. On a Node lease (TTL 180 s, renewed every 10 s)
    /// the native runner's 600 s load and 180 s smoke steps start, as in Node (the whole-step rule
    /// of `may_start` never could); a step past the hard cap, a lapse within the 15 s margin and a
    /// lost hold do not. The gate's own hold always covers.
    #[test]
    fn covers_is_nodes_assert_covered_rule() {
        let s = |end: u64| {
            let now = Instant::now();
            Shared::new(
                Some("qa-lease".into()),
                now + Duration::from_secs(3600),
                Some(Duration::from_secs(180)),
                Some(now + Duration::from_secs(end)),
                None,
            )
        };
        let hour = s(3600);
        assert!(hour.covers(Duration::from_secs(600), true));
        assert!(hour.covers(Duration::from_secs(180), true));
        let short = s(160);
        assert!(short.covers(Duration::from_secs(140), true));
        assert!(
            !short.covers(Duration::from_secs(150), true),
            "the step past the hard cap"
        );
        assert!(
            !short.lost.load(Ordering::Acquire),
            "a step that does not fit is no loss"
        );
        let lapsing = s(3600);
        if let (Ok(mut at), Some(old)) = (
            lapsing.confirmed.lock(),
            Instant::now().checked_sub(Duration::from_secs(170)),
        ) {
            *at = old;
        }
        assert!(
            !lapsing.covers(Duration::ZERO, true),
            "a lapse within the margin"
        );
        assert!(
            lapsing.lost.load(Ordering::Acquire),
            "the lapse is the loss itself (sticky)"
        );
        let lost = s(3600);
        lost.lost.store(true, Ordering::Release);
        assert!(!lost.covers(Duration::ZERO, true));
        let ending = s(10);
        assert!(
            !ending.covers(Duration::ZERO, false),
            "the hard cap within the margin"
        );
        assert!(
            !ending.lost.load(Ordering::Acquire),
            "a check that may not mark it"
        );
        assert!(!ending.covers(Duration::ZERO, true));
        assert!(
            ending.lost.load(Ordering::Acquire),
            "the hard cap within the margin is a loss"
        );
        let releasing = s(10);
        if let Ok(mut state) = releasing.release.lock() {
            *state = ReleaseState::Pending;
        }
        assert!(!releasing.covers(Duration::ZERO, true));
        assert!(
            !releasing.lost.load(Ordering::Acquire),
            "no loss once the hold is being given back"
        );
        let gate = Shared::new(None, Instant::now(), None, None, None);
        assert!(gate.covers(Duration::from_secs(86_400), true));
    }

    // The same test-only overlay compiles against the published pre-fix source.
    // Drive the actual renewal HTTP response while DELETE is held pending.
    async fn semantic_node_refusal_during_release(releasing: bool) {
        use axum::{
            body::Body,
            http::{Request, Response},
        };
        let renew_seen = Arc::new(tokio::sync::Notify::new());
        let renew_go = Arc::new(tokio::sync::Notify::new());
        let delete_seen = Arc::new(tokio::sync::Notify::new());
        let delete_go = Arc::new(tokio::sync::Notify::new());
        let (a, b, c, d) = (
            renew_seen.clone(),
            renew_go.clone(),
            delete_seen.clone(),
            delete_go.clone(),
        );
        let app = axum::Router::new().fallback(move |r: Request<Body>| {
            let (a, b, c, d) = (a.clone(), b.clone(), c.clone(), d.clone());
            async move {
                let code = if r.uri().path().ends_with("/renew") {
                    a.notify_one();
                    b.notified().await;
                    404
                } else if r.uri().path().contains("/recovery/") {
                    204
                } else {
                    c.notify_one();
                    d.notified().await;
                    204
                };
                Response::builder()
                    .status(code)
                    .body(Body::empty())
                    .unwrap()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let node = Arc::new(
            NodeLeases::new(
                Some(&format!("http://{}", listener.local_addr().unwrap())),
                Some("synthetic"),
            )
            .unwrap(),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let shared = Shared::new(
            Some("fedcba9876543210fedcba9876543210".into()),
            Instant::now() + Duration::from_secs(10),
            Some(Duration::from_secs(10)),
            Some(Instant::now() + Duration::from_secs(10)),
            Some(Instant::now() + Duration::from_secs(10)),
        );
        let task = tokio::spawn(lease_loop(
            shared.clone(),
            node.clone(),
            Duration::from_millis(1),
        ));
        tokio::time::timeout(Duration::from_secs(2), renew_seen.notified())
            .await
            .unwrap();
        let mut hold = Hold {
            shared: shared.clone(),
            gate: None,
            node: Some(node),
            local: Arc::new(AtomicBool::new(true)),
            reason: "synthetic".into(),
            local_finished: false,
        };
        if releasing {
            shared.start_release(hold.node.as_ref().unwrap().clone());
            tokio::time::timeout(Duration::from_secs(2), delete_seen.notified())
                .await
                .unwrap();
        }
        renew_go.notify_one();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        let lost = hold.lost();
        let pending = *shared.release.lock().unwrap() == ReleaseState::Pending;
        let confirmed_early = hold.node_release_confirmed();
        delete_go.notify_one();
        tokio::time::timeout(Duration::from_secs(2), hold.release_node_lease())
            .await
            .unwrap();
        let confirmed = hold.node_release_confirmed();
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
        if releasing {
            assert!(pending, "the real DELETE must still be pending at refusal");
            assert!(
                !confirmed_early,
                "a pending DELETE is not release confirmation"
            );
            assert!(
                !lost,
                "a late Node refusal must not reclassify intentional release"
            );
        } else {
            assert!(
                lost,
                "a still-active lease must detect a genuine Node refusal"
            );
        }
        assert!(
            confirmed,
            "completion requires the actual DELETE acknowledgment"
        );
    }

    #[tokio::test]
    async fn semantic_late_node_refusal_during_actual_pending_delete() {
        semantic_node_refusal_during_release(true).await;
    }

    #[tokio::test]
    async fn semantic_active_node_refusal_is_still_loss() {
        semantic_node_refusal_during_release(false).await;
    }

    // REVIEW_RELEASE_TESTS_END

    #[test]
    fn tokens_are_32_lowercase_hex() {
        assert!(is_token("0123456789abcdef0123456789abcdef"));
        assert!(!is_token("0123456789ABCDEF0123456789abcdef"));
        assert!(!is_token("short"));
    }

    #[test]
    fn a_gate_refusal_is_read_from_its_error_shape() {
        let body = Some(
            serde_json::json!({"error": {"type": "gate_error", "code": "engine_busy", "message": "x", "retryable": true}}),
        );
        let r = Gate::refusal(409, &body).unwrap();
        assert!(r.busy());
        assert_eq!(r.status(), 409);
        assert!(Gate::refusal(409, &Some(serde_json::json!({"error": "plain"}))).is_none());
        let held = Gate::refusal(
            503,
            &Some(serde_json::json!({"error": {"type": "gate_error", "code": "maintenance_held"}})),
        )
        .unwrap();
        assert!(held.busy());
        assert_eq!(held.message(), "The inference gate refused the request.");
        let admin = Gate::refusal(
            403,
            &Some(serde_json::json!({"error": {"type": "gate_error", "code": "admin_required", "message": "m"}})),
        )
        .unwrap();
        assert!(!admin.busy());
    }

    /// The head of an event stream answer (`text/event-stream`), then the parts, each on its own write.
    fn stream_head() -> Vec<u8> {
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n".to_vec()
    }

    /// A server answering every request with `parts` written one at a time, with a short pause between
    /// them, so each part can reach the client as its own chunk.
    async fn paced_stream(parts: Vec<Vec<u8>>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let parts = parts.clone();
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let Ok(n) = sock.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        req.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&req).to_string();
                        if let Some(end) = text.find("\r\n\r\n") {
                            let len = text[..end]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if req.len() >= end + 4 + len {
                                break;
                            }
                        }
                    }
                    for part in parts {
                        let _ = sock.write_all(&part).await;
                        let _ = sock.flush().await;
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// One complete `granted` event whose bytes, blank line included, are exactly `total` long. With
    /// `multibyte` the padding is two-byte characters (an odd remainder gets one ASCII byte).
    fn granted_event(total: usize, multibyte: bool) -> Vec<u8> {
        const TOKEN: &str = "0123456789abcdef0123456789abcdef";
        let head = format!(
            "event: granted\ndata: {{\"lease\":\"{TOKEN}\",\"model\":\"synthetic-model\",\"pad\":\""
        );
        let tail = "\"}\n\n";
        let room = total - head.len() - tail.len();
        let pad = if multibyte {
            format!("{}{}", "\u{e9}".repeat(room / 2), "x".repeat(room % 2))
        } else {
            "x".repeat(room)
        };
        format!("{head}{pad}{tail}").into_bytes()
    }

    #[tokio::test]
    async fn stream_event_at_the_cap_is_read_and_one_byte_over_is_refused() {
        // A complete, valid `granted` event: only its size decides. The check runs before the parse.
        let base = paced_stream(vec![stream_head(), granted_event(MAX_EVENT_BYTES, false)]).await;
        assert!(matches!(lease_at(&base).await, Ok(Some(_))));
        let base = paced_stream(vec![
            stream_head(),
            granted_event(MAX_EVENT_BYTES + 1, false),
        ])
        .await;
        let refused = lease_at(&base).await.err().unwrap();
        assert_eq!(refused.status, 502);
        assert_eq!(refused.code, "engine_unavailable");
    }

    #[tokio::test]
    async fn stream_event_cap_counts_bytes_not_characters() {
        // Two-byte characters: this event has about half as many characters as bytes, so the cap is in bytes.
        let base = paced_stream(vec![
            stream_head(),
            granted_event(MAX_EVENT_BYTES + 1, true),
        ])
        .await;
        assert_eq!(
            lease_at(&base).await.err().unwrap().code,
            "engine_unavailable"
        );
        let base = paced_stream(vec![stream_head(), granted_event(MAX_EVENT_BYTES, true)]).await;
        assert!(matches!(lease_at(&base).await, Ok(Some(_))));
    }

    #[tokio::test]
    async fn oversize_stream_event_split_across_chunks_is_refused() {
        let event = granted_event(MAX_EVENT_BYTES + 1, false);
        let (first, rest) = event.split_at(10_000);
        let base = paced_stream(vec![stream_head(), first.to_vec(), rest.to_vec()]).await;
        assert_eq!(
            lease_at(&base).await.err().unwrap().code,
            "engine_unavailable"
        );
        // The same split at the cap is granted.
        let event = granted_event(MAX_EVENT_BYTES, false);
        let (first, rest) = event.split_at(10_000);
        let base = paced_stream(vec![stream_head(), first.to_vec(), rest.to_vec()]).await;
        assert!(matches!(lease_at(&base).await, Ok(Some(_))));
    }

    #[tokio::test]
    async fn incomplete_stream_event_over_the_cap_is_refused() {
        let mut open = b"event: queued\ndata: {\"position\":1,\"pad\":\"".to_vec();
        open.extend(std::iter::repeat_n(b'x', MAX_EVENT_BYTES));
        let base = paced_stream(vec![stream_head(), open]).await;
        assert_eq!(
            lease_at(&base).await.err().unwrap().code,
            "engine_unavailable"
        );
    }

    #[tokio::test]
    async fn stream_cap_applies_per_event_not_to_the_total() {
        // Many small queue events add up to more than the cap; each one is within it, so the grant stands.
        let queued = format!(
            "event: queued\ndata: {{\"position\":1,\"pad\":\"{}\"}}\n\n",
            "x".repeat(400)
        )
        .into_bytes();
        let mut all = Vec::new();
        for _ in 0..60 {
            all.extend_from_slice(&queued);
        }
        assert!(all.len() > MAX_EVENT_BYTES);
        all.extend(granted_event(200, false));
        let base = paced_stream(vec![stream_head(), all]).await;
        assert!(matches!(lease_at(&base).await, Ok(Some(_))));
    }

    // NO_GATE_404_TESTS_BEGIN
    /// A server answering every request with `head` then `body` bytes, then closing the connection.
    async fn raw_reply(head: String, body: Vec<u8>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let (head, body) = (head.clone(), body.clone());
                tokio::spawn(async move {
                    // Read the whole request first, so closing does not reset the reply.
                    let mut req = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let Ok(n) = sock.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        req.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&req).to_string();
                        if let Some(end) = text.find("\r\n\r\n") {
                            let len = text[..end]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if req.len() >= end + 4 + len {
                                break;
                            }
                        }
                    }
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                    let _ = sock.flush().await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    fn reply_head(status: &str, length: usize) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
        )
    }

    async fn lease_at(base: &str) -> Result<Option<Lease>, LeaseRefusal> {
        Arc::new(Gate::new(base, None).unwrap())
            .lease("synthetic-model")
            .await
    }

    #[tokio::test]
    async fn clean_404_without_refusal_is_no_gate() {
        let body = b"{\"error\":\"not found\"}".to_vec();
        let base = raw_reply(reply_head("404 Not Found", body.len()), body).await;
        assert!(matches!(lease_at(&base).await, Ok(None)));
        let base = raw_reply(reply_head("404 Not Found", 0), Vec::new()).await;
        assert!(matches!(lease_at(&base).await, Ok(None)));
    }

    #[tokio::test]
    async fn interrupted_404_fails_closed() {
        // Announces 100 bytes, sends one, closes: not a whole reply, so not proof of no gate.
        let base = raw_reply(reply_head("404 Not Found", 100), b"{".to_vec()).await;
        let refused = lease_at(&base).await.err().unwrap();
        assert_eq!(refused.code, "engine_unavailable");
        assert_eq!(refused.status, 502);
    }

    #[tokio::test]
    async fn oversize_404_fails_closed() {
        let body = vec![b' '; MAX_EVENT_BYTES + 1];
        let base = raw_reply(reply_head("404 Not Found", body.len()), body).await;
        assert_eq!(
            lease_at(&base).await.err().unwrap().code,
            "engine_unavailable"
        );
        // Exactly at the cap is still a whole reply.
        let body = vec![b' '; MAX_EVENT_BYTES];
        let base = raw_reply(reply_head("404 Not Found", body.len()), body).await;
        assert!(matches!(lease_at(&base).await, Ok(None)));
    }

    #[tokio::test]
    async fn structured_gate_refusal_on_404_is_refused() {
        let body = br#"{"error":{"type":"gate_error","code":"model_not_allowed","message":"Not on this gate.","retryable":false}}"#.to_vec();
        let base = raw_reply(reply_head("404 Not Found", body.len()), body).await;
        let refused = lease_at(&base).await.err().unwrap();
        assert_eq!(refused.status, 404);
        assert_eq!(refused.code, "model_not_allowed");
        assert_eq!(refused.message, "Not on this gate.");
        assert!(!refused.retryable);
    }

    #[tokio::test]
    async fn malformed_gate_error_on_404_fails_closed() {
        for body in [
            br#"{"error":{"type":"gate_error","message":"No code."}}"#.to_vec(),
            br#"{"error":{"type":"gate_error","code":""}}"#.to_vec(),
            br#"{"error":{"type":"gate_error","code":7}}"#.to_vec(),
            br#"{"error":{"type":"gate_error","code":null}}"#.to_vec(),
            br#"{"error":{"type":"gate_error","code":"Not A Code"}}"#.to_vec(),
        ] {
            let base = raw_reply(reply_head("404 Not Found", body.len()), body).await;
            let refused = lease_at(&base).await.err().unwrap();
            assert_eq!(refused.code, "engine_unavailable");
            assert_eq!(refused.status, 502);
        }
    }

    async fn load_refusal_at(base: &str) -> super::super::node_lease::LoadDecision {
        NodeLeases::new(Some(base), Some("synthetic"))
            .unwrap()
            .load_refusal("synthetic-model")
            .await
    }

    #[tokio::test]
    async fn budget_reply_is_read_under_a_cap() {
        use super::super::node_lease::LoadDecision;
        let ok = br#"{"refusal":null}"#.to_vec();
        let base = raw_reply(reply_head("200 OK", ok.len()), ok).await;
        assert_eq!(load_refusal_at(&base).await, LoadDecision::Proceed);
        let no = br#"{"refusal":{"error":"over_budget","code":"over_budget"}}"#.to_vec();
        let base = raw_reply(reply_head("200 OK", no.len()), no).await;
        assert!(matches!(
            load_refusal_at(&base).await,
            LoadDecision::Refused(_)
        ));
        // A refusal padded past the cap is not Node's answer.
        let mut big = br#"{"refusal":{"error":"over_budget","code":""#.to_vec();
        big.extend(std::iter::repeat_n(b'x', 64 * 1024));
        big.extend_from_slice(br#""}}"#);
        let base = raw_reply(reply_head("200 OK", big.len()), big).await;
        assert_eq!(load_refusal_at(&base).await, LoadDecision::Unavailable);
        // So is one that breaks off.
        let base = raw_reply(reply_head("200 OK", 100), br#"{"refusal":null"#.to_vec()).await;
        assert_eq!(load_refusal_at(&base).await, LoadDecision::Unavailable);
    }
    // NO_GATE_404_TESTS_END
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod queue_tests {
    use super::*;

    type Seen = Arc<Mutex<Vec<Vec<(String, String)>>>>;
    use crate::inference_queue::{Lane, Queued, QUEUED};
    use axum::{
        body::Body,
        http::{Request, Response},
    };

    /// A gate that records the headers of the lease request and answers the queue routes.
    async fn fake_gate(queue_status: u16) -> (String, Seen) {
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let shared = Arc::clone(&seen);
        let app = axum::Router::new().fallback(move |r: Request<Body>| {
            let seen = Arc::clone(&shared);
            async move {
                let path = r.uri().path().to_owned();
                if path == "/gate/v1/leases" {
                    let headers = r
                        .headers()
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
                        .collect();
                    seen.lock().unwrap().push(headers);
                    return Response::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(
                            "event: granted\ndata: {\"lease\":\"0123456789abcdef0123456789abcdef\",\"model\":\"model-a\"}\n\n",
                        ))
                        .unwrap();
                }
                if path == "/v1/chat/completions" {
                    let headers = r
                        .headers()
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
                        .collect();
                    seen.lock().unwrap().push(headers);
                    return Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from("{}"))
                        .unwrap();
                }
                if path == "/gate/v1/agent-status" {
                    let admin = r
                        .headers()
                        .get("x-noevia-gate-admin")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    let (status, body) = match (queue_status, admin.as_deref()) {
                        (200, Some("admin-token-0123456789")) => {
                            (200, r#"{"schemaVersion":1,"state":"idle"}"#)
                        }
                        (200, _) => (403, r#"{"error":{"code":"admin_required"}}"#),
                        (503, _) => (503, r#"{"error":{"code":"agent_status_unavailable"}}"#),
                        _ => (404, ""),
                    };
                    return Response::builder()
                        .status(status)
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap();
                }
                if path == "/internal/queue" && queue_status == 200 {
                    let body = if r.uri().query() == Some("ticket=t-1") {
                        r#"{"state":"queued","position":2,"etaS":9,"lane":"user","updatedAt":1}"#
                    } else {
                        r#"{"waiting":3,"userWaiting":1,"running":1,"swapping":false,"etaS":null,"updatedAt":5}"#
                    };
                    return Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap();
                }
                Response::builder().status(404).body(Body::empty()).unwrap()
            }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (base, seen)
    }

    fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    #[tokio::test]
    async fn a_lease_request_names_its_class_and_ticket_and_carries_its_lanes_secret() {
        let (base, seen) = fake_gate(200).await;
        let gate = Arc::new(
            Gate::new(&base, None)
                .unwrap()
                .with_lane_tokens(Some("  synthetic-secret "), Some("agent-secret")),
        );
        let queued = Queued {
            lane: Lane::User,
            ticket: "t-1".into(),
        };
        let lease = QUEUED
            .scope(queued, gate.lease("model-a"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lease.model(), Some("model-a"));
        let seen = seen.lock().unwrap();
        let h = &seen[0];
        assert_eq!(header(h, "x-noevia-class"), Some("user"));
        assert_eq!(header(h, "x-noevia-ticket"), Some("t-1"));
        assert_eq!(header(h, "x-noevia-class-token"), Some("synthetic-secret"));
    }

    #[tokio::test]
    async fn an_agent_lease_request_carries_the_agent_secret_never_the_user_one() {
        let (base, seen) = fake_gate(200).await;
        let gate = Arc::new(
            Gate::new(&base, None)
                .unwrap()
                .with_lane_tokens(Some("user-secret"), Some("agent-secret")),
        );
        let queued = Queued {
            lane: Lane::Agent,
            ticket: "t-3".into(),
        };
        let _ = QUEUED.scope(queued, gate.lease("model-a")).await;
        let seen = seen.lock().unwrap();
        assert_eq!(header(&seen[0], "x-noevia-class"), Some("agent"));
        assert_eq!(
            header(&seen[0], "x-noevia-class-token"),
            Some("agent-secret")
        );
    }

    #[tokio::test]
    async fn work_that_names_no_lane_sends_no_class() {
        let (base, seen) = fake_gate(200).await;
        let gate = Arc::new(
            Gate::new(&base, None)
                .unwrap()
                .with_lane_tokens(Some("s"), Some("a")),
        );
        let _ = gate.lease("model-a").await.unwrap().unwrap();
        let seen = seen.lock().unwrap();
        for name in ["x-noevia-class", "x-noevia-class-token", "x-noevia-ticket"] {
            assert_eq!(header(&seen[0], name), None, "{name}");
        }
    }

    #[tokio::test]
    async fn no_secret_is_sent_when_none_is_configured() {
        let (base, seen) = fake_gate(200).await;
        let gate = Arc::new(Gate::new(&base, None).unwrap());
        let queued = Queued {
            lane: Lane::Agent,
            ticket: "t-2".into(),
        };
        let _ = QUEUED.scope(queued, gate.lease("model-a")).await;
        let seen = seen.lock().unwrap();
        assert_eq!(header(&seen[0], "x-noevia-class"), Some("agent"));
        assert_eq!(header(&seen[0], "x-noevia-class-token"), None);
    }

    #[tokio::test]
    async fn chat_completions_lane_headers_match_web_lease_headers_and_never_cross_secrets() {
        let (base, seen) = fake_gate(200).await;
        let admin = "synthetic-admin-secret";
        let gate = Arc::new(Gate::new(&base, Some(admin)).unwrap().with_lane_tokens(
            Some("synthetic-user-secret"),
            Some("synthetic-agent-secret"),
        ));
        assert!(gate.has_user_token());
        assert!(gate.has_agent_token());
        assert!(gate.has_lane_token(Lane::User));
        assert!(gate.has_lane_token(Lane::Agent));

        // 1. Web interactive chat lease on Lane::User
        let queued = Queued {
            lane: Lane::User,
            ticket: "t-same".into(),
        };
        let _ = QUEUED.scope(queued, gate.lease("model-a")).await;

        // 2. Gateway chat_completions on Lane::User (owner-class token)
        let _ = gate
            .chat_completions(b"{}".to_vec(), Lane::User, "t-same")
            .await;

        // 3. Gateway chat_completions on Lane::Agent (ordinary inference token)
        let _ = gate
            .chat_completions(b"{}".to_vec(), Lane::Agent, "t-agent")
            .await;

        let _ = gate
            .chat_completions(b"{}".to_vec(), Lane::Background, "t-background")
            .await;

        let seen = seen.lock().unwrap();
        for request in &*seen {
            assert_eq!(header(request, ADMIN_HEADER), None);
        }
        assert_eq!(
            header(&seen[3], "x-noevia-class-token"),
            Some("synthetic-agent-secret")
        );
        let web_lease = &seen[0];
        let gw_user = &seen[1];
        let gw_agent = &seen[2];

        // Web chat lease and owner-class gateway chat emit the exact same gate class contract.
        for name in ["x-noevia-class", "x-noevia-class-token", "x-noevia-ticket"] {
            assert_eq!(header(gw_user, name), header(web_lease, name), "{name}");
        }
        assert_eq!(header(gw_user, "x-noevia-class"), Some("user"));
        assert_eq!(
            header(gw_user, "x-noevia-class-token"),
            Some("synthetic-user-secret")
        );
        assert_eq!(header(gw_agent, "x-noevia-class"), Some("agent"));
        assert_eq!(
            header(gw_agent, "x-noevia-class-token"),
            Some("synthetic-agent-secret")
        );

        let duplicated = Gate::new(&base, Some(admin))
            .unwrap()
            .with_lane_tokens(Some(admin), Some(admin));
        assert!(!duplicated.has_user_token());
        assert!(!duplicated.has_agent_token());

        // Missing or invalid header tokens report false on has_lane_token.
        let agent_only = Gate::new(&base, None)
            .unwrap()
            .with_lane_tokens(None, Some("synthetic-agent-secret"));
        assert!(!agent_only.has_lane_token(Lane::User));
        assert!(agent_only.has_lane_token(Lane::Agent));
        let bad_user = Gate::new(&base, None).unwrap().with_lane_tokens(
            Some(
                "bad
newline",
            ),
            Some("synthetic-agent-secret"),
        );
        assert!(!bad_user.has_lane_token(Lane::User));
    }

    #[tokio::test]
    async fn background_lane_sends_agent_token_fallback_when_configured_and_omits_when_unset() {
        let (base, seen) = fake_gate(200).await;
        let gate = Arc::new(
            Gate::new(&base, Some("synthetic-admin-secret"))
                .unwrap()
                .with_lane_tokens(
                    Some("synthetic-user-secret"),
                    Some("synthetic-agent-secret"),
                ),
        );
        let queued = Queued {
            lane: Lane::Background,
            ticket: "t-bg-1".into(),
        };
        let _ = QUEUED.scope(queued, gate.lease("model-a")).await;

        let unset = Arc::new(
            Gate::new(&base, Some("synthetic-admin-secret"))
                .unwrap()
                .with_lane_tokens(Some("synthetic-user-secret"), None),
        );
        let queued = Queued {
            lane: Lane::Background,
            ticket: "t-bg-2".into(),
        };
        let _ = QUEUED.scope(queued, unset.lease("model-a")).await;

        let seen = seen.lock().unwrap();
        assert_eq!(header(&seen[0], "x-noevia-class"), Some("background"));
        assert_eq!(
            header(&seen[0], "x-noevia-class-token"),
            Some("synthetic-agent-secret")
        );
        assert_eq!(header(&seen[0], "x-noevia-gate-admin"), None);
        assert_eq!(header(&seen[1], "x-noevia-class"), Some("background"));
        assert_eq!(header(&seen[1], "x-noevia-class-token"), None);
        assert_eq!(header(&seen[1], "x-noevia-gate-admin"), None);
    }

    #[tokio::test]
    async fn background_lane_prefers_dedicated_token_never_sends_admin_and_redacts_debug() {
        let (base, seen) = fake_gate(200).await;
        let dedicated = Arc::new(
            Gate::new(&base, Some("synthetic-admin-secret"))
                .unwrap()
                .with_lane_tokens(
                    Some("synthetic-user-secret"),
                    Some("synthetic-agent-secret"),
                )
                .with_background_token(Some("  synthetic-background-secret  ")),
        );
        let dbg = format!("{dedicated:?}");
        assert!(!dbg.contains("synthetic-background-secret"), "{dbg}");
        assert!(dbg.contains("background_token: true"), "{dbg}");

        let _ = QUEUED
            .scope(
                Queued {
                    lane: Lane::Background,
                    ticket: "t-bg-ded".into(),
                },
                dedicated.lease("model-a"),
            )
            .await;

        // If background token is mistakenly set equal to admin token, omit it.
        let bg_eq_admin = Arc::new(
            Gate::new(&base, Some("synthetic-admin-secret"))
                .unwrap()
                .with_lane_tokens(
                    Some("synthetic-user-secret"),
                    Some("synthetic-agent-secret"),
                )
                .with_background_token(Some("synthetic-admin-secret")),
        );
        let _ = QUEUED
            .scope(
                Queued {
                    lane: Lane::Background,
                    ticket: "t-bg-adm-1".into(),
                },
                bg_eq_admin.lease("model-a"),
            )
            .await;

        // If agent fallback is mistakenly set equal to admin token, omit it.
        let agent_eq_admin = Arc::new(
            Gate::new(&base, Some("synthetic-admin-secret"))
                .unwrap()
                .with_lane_tokens(
                    Some("synthetic-user-secret"),
                    Some("synthetic-admin-secret"),
                ),
        );
        let _ = QUEUED
            .scope(
                Queued {
                    lane: Lane::Background,
                    ticket: "t-bg-adm-2".into(),
                },
                agent_eq_admin.lease("model-a"),
            )
            .await;

        let seen = seen.lock().unwrap();
        assert_eq!(header(&seen[0], "x-noevia-class"), Some("background"));
        assert_eq!(
            header(&seen[0], "x-noevia-class-token"),
            Some("synthetic-background-secret")
        );
        assert_eq!(header(&seen[0], "x-noevia-gate-admin"), None);

        assert_eq!(header(&seen[1], "x-noevia-class"), Some("background"));
        assert_eq!(header(&seen[1], "x-noevia-class-token"), None);
        assert_eq!(header(&seen[1], "x-noevia-gate-admin"), None);

        assert_eq!(header(&seen[2], "x-noevia-class"), Some("background"));
        assert_eq!(header(&seen[2], "x-noevia-class-token"), None);
        assert_eq!(header(&seen[2], "x-noevia-gate-admin"), None);
    }

    #[tokio::test]
    async fn the_agent_status_read_tells_absent_from_unavailable() {
        use crate::agent_status_routes::Read;
        // No admin token to ask with: nothing to read, and nothing is sent.
        let (base, _seen) = fake_gate(200).await;
        let gate = Gate::new(&base, None).unwrap();
        assert_eq!(gate.agent_status().await, Read::Absent);
        // The right token: the body.
        let gate = Gate::new(&base, Some("admin-token-0123456789")).unwrap();
        assert_eq!(
            gate.agent_status().await,
            Read::Body(serde_json::json!({"schemaVersion": 1, "state": "idle"}))
        );
        // A wrong token is the gate's 403: the route is there but gives nothing.
        let gate = Gate::new(&base, Some("another-token-0123456789")).unwrap();
        assert_eq!(gate.agent_status().await, Read::Unavailable);
        // A gate with the route and no status file yet.
        let (base, _seen) = fake_gate(503).await;
        let gate = Gate::new(&base, Some("admin-token-0123456789")).unwrap();
        assert_eq!(gate.agent_status().await, Read::Unavailable);
        // A gate that does not serve it.
        let (base, _seen) = fake_gate(404).await;
        let gate = Gate::new(&base, Some("admin-token-0123456789")).unwrap();
        assert_eq!(gate.agent_status().await, Read::Absent);
        // Nobody there.
        let gate = Gate::new("http://127.0.0.1:1", Some("admin-token-0123456789")).unwrap();
        assert_eq!(gate.agent_status().await, Read::Unavailable);
    }

    #[tokio::test]
    async fn the_queue_reads_answer_json_or_nothing() {
        let (base, _seen) = fake_gate(200).await;
        let gate = Gate::new(&base, None).unwrap();
        let t = gate.queue_ticket("t-1").await.unwrap();
        assert_eq!(t["position"], 2);
        let g = gate.queue_global().await.unwrap();
        assert_eq!(g["waiting"], 3);
        // An invalid ticket is never sent.
        assert!(gate.queue_ticket("bad ticket").await.is_none());
        assert!(gate.queue_ticket("").await.is_none());
        // No such route (404): silently nothing.
        let (base, _seen) = fake_gate(404).await;
        let gate = Gate::new(&base, None).unwrap();
        assert!(gate.queue_ticket("t-1").await.is_none());
        assert!(gate.queue_global().await.is_none());
        // Nobody there: nothing, not an error.
        let gate = Gate::new("http://127.0.0.1:1", None).unwrap();
        assert!(gate.queue_global().await.is_none());
    }

    #[test]
    fn automated_load_denied_409_is_not_treated_as_busy() {
        let denied = GateFault::Refused {
            status: 409,
            code: "automated_load_denied".into(),
            message: "idle".into(),
        };
        assert!(!denied.busy());

        let busy_409 = GateFault::Refused {
            status: 409,
            code: "engine_busy".into(),
            message: "busy".into(),
        };
        assert!(busy_409.busy());
    }

    #[tokio::test]
    async fn lane_headers_and_gate_requests_emit_single_x_noevia_client_front() {
        let (base, seen) = fake_gate(200).await;
        let gate = Arc::new(Gate::new(&base, None).unwrap().with_lane_tokens(
            Some("synthetic-user-secret"),
            Some("synthetic-agent-secret"),
        ));

        let user_hdrs = gate.user_lane_headers("t-user");
        let client_hdrs: Vec<_> = user_hdrs
            .iter()
            .filter(|(k, _)| *k == CLIENT_HEADER)
            .map(|(_, v)| v.to_str().unwrap())
            .collect();
        assert_eq!(client_hdrs, vec!["front"]);

        let queued = Queued {
            lane: Lane::User,
            ticket: "t-lease".into(),
        };
        let _ = QUEUED.scope(queued, gate.lease("model-a")).await;
        let _ = gate.lease("model-a").await;
        let _ = gate
            .chat_completions(b"{}".to_vec(), Lane::User, "t-chat")
            .await;

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        for req in seen.iter() {
            let values: Vec<_> = req
                .iter()
                .filter(|(k, _)| k == CLIENT_HEADER)
                .map(|(_, v)| v.as_str())
                .collect();
            assert_eq!(
                values,
                vec!["front"],
                "expected exactly one x-noevia-client header, got {req:?}"
            );
        }
    }
}
