//! The live status of a request: `GET /gate/v1/events` (server-sent events, or one JSON object with
//! `?once=1`) and `GET /gate/v1/state` (the engine as a whole). Off unless
//! `INFERENCE_GATE_LIVE_STATUS=1`; the routes do not exist then.
//!
//! A request (or a lease) that carries a ticket (`x-noevia-ticket`) and the credential of a lane
//! (`x-noevia-class-token`) can be followed by whoever presents both again. Everything shown is a
//! number or a code: never text, a title, a model name or whose the other work is.
//!
//! - [`Track`]: what one ticket shows. It outlives its request a little, so a late or returning
//!   reader still gets the end.
//! - [`Turn`]: one request (or one wait for a lease) of a track. Dropped unfinished: its client left.
//! - [`LiveCall`]: a request that runs. It reads the answer on its way to the client.
//!
//! Reading progress comes from the engine's own answer: a streamed chat request that is followed is
//! sent with `return_progress`, and the progress events are taken out of the answer again. The engine
//! is never asked anything else, so nothing here can wake or slow it.
//!
//! Locks are taken in this order: the gate's state, the tracks, one track, the runs.

use crate::queue::{lane_of_request, ticket_of, unix_ms, Lane};
use crate::{respond, FinishKind, Gate, Inner};
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use bytes::{Bytes, BytesMut};
use http_body::{Body as HttpBody, Frame, SizeHint};
use inference_admission::{LeaseKey, Priority, Refusal, RowStatus, Scheduler, WaiterKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Notify, OwnedSemaphorePermit, Semaphore};

pub(crate) const EVENTS_PATH: &str = "/gate/v1/events";
pub(crate) const STATE_PATH: &str = "/gate/v1/state";

/// The limits of the live status. Only tests use other values than the defaults.
#[derive(Clone, Debug)]
pub struct LiveStatus {
    /// Feeds open at once. Callers without a lane's credential have as many of their own, so they
    /// cannot take one from a client.
    pub feeds: usize,
    /// Tickets known at once. Past it the oldest finished one goes; with none finished a new request
    /// runs without details.
    pub tickets: usize,
    /// How long a feed waits for a request that has not arrived yet.
    pub find_wait: Duration,
    /// How long a request that broke off stays open for a second try with the same ticket.
    pub linger: Duration,
    /// How long a finished one can still be asked for.
    pub keep: Duration,
    /// The shortest time between two events of the same state.
    pub every: Duration,
    /// A keep-alive line after this long without an event.
    pub keep_alive: Duration,
}

impl Default for LiveStatus {
    fn default() -> Self {
        Self {
            feeds: 32,
            tickets: 1024,
            find_wait: Duration::from_secs(10),
            linger: Duration::from_secs(10),
            keep: Duration::from_secs(60),
            every: Duration::from_secs(1),
            keep_alive: Duration::from_secs(15),
        }
    }
}

/// The speed of writing is measured over this long.
const WRITE_WINDOW_MS: u64 = 3_000;
/// The speed of reading: the engine reports once per read step, which takes some seconds.
const READ_WINDOW_MS: u64 = 15_000;
/// Loads remembered for the estimate of the next one.
const LOADS: usize = 16;
/// The engine's own keep-alive in a stream that stays silent, and how long it waits.
const ENGINE_PING: &[u8] = b":\n\n";
const ENGINE_PING_SECS: i64 = 30;
/// A longer line, or a longer answer that is not a stream, is passed on without being read.
const MAX_READ: usize = 256 * 1024;

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

// ---- what one ticket shows ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Waiting,
    Loading,
    Reading,
    Writing,
    Between,
    Done,
    Stopped,
    Failed,
}

impl Phase {
    const fn word(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Loading => "loading",
            Self::Reading => "reading",
            Self::Writing => "writing",
            Self::Between => "between",
            Self::Done => "done",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }
}

/// How a request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct End {
    why: &'static str,
    retry: bool,
    read_ms: Option<u64>,
    write_ms: Option<u64>,
    tokens: Option<u64>,
}

impl End {
    const fn new(why: &'static str, retry: bool) -> Self {
        Self {
            why,
            retry,
            read_ms: None,
            write_ms: None,
            tokens: None,
        }
    }

    fn of_refusal(refusal: Refusal) -> Self {
        let why = match refusal {
            Refusal::QueueFull
            | Refusal::QueueTimeout
            | Refusal::GateBusy
            | Refusal::EngineBusy => "queue_full",
            Refusal::MaintenanceHeld | Refusal::AutomatedLoadDenied => "held",
            _ => "engine_error",
        };
        Self::new(why, refusal.retryable())
    }

    /// An error the engine reported, as the answer or inside the stream.
    fn of_engine(status: u64, error: Option<&Value>) -> Self {
        let text = |key: &str| {
            error
                .and_then(|e| e.get(key))
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        let status = error
            .and_then(|e| e.get("code"))
            .and_then(Value::as_u64)
            .unwrap_or(status);
        if text("type") == "exceed_context_size_error" {
            Self::new("too_long", false)
        } else if text("message").contains("another session has priority") {
            Self::new("made_room", true)
        } else {
            Self::new("engine_error", status >= 500 || status == 429)
        }
    }

    fn phase(&self) -> Phase {
        match self.why {
            "finished" | "length" => Phase::Done,
            "client_left" | "stopped" | "made_room" => Phase::Stopped,
            _ => Phase::Failed,
        }
    }

    /// Whether a second try with the same ticket is likely enough to keep the feed open.
    fn broke_off(&self) -> bool {
        self.why == "client_left" || self.phase() == Phase::Failed
    }

    fn json(&self) -> Value {
        json!({
            "why": self.why,
            "retry": self.retry,
            "readS": self.read_ms.map(tenths),
            "writeS": self.write_ms.map(tenths),
            "tokens": self.tokens,
        })
    }
}

/// Seconds with one decimal.
fn tenths(ms: u64) -> f64 {
    (ms as f64 / 100.0).round() / 10.0
}

/// Where a waiting request waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    /// Not decided yet.
    Arriving,
    Queue(WaiterKey),
    /// The engine is held for maintenance.
    Hold,
}

#[derive(Clone, Debug, Default)]
struct Read {
    total: u64,
    kept: u64,
    done: u64,
    /// The engine's own time since it began to read (ms).
    engine_ms: u64,
    /// Why it reads much of the chat again, when the engine knows.
    why: Option<&'static str>,
    /// (gate clock in ms, `done`), the last [`READ_WINDOW_MS`].
    steps: VecDeque<(u64, u64)>,
}

impl Read {
    fn step(&mut self, now: u64, p: Progress) {
        self.total = p.total;
        self.kept = p.kept.min(p.total);
        self.done = p.done.clamp(self.kept, p.total);
        self.engine_ms = p.ms;
        self.why = p.why;
        self.steps.push_back((now, self.done));
        // One step older than the window stays, so that there is always something to compare with.
        while self
            .steps
            .get(1)
            .is_some_and(|(at, _)| now.saturating_sub(*at) >= READ_WINDOW_MS)
        {
            self.steps.pop_front();
        }
    }

    fn per_second(&self) -> Option<f64> {
        let (first, last) = (self.steps.front()?, self.steps.back()?);
        let (tokens, ms) = (
            last.1.saturating_sub(first.1),
            last.0.saturating_sub(first.0),
        );
        let (tokens, ms) = if tokens > 0 && ms > 0 {
            (tokens, ms)
        } else {
            (self.done.saturating_sub(self.kept), self.engine_ms)
        };
        (tokens > 0 && ms > 0).then(|| tokens as f64 * 1000.0 / ms as f64)
    }

    fn anew(&self) -> &'static str {
        // One read step or a tenth of the chat is what any next message costs.
        const STEP: u64 = 2048;
        let to_read = self.total.saturating_sub(self.kept);
        if self.kept.saturating_mul(10) < self.total {
            "all"
        } else if to_read <= STEP.max(self.total / 10) {
            "no"
        } else {
            "partly"
        }
    }

    fn json(&self, woke: bool) -> Value {
        let to_read = self.total.saturating_sub(self.kept);
        let read = self.done.saturating_sub(self.kept);
        let left = self.total.saturating_sub(self.done);
        let pct = if left == 0 {
            100
        } else {
            // Rounded, but never 100 before the end.
            (read.saturating_mul(200).saturating_add(to_read) / to_read.saturating_mul(2)).min(99)
        };
        let speed = self.per_second();
        let left_s = if left == 0 {
            Some(0)
        } else {
            speed.map(|s| (left as f64 / s).ceil() as u64)
        };
        let anew = self.anew();
        // After waking up an engine that kept nothing finds no match for any chat, so that word says
        // less than the sleep. A copy that had to make room was gone before it.
        let why = match (anew, self.why) {
            ("no", _) => None,
            (_, Some("no_match") | None) if woke => Some("slept"),
            (_, Some(word)) => Some(word),
            (_, None) => Some("unknown"),
        };
        json!({
            "total": self.total,
            "kept": self.kept,
            "done": self.done,
            "pct": pct,
            "tokPerS": speed.map(|s| s.round() as u64),
            "leftS": left_s,
            "anew": anew,
            "why": why,
        })
    }
}

#[derive(Clone, Debug, Default)]
struct Write {
    from: u64,
    tokens: u64,
    thinking: bool,
    /// (gate clock in ms, tokens), one entry per tenth of a second, the last [`WRITE_WINDOW_MS`].
    recent: VecDeque<(u64, u64)>,
}

impl Write {
    fn token(&mut self, now: u64, thinking: bool) {
        self.tokens = self.tokens.saturating_add(1);
        self.thinking = thinking;
        match self.recent.back_mut() {
            Some((at, n)) if *at / 100 == now / 100 => *n += 1,
            _ => self.recent.push_back((now, 1)),
        }
        while self
            .recent
            .front()
            .is_some_and(|(at, _)| now.saturating_sub(*at) > WRITE_WINDOW_MS)
        {
            self.recent.pop_front();
        }
    }

    fn json(&self, now: u64) -> Value {
        let span = now.saturating_sub(self.from).min(WRITE_WINDOW_MS);
        let recent: u64 = self
            .recent
            .iter()
            .filter(|(at, _)| now.saturating_sub(*at) <= WRITE_WINDOW_MS)
            .map(|(_, n)| n)
            .sum();
        // The first moments say nothing about the speed.
        let speed = (span >= 500).then(|| (recent as f64 * 10_000.0 / span as f64).round() / 10.0);
        json!({ "tokens": self.tokens, "tokPerS": speed, "thinking": self.thinking })
    }
}

#[derive(Debug)]
struct View {
    seq: u64,
    /// Requests so far, as shown.
    call: u64,
    /// The newest turn; what an older one still reports is ignored.
    turn: u64,
    /// Whether that turn still runs.
    active: bool,
    phase: Phase,
    /// Unix ms.
    since: u64,
    line: Line,
    lease: Option<LeaseKey>,
    /// The request's entry in [`Runs`].
    run: Option<u64>,
    /// The model had to be loaded or woken for this request.
    woke: bool,
    read: Option<Read>,
    write: Option<Write>,
    end: Option<End>,
    /// Gate clock: when a request that broke off is given up.
    linger_until: Option<u64>,
    /// Gate clock: when it was over for good.
    final_at: Option<u64>,
}

impl View {
    fn enter(&mut self, phase: Phase) {
        if self.phase != phase {
            self.phase = phase;
            self.since = unix_ms();
        }
    }

    fn close(&mut self, now: u64) {
        let end = *self.end.get_or_insert(End::new("stopped", false));
        self.enter(end.phase());
        self.linger_until = None;
        self.final_at = Some(now);
    }
}

pub(crate) struct Track {
    view: Mutex<View>,
    /// Woken on a change of state (not on every token).
    changed: watch::Sender<()>,
}

impl std::fmt::Debug for Track {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Track")
    }
}

impl Track {
    /// Changes the view for the turn `turn`, unless a newer one has taken over.
    fn update(&self, turn: u64, change: impl FnOnce(&mut View)) {
        let mut view = guard(&self.view);
        if view.turn == turn && view.final_at.is_none() {
            let before = view.phase;
            change(&mut view);
            let changed = view.phase != before || view.final_at.is_some();
            drop(view);
            if changed {
                self.changed.send_replace(());
            }
        }
    }
}

// ---- what runs, with or without a ticket ----

#[derive(Debug)]
struct Run {
    model: String,
    class: Priority,
    /// `Loading`, `Reading` or `Writing`.
    phase: Phase,
    /// Gate clock: since when it is in `phase`.
    since: u64,
    /// The model was asleep (and not unloaded) when it began to load.
    asleep: bool,
    /// The engine has begun to answer: the listing says nothing about it any more.
    started: bool,
    /// Uses the chat slot.
    chat: bool,
    turn: Option<(Arc<Track>, u64)>,
}

/// One finished load or wake.
struct Load {
    model: String,
    asleep: bool,
    ms: u64,
}

#[derive(Default)]
struct Runs {
    next: u64,
    map: BTreeMap<u64, Run>,
    loads: VecDeque<Load>,
    /// The number of the last listing seen, and the model that began to answer after it: that model
    /// is awake, whatever that listing says.
    listing: u64,
    ready: Option<(String, u64)>,
    /// The engine's state as a word, and since when (unix ms).
    engine: Option<(&'static str, u64)>,
}

impl Runs {
    /// Moves a run on and says what it was in before, and for how long.
    fn advance(&mut self, id: u64, phase: Phase, now: u64) -> Option<(Phase, u64)> {
        let run = self.map.get_mut(&id)?;
        let (before, ms) = (run.phase, now.saturating_sub(run.since));
        if before == phase {
            return None;
        }
        run.phase = phase;
        run.since = now;
        if before == Phase::Loading {
            let load = Load {
                model: run.model.clone(),
                asleep: run.asleep,
                ms,
            };
            self.loads.push_back(load);
            if self.loads.len() > LOADS {
                self.loads.pop_front();
            }
        }
        Some((before, ms))
    }

    /// Whether the last listing shows `model` not ready to answer; whether it sleeps.
    fn not_ready(&self, sched: &Scheduler, model: &str) -> Option<bool> {
        if self
            .ready
            .as_ref()
            .is_some_and(|(m, listing)| m == model && *listing == self.listing)
        {
            return None;
        }
        match sched.row_status(model) {
            Some(RowStatus::Loaded) | None => None,
            Some(status) => Some(status == RowStatus::Sleeping),
        }
    }

    /// Seconds until a loading run is ready, by the last loads of the same kind; `None` when there
    /// were none or it already takes longer than those.
    fn load_left(&self, run: &Run, now: u64) -> Option<u64> {
        let past: Vec<u64> = self
            .loads
            .iter()
            .rev()
            .filter(|l| l.model == run.model && l.asleep == run.asleep)
            .take(4)
            .map(|l| l.ms)
            .collect();
        let usual = past
            .iter()
            .sum::<u64>()
            .checked_div(u64::try_from(past.len()).ok()?)?;
        let left = usual.checked_sub(now.saturating_sub(run.since))?;
        (left > 0).then(|| left.div_ceil(1000))
    }

    fn see_engine(&mut self, sched: &Scheduler) -> (&'static str, u64) {
        let rows = sched.slot_rows();
        let any = |status: RowStatus| rows.iter().flatten().any(|(_, s, _)| *s == status);
        let word = if sched.router_down() || rows.is_none() {
            "down"
        } else if sched.is_transitioning()
            || any(RowStatus::Loading)
            || self
                .map
                .values()
                .any(|r| r.chat && r.phase == Phase::Loading)
        {
            "loading"
        } else if any(RowStatus::Loaded) || self.ready.as_ref().is_some_and(|r| r.1 == self.listing)
        {
            "ready"
        } else {
            "asleep"
        };
        match self.engine {
            Some(seen) if seen.0 == word => seen,
            _ => *self.engine.insert((word, unix_ms())),
        }
    }
}

// ---- the registry ----

/// The lane and the hash of the ticket: another lane's ticket of the same name is another ticket.
type Key = (Lane, [u8; 32]);

pub(crate) struct Live {
    limits: LiveStatus,
    start: Instant,
    tracks: Mutex<HashMap<Key, Arc<Track>>>,
    added: Notify,
    runs: Mutex<Runs>,
    feeds: Arc<Semaphore>,
    strangers: Arc<Semaphore>,
}

fn key_of(lane: Lane, headers: &HeaderMap) -> Option<Key> {
    let ticket = ticket_of(headers)?;
    (lane != Lane::Unproven).then(|| (lane, Sha256::digest(ticket.as_bytes()).into()))
}

impl Live {
    /// `start`: the start of the gate's clock.
    pub(crate) fn new(limits: LiveStatus, start: Instant) -> Arc<Self> {
        Arc::new(Self {
            feeds: Arc::new(Semaphore::new(limits.feeds)),
            strangers: Arc::new(Semaphore::new(limits.feeds)),
            limits,
            start,
            tracks: Mutex::default(),
            added: Notify::new(),
            runs: Mutex::default(),
        })
    }

    fn now(&self) -> u64 {
        millis(self.start.elapsed())
    }

    fn find(&self, key: Option<Key>) -> Option<Arc<Track>> {
        guard(&self.tracks).get(&key?).cloned()
    }

    /// A request, or with `for_lease` a wait for a lease, that arrives with these headers. `None`: it
    /// cannot be followed and runs as it would without a ticket.
    pub(crate) fn turn(
        self: &Arc<Self>,
        lane: Lane,
        headers: &HeaderMap,
        lease: Option<LeaseKey>,
        for_lease: bool,
    ) -> Option<Turn> {
        let key = key_of(lane, headers)?;
        let mut tracks = guard(&self.tracks);
        let open = tracks
            .get(&key)
            .filter(|t| guard(&t.view).final_at.is_none())
            .cloned();
        let track = match open {
            Some(track) => track,
            None => {
                tracks.remove(&key);
                if tracks.len() >= self.limits.tickets {
                    let oldest = tracks
                        .iter()
                        .filter_map(|(k, t)| Some((guard(&t.view).final_at?, *k)))
                        .min_by_key(|(at, _)| *at)?;
                    tracks.remove(&oldest.1);
                }
                let track = Arc::new(Track {
                    view: Mutex::new(View {
                        seq: 0,
                        call: 0,
                        turn: 0,
                        active: false,
                        phase: Phase::Waiting,
                        since: unix_ms(),
                        line: Line::Arriving,
                        lease: None,
                        run: None,
                        woke: false,
                        read: None,
                        write: None,
                        end: None,
                        linger_until: None,
                        final_at: None,
                    }),
                    changed: watch::Sender::new(()),
                });
                tracks.insert(key, Arc::clone(&track));
                track
            }
        };
        let id = {
            let mut view = guard(&track.view);
            view.turn += 1;
            view.active = true;
            view.call += u64::from(!for_lease);
            view.lease = lease.or(view.lease);
            view.line = Line::Arriving;
            view.run = None;
            view.woke = false;
            view.read = None;
            view.write = None;
            view.linger_until = None;
            // Followers hear of it when it is known what it waits for, or that it runs.
            view.enter(Phase::Waiting);
            view.turn
        };
        drop(tracks);
        self.added.notify_waiters();
        Some(Turn {
            live: Arc::clone(self),
            track,
            id,
            over: false,
        })
    }

    /// An admitted chat request, followed (`turn`) or not. Its model is loading unless the last
    /// listing shows it loaded.
    pub(crate) fn run(
        self: &Arc<Self>,
        sched: &Scheduler,
        model: &str,
        class: Priority,
        turn: Option<Turn>,
    ) -> LiveCall {
        let now = self.now();
        let mut runs = guard(&self.runs);
        runs.listing = sched.listing_ticket();
        let sleeps = runs.not_ready(sched, model);
        let phase = if sleeps.is_some() {
            Phase::Loading
        } else {
            Phase::Reading
        };
        runs.next += 1;
        let id = runs.next;
        runs.map.insert(
            id,
            Run {
                model: model.to_owned(),
                class,
                phase,
                since: now,
                asleep: sleeps == Some(true),
                started: false,
                chat: !sched.exempt(model),
                turn: turn.as_ref().map(|t| (Arc::clone(&t.track), t.id)),
            },
        );
        drop(runs);
        if let Some(turn) = &turn {
            turn.track.update(turn.id, |v| {
                v.run = Some(id);
                v.woke = phase == Phase::Loading;
                v.enter(phase);
            });
        }
        LiveCall {
            live: Arc::clone(self),
            id,
            turn,
            tap: Tap::Off,
            answered: false,
            strip: false,
            ping: None,
            last_out: Instant::now(),
            writing: false,
            tokens: 0,
            read_ms: None,
            failure: None,
            ended: None,
        }
    }

    /// Called on every tick of the gate's clock: follows the listing for requests the engine has not
    /// begun to answer, and lets go of what is over.
    pub(crate) fn sweep(&self, inner: &Inner) {
        let sched = &inner.sched;
        let now = self.now();
        let mut moved: Vec<(Arc<Track>, u64, Phase)> = Vec::new();
        {
            let mut runs = guard(&self.runs);
            runs.listing = sched.listing_ticket();
            let open: Vec<(u64, String, Phase)> = runs
                .map
                .iter()
                .filter(|(_, r)| !r.started)
                .map(|(id, r)| (*id, r.model.clone(), r.phase))
                .collect();
            for (id, model, phase) in open {
                let sleeps = runs.not_ready(sched, &model);
                let next = if sleeps.is_some() {
                    Phase::Loading
                } else {
                    Phase::Reading
                };
                if next == phase {
                    continue;
                }
                runs.advance(id, next, now);
                if let Some(run) = runs.map.get_mut(&id) {
                    run.asleep = sleeps == Some(true);
                    if let Some((track, turn)) = &run.turn {
                        moved.push((Arc::clone(track), *turn, next));
                    }
                }
            }
            runs.see_engine(sched);
        }
        for (track, turn, phase) in moved {
            track.update(turn, |v| {
                v.woke |= phase == Phase::Loading;
                v.enter(phase);
            });
        }
        guard(&self.tracks).retain(|_, track| {
            let mut view = guard(&track.view);
            if let Some(at) = view.final_at {
                return now.saturating_sub(at) < millis(self.limits.keep);
            }
            let lease_over = !view.active
                && view
                    .lease
                    .is_some_and(|lease| sched.lease_model(lease).is_none());
            if lease_over || view.linger_until.is_some_and(|until| now >= until) {
                view.close(now);
                drop(view);
                track.changed.send_replace(());
            }
            true
        });
    }

    /// The whole state of a track as shown, without `seq` and `at`; the key that says whether the
    /// state changed; whether it is the last.
    fn snapshot(&self, inner: &Inner, track: &Track) -> (Value, (u64, Phase), bool) {
        let now = self.now();
        let view = guard(&track.view);
        let runs = guard(&self.runs);
        let me = view.run.and_then(|id| runs.map.get(&id));
        let wait = match view.phase {
            Phase::Waiting => {
                let place = match view.line {
                    Line::Queue(waiter) => inner.sched.waiter_place(now, waiter),
                    Line::Arriving | Line::Hold => None,
                };
                let (position, eta, behind) = match (view.line, place) {
                    (_, Some((at, eta))) => (at, eta, behind(inner, &runs)),
                    (Line::Hold, None) => (1, None, Some("hold")),
                    // Just arrived, or its turn came this moment: it is in no line.
                    (Line::Arriving | Line::Queue(_), None) => (0, None, None),
                };
                json!({
                    "position": position,
                    "behind": behind,
                    "leftS": eta.map(|ms| ms.div_ceil(1000)),
                })
            }
            Phase::Loading => json!({
                "position": 0,
                "behind": "model",
                "leftS": me.and_then(|r| runs.load_left(r, now)),
            }),
            _ => Value::Null,
        };
        let read = match (view.phase, &view.read) {
            (Phase::Reading, Some(read)) => read.json(view.woke),
            _ => Value::Null,
        };
        let write = match (view.phase, &view.write) {
            (Phase::Writing, Some(write)) => write.json(now),
            _ => Value::Null,
        };
        let slowed = me
            .filter(|_| matches!(view.phase, Phase::Reading | Phase::Writing))
            .and_then(|me| {
                let beside = |phase: Phase| {
                    runs.map.iter().any(|(id, r)| {
                        Some(*id) != view.run && r.model == me.model && r.phase == phase
                    })
                };
                // Reading slows the other one down more.
                [Phase::Reading, Phase::Writing]
                    .into_iter()
                    .find(|p| beside(*p))
            })
            .map(|phase| json!({ "kind": phase.word() }));
        let over = matches!(
            view.phase,
            Phase::Between | Phase::Done | Phase::Stopped | Phase::Failed
        );
        let last = view.final_at.is_some();
        let value = json!({
            "v": 1,
            "call": view.call,
            "state": view.phase.word(),
            "since": view.since,
            "final": last,
            "wait": wait,
            "read": read,
            "write": write,
            "slowedBy": slowed,
            "end": view.end.filter(|_| over).map(|e| e.json()),
        });
        (value, (view.turn, view.phase), last)
    }

    /// Numbers the event and says when it was made.
    fn stamp(&self, track: &Track, mut value: Value) -> Value {
        let seq = {
            let mut view = guard(&track.view);
            view.seq += 1;
            view.seq
        };
        if let Some(event) = value.as_object_mut() {
            event.insert("seq".into(), seq.into());
            event.insert("at".into(), unix_ms().into());
        }
        value
    }
}

/// What a request in line waits for: a kind, never whose. `None` when none of them is true, as in the
/// time the engine is kept free after a chat.
fn behind(inner: &Inner, runs: &Runs) -> Option<&'static str> {
    let sched = &inner.sched;
    if sched.held() || sched.in_maintenance() {
        return Some("hold");
    }
    let chats = || runs.map.values().filter(|r| r.chat);
    if sched.is_transitioning() || chats().any(|r| r.phase == Phase::Loading) {
        return Some("model");
    }
    let mut busy = chats()
        .map(|r| r.class)
        .chain(sched.lease_classes())
        .peekable();
    busy.peek()?;
    Some(if busy.all(|class| class == Priority::Background) {
        "background"
    } else {
        "chat"
    })
}

// ---- one request of a track ----

/// One request, or one wait for a lease. Dropped before it ended: its client left.
#[derive(Debug)]
pub(crate) struct Turn {
    live: Arc<Live>,
    track: Arc<Track>,
    id: u64,
    over: bool,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Live")
    }
}

impl Turn {
    fn waits(&self, line: Line) {
        self.track.update(self.id, |v| {
            v.line = line;
            v.enter(Phase::Waiting);
        });
        self.track.changed.send_replace(());
    }

    pub(crate) fn queued(&self, waiter: WaiterKey) {
        self.waits(Line::Queue(waiter));
    }

    pub(crate) fn held(&self) {
        self.waits(Line::Hold);
    }

    /// It goes to the engine without being counted: the gate sees when its answer begins and ends, not
    /// what is in it.
    pub(crate) fn sent(&self) {
        self.track.update(self.id, |v| v.enter(Phase::Reading));
    }

    /// The answer to a request that was only [`sent`](Self::sent).
    pub(crate) fn answered(mut self, response: Response) -> Response {
        let status = response.status();
        if !status.is_success() {
            self.finish(End::of_engine(u64::from(status.as_u16()), None));
            return response;
        }
        response.map(|body| {
            let mut body = Uncounted {
                body,
                turn: Some(self),
            };
            body.see_end();
            Body::new(body)
        })
    }

    pub(crate) fn refused(mut self, refusal: Refusal) {
        self.finish(End::of_refusal(refusal));
    }

    /// The lease it waited for was granted: from here the track lives as long as the lease.
    pub(crate) fn leased(mut self, lease: LeaseKey) {
        self.over = true;
        self.track.update(self.id, |v| {
            v.active = false;
            v.lease = Some(lease);
            v.end = None;
            v.enter(Phase::Between);
        });
    }

    fn finish(&mut self, end: End) {
        if std::mem::replace(&mut self.over, true) {
            return;
        }
        let now = self.live.now();
        let linger = millis(self.live.limits.linger);
        self.track.update(self.id, |v| {
            v.active = false;
            v.run = None;
            v.end = Some(end);
            if v.lease.is_some() {
                v.enter(Phase::Between);
            } else if end.broke_off() {
                v.linger_until = Some(now.saturating_add(linger));
                v.enter(Phase::Between);
            } else {
                v.close(now);
            }
        });
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.finish(End::new("client_left", false));
    }
}

/// The answer to a request that was sent on without being counted. Dropped early: its client left.
struct Uncounted {
    body: Body,
    turn: Option<Turn>,
}

impl Uncounted {
    fn over(&mut self, end: End) {
        if let Some(mut turn) = self.turn.take() {
            turn.finish(end);
        }
    }

    /// Nobody asks a body again once it says that it is over.
    fn see_end(&mut self) {
        if self.body.is_end_stream() {
            self.over(End::new("finished", false));
        }
    }
}

impl HttpBody for Uncounted {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let poll = Pin::new(&mut self.body).poll_frame(cx);
        match &poll {
            Poll::Ready(None) => self.over(End::new("finished", false)),
            Poll::Ready(Some(Err(_))) => self.over(End::new("engine_restarted", true)),
            Poll::Ready(Some(Ok(_))) => self.see_end(),
            Poll::Pending => {}
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

// ---- a request that runs ----

/// How the answer is read on its way.
enum Tap {
    /// Nothing is read (nobody can follow this request, or it has no answer yet).
    Off,
    Stream(Lines),
    /// An answer that is not a stream, with its status; `None` once it is too long.
    Whole(u64, Option<Vec<u8>>),
}

/// An admitted chat request, from its admission to the end of its answer.
pub(crate) struct LiveCall {
    live: Arc<Live>,
    id: u64,
    turn: Option<Turn>,
    tap: Tap,
    /// The engine's headers are here.
    answered: bool,
    /// The gate asked for the progress events, so it takes them out.
    strip: bool,
    /// After this long without a byte the engine would have sent its keep-alive.
    ping: Option<Duration>,
    last_out: Instant,
    writing: bool,
    tokens: u64,
    read_ms: Option<u64>,
    failure: Option<End>,
    /// How the answer said it ended (`finish_reason` or `[DONE]`).
    ended: Option<&'static str>,
}

/// The event stream cut into lines. A line is held until it is complete.
#[derive(Default)]
struct Lines {
    line: Vec<u8>,
    /// The current line is too long to be held.
    long: bool,
    /// An event was taken out; the empty line that ends it goes too.
    drop_blank: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Progress {
    total: u64,
    kept: u64,
    done: u64,
    ms: u64,
    why: Option<&'static str>,
}

/// The engine's words for why a chat is read again. Anything else it may say is not passed on.
fn known_why(word: &str) -> Option<&'static str> {
    ["pushed_out", "no_match", "slept"]
        .into_iter()
        .find(|known| *known == word)
}

/// What one `data:` line says.
#[derive(Debug, Default, PartialEq)]
struct Said {
    progress: Option<Progress>,
    /// A piece of the answer; whether it is thinking.
    word: Option<bool>,
    ended: Option<&'static str>,
    tokens: Option<u64>,
    failure: Option<End>,
}

fn payload_of(line: &[u8]) -> Option<&[u8]> {
    line.strip_prefix(b"data:").map(<[u8]>::trim_ascii)
}

fn read_payload(payload: &[u8]) -> Said {
    let mut said = Said::default();
    if payload == b"[DONE]" {
        said.ended = Some("finished");
        return said;
    }
    let Ok(v) = serde_json::from_slice::<Value>(payload) else {
        return said;
    };
    if let Some(p) = v.get("prompt_progress").filter(|p| p.is_object()) {
        let n = |key: &str| p.get(key).and_then(Value::as_u64).unwrap_or(0);
        said.progress = Some(Progress {
            total: n("total"),
            kept: n("cache"),
            done: n("processed"),
            ms: n("time_ms"),
            why: p.get("why").and_then(Value::as_str).and_then(known_why),
        });
    }
    if let Some(error) = v.get("error").filter(|e| !e.is_null()) {
        said.failure = Some(End::of_engine(500, Some(error)));
    }
    read_answer(&v, "delta", &mut said);
    said
}

/// The choices and counts of a chunk (`part`: `delta`) or of a whole answer (`message`).
fn read_answer(v: &Value, part: &str, said: &mut Said) {
    let filled = |x: Option<&Value>| match x {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        _ => false,
    };
    for choice in v
        .get("choices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let get = |key: &str| choice.get(part).and_then(|d| d.get(key));
        if filled(get("content")) || filled(get("tool_calls")) {
            said.word = Some(false);
        } else if filled(get("reasoning_content")) || filled(get("reasoning")) {
            said.word = Some(true);
        }
        match choice.get("finish_reason").and_then(Value::as_str) {
            None | Some("") => {}
            Some("length") => said.ended = Some("length"),
            Some(_) => said.ended = Some("finished"),
        }
    }
    let count = |at: &str, key: &str| v.get(at).and_then(|u| u.get(key)).and_then(Value::as_u64);
    said.tokens = count("usage", "completion_tokens").or_else(|| count("timings", "predicted_n"));
}

/// The line without its `prompt_progress` field (which the engine writes last or in between).
fn without_progress(line: &[u8]) -> Option<Vec<u8>> {
    #[derive(serde::Deserialize)]
    struct Raw<'a> {
        #[serde(borrow)]
        prompt_progress: &'a serde_json::value::RawValue,
    }
    let raw: Raw = serde_json::from_slice(payload_of(line)?).ok()?;
    let field = format!(",\"prompt_progress\":{}", raw.prompt_progress.get());
    let at = line
        .windows(field.len())
        .rposition(|w| w == field.as_bytes())?;
    let mut out = line.get(..at)?.to_vec();
    out.extend_from_slice(line.get(at + field.len()..)?);
    Some(out)
}

impl LiveCall {
    /// The request body, asking the engine for its reading progress when this is a streamed request
    /// that is followed and the client did not speak of progress itself. A session of the router
    /// (`session`) is resumed by its byte position, so nothing may be taken out of it.
    pub(crate) fn ask(&mut self, body: Bytes, session: bool) -> Bytes {
        #[derive(serde::Deserialize)]
        struct Asked<'a> {
            stream: Option<bool>,
            #[serde(borrow)]
            return_progress: Option<&'a serde_json::value::RawValue>,
            sse_ping_interval: Option<i64>,
        }
        if self.turn.is_none() || session {
            return body;
        }
        // A key that is there twice, or a value of another kind: the request goes on as it came.
        let Ok(asked) = serde_json::from_slice::<Asked>(&body) else {
            return body;
        };
        // `null` reads as absent here, so it is looked for as text too.
        if asked.stream != Some(true)
            || asked.return_progress.is_some()
            || body
                .windows(17)
                .any(|w| w == b"\"return_progress\"".as_slice())
        {
            return body;
        }
        let Some(end) = body.iter().rposition(|b| *b == b'}') else {
            return body;
        };
        let (Some(head), Some(tail)) = (body.get(..end), body.get(end..)) else {
            return body;
        };
        self.strip = true;
        self.ping = asked
            .sse_ping_interval
            .or(Some(ENGINE_PING_SECS))
            .and_then(|s| u64::try_from(s).ok())
            .filter(|s| *s > 0)
            .map(Duration::from_secs);
        let mut out = BytesMut::with_capacity(body.len() + 32);
        out.extend_from_slice(head);
        out.extend_from_slice(b",\"return_progress\":true");
        out.extend_from_slice(tail);
        out.freeze()
    }

    /// Whether events are taken out of the answer (its length is not known then).
    pub(crate) fn strips(&self) -> bool {
        self.strip && matches!(self.tap, Tap::Stream(_))
    }

    /// The engine's headers arrived. A streamed answer starts when the engine begins to read.
    pub(crate) fn headers(&mut self, status: u16, stream: bool) {
        self.answered = true;
        self.last_out = Instant::now();
        let ok = (200..300).contains(&status);
        if ok && stream {
            self.begins();
        }
        if self.turn.is_some() {
            self.tap = if ok && stream {
                Tap::Stream(Lines::default())
            } else {
                Tap::Whole(u64::from(status), Some(Vec::new()))
            };
        }
    }

    fn begins(&self) {
        let now = self.live.now();
        {
            let mut runs = guard(&self.live.runs);
            runs.advance(self.id, Phase::Reading, now);
            let listing = runs.listing;
            let Some(run) = runs.map.get_mut(&self.id) else {
                return;
            };
            run.started = true;
            let ready = (run.model.clone(), listing);
            if run.chat {
                runs.ready = Some(ready);
            }
        }
        self.show(|v| v.enter(Phase::Reading));
    }

    fn show(&self, change: impl FnOnce(&mut View)) {
        if let Some(turn) = &self.turn {
            turn.track.update(turn.id, change);
        }
    }

    /// A piece of the answer is here: whether it is thinking, `None` when that is not known (then it only
    /// says that writing has begun).
    pub(crate) fn word(&mut self, thinking: Option<bool>) {
        let now = self.live.now();
        if !std::mem::replace(&mut self.writing, true) {
            let before = guard(&self.live.runs).advance(self.id, Phase::Writing, now);
            if let Some((Phase::Reading, ms)) = before {
                self.read_ms = Some(ms);
            }
        }
        self.tokens = self.tokens.saturating_add(u64::from(thinking.is_some()));
        self.show(|v| {
            let write = v.write.get_or_insert_with(|| Write {
                from: now,
                ..Write::default()
            });
            if let Some(thinking) = thinking {
                write.token(now, thinking);
            }
            v.enter(Phase::Writing);
        });
    }

    fn heard(&mut self, said: &Said) {
        let now = self.live.now();
        if let Some(progress) = said.progress {
            self.show(|v| v.read.get_or_insert_default().step(now, progress));
        }
        if said.word.is_some() {
            self.word(said.word);
        }
        if let Some(tokens) = said.tokens {
            self.tokens = self.tokens.max(tokens);
        }
        // `[DONE]` after a `finish_reason` says nothing new.
        self.ended = self.ended.or(said.ended);
        self.failure = self.failure.or(said.failure);
    }

    /// The next piece of the answer; returns what goes to the client.
    pub(crate) fn feed(&mut self, data: &Bytes) -> Bytes {
        let mut tap = std::mem::replace(&mut self.tap, Tap::Off);
        let out = match &mut tap {
            Tap::Off => data.clone(),
            Tap::Whole(_, held) => {
                if let Some(body) = held {
                    if body.len().saturating_add(data.len()) > MAX_READ {
                        *held = None;
                    } else {
                        body.extend_from_slice(data);
                    }
                }
                data.clone()
            }
            Tap::Stream(lines) => {
                let mut out = BytesMut::with_capacity(data.len());
                for piece in data.split_inclusive(|b| *b == b'\n') {
                    self.line(lines, piece, &mut out);
                }
                if self.strip {
                    out.freeze()
                } else {
                    data.clone()
                }
            }
        };
        self.tap = tap;
        if !out.is_empty() {
            self.last_out = Instant::now();
        }
        out
    }

    fn line(&mut self, lines: &mut Lines, piece: &[u8], out: &mut BytesMut) {
        let ends = piece.last() == Some(&b'\n');
        if lines.long {
            out.extend_from_slice(piece);
            lines.long = !ends;
            return;
        }
        if lines.line.len().saturating_add(piece.len()) > MAX_READ {
            out.extend_from_slice(&std::mem::take(&mut lines.line));
            out.extend_from_slice(piece);
            lines.long = !ends;
            lines.drop_blank = false;
            return;
        }
        lines.line.extend_from_slice(piece);
        if !ends {
            return;
        }
        let line = std::mem::take(&mut lines.line);
        if std::mem::take(&mut lines.drop_blank) && line.trim_ascii().is_empty() {
            return;
        }
        let Some(payload) = payload_of(&line) else {
            out.extend_from_slice(&line);
            return;
        };
        let said = read_payload(payload);
        self.heard(&said);
        if !self.strip || said.progress.is_none() {
            out.extend_from_slice(&line);
        } else if said.word.is_some() || said.ended.is_some() || said.failure.is_some() {
            // Never seen from the engine, but a piece of the answer is not to be lost.
            out.extend_from_slice(&without_progress(&line).unwrap_or(line));
        } else {
            lines.drop_blank = true;
            // To the engine this event was a sign of life, so it does not send its keep-alive. The
            // client did not get the event: the gate sends the keep-alive it would have had.
            if self.ping.is_some_and(|p| self.last_out.elapsed() >= p) {
                out.extend_from_slice(ENGINE_PING);
                self.last_out = Instant::now();
            }
        }
    }

    /// Whether a part of the answer is held back until its line is complete.
    pub(crate) fn holds(&self) -> bool {
        self.strip && matches!(&self.tap, Tap::Stream(l) if !l.line.is_empty())
    }

    /// What is still held back, at the end of the answer.
    pub(crate) fn rest(&mut self) -> Bytes {
        if !self.holds() {
            return Bytes::new();
        }
        let line = match &mut self.tap {
            Tap::Stream(lines) => std::mem::take(&mut lines.line),
            _ => Vec::new(),
        };
        // A progress event that broke off is still not the client's.
        let progress = b"\"prompt_progress\"";
        if line.windows(progress.len()).any(|w| w == progress) {
            return Bytes::new();
        }
        Bytes::from(line)
    }

    /// The engine answered with this error, which did not pass through [`LiveCall::feed`].
    pub(crate) fn error_answer(&mut self, status: u16, body: &[u8]) {
        let error = serde_json::from_slice::<Value>(body).ok();
        let error = error.as_ref().and_then(|v| v.get("error"));
        self.failure = Some(End::of_engine(u64::from(status), error));
    }

    /// The request is over.
    pub(crate) fn conclude(mut self, finish: FinishKind) {
        if let Tap::Whole(status, body) = std::mem::replace(&mut self.tap, Tap::Off) {
            let body = body.unwrap_or_default();
            if (200..300).contains(&status) {
                let mut said = Said::default();
                if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                    read_answer(&v, "message", &mut said);
                }
                self.tokens = self.tokens.max(said.tokens.unwrap_or(0));
                self.ended = said.ended;
                if finish == FinishKind::Completed {
                    self.ended = self.ended.or(Some("finished"));
                }
            } else if self.failure.is_none() {
                self.error_answer(u16::try_from(status).unwrap_or(500), &body);
            }
        }
        let mut end = match (finish, self.failure, self.ended) {
            (FinishKind::Preempted, _, _) => End::new("made_room", true),
            (_, Some(failure), _) => failure,
            // Also when the client hung up on the last line.
            (_, None, Some(why)) => End::new(why, false),
            (FinishKind::ClientGone, None, None) => End::new("client_left", false),
            // The connection broke off in the middle of the answer.
            (FinishKind::UpstreamEnded, None, None) if self.answered => {
                End::new("engine_restarted", true)
            }
            (_, None, None) => End::new("engine_error", true),
        };
        let now = self.live.now();
        let run = guard(&self.live.runs).map.remove(&self.id);
        if let Some(run) = run {
            let ms = now.saturating_sub(run.since);
            match run.phase {
                Phase::Reading => self.read_ms = Some(ms),
                Phase::Writing => end.write_ms = Some(ms),
                _ => {}
            }
        }
        end.read_ms = self.read_ms;
        end.tokens = (self.tokens > 0).then_some(self.tokens);
        if let Some(mut turn) = self.turn.take() {
            turn.finish(end);
        }
    }
}

impl Drop for LiveCall {
    fn drop(&mut self) {
        guard(&self.live.runs).map.remove(&self.id);
    }
}

// ---- the two routes ----

fn refused(status: u16, code: &str, message: &str) -> Response {
    no_store(respond::json(
        status,
        &json!({ "error": { "code": code, "message": message, "type": "gate_error", "retryable": status == 503 } }),
    ))
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    response
}

/// `GET /gate/v1/events[?once=1]`, with the ticket and the lane credential in their headers. A wrong
/// ticket, a wrong credential and a request that never came are the same answer after the same time.
pub(crate) async fn events(
    gate: Arc<Gate>,
    live: Arc<Live>,
    headers: HeaderMap,
    query: Option<&str>,
) -> Response {
    let no_such_ticket = || refused(404, "no_such_ticket", "No such request.");
    let lane = lane_of_request(&gate, &headers);
    let key = key_of(lane, &headers);
    if query.is_some_and(|q| q.split('&').any(|pair| pair == "once=1")) {
        let Some(track) = live.find(key) else {
            return no_such_ticket();
        };
        let (value, _, _) = live.snapshot(&gate.lock(), &track);
        return no_store(respond::json(200, &live.stamp(&track, value)));
    }
    let pool = if lane == Lane::Unproven {
        &live.strangers
    } else {
        &live.feeds
    };
    let Ok(permit) = Arc::clone(pool).try_acquire_owned() else {
        return refused(503, "feeds_full", "Too many are following already.");
    };
    let deadline = tokio::time::Instant::now() + live.limits.find_wait;
    let track = loop {
        // Registered before the look, so a request that arrives in between is not missed.
        let added = live.added.notified();
        tokio::pin!(added);
        added.as_mut().enable();
        if let Some(track) = live.find(key) {
            break track;
        }
        if tokio::time::timeout_at(deadline, added).await.is_err() {
            return no_such_ticket();
        }
    };
    let feed = Feed {
        changed: track.changed.subscribe(),
        gate,
        live,
        track,
        sent: None,
        last_line: tokio::time::Instant::now(),
        over: false,
        _permit: permit,
    };
    let stream = futures_util::stream::unfold(feed, |mut feed| async move {
        let line = feed.next().await?;
        Some((Ok::<Bytes, std::io::Error>(line), feed))
    });
    let mut response = no_store(Response::new(Body::from_stream(stream)));
    let headers = response.headers_mut();
    headers.insert(
        "content-type",
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// One open feed. It is asked for the next line only when the last one is on its way, so a slow
/// reader gets the newest state and nothing piles up.
struct Feed {
    gate: Arc<Gate>,
    live: Arc<Live>,
    track: Arc<Track>,
    changed: watch::Receiver<()>,
    /// The last event: when, its state, and all of it.
    sent: Option<(tokio::time::Instant, (u64, Phase), Value)>,
    last_line: tokio::time::Instant,
    over: bool,
    _permit: OwnedSemaphorePermit,
}

impl Feed {
    async fn next(&mut self) -> Option<Bytes> {
        if self.over {
            return None;
        }
        let limits = &self.live.limits;
        loop {
            self.changed.borrow_and_update();
            let (value, state, last) = self.live.snapshot(&self.gate.lock(), &self.track);
            let now = tokio::time::Instant::now();
            let wait = match &self.sent {
                None => Duration::ZERO,
                Some((_, before, _)) if last || *before != state => Duration::ZERO,
                Some((at, _, before)) => {
                    let wait = limits.every.saturating_sub(now - *at);
                    if wait.is_zero() && *before == value {
                        limits.every
                    } else {
                        wait
                    }
                }
            };
            if wait.is_zero() {
                self.over = last;
                self.last_line = now;
                self.sent = Some((now, state, value.clone()));
                let event = self.live.stamp(&self.track, value);
                return Some(Bytes::from(format!("event: status\ndata: {event}\n\n")));
            }
            let quiet = limits.keep_alive.saturating_sub(now - self.last_line);
            if quiet.is_zero() {
                self.last_line = now;
                return Some(Bytes::from_static(b": keep-alive\n\n"));
            }
            tokio::select! {
                _ = self.changed.changed() => {}
                () = tokio::time::sleep(wait.min(quiet)) => {}
            }
        }
    }
}

/// `GET /gate/v1/state`: the engine as a whole, for any credential.
pub(crate) fn state(gate: &Arc<Gate>, live: &Live, headers: &HeaderMap) -> Response {
    if !gate.has_valid_token(headers) {
        return refused(401, "token_required", "This endpoint needs a credential.");
    }
    let now = gate.now();
    let inner = gate.lock();
    let queue = inner.sched.queue_status(now);
    let mut runs = guard(&live.runs);
    let (model, since) = runs.see_engine(&inner.sched);
    let left = runs
        .map
        .values()
        .filter(|r| r.chat && r.phase == Phase::Loading)
        .min_by_key(|r| r.since)
        .and_then(|r| runs.load_left(r, now));
    no_store(respond::json(
        200,
        &json!({
            "v": 1,
            "model": model,
            "running": queue.running,
            "waiting": queue.waiting.saturating_add(inner.hold_waiters),
            "held": inner.sched.held() || inner.sched.in_maintenance(),
            "since": since,
            "leftS": left,
        }),
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests;
