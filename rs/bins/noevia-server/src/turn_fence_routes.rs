//! port-15 step B: the front as the single owner of the turn fences (turn_fence.rs), answering
//! Node on the private store listener:
//!
//! - `POST /v1/turn-fence/start {user, chat, turn, node}` -> `200 {token}`: core chat.cjs's mint
//!   (`startTurn`: the same token again for the same 32-hex `turn` while it is still the newest).
//! - `POST /v1/turn-fence/check {user, chat, token, approvedAt?, node}` -> `200 {open, windowMs}`:
//!   the token is the chat's newest and, with `approvedAt`, that held approval is still in force.
//!   Node trusts an `open` answer only until `windowMs` after it SENT the check, on its own
//!   monotonic clock.
//! - `POST /v1/turn-fence/revoke {user, chat|null, at?, node}` -> `200 {revoked: true}`: the chat's
//!   (null: the whole account's) held approvals answered at or before `at` lapse. A missing or
//!   invalid `at` is the clock now (a revoke is never lost, at worst wider).
//!
//! Ack-or-wait: a start that supersedes a token this front answered `open` for (or a revoke of a
//! chat it answered `open` for) first tells Node `POST /internal/chat/turn-fence/closed` and waits
//! for its acknowledgement, or else until [`WINDOW`] has passed since that last `open` answer, before
//! it answers. So no write can be sent under an older token once a newer one is handed out, and a
//! revoke is confirmed to the user only once Node can no longer act on an earlier `open`.
//!
//! `node` is the calling Node process's own 32-hex start id. A different one than last seen wipes
//! every chat's turn (turn_fence.rs `forget_turns`): a card answered late cannot write in the new
//! process under a token the old one was given. Revokes are kept. The open answers given before
//! the change still hold every start and revoke until [`WINDOW`] after the latest of them
//! (`handover`), so an old process overlapping the change cannot act on one under a newer token.
//!
//! Only with `NOEVIA_RUST_TURN_FENCE=1` (strict, read once at startup); off, these paths are not
//! routed and answer as before. Same store-token auth as `/v1/approvals/*`; POST only; body cap
//! [`BODY_LIMIT`]; every field checked before any work (chat ids must already be safe: Node sends
//! `safeChatId`, this front strips again and refuses a mismatch); each answer within
//! [`ROUTE_TIMEOUT`] or 503. Nothing here logs: no ids, tokens or text.
use crate::turn_fence::{
    is_token, positive_safe_ms, safe_chat_id, text_field, TurnFences, CAP, CHAT_ID_CAP, USER_CAP,
};
use axum::body::{Body, Bytes};
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use axum::routing::post;
use axum::Router;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

/// The switch: `1` routes `/v1/turn-fence/*`; unset, empty or `0` leaves them unrouted; any other
/// value refuses startup.
pub const SWITCH: &str = "NOEVIA_RUST_TURN_FENCE";
/// Printed once at startup when the switch is on (no secrets).
pub const STARTUP_LOG: &str =
    "noevia-server: Rust owns the turn fences /v1/turn-fence/* (NOEVIA_RUST_TURN_FENCE=1)";
/// Chat executor slice 2, step D (strict `^1$`, off by default; core reads the same key for steps E/F and the
/// live-client guard): the native prepare takes its turn token from [`Owner::mint`], not Node's `turn-fence` op.
/// It acts only beside [`SWITCH`]: the owner does not exist without it.
pub const CHAT_FENCE_SWITCH: &str = "NOEVIA_RUST_CHAT_FENCE";

/// The line printed at start when [`CHAT_FENCE_SWITCH`] is on (`turn_fence`: whether [`SWITCH`] is on too).
pub fn chat_fence_startup_note(turn_fence: bool) -> String {
    if turn_fence {
        "noevia-server: the native chat prepare mints its turn token in this process (NOEVIA_RUST_CHAT_FENCE=1)"
            .to_owned()
    } else {
        "noevia-server: NOEVIA_RUST_CHAT_FENCE=1 does nothing without NOEVIA_RUST_TURN_FENCE=1 (no fence owner)"
            .to_owned()
    }
}
pub const ROUTE_PREFIX: &str = "/v1/turn-fence";
pub const OPS: [&str; 3] = ["start", "check", "revoke"];
/// Node's closed-push route (step C adds it to core).
pub const CLOSED_ROUTE: &str = "/internal/chat/turn-fence/closed";
pub const PROTOCOL: &str = "turn-fence-v1";
/// Answer header Node checks before trusting this front as the owner (step C).
pub const CAPABILITY_HEADER: &str = "x-noevia-capability";
pub const CAPABILITY: &str = "turn-fence-owner";
/// Set (to `1`) on every answer only by a front that owns the fences (NOEVIA_RUST_CHAT_FENCE=1). Core keeps its
/// own revoke copy until it has seen this word; its absence means "keep the copy".
pub const OWNER_HEADER: &str = "x-noevia-fence-owner";
pub const BODY_LIMIT: usize = 16 * 1024;
/// How long Node may act on an `open` answer, from when it sent the check.
pub const WINDOW: Duration = Duration::from_secs(2);
/// Every answer within this, or 503. An ack-or-wait ends by its own deadline (at most [`WINDOW`]
/// after the request arrived); the margin keeps it from racing this cap. Node's client: 2 s for
/// check, [`ROUTE_TIMEOUT`] for start and revoke (step C).
pub const ROUTE_TIMEOUT: Duration = Duration::from_millis(2_500);

/// Strict opt-in parser for [`SWITCH`]: unset, empty or `0` is off; `1` is on; any other value
/// refuses startup without echoing the value.
pub fn parse_switch(raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{SWITCH} must be unset, 0 or 1")),
    }
}

type Ack = Pin<Box<dyn Future<Output = bool> + Send>>;
type AckFn = dyn Fn(String, Option<String>) -> Ack + Send + Sync;

/// Tells Node a chat's (or account's) fences closed; `true` only for Node's acknowledgement.
#[derive(Clone)]
pub struct Notifier(Arc<AckFn>);

impl std::fmt::Debug for Notifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Notifier { .. }")
    }
}

impl Notifier {
    /// `POST {base}/internal/chat/turn-fence/closed` with the store token; no token: never acks.
    pub fn http(base: String, token: Option<String>) -> Self {
        let token = token
            .filter(|t| !t.is_empty())
            .and_then(|t| HeaderValue::from_str(&t).ok())
            .map(|mut t| {
                t.set_sensitive(true);
                t
            });
        let client = crate::egress::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(WINDOW)
            .build()
            .ok();
        Self(Arc::new(move |user, chat| {
            let (client, token, base) = (client.clone(), token.clone(), base.clone());
            Box::pin(async move {
                let (Some(client), Some(token)) = (client, token) else {
                    return false;
                };
                let sent = async {
                    let r = client
                        .post(format!("{base}{CLOSED_ROUTE}"))
                        .header(
                            reqwest::header::HeaderName::from_static("x-noevia-store-token"),
                            token,
                        )
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .body(json!({"user": user, "chat": chat, "protocol": PROTOCOL}).to_string())
                        .send()
                        .await
                        .ok()?;
                    if r.status() != reqwest::StatusCode::OK {
                        return None;
                    }
                    let v: Value = serde_json::from_slice(&r.bytes().await.ok()?).ok()?;
                    Some(
                        v.get("ack").and_then(Value::as_bool) == Some(true)
                            && v.get("protocol").and_then(Value::as_str) == Some(PROTOCOL),
                    )
                };
                tokio::time::timeout(WINDOW, sent)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(false)
            })
        }))
    }

    /// With Node provably absent (node_presence.rs) there is no Node trust to close: the notification counts as
    /// acknowledged at once instead of waiting out the window. Anything short of that proof asks Node as before.
    pub fn with_node_absent(self, presence: Arc<crate::node_presence::NodePresence>) -> Self {
        let inner = self.0;
        Self(Arc::new(move |user, chat| {
            let (inner, presence) = (Arc::clone(&inner), Arc::clone(&presence));
            Box::pin(async move {
                if presence.proven_absent().await {
                    return true;
                }
                inner(user, chat).await
            })
        }))
    }

    /// A stand-in (tests).
    pub fn custom(f: impl Fn(String, Option<String>) -> Ack + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
}

type Wall = dyn Fn() -> i64 + Send + Sync;

struct Inner {
    fences: TurnFences,
    node: Option<String>,
    /// When this front last answered `open` per (user, chat).
    confirmed: HashMap<(String, String), Instant>,
    /// The latest `open` answer among confirmations dropped for room (covers every chat).
    overflow: Option<Instant>,
    /// This front's start (`None`: no startup gate, tests). A front that just started knows no
    /// earlier `open` answers, so start and revoke wait until [`WINDOW`] after it.
    started: Option<Instant>,
    /// The latest `open` answer given before the calling Node process last changed (step C): the
    /// wipe drops the per-chat records, but a process that overlapped the change (the supervisor
    /// rules it out; this does not rely on it) could still act on one of them, so every start and
    /// revoke waits until [`WINDOW`] after it, as after this front's own start.
    handover: Option<Instant>,
}

impl Inner {
    fn observe(&mut self, node: &str) {
        if self.node.as_deref() != Some(node) {
            if self.node.is_some() {
                self.fences.forget_turns();
                let last = self
                    .confirmed
                    .drain()
                    .map(|(_, at)| at)
                    .chain(self.overflow.take())
                    .max();
                if let Some(at) = last {
                    self.handover = Some(self.handover.map_or(at, |h| h.max(at)));
                }
            }
            self.node = Some(node.to_owned());
        }
    }

    fn confirm(&mut self, key: (String, String), now: Instant) {
        self.confirmed.insert(key, now);
        if self.confirmed.len() > CAP / 2 {
            self.confirmed
                .retain(|_, at| now.duration_since(*at) < WINDOW);
        }
        if self.confirmed.len() > CAP {
            self.confirmed
                .retain(|_, at| now.duration_since(*at) < WINDOW);
            while self.confirmed.len() > CAP {
                let Some(k) = self.confirmed.keys().next().cloned() else {
                    break;
                };
                if let Some(at) = self.confirmed.remove(&k) {
                    self.overflow = Some(self.overflow.map_or(at, |o| o.max(at)));
                }
            }
        }
    }

    /// Until when Node may still act on an `open` this front answered for the chat (`None`: all
    /// the account's chats), or that an earlier front process may have answered (the startup
    /// gate); `None` when nothing is still within [`WINDOW`]. Reads only: every later start or
    /// revoke inside the window waits it out too. Records expire by age (pruned in `confirm`).
    fn deadline(&self, user: &str, chat: Option<&str>, now: Instant) -> Option<Instant> {
        let mut last = self.overflow;
        let mut take = |at: Instant| last = Some(last.map_or(at, |l: Instant| l.max(at)));
        match chat {
            Some(c) => {
                if let Some(at) = self.confirmed.get(&(user.to_owned(), c.to_owned())) {
                    take(*at);
                }
            }
            None => self
                .confirmed
                .iter()
                .filter(|((u, _), _)| u == user)
                .for_each(|(_, at)| take(*at)),
        }
        if let Some(at) = self.started {
            take(at);
        }
        if let Some(at) = self.handover {
            take(at);
        }
        last.map(|l| l + WINDOW).filter(|d| *d > now)
    }

    /// The startup gate and the Node-change gate (`handover`): bounds a start that supersedes
    /// nothing this process still knows of.
    fn startup_deadline(&self, now: Instant) -> Option<Instant> {
        self.started
            .into_iter()
            .chain(self.handover)
            .max()
            .map(|s| s + WINDOW)
            .filter(|d| *d > now)
    }
}

/// The front's turn fences and their Node notifier.
pub struct Owner {
    inner: Mutex<Inner>,
    notifier: Notifier,
    wall: Arc<Wall>,
    /// Whether this front says it owns the fences (core then keeps no revoke copy of its own): every answer
    /// carries [`OWNER_HEADER`]. Off by default (the oracle replays and route tests see no new header).
    owns: bool,
}

impl std::fmt::Debug for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Owner { .. }")
    }
}

impl Owner {
    pub fn new(notifier: Notifier) -> Self {
        Self::with_clock(notifier, Arc::new(crate::identity::now_ms))
    }

    /// `wall`: the clock in ms for held approvals and revokes (tests script it).
    pub fn with_clock(notifier: Notifier, wall: Arc<Wall>) -> Self {
        Self::build(notifier, wall, Some(Instant::now()))
    }

    /// [`Owner::with_clock`] without the startup gate (tests of everything else).
    #[doc(hidden)]
    pub fn without_startup_gate(notifier: Notifier, wall: Arc<Wall>) -> Self {
        Self::build(notifier, wall, None)
    }

    fn build(notifier: Notifier, wall: Arc<Wall>, started: Option<Instant>) -> Self {
        Self {
            inner: Mutex::new(Inner {
                fences: TurnFences::new(),
                node: None,
                confirmed: HashMap::new(),
                overflow: None,
                started,
                handover: None,
            }),
            notifier,
            wall,
            owns: false,
        }
    }

    /// NOEVIA_RUST_CHAT_FENCE=1: this front advertises that it owns the fences (core drops its revoke copy only
    /// on that word, [`OWNER_HEADER`]), and, since a restart loses every revoke record, the revoke floor starts
    /// at the front's own start time: a held approval answered before this process started lapses (fail closed;
    /// the user answers the card again).
    pub fn owning_fences(mut self) -> Self {
        self.owns = true;
        let start = (self.wall)();
        if let Ok(mut g) = self.inner.lock() {
            g.fences.raise_floor(start);
        }
        self
    }

    /// Ack-or-wait (see the header): bounded by its deadline, at most [`WINDOW`] after the
    /// request arrived.
    async fn close(&self, c: Close) {
        let ack = (self.notifier.0)(c.user, c.chat);
        if !matches!(tokio::time::timeout_at(c.deadline, ack).await, Ok(true)) {
            tokio::time::sleep_until(c.deadline).await;
        }
    }

    /// The state change of a `start` (`node`: the calling Node process's id, `None` for the front's own
    /// native prepare) and the ack-or-wait still owed before the token may be handed out.
    fn start_state(
        &self,
        user: &str,
        chat: &str,
        turn: &str,
        node: Option<&str>,
    ) -> Result<(String, Option<Close>), Refusal> {
        let now = Instant::now();
        let (token, deadline) = {
            let mut g = self.inner.lock().map_err(|_| Refusal::Unavailable)?;
            if let Some(node) = node {
                g.observe(node);
            }
            let prior = g.fences.newest(user, chat).map(str::to_owned);
            let token = g.fences.start_turn(user, chat, turn).ok_or(Refusal::Bad)?;
            // The same token again (a retried request) supersedes nothing.
            let superseded = prior.is_some_and(|p| p != token);
            let deadline = if superseded {
                g.deadline(user, Some(chat), now)
            } else {
                // Nothing this process knows of is superseded, but a front that just
                // started cannot know what an earlier process answered open for.
                g.startup_deadline(now)
            };
            (token, deadline)
        };
        let close = deadline.map(|d| Close {
            user: user.to_owned(),
            chat: Some(chat.to_owned()),
            deadline: d,
        });
        Ok((token, close))
    }

    /// The state change of a `revoke` and the ack-or-wait still owed before it may be confirmed.
    fn revoke_state(
        &self,
        user: &str,
        chat: Option<&str>,
        at: Option<i64>,
        node: Option<&str>,
    ) -> Result<Option<Close>, Refusal> {
        let wall = (self.wall)();
        let now = Instant::now();
        let deadline = {
            let mut g = self.inner.lock().map_err(|_| Refusal::Unavailable)?;
            if let Some(node) = node {
                g.observe(node);
            }
            g.fences.revoke(user, chat, at, wall);
            g.deadline(user, chat, now)
        };
        Ok(deadline.map(|d| Close {
            user: user.to_owned(),
            chat: chat.map(str::to_owned),
            deadline: d,
        }))
    }

    /// The front's own start (chat executor slice 2, step D: `chat_prepare_native` takes the turn's token here
    /// instead of asking Node's `turn-fence` op, which asked this owner over HTTP). Same state, same token
    /// rules and the same ack-or-wait as `POST /v1/turn-fence/start`, with no Node process id (the call is not
    /// Node's, so it never wipes the turns on a Node change). `chat` must already be stripped
    /// ([`safe_chat_id`]); `None` for anything the route would refuse or for a start that did not finish in
    /// [`ROUTE_TIMEOUT`] (fail closed: the turn then has no token and a write turn defers).
    pub async fn mint(&self, user: &str, chat: &str, turn: &str) -> Option<String> {
        if !plain_user(user) || !plain_chat(chat) || !is_token(turn) {
            return None;
        }
        let work = async {
            let (token, close) = self.start_state(user, chat, turn, None).ok()?;
            if let Some(c) = close {
                self.close(c).await;
            }
            Some(token)
        };
        tokio::time::timeout(ROUTE_TIMEOUT, work)
            .await
            .ok()
            .flatten()
    }

    /// The front's own revoke (chat executor slice 2): the chat's (`None`: the account's) held approvals
    /// answered up to now lapse, exactly as `POST /v1/turn-fence/revoke` does, then the ack-or-wait. `true`
    /// only once it is confirmed (Node closed its trust, or the window ran out, or Node is provably absent).
    pub async fn revoke_in_process(&self, user: &str, chat: Option<&str>) -> bool {
        if !plain_user(user) || chat.is_some_and(|c| !plain_chat(c)) {
            return false;
        }
        let work = async {
            if let Some(c) = self.revoke_state(user, chat, None, None).ok()? {
                self.close(c).await;
            }
            Some(())
        };
        matches!(
            tokio::time::timeout(ROUTE_TIMEOUT, work).await,
            Ok(Some(()))
        )
    }

    /// Chat executor slice 3 (tool_runner.rs): this front's own read of the fences for a call it runs itself,
    /// with the owner's clock (ms). The caller acts on the answer with no await after it but the effect, so no
    /// trust window is handed out and nothing is recorded as confirmed to Node. `None`: the state is
    /// poisoned (closed).
    pub fn with_fences<R>(&self, f: impl FnOnce(&TurnFences, i64) -> R) -> Option<R> {
        let wall = (self.wall)();
        let g = self.inner.lock().ok()?;
        Some(f(&g.fences, wall))
    }

    /// The answer, and the ack-or-wait still owed before it may be given.
    fn answer(
        &self,
        op: &str,
        body: &Map<String, Value>,
    ) -> Result<(Value, Option<Close>), Refusal> {
        match op {
            "start" => {
                let (user, chat, node) = (user(body)?, chat(body)?, node(body)?);
                let turn = body
                    .get("turn")
                    .and_then(Value::as_str)
                    .filter(|t| is_token(t))
                    .ok_or(Refusal::Bad)?;
                only(body, &["user", "chat", "turn", "node"])?;
                let (token, close) = self.start_state(user, chat, turn, Some(node))?;
                Ok((json!({ "token": token }), close))
            }
            "check" => {
                let (user, chat, node) = (user(body)?, chat(body)?, node(body)?);
                let token = body
                    .get("token")
                    .and_then(Value::as_str)
                    .filter(|t| is_token(t))
                    .ok_or(Refusal::Bad)?;
                // Present but not a valid time: a held approval that is never in force.
                let held = match body.get("approvedAt") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(positive_safe_ms(v)),
                };
                only(body, &["user", "chat", "token", "approvedAt", "node"])?;
                let wall = (self.wall)();
                let mut g = self.inner.lock().map_err(|_| Refusal::Unavailable)?;
                g.observe(node);
                let open = g.fences.latest(user, chat, token)
                    && held.is_none_or(|at| g.fences.held_in_force(user, chat, at, wall));
                if open {
                    g.confirm((user.to_owned(), chat.to_owned()), Instant::now());
                }
                Ok((
                    json!({ "open": open, "windowMs": WINDOW.as_millis() as u64 }),
                    None,
                ))
            }
            "revoke" => {
                let (user, node) = (user(body)?, node(body)?);
                let chat = match body.get("chat") {
                    Some(Value::Null) => None,
                    Some(_) => Some(chat(body)?),
                    None => return Err(Refusal::Bad),
                };
                let at = body.get("at").and_then(positive_safe_ms);
                only(body, &["user", "chat", "at", "node"])?;
                let close = self.revoke_state(user, chat, at, Some(node))?;
                Ok((json!({ "revoked": true }), close))
            }
            _ => Err(Refusal::Bad),
        }
    }

    /// The route's answer for `op` (store-token auth is the caller's).
    pub async fn serve(&self, op: &str, raw: &[u8]) -> Response<Body> {
        // The state's work is synchronous (no await under the lock); only the ack-or-wait awaits,
        // and it ends by its own deadline. ROUTE_TIMEOUT still caps it (fail closed: 503).
        let work = async {
            let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(raw) else {
                return Err(Refusal::Bad);
            };
            let (value, close) = self.answer(op, &body)?;
            if let Some(c) = close {
                self.close(c).await;
            }
            Ok(value)
        };
        let answer = match tokio::time::timeout(ROUTE_TIMEOUT, work).await {
            Ok(a) => a,
            Err(_) => Err(Refusal::Unavailable),
        };
        let mut response = match answer {
            Ok(v) => reply(StatusCode::OK, &v),
            Err(Refusal::Bad) => reply(
                StatusCode::BAD_REQUEST,
                &json!({"error": "invalid request"}),
            ),
            Err(Refusal::Unavailable) => reply(
                StatusCode::SERVICE_UNAVAILABLE,
                &json!({"error": "turn fence unavailable"}),
            ),
        };
        if self.owns {
            response
                .headers_mut()
                .insert(OWNER_HEADER, HeaderValue::from_static("1"));
        }
        response
    }

    /// Chats with a newest token (tests).
    pub fn size(&self) -> usize {
        self.inner.lock().map(|g| g.fences.size()).unwrap_or(0)
    }

    /// Poisons the state's lock (tests: every route then answers 503).
    #[doc(hidden)]
    #[allow(clippy::panic)]
    pub fn poison_for_test(self: &Arc<Self>) {
        let me = Arc::clone(self);
        let _ = std::thread::spawn(move || {
            let _g = me.inner.lock();
            panic!("poison");
        })
        .join();
    }
}

struct Close {
    user: String,
    chat: Option<String>,
    deadline: Instant,
}

enum Refusal {
    Bad,
    Unavailable,
}

fn reply(status: StatusCode, body: &Value) -> Response<Body> {
    let mut r = Response::new(Body::from(body.to_string()));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    h.insert(CAPABILITY_HEADER, HeaderValue::from_static(CAPABILITY));
    h.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    r
}

fn only(body: &Map<String, Value>, keys: &[&str]) -> Result<(), Refusal> {
    body.keys()
        .all(|k| keys.contains(&k.as_str()))
        .then_some(())
        .ok_or(Refusal::Bad)
}

fn user(body: &Map<String, Value>) -> Result<&str, Refusal> {
    body.get("user")
        .and_then(|v| text_field(v, USER_CAP))
        .filter(|u| !u.chars().any(char::is_control))
        .ok_or(Refusal::Bad)
}

/// A chat id Node already stripped (`safeChatId`): stripping again must change nothing.
fn chat(body: &Map<String, Value>) -> Result<&str, Refusal> {
    body.get("chat")
        .and_then(|v| text_field(v, CHAT_ID_CAP))
        .filter(|c| safe_chat_id(c) == *c)
        .ok_or(Refusal::Bad)
}

/// The route's `user` rule for a caller that is not parsing JSON.
fn plain_user(u: &str) -> bool {
    !u.is_empty() && u.encode_utf16().count() <= USER_CAP && !u.chars().any(char::is_control)
}

/// The route's `chat` rule for such a caller: non-empty, within the cap and already stripped.
fn plain_chat(c: &str) -> bool {
    !c.is_empty() && c.encode_utf16().count() <= CHAT_ID_CAP && safe_chat_id(c) == c
}

fn node(body: &Map<String, Value>) -> Result<&str, Refusal> {
    body.get("node")
        .and_then(Value::as_str)
        .filter(|n| is_token(n))
        .ok_or(Refusal::Bad)
}

/// The routes, authorised by `authorised` (the store's token check).
pub fn router(
    owner: Arc<Owner>,
    authorised: impl Fn(&HeaderMap) -> bool + Clone + Send + Sync + 'static,
) -> Router {
    let mut router = Router::new();
    for op in OPS {
        let (owner, authorised) = (Arc::clone(&owner), authorised.clone());
        router = router.route(
            &format!("{ROUTE_PREFIX}/{op}"),
            post(move |headers: HeaderMap, raw: Bytes| {
                let (owner, authorised) = (Arc::clone(&owner), authorised.clone());
                async move {
                    if !authorised(&headers) {
                        return reply(StatusCode::UNAUTHORIZED, &json!({"error": "unauthorised"}));
                    }
                    owner.serve(op, &raw).await
                }
            }),
        );
    }
    router.layer(DefaultBodyLimit::max(BODY_LIMIT))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn switch_is_strict() {
        for off in [None, Some(""), Some("0")] {
            assert_eq!(parse_switch(off), Ok(false));
        }
        assert_eq!(parse_switch(Some("1")), Ok(true));
        for bad in ["true", " 1", "1 ", "01", "on", "secret-val"] {
            let e = parse_switch(Some(bad)).unwrap_err();
            assert!(e.contains(SWITCH) && !e.contains("secret-val"), "{e}");
        }
    }
}
