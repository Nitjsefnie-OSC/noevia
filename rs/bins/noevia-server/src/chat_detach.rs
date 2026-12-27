//! noevia-rs#918: a native turn that outlives its client. Leaving a streaming reply (a reload, a closed tab, a
//! navigation the page does not survive) drops the client's connection, and the browser sends nothing else; before
//! this the front read that as Stop (#679) and kept the reply as interrupted. A client that asks for it with
//! [`HEADER`] (`x-noevia-detach: 1`) gets a turn that runs to its end whether or not it is still connected, and
//! only an explicit [`STOP_PATH`] (`POST /api/chat/stop {"chatId"}`) ends it early, as a client that left did before.
//!
//! The contract a client takes on with the header:
//! - The answer says whether the front keeps the turn: one stream event `{"type":"detach","kept":true|false}`
//!   ([`event`]) as soon as that is known, and, when it is already known as the headers go out, the response
//!   header [`KEPT_HEADER`] (`x-noevia-detached: 1`). Only `kept: true` hands the reply to the front: then
//!   chat_native.rs appends it after the turn's user message (`appendIfLast`) when the turn ends (the 4 s partial
//!   saver runs meanwhile), and the client does not save it itself. `kept: false`, or no detach event at all,
//!   is today's turn: the client saves the reply, and its leaving is Stop.
//! - Stop is a [`STOP_PATH`] request, not only an aborted fetch. A Stop after the turn's `done` went out comes too
//!   late and changes nothing.
//!
//! How: [`drain`] wraps the turn's whole answer (the event stream chat_wire.rs writes, under the gate's lease that
//! chat_admission.rs holds) and polls it from a task of its own, forwarding each frame while the client reads.
//! When the client of a kept turn goes, the task goes on reading and dropping frames, so the lease, the wire and the
//! native turn see nothing change and the turn ends as it would have. Only at a card is the answer let go
//! ([`Detach::let_go`], #2968): the gate gets its lease back, and the card stays open for its own 5 minutes, so the
//! reloaded page or another tab can answer it, as for a client that left without asking to be detached. A turn not yet
//! kept when its client goes (core still preparing), or one core keeps for itself ([`Detach::disown`]), ends with
//! its client, as before. Shutdown waits for running drains ([`idle`]).
//!
//! noevia-rs#1034: all of the above began at the answer, so a client that left before it (a reload within a second
//! or so of Send, while the turn was still being admitted and prepared) took the whole turn with it: hyper drops
//! the request's future with the connection. A client that also names its turn ([`TURN_HEADER`]) promises that
//! every Stop of it is a [`STOP_PATH`] request naming it, also before the answer has begun, so for such a turn a
//! lost connection never means Stop: chat_turn.rs runs the request on a task of its own ([`keep_running`]), a
//! Stop ends the preparation ([`unless_stopped`], also one that arrives before the turn is registered), and
//! [`RUNNING_PATH`] says whether the turn is still there. A client without the header is served as before.
//!
//! noevia#4497: a Stop of a turn the front keeps is answered once the reply is saved, or after [`STOP_SAVE_WAIT`].
//! Beside `stopped`, the answer then says what became of the reply: `"save":"saved"` with the transcript's new
//! `revision`, `"none"` (there was nothing to keep), `"failed"` (it is not in the transcript), or `"pending"` (the
//! limit was hit and the save goes on). No `save` at all means that the front does not know: no such turn here, one
//! it did not keep, or one that ended without a save. Only the request waits: the turn itself, its lease and its
//! client's stream end at once, as before. The shutdown waits for that save too ([`idle`]).
//!
//! Follow-ups (not here): only the newest detached turn of a chat can be stopped; a reloaded page has no stream
//! to reattach to and reads the partial.

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Request, Response, StatusCode};
use bytes::Bytes;
use http_body::Frame;
use http_body_util::BodyExt;
use tokio::sync::{mpsc, watch, Notify};

use crate::{identity, reply, App};

/// The request header a client sends on `POST /api/chat` to have its turn outlive it.
pub const HEADER: &str = "x-noevia-detach";
/// The response header of a turn the front keeps (known as the headers go out).
pub const KEPT_HEADER: &str = "x-noevia-detached";
/// The explicit Stop for a detached turn.
pub const STOP_PATH: &str = "/api/chat/stop";
/// The request header naming one turn (noevia-rs#1034, module docs).
pub const TURN_HEADER: &str = "x-noevia-turn";
/// `POST {"chatId","turn"?}`: whether that detached turn is still being prepared or run (noevia-rs#1034).
pub const RUNNING_PATH: &str = "/api/chat/running";
/// A turn's name is at most this long.
const TURN_ID_MAX: usize = 64;
/// Stops that arrived before their turn was registered: how many are remembered, and for how long.
const EARLY_STOPS: usize = 256;
const EARLY_STOP_TTL: Duration = Duration::from_secs(120);
/// How long a Stop waits for the stopped reply's save. Longer than a save waits for the account's transcript lock
/// (3 s, server-projects lock.rs), shorter than the shutdown's drain and the web client's limit for a steer (5 s).
const STOP_SAVE_WAIT: Duration = Duration::from_secs(4);
/// Frames held for a client that is still there but slow (the wire's own queue is behind this one).
const CLIENT_FRAMES: usize = 16;
/// A Stop request's body: `{"chatId": "...", "turn": "..."}`.
const STOP_BODY_LIMIT: usize = 4096;

/// What a detached turn is, as far as its client leaving goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Core is still preparing: whose turn it is is not known yet.
    Pending,
    /// The front runs the turn and keeps its reply.
    Kept,
    /// The front saves the reply, and its reader leaving still ends the turn ([`Detach::held_by_front`]).
    Held,
    /// Core runs the turn itself: its client leaving ends it, as before.
    Disowned,
    /// The client has gone and the turn waits on a card ([`Detach::let_go`]).
    Released,
    /// An explicit Stop.
    Stopped,
}

/// What became of a kept turn's reply when the turn ended (chat_native.rs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Save {
    /// It is in the transcript, which now has this revision.
    Saved { revision: String },
    /// There was nothing to keep, or the chat is deleted.
    Nothing,
    /// It is not in the transcript (the store refused it, or the transcript does not end with the turn's message).
    Failed,
}

/// One detached turn: its chat (the request's `chatId`), its state, and what its drain saw.
pub struct Detach {
    key: (String, String),
    turn: u64,
    /// The client's own name for the turn ([`TURN_HEADER`]).
    id: Option<String>,
    state: watch::Sender<State>,
    /// The client has gone (its side of the drain closed).
    gone: watch::Sender<bool>,
    /// chat_wire.rs `completed`: the turn's `done` (or failure) has gone out.
    completed: OnceLock<Arc<AtomicBool>>,
    /// The front ran the turn as one it keeps, whatever its state became since ([`Detach::keep`]).
    was_kept: AtomicBool,
    /// What the store did with the reply ([`Detach::note_save`]), until the turn's end is through with it.
    noted: Mutex<Option<Save>>,
    /// What became of the reply, once the turn's end is through with it ([`Detach::saved`]). Dropped unset with the
    /// turn when it ended without one, so nobody waits for a turn that is gone.
    save: watch::Sender<Option<Save>>,
    /// What the turn is doing now (live_state.rs); `None` until it is known, and always with the switch off.
    live: Mutex<Option<serde_json::Value>>,
}

/// A chat's newest detached turn, as the registry knows it: comparing its name must not need the turn itself, since
/// dropping the last [`Arc`] of a turn takes the registry's lock.
struct Newest {
    turn: u64,
    id: Option<String>,
    detach: Weak<Detach>,
}

/// The newest detached turn per (user, chat), while it lives (the turn and its drain hold it).
#[derive(Default)]
struct Turns {
    newest: HashMap<(String, String), Newest>,
    /// Named Stops that found no turn (yet), oldest first: the turn registered under that name starts stopped.
    early_stops: VecDeque<((String, String), String, Instant)>,
}
static TURNS: LazyLock<Mutex<Turns>> = LazyLock::new(Mutex::default);
static NEXT_TURN: AtomicU64 = AtomicU64::new(1);

/// Drains running, for the shutdown ([`idle`]).
static DRAINS: AtomicUsize = AtomicUsize::new(0);
static DRAINED: Notify = Notify::const_new();

/// Whether the client asked for a detached turn (exactly `1`).
pub fn asked(headers: &HeaderMap) -> bool {
    headers.get(HEADER).is_some_and(|v| v.as_bytes() == b"1")
}

/// The stream line that tells the client whether the front keeps the turn (NDJSON, as core and the native turn
/// write their events; chat_wire.rs frames it).
pub fn event(kept: bool) -> Bytes {
    Bytes::from(format!("{{\"type\":\"detach\",\"kept\":{kept}}}\n"))
}

/// A turn's name: 1 to 64 ASCII letters, digits, `-` or `_`.
fn valid_turn_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= TURN_ID_MAX
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The turn the client named ([`TURN_HEADER`]).
pub fn turn_id(headers: &HeaderMap) -> Option<String> {
    let id = headers.get(TURN_HEADER)?.to_str().ok()?;
    valid_turn_id(id).then(|| id.to_string())
}

/// The request's `chatId` when it is a non-empty string.
fn chat_of(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    v.get("chatId")?
        .as_str()
        .filter(|c| !c.is_empty())
        .map(str::to_string)
}

impl Detach {
    /// The turn `body` asks for, registered as its chat's newest detached turn; `None` without a `chatId`
    /// (nothing to stop it by, so the turn is not detached).
    pub fn start(user: &str, body: &[u8]) -> Option<Arc<Self>> {
        Self::start_named(user, body, None)
    }

    /// [`Detach::start`] for a turn the client named ([`TURN_HEADER`]): it outlives a client that leaves before
    /// the answer too, and starts stopped when its Stop got here first.
    pub fn start_named(user: &str, body: &[u8], id: Option<String>) -> Option<Arc<Self>> {
        let chat = chat_of(body)?;
        let key = (user.to_string(), chat);
        let turn = NEXT_TURN.fetch_add(1, Ordering::Relaxed);
        let mut turns = TURNS.lock().ok();
        let stopped_already = turns.as_mut().is_some_and(|t| {
            let Some(id) = &id else { return false };
            let found = t
                .early_stops
                .iter()
                .position(|(k, i, at)| *k == key && i == id && at.elapsed() < EARLY_STOP_TTL);
            found.and_then(|n| t.early_stops.remove(n)).is_some()
        });
        let d = Arc::new(Self {
            key: key.clone(),
            turn,
            id: id.clone(),
            state: watch::Sender::new(if stopped_already {
                State::Stopped
            } else {
                State::Pending
            }),
            gone: watch::Sender::new(false),
            completed: OnceLock::new(),
            was_kept: AtomicBool::new(false),
            noted: Mutex::new(None),
            save: watch::Sender::new(None),
            live: Mutex::new(None),
        });
        if let Some(turns) = turns.as_mut() {
            let detach = Arc::downgrade(&d);
            turns.newest.insert(key, Newest { turn, id, detach });
        }
        Some(d)
    }

    /// A turn whose reader saves nothing, so the front does (an assistant's run, noevia#4088). Unlike a detached
    /// turn it is in no registry (nothing to stop or ask about by chat), sends no `detach` line, and its reader
    /// leaving ends it; [`Detach::stop`] first, and the reply so far is saved as stopped, not interrupted.
    pub fn held_by_front(user: &str, chat: &str) -> Arc<Self> {
        Arc::new(Self {
            key: (user.to_string(), chat.to_string()),
            turn: NEXT_TURN.fetch_add(1, Ordering::Relaxed),
            id: None,
            state: watch::Sender::new(State::Held),
            gone: watch::Sender::new(false),
            completed: OnceLock::new(),
            was_kept: AtomicBool::new(false),
            noted: Mutex::new(None),
            save: watch::Sender::new(None),
            live: Mutex::new(None),
        })
    }

    /// Whether the front saves the reply: a kept detached turn, or a held one.
    pub fn keeps_reply(&self) -> bool {
        matches!(*self.state.borrow(), State::Kept | State::Held)
    }

    /// Whether the client named the turn, so only a [`STOP_PATH`] request ends it, before its answer too.
    fn named(&self) -> bool {
        self.id.is_some()
    }

    /// The front runs the turn and keeps its reply: true when this settled it (the client is told once).
    pub fn keep(&self) -> bool {
        // The mark is made with the state's lock held, so a Stop right behind it finds it.
        self.state.send_if_modified(|s| {
            let pending = *s == State::Pending;
            if pending {
                *s = State::Kept;
                self.was_kept.store(true, Ordering::SeqCst);
            }
            pending
        })
    }

    /// What the turn is doing from now on (engine_line.rs, only with `NOEVIA_LIVE_STATUS=1`).
    pub(crate) fn note_live(&self, state: serde_json::Value) {
        if let Ok(mut live) = self.live.lock() {
            *live = Some(state);
        }
    }

    /// What the turn is doing, when the front keeps it: any other turn ends with its client, who sees it.
    fn live(&self) -> Option<serde_json::Value> {
        if !self.was_kept.load(Ordering::SeqCst) {
            return None;
        }
        self.live.lock().ok()?.clone()
    }

    /// What the store did with this turn's reply, told as it happens; [`Detach::saved`] publishes it.
    pub fn note_save(&self, save: Save) {
        if let Ok(mut noted) = self.noted.lock() {
            *noted = Some(save);
        }
    }

    /// The turn's end is through with the reply (`finished`: it ran to its end): the Stops waiting for that are
    /// answered. Nothing noted means that there was nothing to keep. What was told once stands.
    pub fn saved(&self, finished: bool) {
        let noted = self.noted.lock().ok().and_then(|mut n| n.take());
        let save = match noted {
            Some(save) => save,
            None if finished => Save::Nothing,
            None => Save::Failed,
        };
        self.save.send_if_modified(|told| {
            let first = told.is_none();
            if first {
                *told = Some(save);
            }
            first
        });
    }

    /// What becomes of the reply of a turn the front kept; `None` for any other turn (there is no save to wait for).
    fn awaited_save(&self) -> Option<watch::Receiver<Option<Save>>> {
        self.was_kept
            .load(Ordering::SeqCst)
            .then(|| self.save.subscribe())
    }

    /// Core keeps the turn: its client leaving ends it. True when this settled it.
    pub fn disown(&self) -> bool {
        self.state.send_if_modified(|s| {
            let pending = *s == State::Pending;
            if pending {
                *s = State::Disowned;
            }
            pending
        })
    }

    /// Whether the front keeps the turn.
    pub fn kept(&self) -> bool {
        *self.state.borrow() == State::Kept
    }

    /// The kept turn's client has gone and it waits on a card: the drain drops the answer, which gives the gate's
    /// lease back. The turn itself waits on (chat_native.rs `wait_after_leaving`), and a Stop still ends it.
    pub fn let_go(&self) {
        self.state.send_if_modified(|s| {
            let kept = *s == State::Kept;
            if kept {
                *s = State::Released;
            }
            kept
        });
    }

    /// Resolves once an explicit Stop ended the turn.
    pub async fn until_stopped(&self) {
        let mut state = self.state.subscribe();
        let _ = state.wait_for(|s| *s == State::Stopped).await;
    }

    /// Whether the client of this turn has gone.
    pub fn is_client_gone(&self) -> bool {
        *self.gone.borrow()
    }

    /// Whether the turn was ended by an explicit Stop ([`STOP_PATH`]): its reply is kept as stopped, not interrupted
    /// (noevia-rs#974).
    pub fn stopped(&self) -> bool {
        *self.state.borrow() == State::Stopped
    }

    /// Resolves once the client of this turn has gone (at once when it already has).
    pub async fn client_gone(&self) {
        let mut gone = self.gone.subscribe();
        let _ = gone.wait_for(|g| *g).await;
    }

    fn done(&self) -> bool {
        self.completed
            .get()
            .is_some_and(|c| c.load(Ordering::SeqCst))
    }

    /// An explicit Stop: false when it comes too late (the turn's `done` went out) or the turn was stopped already.
    pub(crate) fn stop(&self) -> bool {
        if self.done() {
            return false;
        }
        self.state.send_if_modified(|s| {
            let changed = *s != State::Stopped;
            *s = State::Stopped;
            changed
        })
    }
}

impl Drop for Detach {
    fn drop(&mut self) {
        if let Ok(mut turns) = TURNS.lock() {
            if turns
                .newest
                .get(&self.key)
                .is_some_and(|n| n.turn == self.turn)
            {
                turns.newest.remove(&self.key);
            }
        }
    }
}

/// The newest detached turn of a chat, when it is `id` (any turn without one).
fn newest(turns: &Turns, key: &(String, String), id: Option<&str>) -> Option<Arc<Detach>> {
    turns
        .newest
        .get(key)
        .filter(|n| id.is_none() || n.id.as_deref() == id)
        .and_then(|n| n.detach.upgrade())
}

/// A Stop's answer: whether it stopped a running turn, and, for a turn the front kept, what to wait for.
struct Stopping {
    stopped: bool,
    save: Option<watch::Receiver<Option<Save>>>,
}

/// Stops the newest detached turn of `user`'s `chat`. With `id`, only that turn; when it is not here (yet), the Stop
/// is remembered for it. A second Stop, and one after the turn's `done`, stop nothing but wait for the same save.
fn stop(user: &str, chat: &str, id: Option<&str>) -> Stopping {
    const NOTHING: Stopping = Stopping {
        stopped: false,
        save: None,
    };
    let key = (user.to_string(), chat.to_string());
    let found = {
        let Ok(mut turns) = TURNS.lock() else {
            return NOTHING;
        };
        let found = newest(&turns, &key, id);
        if let (None, Some(id)) = (&found, id) {
            turns
                .early_stops
                .retain(|(_, _, at)| at.elapsed() < EARLY_STOP_TTL);
            while turns.early_stops.len() >= EARLY_STOPS {
                turns.early_stops.pop_front();
            }
            turns
                .early_stops
                .push_back((key, id.to_string(), Instant::now()));
        }
        found
    };
    // Outside the lock: dropping the last `Arc` of a turn takes it. The turn is not held while its save is waited for
    // either: a turn that ends without one takes its sender with it, and the wait ends.
    found.map_or(NOTHING, |d| Stopping {
        stopped: d.stop(),
        save: d.awaited_save(),
    })
}

/// What a Stop answers: `stopped`, and what became of the reply of a kept turn, waited for `limit` at most (module docs).
async fn stop_answer(stopping: Stopping, limit: Duration) -> serde_json::Value {
    let stopped = stopping.stopped;
    let unknown = serde_json::json!({ "stopped": stopped });
    let Some(mut save) = stopping.save else {
        return unknown;
    };
    let settled = tokio::time::timeout(limit, save.wait_for(Option::is_some)).await;
    let word = match settled {
        Err(_) => "pending",
        // The turn ended without a word about its reply: nothing is claimed.
        Ok(Err(_)) => return unknown,
        Ok(Ok(save)) => match &*save {
            Some(Save::Saved { revision }) => {
                return serde_json::json!({ "stopped": stopped, "save": "saved", "revision": revision })
            }
            Some(Save::Nothing) => "none",
            Some(Save::Failed) | None => "failed",
        },
    };
    serde_json::json!({ "stopped": stopped, "save": word })
}

/// Whether that detached turn of `user`'s is still there (being prepared or run), and not stopped; with what it is
/// doing (`engine`) when that is known.
fn running(user: &str, chat: &str, id: Option<&str>) -> serde_json::Value {
    let key = (user.to_string(), chat.to_string());
    let found = TURNS.lock().ok().and_then(|t| newest(&t, &key, id));
    let Some(d) = found.filter(|d| !d.stopped()) else {
        return serde_json::json!({ "running": false });
    };
    let mut answer = serde_json::json!({ "running": true });
    if let (Some(live), Some(o)) = (d.live(), answer.as_object_mut()) {
        o.insert("engine".into(), live);
    }
    answer
}

/// `work`, ended when a named turn is stopped (`None`): before the answer there is no stream to drop, and its
/// client leaving says nothing.
pub async fn unless_stopped<T>(
    d: Option<&Arc<Detach>>,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    let Some(d) = d.filter(|d| d.named()) else {
        return Some(work.await);
    };
    let mut state = d.state.subscribe();
    tokio::select! {
        biased;
        _ = state.wait_for(|s| *s == State::Stopped) => None,
        out = work => Some(out),
    }
}

/// `work` on a task of its own, so that dropping this future (the client left) does not drop it; the shutdown
/// waits for it as for a drain ([`idle`]). `None` only when the task panicked.
pub async fn keep_running<T: Send + 'static>(
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> Option<T> {
    DRAINS.fetch_add(1, Ordering::SeqCst);
    let counted = Counted;
    crate::egress::spawn_in_context(async move {
        let _counted = counted;
        work.await
    })
    .await
    .ok()
}

type Item = Result<Frame<Bytes>, axum::Error>;

/// The client's side of a drained answer.
struct Client(mpsc::Receiver<Item>);

impl http_body::Body for Client {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Item>> {
        self.0.poll_recv(cx)
    }
}

/// `res` read to its end by a task of its own, whatever the client does (see the module docs). `completed` is
/// chat_wire.rs's: set once the turn's `done` went out. A turn already kept carries [`KEPT_HEADER`].
pub fn drain(res: Response<Body>, d: Arc<Detach>, completed: Arc<AtomicBool>) -> Response<Body> {
    drain_with_error(res, d, completed, Arc::new(AtomicBool::new(false)))
}

/// [`drain`], also watching `errored` (chat_wire.rs): once the final chunk of a terminal `error`
/// event has been forwarded to the client, the client HTTP body closes immediately while this drain
/// task keeps its `DRAINS` guard and the admission lease alive until `drive_prepared` finishes
/// persisting and closes the upstream body (#3627).
pub fn drain_with_error(
    res: Response<Body>,
    d: Arc<Detach>,
    completed: Arc<AtomicBool>,
    errored: Arc<AtomicBool>,
) -> Response<Body> {
    let _ = d.completed.set(completed);
    let (mut parts, body) = res.into_parts();
    if d.kept() {
        parts
            .headers
            .insert(KEPT_HEADER, HeaderValue::from_static("1"));
    }
    let (tx, rx) = mpsc::channel(CLIENT_FRAMES);
    DRAINS.fetch_add(1, Ordering::SeqCst);
    crate::egress::spawn_in_context(run(body, tx, d, errored));
    Response::from_parts(parts, Body::new(Client(rx)))
}

/// Number of active drain tasks (used by tests verifying graceful shutdown holds until persistence).
#[cfg(test)]
pub fn active_drains() -> usize {
    DRAINS.load(Ordering::SeqCst)
}

/// Ends a drain's count, however its task ends.
pub struct Counted;

/// Counts as a drain until it is dropped: work whose client is gone and that the shutdown waits for ([`idle`]).
pub fn counted() -> Counted {
    DRAINS.fetch_add(1, Ordering::SeqCst);
    Counted
}

impl Drop for Counted {
    fn drop(&mut self) {
        if DRAINS.fetch_sub(1, Ordering::SeqCst) == 1 {
            DRAINED.notify_waiters();
        }
    }
}

/// Resolves once no drain runs (the shutdown waits for detached turns to end and save, main.rs).
pub async fn idle() {
    loop {
        let drained = DRAINED.notified();
        if DRAINS.load(Ordering::SeqCst) == 0 {
            return;
        }
        drained.await;
    }
}

async fn run(mut body: Body, tx: mpsc::Sender<Item>, d: Arc<Detach>, errored: Arc<AtomicBool>) {
    let _counted = Counted;
    let mut state = d.state.subscribe();
    let mut client = Some(tx);
    loop {
        let now = *state.borrow_and_update();
        // A Stop after the turn's `done` or terminal `error` went out comes too late.
        if now == State::Stopped && !d.done() && !errored.load(Ordering::Acquire) {
            break;
        }
        // Not (or not yet) the front's turn: its client leaving ends it, as before. A named turn not yet settled
        // goes on (noevia-rs#1034): it is kept or disowned in a moment. After a terminal `error` frame closed the
        // client body, keep draining until upstream EOF so persistence finishes before DRAINS drops (#3627).
        if client.is_none()
            && !errored.load(Ordering::Acquire)
            && (matches!(now, State::Disowned | State::Released)
                || (now == State::Pending && !d.named()))
        {
            break;
        }
        let frame = tokio::select! {
            f = body.frame() => f,
            _ = state.changed() => continue,
            () = gone(client.as_ref()) => {
                client = None;
                d.gone.send_replace(true);
                continue;
            }
        };
        let Some(frame) = frame else { break };
        let mut lost = false;
        if let Some(c) = &client {
            // The frame is sent whole whatever else changes (the turn kept or disowned meanwhile); only a Stop while
            // the client is slow lets it go with the answer.
            let send = c.send(frame);
            tokio::pin!(send);
            loop {
                tokio::select! {
                    sent = &mut send => {
                        lost = sent.is_err();
                        break;
                    }
                    _ = state.changed() => {
                        if *state.borrow_and_update() == State::Stopped && !d.done() {
                            break;
                        }
                    }
                }
            }
        }
        if lost {
            client = None;
            d.gone.send_replace(true);
        } else if errored.load(Ordering::Acquire) {
            // #3627: close the client HTTP response immediately after the terminal error frame;
            // keep draining `body` (holding DRAINS + admission lease + Wire(rx)) until upstream EOF.
            client = None;
        }
    }
    // Dropping the answer ends the turn as a client leaving did (chat_native.rs), and gives the lease back.
    drop(body);
    drop(client);
    // noevia#4497: a stopped turn saves its reply only now, with no stream left for the shutdown to see, so this
    // drain counts until that is done. The turn is let go first: one that ends without a save ends the wait.
    let save = d.stopped().then(|| d.awaited_save()).flatten();
    drop(state);
    drop(d);
    if let Some(mut save) = save {
        let _ = save.wait_for(Option::is_some).await;
    }
}

/// Resolves once the client has gone (never while there is none to watch: the loop has already seen it go).
async fn gone(client: Option<&mpsc::Sender<Item>>) {
    match client {
        Some(c) => c.closed().await,
        None => std::future::pending().await,
    }
}

/// An NDJSON answer with `first` as its first line.
struct Prefixed {
    first: Option<Bytes>,
    inner: Body,
}

impl http_body::Body for Prefixed {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Item>> {
        if let Some(first) = self.first.take() {
            return Poll::Ready(Some(Ok(Frame::data(first))));
        }
        Pin::new(&mut self.inner).poll_frame(cx)
    }
}

/// A turn that asked to be detached and is not (no `chatId`, or an account the native executor does not run): its
/// NDJSON answer (before chat_wire.rs frames it) says so first, `{"type":"detach","kept":false}`.
pub fn not_kept(res: Response<Body>) -> Response<Body> {
    let (parts, inner) = res.into_parts();
    let body = Prefixed {
        first: Some(event(false)),
        inner,
    };
    Response::from_parts(parts, Body::new(body))
}

/// `POST /api/chat/stop` (lib.rs routes only POST here): the request gate (as for the turn: signed in, CSRF), then
/// `{"chatId", "turn"?}`; answers `{"stopped": true}` when that stopped a detached turn of the person's in that chat,
/// with what became of its reply (`save`, `revision`; module docs), which it waits for [`STOP_SAVE_WAIT`] at most.
/// [`RUNNING_PATH`] goes the same way and answers `{"running": bool, "engine"?}`, changing nothing.
pub async fn serve(app: &Arc<App>, req: Request<Body>, path: &'static str) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gated = tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, path, now)).await;
    let authn = match gated {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return axum::response::IntoResponse::into_response(rejection),
        Err(_) => {
            return axum::response::IntoResponse::into_response(identity::Rejection::Unavailable)
        }
    };
    let body = match crate::account_routes::read_body(body, STOP_BODY_LIMIT).await {
        Ok(b) if !b.over => b.bytes,
        _ => Vec::new(),
    };
    let Some(chat) = chat_of(&body) else {
        return reply::error(StatusCode::BAD_REQUEST, "chatId is required", true);
    };
    let turn = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("turn").cloned());
    let turn = match turn {
        None => None,
        Some(serde_json::Value::String(id)) if valid_turn_id(&id) => Some(id),
        Some(_) => return reply::error(StatusCode::BAD_REQUEST, "turn is not valid", true),
    };
    let user = &authn.user.id;
    let answer = if path == RUNNING_PATH {
        running(user, &chat, turn.as_deref())
    } else {
        stop_answer(stop(user, &chat, turn.as_deref()), STOP_SAVE_WAIT).await
    };
    reply::json(StatusCode::OK, &answer, true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_exactly_one_asks() {
        for (v, want) in [("1", true), ("0", false), ("true", false), ("", false)] {
            let mut h = HeaderMap::new();
            h.insert(HEADER, v.parse().unwrap());
            assert_eq!(asked(&h), want, "{v:?}");
        }
        assert!(!asked(&HeaderMap::new()));
    }

    #[test]
    fn a_stopped_turn_no_longer_says_what_it_does() {
        let body = br#"{"chatId":"qa-live"}"#;
        let d = Detach::start("qa-live-user", body).unwrap();
        d.note_live(serde_json::json!({"state": "working"}));
        let asked = || running("qa-live-user", "qa-live", None);
        // Not kept (yet): it runs, and its client sees what it does.
        assert_eq!(asked(), serde_json::json!({"running": true}));
        assert!(d.keep());
        assert_eq!(asked().pointer("/engine/state"), Some(&"working".into()));
        assert!(d.stop());
        assert_eq!(asked(), serde_json::json!({"running": false}));
    }

    #[test]
    fn the_event_is_one_ndjson_line() {
        assert_eq!(
            event(true),
            Bytes::from_static(b"{\"type\":\"detach\",\"kept\":true}\n")
        );
        assert_eq!(
            event(false),
            Bytes::from_static(b"{\"type\":\"detach\",\"kept\":false}\n")
        );
    }

    #[test]
    fn a_turn_without_a_chat_is_not_detached() {
        assert!(Detach::start("qa-user", br#"{"message":"QA"}"#).is_none());
        assert!(Detach::start("qa-user", br#"{"chatId":""}"#).is_none());
        assert!(Detach::start("qa-user", b"not json").is_none());
    }

    #[test]
    fn stop_reaches_only_the_newest_turn_of_that_persons_chat() {
        let old = Detach::start("qa-user-stop", br#"{"chatId":"qa-chat-stop"}"#).unwrap();
        let new = Detach::start("qa-user-stop", br#"{"chatId":"qa-chat-stop"}"#).unwrap();
        assert!(!stop("qa-other-user", "qa-chat-stop", None).stopped);
        assert!(stop("qa-user-stop", "qa-chat-stop", None).stopped);
        assert_eq!(*new.state.borrow(), State::Stopped);
        assert_eq!(*old.state.borrow(), State::Pending);
        // Stopped already: nothing more is stopped.
        assert!(!stop("qa-user-stop", "qa-chat-stop", None).stopped);
        drop(old);
        assert_eq!(*new.state.borrow(), State::Stopped);
        drop(new);
        assert!(!stop("qa-user-stop", "qa-chat-stop", None).stopped);
    }

    #[test]
    fn keep_and_disown_settle_a_pending_turn_once() {
        let d = Detach::start("qa-user-keep", br#"{"chatId":"qa-chat-keep"}"#).unwrap();
        assert!(d.keep());
        assert!(!d.keep());
        assert!(!d.disown());
        assert!(d.kept());
        assert!(d.stop());
        assert!(!d.keep());
        assert_eq!(*d.state.borrow(), State::Stopped);
    }

    /// A body that yields `frames` one by one, then stays open until told to end, and says when it is dropped.
    struct Script {
        frames: mpsc::UnboundedReceiver<Bytes>,
        dropped: Arc<AtomicBool>,
    }

    impl http_body::Body for Script {
        type Data = Bytes;
        type Error = axum::Error;

        fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Item>> {
            self.frames
                .poll_recv(cx)
                .map(|b| b.map(|b| Ok(Frame::data(b))))
        }
    }

    impl Drop for Script {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    fn scripted() -> (
        Response<Body>,
        mpsc::UnboundedSender<Bytes>,
        Arc<AtomicBool>,
    ) {
        let (tx, frames) = mpsc::unbounded_channel();
        let dropped = Arc::new(AtomicBool::new(false));
        let body = Script {
            frames,
            dropped: Arc::clone(&dropped),
        };
        (Response::new(Body::new(body)), tx, dropped)
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    fn not_done() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    #[tokio::test]
    async fn a_kept_turn_is_read_to_its_end_after_its_client_left() {
        let d = Detach::start("qa-user-a", br#"{"chatId":"qa-chat-a"}"#).unwrap();
        d.keep();
        let (res, feed, dropped) = scripted();
        let res = drain(res, Arc::clone(&d), not_done());
        assert_eq!(res.headers().get(KEPT_HEADER).unwrap(), "1");
        let mut client = res.into_body();
        feed.send(Bytes::from_static(b"first")).unwrap();
        let first = client.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(first, Bytes::from_static(b"first"));
        drop(client);
        // The turn learns that its client has gone (its open card is withdrawn, chat_native.rs).
        tokio::time::timeout(std::time::Duration::from_secs(5), d.client_gone())
            .await
            .unwrap();
        // The client is gone; the turn's answer is still read.
        assert!(feed.send(Bytes::from_static(b"rest")).is_ok());
        settle().await;
        assert!(
            !dropped.load(Ordering::SeqCst),
            "the answer was dropped with its client"
        );
        drop(feed);
        settle().await;
        assert!(dropped.load(Ordering::SeqCst));
        drop(d);
        assert!(
            !stop("qa-user-a", "qa-chat-a", None).stopped,
            "an ended turn stays registered"
        );
    }

    /// A frame waiting for a slow client is not lost when the turn is kept meanwhile (the detach event is sent
    /// right then).
    #[tokio::test]
    async fn a_frame_in_flight_survives_the_turn_being_kept() {
        let d = Detach::start("qa-user-flight", br#"{"chatId":"qa-chat-flight"}"#).unwrap();
        let (res, feed, _dropped) = scripted();
        let res = drain(res, Arc::clone(&d), not_done());
        // More frames than the client channel holds, none read yet: the drain waits to send one.
        for i in 0..(CLIENT_FRAMES + 4) {
            feed.send(Bytes::from(format!("{i}\n"))).unwrap();
        }
        settle().await;
        d.keep();
        settle().await;
        drop(feed);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let want: String = (0..(CLIENT_FRAMES + 4)).map(|i| format!("{i}\n")).collect();
        assert_eq!(body, Bytes::from(want));
    }

    #[tokio::test]
    async fn a_stop_drops_the_answer() {
        let d = Detach::start("qa-user-b", br#"{"chatId":"qa-chat-b"}"#).unwrap();
        d.keep();
        let (res, _feed, dropped) = scripted();
        let res = drain(res, Arc::clone(&d), not_done());
        drop(res);
        settle().await;
        assert!(!dropped.load(Ordering::SeqCst));
        assert!(stop("qa-user-b", "qa-chat-b", None).stopped);
        settle().await;
        assert!(dropped.load(Ordering::SeqCst));
    }

    /// Review m3: a Stop once the turn's `done` went out comes too late: the answer is read to its end.
    #[tokio::test]
    async fn a_stop_after_done_changes_nothing() {
        let d = Detach::start("qa-user-done", br#"{"chatId":"qa-chat-done"}"#).unwrap();
        d.keep();
        let completed = not_done();
        let (res, feed, dropped) = scripted();
        let res = drain(res, Arc::clone(&d), Arc::clone(&completed));
        completed.store(true, Ordering::SeqCst);
        assert!(!stop("qa-user-done", "qa-chat-done", None).stopped);
        settle().await;
        assert!(!dropped.load(Ordering::SeqCst));
        drop(res);
        drop(feed);
        settle().await;
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_turn_not_kept_ends_when_its_client_leaves() {
        // Left while core still prepares: the answer goes, as before (core then keeps an interrupted reply).
        let d = Detach::start("qa-user-c", br#"{"chatId":"qa-chat-c"}"#).unwrap();
        let (res, _feed, dropped) = scripted();
        let res = drain(res, Arc::clone(&d), not_done());
        assert!(res.headers().get(KEPT_HEADER).is_none());
        drop(res);
        settle().await;
        assert!(dropped.load(Ordering::SeqCst));
        // Disowned: the same.
        let d = Detach::start("qa-user-c2", br#"{"chatId":"qa-chat-c2"}"#).unwrap();
        let (res, _feed, dropped) = scripted();
        let res = drain(res, Arc::clone(&d), not_done());
        d.disown();
        settle().await;
        assert!(!dropped.load(Ordering::SeqCst));
        drop(res);
        settle().await;
        assert!(dropped.load(Ordering::SeqCst));
    }

    /// Review m2: the shutdown waits for a running drain (a kept turn whose client left) to end.
    #[tokio::test]
    async fn shutdown_waits_for_a_running_drain() {
        let d = Detach::start("qa-user-idle", br#"{"chatId":"qa-chat-idle"}"#).unwrap();
        d.keep();
        let (res, feed, _dropped) = scripted();
        let res = drain(res, Arc::clone(&d), not_done());
        drop(res);
        settle().await;
        assert!(DRAINS.load(Ordering::SeqCst) >= 1);
        let waiting = tokio::time::timeout(std::time::Duration::from_millis(200), idle()).await;
        assert!(waiting.is_err(), "idle while a detached turn still runs");
        drop(feed);
        tokio::time::timeout(std::time::Duration::from_secs(10), idle())
            .await
            .unwrap();
    }

    /// noevia#4497, the tests below: a kept turn whose end saves the reply when the test says so.
    fn kept_turn(user: &str, chat: &str) -> Arc<Detach> {
        let body = format!(r#"{{"chatId":"{chat}"}}"#);
        let d = Detach::start(user, body.as_bytes()).unwrap();
        assert!(d.keep());
        d
    }

    fn saved(revision: &str) -> Save {
        Save::Saved {
            revision: revision.into(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_is_answered_with_the_save_it_waited_for() {
        let d = kept_turn("qa-user-s1", "qa-chat-s1");
        // A second Stop, from another tab, waits for the same save and says that it stopped nothing.
        let first = stop("qa-user-s1", "qa-chat-s1", None);
        let second = stop("qa-user-s1", "qa-chat-s1", None);
        let began = tokio::time::Instant::now();
        let (one, two, ()) = tokio::join!(
            stop_answer(first, STOP_SAVE_WAIT),
            stop_answer(second, STOP_SAVE_WAIT),
            async {
                tokio::time::sleep(Duration::from_millis(3500)).await;
                d.note_save(saved("rev-1"));
                d.saved(true);
            }
        );
        assert_eq!(began.elapsed(), Duration::from_millis(3500));
        let want = |stopped| serde_json::json!({ "stopped": stopped, "save": "saved", "revision": "rev-1" });
        assert_eq!(one, want(true));
        assert_eq!(two, want(false));
        // One that comes after the save is answered at once.
        let late = stop_answer(stop("qa-user-s1", "qa-chat-s1", None), STOP_SAVE_WAIT).await;
        assert_eq!(late, want(false));
        assert_eq!(began.elapsed(), Duration::from_millis(3500));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_does_not_wait_longer_than_its_limit() {
        let d = kept_turn("qa-user-s2", "qa-chat-s2");
        let began = tokio::time::Instant::now();
        let answer = stop_answer(stop("qa-user-s2", "qa-chat-s2", None), STOP_SAVE_WAIT).await;
        assert_eq!(
            answer,
            serde_json::json!({ "stopped": true, "save": "pending" })
        );
        assert_eq!(began.elapsed(), STOP_SAVE_WAIT);
        drop(d);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_says_when_the_reply_was_not_saved() {
        for (noted, finished, want) in [
            (Some(Save::Failed), true, "failed"),
            // The turn's end broke off before it said anything.
            (None, false, "failed"),
            (None, true, "none"),
            (Some(Save::Nothing), true, "none"),
        ] {
            let d = kept_turn("qa-user-s3", "qa-chat-s3");
            let stopping = stop("qa-user-s3", "qa-chat-s3", None);
            if let Some(save) = noted {
                d.note_save(save);
            }
            d.saved(finished);
            let answer = stop_answer(stopping, STOP_SAVE_WAIT).await;
            assert_eq!(answer, serde_json::json!({ "stopped": true, "save": want }));
        }
    }

    /// A turn that ends without a word about its reply does not keep the Stop waiting, and nothing is claimed.
    #[tokio::test(start_paused = true)]
    async fn a_stop_does_not_wait_for_a_turn_that_is_gone() {
        let d = kept_turn("qa-user-s4", "qa-chat-s4");
        let stopping = stop("qa-user-s4", "qa-chat-s4", None);
        let began = tokio::time::Instant::now();
        let (answer, ()) = tokio::join!(stop_answer(stopping, STOP_SAVE_WAIT), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(d);
        });
        assert_eq!(answer, serde_json::json!({ "stopped": true }));
        assert_eq!(began.elapsed(), Duration::from_millis(100));
    }

    /// There is no save of the front's to wait for: a turn still prepared, one core keeps, another person's chat.
    #[tokio::test(start_paused = true)]
    async fn a_stop_of_a_turn_that_is_not_kept_is_answered_at_once() {
        let began = tokio::time::Instant::now();
        let ask = |user: &'static str| stop_answer(stop(user, "qa-chat-s5", None), STOP_SAVE_WAIT);
        let pending = Detach::start("qa-user-s5", br#"{"chatId":"qa-chat-s5"}"#).unwrap();
        assert_eq!(
            ask("qa-user-s5").await,
            serde_json::json!({ "stopped": true })
        );
        // Stopped before it was kept: it is not kept any more.
        assert!(!pending.keep());
        let core = Detach::start("qa-user-s5", br#"{"chatId":"qa-chat-s5"}"#).unwrap();
        assert!(core.disown());
        assert_eq!(
            ask("qa-user-s5").await,
            serde_json::json!({ "stopped": true })
        );
        let _mine = kept_turn("qa-user-s5", "qa-chat-s5");
        assert_eq!(
            ask("qa-user-s5-other").await,
            serde_json::json!({ "stopped": false })
        );
        assert_eq!(began.elapsed(), Duration::ZERO);
    }

    /// The reply finished as Stop was pressed: nothing is stopped, and the answer waits for the finished reply's save.
    #[tokio::test(start_paused = true)]
    async fn a_stop_after_done_waits_for_the_finished_reply() {
        let d = kept_turn("qa-user-s6", "qa-chat-s6");
        let _ = d.completed.set(Arc::new(AtomicBool::new(true)));
        let stopping = stop("qa-user-s6", "qa-chat-s6", None);
        d.note_save(saved("rev-6"));
        d.saved(true);
        assert_eq!(
            stop_answer(stopping, STOP_SAVE_WAIT).await,
            serde_json::json!({ "stopped": false, "save": "saved", "revision": "rev-6" })
        );
    }

    /// The client's stream and the lease go at once; the drain counts for the shutdown until the reply is saved.
    #[tokio::test]
    async fn a_stopped_turn_is_drained_until_its_reply_is_saved() {
        let d = kept_turn("qa-user-s7", "qa-chat-s7");
        let (res, _feed, dropped) = scripted();
        // The drain's own task is watched: other tests' drains count in `DRAINS` too.
        let (tx, mut client) = mpsc::channel(CLIENT_FRAMES);
        DRAINS.fetch_add(1, Ordering::SeqCst);
        let draining = tokio::spawn(run(res.into_body(), tx, Arc::clone(&d), not_done()));
        assert!(stop("qa-user-s7", "qa-chat-s7", None).stopped);
        let end = tokio::time::timeout(Duration::from_secs(5), client.recv()).await;
        assert!(end.unwrap().is_none(), "the client's stream goes on");
        assert!(dropped.load(Ordering::SeqCst));
        settle().await;
        assert!(
            !draining.is_finished(),
            "the shutdown would not wait for the save"
        );
        d.saved(true);
        tokio::time::timeout(Duration::from_secs(5), draining)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn a_turn_not_kept_says_so_first() {
        let (res, feed, _dropped) = scripted();
        let res = not_kept(res);
        feed.send(Bytes::from_static(b"{\"type\":\"meta\"}\n"))
            .unwrap();
        drop(feed);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            body,
            Bytes::from_static(b"{\"type\":\"detach\",\"kept\":false}\n{\"type\":\"meta\"}\n")
        );
    }

    /// #3627: on a terminal error on a detached turn, `drain_with_error` closes the client body
    /// immediately after forwarding the error frame, while keeping `DRAINS > 0` and holding the
    /// upstream body (admission lease + `Wire(rx)`) until upstream finishes saving and closes.
    #[tokio::test]
    async fn drain_with_error_closes_client_at_once_but_holds_drains_and_upstream_until_eof_3627() {
        use crate::chat_wire::{stream_with_signals, NDJSON_TYPE};
        let (mut up_tx, up_body) =
            http_body_util::channel::Channel::<Bytes, std::io::Error>::new(4);
        let ndjson = Response::builder()
            .status(StatusCode::OK)
            .header(axum::http::header::CONTENT_TYPE, NDJSON_TYPE)
            .body(Body::new(up_body))
            .unwrap();
        up_tx
            .send_data(Bytes::from_static(
                b"{\"type\":\"detach\",\"kept\":true}\n{\"type\":\"error\",\"code\":\"message_too_long\",\"text\":\"too long\"}\n",
            ))
            .await
            .unwrap();

        let (sse_res, signals) = stream_with_signals(ndjson, false).await;
        let d = Detach::start("u-3627-drain", br#"{"chatId":"c-3627-drain"}"#).unwrap();
        assert!(d.keep());
        let drained = drain_with_error(sse_res, Arc::clone(&d), signals.completed, signals.errored);

        // Client receives both frames and then EOF immediately even though `up_tx` stays open!
        let collected = tokio::time::timeout(Duration::from_secs(1), drained.into_body().collect())
            .await
            .unwrap()
            .unwrap()
            .to_bytes();
        let text = String::from_utf8(collected.to_vec()).unwrap();
        assert!(text.contains(r#""code":"message_too_long""#), "{text}");
        assert!(!text.contains(": keep-alive"), "{text}");

        // DRAINS must still be > 0 and `idle()` must still wait while upstream is persisting.
        assert!(
            active_drains() > 0,
            "drain guard must remain held while upstream persists"
        );
        assert!(
            up_tx
                .send_data(Bytes::from_static(
                    b"{\"type\":\"status\",\"text\":\"persisting\"}\n"
                ))
                .await
                .is_ok(),
            "upstream Wire(rx) and admission lease must remain held until persistence finishes"
        );
        let idle_early = tokio::time::timeout(Duration::from_millis(80), idle()).await;
        assert!(
            idle_early.is_err(),
            "idle()/shutdown must wait while persistence is still running"
        );

        // Now simulate `drive_prepared` finishing `journal.finish()` + `saving.finish()` and dropping tx.
        drop(up_tx);
        tokio::time::timeout(Duration::from_secs(1), idle())
            .await
            .unwrap();
    }
}
