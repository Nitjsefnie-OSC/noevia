//! In-memory run registry and live AG-UI SSE streaming for specialist runs (PR A).
//!
//! Single owner behind `App::specialist_runs`:
//! - Enforces at most 1 active run per `(user_id, specialist_id)` and unique `runId`.
//! - Buffers up to [`MAX_BUFFERED_EVENTS`] AG-UI events per run with monotonic `<runId>:<seq>`
//!   ids and keeps finished runs for [`FINISHED_RUN_TTL`] (10 min).
//! - Streams live events from `chat_prepare_native` / `chat_native` through
//!   [`server_specialists::events::LiveTranslator`] without gaps or duplicates.
//! - Never writes conversation history (`history-<chat>.json` stays owned by the existing chat
//!   path).

use crate::identity::now_ms;
use axum::body::Body;
use bytes::Bytes;
use futures_util::Stream;
use http_body_util::BodyExt;
use js_json::wtf16;
use serde::Serialize;
use serde_json::Value;
use server_specialists::events::{frame_with_id, Event, InterruptReason, LiveTranslator};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

pub const MAX_BUFFERED_EVENTS: usize = 2000;
pub const FINISHED_RUN_TTL: Duration = Duration::from_secs(600);
pub const LIST_RUNS_LIMIT: usize = 20;
pub const PING_INTERVAL: Duration = Duration::from_secs(15);
pub const MAX_TOTAL_BUCKETS: usize = 256;
pub const MAX_TOTAL_RUNS: usize = 1024;
const SWEEP_BUCKETS_PER_RESERVE: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Running,
    Finished,
    Error,
    Cancelled,
}

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, RunStatus::Running)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub specialist_id: String,
    pub chat_id: String,
    pub status: RunStatus,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

#[derive(Debug, Clone)]
struct BufferedEvent {
    seq: u64,
    frame: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingState {
    Pending,
    InFlight,
    Resolved,
}

#[derive(Debug, Clone)]
struct PendingInterrupt {
    interrupt_id: String,
    tool_call_id: String,
    approval_id: String,
    state: PendingState,
}

struct RunInner {
    summary: RunSummary,
    translator: LiveTranslator,
    events: VecDeque<BufferedEvent>,
    first_seq: u64,
    next_seq: u64,
    finished_instant: Option<Instant>,
    cancel_tx: Option<oneshot::Sender<()>>,
    pending_interrupts: Vec<PendingInterrupt>,
}

impl RunInner {
    fn push_event(&mut self, event: &Event) {
        let seq = self.next_seq;
        let id = format!("{}:{seq}", self.summary.run_id);
        let Some(frame) = frame_with_id(&id, event) else {
            return;
        };
        self.next_seq += 1;
        if self.events.len() >= MAX_BUFFERED_EVENTS {
            self.events.pop_front();
            self.first_seq += 1;
        }
        self.events.push_back(BufferedEvent { seq, frame });
    }

    fn push_events(&mut self, events: Vec<Event>) {
        for ev in &events {
            self.push_event(ev);
            match ev {
                Event::RunFinished(fin) => {
                    self.summary.status = RunStatus::Finished;
                    self.summary.finished_at = Some(now_ms());
                    self.summary.result = fin.result.clone();
                    self.finished_instant = Some(Instant::now());
                    self.cancel_tx = None;
                }
                Event::RunError(err) => {
                    if self.summary.status != RunStatus::Cancelled {
                        self.summary.status = if err.code.as_deref() == Some("cancelled") {
                            RunStatus::Cancelled
                        } else {
                            RunStatus::Error
                        };
                        self.summary.error = Some(err.message.clone());
                        self.summary.finished_at = Some(now_ms());
                        self.finished_instant = Some(Instant::now());
                    }
                    self.cancel_tx = None;
                }
                _ => {}
            }
        }
    }
}

pub struct RunHandle {
    inner: Mutex<RunInner>,
    seq_watch: watch::Sender<u64>,
}

impl RunHandle {
    /// Whether the person cancelled this run (a pause ends its turn too, and is not a cancel).
    fn cancelled(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .summary
            .status
            == RunStatus::Cancelled
    }

    fn push_ndjson(&self, ev: &js_json::JValue) -> bool {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.summary.status.is_terminal() {
            return true;
        }
        let translated = inner.translator.push(ev);
        if !translated.is_empty() {
            match ev.get("type").as_str() {
                Some("tool_pending") => {
                    let approval_id = ev.get("id").as_str().unwrap_or("").to_owned();
                    for item in &translated {
                        if let Event::Interrupt(int) = item {
                            if int.reason == InterruptReason::ApprovalPending {
                                inner.pending_interrupts.push(PendingInterrupt {
                                    interrupt_id: int.interrupt_id.clone(),
                                    tool_call_id: int.tool_call_id.to_string(),
                                    approval_id: approval_id.clone(),
                                    state: PendingState::Pending,
                                });
                            }
                        }
                    }
                }
                Some("tool_result") => {
                    for item in &translated {
                        let cid = match item {
                            Event::ToolCallResult(r) => Some(r.tool_call_id.as_ref()),
                            Event::Interrupt(int) => Some(int.tool_call_id.as_ref()),
                            _ => None,
                        };
                        if let Some(cid) = cid {
                            for p in &mut inner.pending_interrupts {
                                if p.tool_call_id == cid {
                                    p.state = PendingState::Resolved;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            inner.push_events(translated);
            let _ = self.seq_watch.send_replace(inner.next_seq);
        }
        inner.summary.status.is_terminal()
    }

    fn finish_eof(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.summary.status.is_terminal() {
            return;
        }
        let events = inner.translator.finish_eof();
        if !events.is_empty() {
            inner.push_events(events);
            let _ = self.seq_watch.send_replace(inner.next_seq);
        }
    }

    fn summary(&self) -> RunSummary {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .summary
            .clone()
    }

    fn is_terminal(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .summary
            .status
            .is_terminal()
    }

    fn is_expired(&self, now: Instant) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .finished_instant
            .is_some_and(|t| now.duration_since(t) >= FINISHED_RUN_TTL)
    }
}

#[derive(Default)]
struct SpecialistBucket {
    /// Ordered oldest-to-newest.
    order: Vec<String>,
    runs: HashMap<String, Arc<RunHandle>>,
}

impl SpecialistBucket {
    fn prune(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .runs
            .iter()
            .filter(|(_, h)| h.is_expired(now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.runs.remove(&id);
            self.order.retain(|x| x != &id);
        }
        self.evict_excess_terminal();
    }

    fn evict_excess_terminal(&mut self) {
        let mut terminal_count = self
            .order
            .iter()
            .filter(|id| self.runs.get(*id).is_some_and(|h| h.is_terminal()))
            .count();
        if terminal_count <= LIST_RUNS_LIMIT {
            return;
        }
        let mut to_remove = Vec::new();
        for id in &self.order {
            if terminal_count <= LIST_RUNS_LIMIT {
                break;
            }
            if self.runs.get(id).is_some_and(|h| h.is_terminal()) {
                to_remove.push(id.clone());
                terminal_count -= 1;
            }
        }
        if !to_remove.is_empty() {
            for id in &to_remove {
                self.runs.remove(id);
            }
            self.order.retain(|id| !to_remove.contains(id));
        }
    }

    fn active_run_id(&self) -> Option<String> {
        self.order.iter().rev().find_map(|id| {
            let h = self.runs.get(id)?;
            (!h.is_terminal()).then(|| id.clone())
        })
    }
}

#[derive(Default)]
struct BucketsState {
    buckets: HashMap<(String, String), SpecialistBucket>,
    sweep_cursor: usize,
}

pub struct RunRegistry {
    state: Mutex<BucketsState>,
    max_buckets: usize,
    max_runs: usize,
}

impl Default for RunRegistry {
    fn default() -> Self {
        Self::with_limits(MAX_TOTAL_BUCKETS, MAX_TOTAL_RUNS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    ActiveRunExists,
    DuplicateRunId,
    Busy,
}

pub struct RunReservation<'a> {
    registry: &'a RunRegistry,
    key: (String, String),
    run_id: String,
    handle: Arc<RunHandle>,
    committed: bool,
}

impl<'a> RunReservation<'a> {
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn commit(mut self, cancel_tx: oneshot::Sender<()>) -> CommitOutcome {
        self.committed = true;
        let mut inner = self
            .handle
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.summary.status.is_terminal() {
            drop(cancel_tx);
            return CommitOutcome::CancelledBeforeStart(inner.summary.clone());
        }
        inner.cancel_tx = Some(cancel_tx);
        let start = inner.translator.start_event();
        inner.push_event(&start);
        let _ = self.handle.seq_watch.send_replace(inner.next_seq);
        let summary = inner.summary.clone();
        drop(inner);
        CommitOutcome::Started(Arc::clone(&self.handle), summary)
    }
}

pub enum CommitOutcome {
    Started(Arc<RunHandle>, RunSummary),
    CancelledBeforeStart(RunSummary),
}

impl Drop for RunReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            {
                let mut state = self
                    .registry
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let empty = if let Some(bucket) = state.buckets.get_mut(&self.key) {
                    bucket.runs.remove(&self.run_id);
                    bucket.order.retain(|x| x != &self.run_id);
                    bucket.runs.is_empty()
                } else {
                    false
                };
                if empty {
                    state.buckets.remove(&self.key);
                }
            }
            let mut inner = self
                .handle
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !inner.summary.status.is_terminal() {
                inner.summary.status = RunStatus::Error;
                inner.summary.finished_at = Some(now_ms());
                inner.summary.error = Some("Run aborted before starting".to_owned());
                inner.finished_instant = Some(Instant::now());
                let events = inner.translator.finish_eof();
                inner.push_events(events);
                let _ = self.handle.seq_watch.send_replace(inner.next_seq);
            }
        }
    }
}

pub enum SubscribeOutcome {
    NotFound,
    InvalidAfter,
    Stream(Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>>),
}

pub enum CancelOutcome {
    NotFound,
    AlreadyTerminal,
    Cancelled,
}

pub enum InterruptOutcome {
    NotFound,
    AlreadyTerminal,
    Interrupted(RunStatus),
}

pub enum PrepareResumeOutcome {
    NotFound,
    AlreadyTerminal,
    UnknownInterrupt,
    AlreadyResolved,
    Ready { approval_id: String },
}

impl RunRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(max_buckets: usize, max_runs: usize) -> Self {
        Self {
            state: Mutex::new(BucketsState::default()),
            max_buckets,
            max_runs,
        }
    }

    fn sweep_buckets(state: &mut BucketsState, now: Instant, max_to_sweep: usize) {
        if state.buckets.is_empty() || max_to_sweep == 0 {
            return;
        }
        let keys: Vec<(String, String)> = state.buckets.keys().cloned().collect();
        let len = keys.len();
        let count = max_to_sweep.min(len);
        let start = state.sweep_cursor % len;
        for i in 0..count {
            let Some(key) = keys.get((start + i) % len) else {
                continue;
            };
            let empty = if let Some(bucket) = state.buckets.get_mut(key) {
                bucket.prune(now);
                bucket.runs.is_empty()
            } else {
                false
            };
            if empty {
                state.buckets.remove(key);
            }
        }
        state.sweep_cursor = (start + count) % len;
    }

    fn total_runs(state: &BucketsState) -> usize {
        state.buckets.values().map(|b| b.runs.len()).sum()
    }

    fn evict_oldest_terminal(
        state: &mut BucketsState,
        target_key: &(String, String),
        max_buckets: usize,
        max_runs: usize,
    ) {
        let mut candidates: Vec<(Instant, (String, String), String)> = Vec::new();
        for (bkey, bucket) in &state.buckets {
            for (rid, handle) in &bucket.runs {
                let inner = handle
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if inner.summary.status.is_terminal() {
                    let t = inner.finished_instant.unwrap_or_else(Instant::now);
                    candidates.push((t, bkey.clone(), rid.clone()));
                }
            }
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        for (_, bkey, rid) in candidates {
            let needs_bucket = !state.buckets.contains_key(target_key);
            let at_cap = (needs_bucket && state.buckets.len() >= max_buckets)
                || Self::total_runs(state) >= max_runs;
            if !at_cap {
                break;
            }
            let empty = if let Some(bucket) = state.buckets.get_mut(&bkey) {
                bucket.runs.remove(&rid);
                bucket.order.retain(|x| x != &rid);
                bucket.runs.is_empty()
            } else {
                false
            };
            if empty {
                state.buckets.remove(&bkey);
            }
        }
    }

    pub fn reserve(
        &self,
        user_id: &str,
        specialist_id: &str,
        run_id: String,
        chat_id: String,
    ) -> Result<RunReservation<'_>, ConflictKind> {
        let key = (user_id.to_owned(), specialist_id.to_owned());
        let now = Instant::now();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::sweep_buckets(&mut state, now, SWEEP_BUCKETS_PER_RESERVE);

        if let Some(bucket) = state.buckets.get_mut(&key) {
            bucket.prune(now);
            if bucket.runs.contains_key(&run_id) {
                return Err(ConflictKind::DuplicateRunId);
            }
            if bucket.active_run_id().is_some() {
                return Err(ConflictKind::ActiveRunExists);
            }
            if bucket.runs.is_empty() {
                state.buckets.remove(&key);
            }
        }

        let at_cap = |st: &BucketsState| -> bool {
            let needs_bucket = !st.buckets.contains_key(&key);
            (needs_bucket && st.buckets.len() >= self.max_buckets)
                || Self::total_runs(st) >= self.max_runs
        };
        if at_cap(&state) {
            let len = state.buckets.len();
            Self::sweep_buckets(&mut state, now, len);
            if at_cap(&state) {
                Self::evict_oldest_terminal(&mut state, &key, self.max_buckets, self.max_runs);
                if at_cap(&state) {
                    return Err(ConflictKind::Busy);
                }
            }
        }

        let translator = LiveTranslator::new(specialist_id, &run_id);
        let summary = RunSummary {
            run_id: run_id.clone(),
            specialist_id: specialist_id.to_owned(),
            chat_id,
            status: RunStatus::Running,
            created_at: now_ms(),
            finished_at: None,
            error: None,
            result: None,
        };
        let (seq_watch, _) = watch::channel(0u64);
        let handle = Arc::new(RunHandle {
            inner: Mutex::new(RunInner {
                summary,
                translator,
                events: VecDeque::new(),
                first_seq: 0,
                next_seq: 0,
                finished_instant: None,
                cancel_tx: None,
                pending_interrupts: Vec::new(),
            }),
            seq_watch,
        });
        let bucket = state.buckets.entry(key.clone()).or_default();
        bucket.order.push(run_id.clone());
        bucket.runs.insert(run_id.clone(), Arc::clone(&handle));
        Ok(RunReservation {
            registry: self,
            key,
            run_id,
            handle,
            committed: false,
        })
    }

    pub fn list(&self, user_id: &str, specialist_id: &str) -> (Vec<RunSummary>, Option<String>) {
        let key = (user_id.to_owned(), specialist_id.to_owned());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(bucket) = state.buckets.get_mut(&key) else {
            return (Vec::new(), None);
        };
        bucket.prune(Instant::now());
        if bucket.runs.is_empty() {
            state.buckets.remove(&key);
            return (Vec::new(), None);
        }
        let active = bucket.active_run_id();
        let runs = bucket
            .order
            .iter()
            .rev()
            .take(LIST_RUNS_LIMIT)
            .filter_map(|id| bucket.runs.get(id).map(|h| h.summary()))
            .collect();
        (runs, active)
    }

    pub fn get(&self, user_id: &str, specialist_id: &str, run_id: &str) -> Option<RunSummary> {
        let key = (user_id.to_owned(), specialist_id.to_owned());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bucket = state.buckets.get_mut(&key)?;
        bucket.prune(Instant::now());
        if bucket.runs.is_empty() {
            state.buckets.remove(&key);
            return None;
        }
        bucket.runs.get(run_id).map(|h| h.summary())
    }

    fn handle(&self, user_id: &str, specialist_id: &str, run_id: &str) -> Option<Arc<RunHandle>> {
        let key = (user_id.to_owned(), specialist_id.to_owned());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bucket = state.buckets.get_mut(&key)?;
        bucket.prune(Instant::now());
        if bucket.runs.is_empty() {
            state.buckets.remove(&key);
            return None;
        }
        bucket.runs.get(run_id).cloned()
    }

    pub fn cancel(&self, user_id: &str, specialist_id: &str, run_id: &str) -> CancelOutcome {
        let Some(handle) = self.handle(user_id, specialist_id, run_id) else {
            return CancelOutcome::NotFound;
        };
        let cancel_tx = {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.summary.status.is_terminal() {
                return CancelOutcome::AlreadyTerminal;
            }
            inner.summary.status = RunStatus::Cancelled;
            inner.summary.finished_at = Some(now_ms());
            inner.summary.error = Some("Run cancelled".to_owned());
            inner.finished_instant = Some(Instant::now());
            let cancel_tx = inner.cancel_tx.take();
            let events = inner.translator.cancel();
            inner.push_events(events);
            let _ = handle.seq_watch.send_replace(inner.next_seq);
            cancel_tx
        };
        if let Some(tx) = cancel_tx {
            let _ = tx.send(());
        }
        CancelOutcome::Cancelled
    }

    pub fn interrupt(&self, user_id: &str, specialist_id: &str, run_id: &str) -> InterruptOutcome {
        let Some(handle) = self.handle(user_id, specialist_id, run_id) else {
            return InterruptOutcome::NotFound;
        };
        let (cancel_tx, status) = {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.summary.status.is_terminal() {
                return InterruptOutcome::AlreadyTerminal;
            }
            let cancel_tx = inner.cancel_tx.take();
            let events = inner.translator.interrupt();
            inner.push_events(events);
            let status = inner.summary.status;
            let _ = handle.seq_watch.send_replace(inner.next_seq);
            (cancel_tx, status)
        };
        if let Some(tx) = cancel_tx {
            let _ = tx.send(());
        }
        InterruptOutcome::Interrupted(status)
    }

    pub fn prepare_resume(
        &self,
        user_id: &str,
        specialist_id: &str,
        run_id: &str,
        interrupt_id: &str,
        tool_call_id: &str,
    ) -> PrepareResumeOutcome {
        let Some(handle) = self.handle(user_id, specialist_id, run_id) else {
            return PrepareResumeOutcome::NotFound;
        };
        let mut inner = handle
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.summary.status.is_terminal() {
            return PrepareResumeOutcome::AlreadyTerminal;
        }
        let Some(pending) = inner
            .pending_interrupts
            .iter_mut()
            .find(|p| p.interrupt_id == interrupt_id && p.tool_call_id == tool_call_id)
        else {
            return PrepareResumeOutcome::UnknownInterrupt;
        };
        if pending.state != PendingState::Pending {
            return PrepareResumeOutcome::AlreadyResolved;
        }
        pending.state = PendingState::InFlight;
        PrepareResumeOutcome::Ready {
            approval_id: pending.approval_id.clone(),
        }
    }

    /// Finalize or roll back an in-flight resume after `approvals.decide` completes, and return
    /// the current run status read under the handle lock.
    pub fn finish_resume(
        &self,
        user_id: &str,
        specialist_id: &str,
        run_id: &str,
        interrupt_id: &str,
        tool_call_id: &str,
        resolved: bool,
    ) -> Option<RunStatus> {
        let handle = self.handle(user_id, specialist_id, run_id)?;
        let mut inner = handle
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pending) = inner
            .pending_interrupts
            .iter_mut()
            .find(|p| p.interrupt_id == interrupt_id && p.tool_call_id == tool_call_id)
        {
            if pending.state == PendingState::InFlight {
                pending.state = if resolved {
                    PendingState::Resolved
                } else {
                    PendingState::Pending
                };
            }
        }
        Some(inner.summary.status)
    }

    pub fn subscribe(
        &self,
        user_id: &str,
        specialist_id: &str,
        run_id: &str,
        after: Option<&str>,
    ) -> SubscribeOutcome {
        let Some(handle) = self.handle(user_id, specialist_id, run_id) else {
            return SubscribeOutcome::NotFound;
        };
        let (cursor, watch_rx) = {
            let inner = handle
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cursor = match after {
                None => inner.first_seq,
                Some(cursor_str) => {
                    let Some(seq) = parse_after(run_id, cursor_str) else {
                        return SubscribeOutcome::InvalidAfter;
                    };
                    if inner.events.is_empty() || seq < inner.first_seq || seq >= inner.next_seq {
                        return SubscribeOutcome::InvalidAfter;
                    }
                    seq + 1
                }
            };
            (cursor, handle.seq_watch.subscribe())
        };

        let stream = async_stream_sse(handle, cursor, watch_rx);
        SubscribeOutcome::Stream(Box::pin(stream))
    }
}

fn parse_after(run_id: &str, s: &str) -> Option<u64> {
    let rest = s.strip_prefix(run_id)?.strip_prefix(':')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u64>().ok()
}

fn async_stream_sse(
    handle: Arc<RunHandle>,
    cursor: u64,
    watch_rx: watch::Receiver<u64>,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send {
    let pending: VecDeque<Bytes> = VecDeque::new();
    let done = false;
    let next_ping = tokio::time::Instant::now() + PING_INTERVAL;

    struct SseStream {
        handle: Arc<RunHandle>,
        cursor: u64,
        watch_rx: watch::Receiver<u64>,
        pending: VecDeque<Bytes>,
        done: bool,
        next_ping: tokio::time::Instant,
        waiting: Option<Pin<Box<dyn std::future::Future<Output = WaitWake> + Send>>>,
    }

    enum WaitWake {
        Changed(watch::Receiver<u64>, bool),
        Ping(watch::Receiver<u64>),
    }

    impl Stream for SseStream {
        type Item = Result<Bytes, std::io::Error>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            loop {
                if let Some(chunk) = self.pending.pop_front() {
                    return Poll::Ready(Some(Ok(chunk)));
                }
                if self.done {
                    return Poll::Ready(None);
                }
                // Mark the current watch value as seen before inspecting `events` so any
                // `send_replace` arriving during or after the lock is guaranteed to wake `changed()`.
                let _ = self.watch_rx.borrow_and_update();
                let mut next_cursor = self.cursor;
                let (drained, is_done) = {
                    let inner = self
                        .handle
                        .inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut out = VecDeque::new();
                    for ev in &inner.events {
                        if ev.seq >= next_cursor {
                            out.push_back(Bytes::from(ev.frame.clone()));
                            next_cursor = ev.seq + 1;
                        }
                    }
                    let is_done =
                        inner.summary.status.is_terminal() && next_cursor >= inner.next_seq;
                    (out, is_done)
                };
                self.cursor = next_cursor;
                if !drained.is_empty() {
                    self.pending = drained;
                    self.done = is_done;
                    continue;
                }
                if is_done {
                    self.done = true;
                    return Poll::Ready(None);
                }
                if self.waiting.is_none() {
                    let mut rx = self.watch_rx.clone();
                    let ping_at = self.next_ping;
                    self.waiting = Some(Box::pin(async move {
                        tokio::select! {
                            res = rx.changed() => WaitWake::Changed(rx, res.is_ok()),
                            () = tokio::time::sleep_until(ping_at) => WaitWake::Ping(rx),
                        }
                    }));
                }
                if let Some(fut) = self.waiting.as_mut() {
                    match fut.as_mut().poll(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(WaitWake::Changed(rx, ok)) => {
                            self.waiting = None;
                            self.watch_rx = rx;
                            if !ok {
                                self.done = true;
                            }
                        }
                        Poll::Ready(WaitWake::Ping(rx)) => {
                            self.waiting = None;
                            self.watch_rx = rx;
                            self.next_ping = tokio::time::Instant::now() + PING_INTERVAL;
                            return Poll::Ready(Some(Ok(Bytes::from_static(b": ping\n\n"))));
                        }
                    }
                }
            }
        }
    }

    SseStream {
        handle,
        cursor,
        watch_rx,
        pending,
        done,
        next_ping,
        waiting: None,
    }
}

/// Reads what is left of a finished turn's stream. The turn saves its reply after its last event, and a reader
/// that has gone by then would have it saved as interrupted (noevia#4088).
async fn drain(mut body: Body) {
    while let Some(Ok(_)) = body.frame().await {}
}

/// Drive the NDJSON body from `chat_prepare_native` / `chat_native`, translating each line into
/// AG-UI events on `handle`. Dropping `body` on `cancel_rx` closes `FrontHost::tx` and aborts
/// the underlying native turn.
pub async fn drive_run(
    handle: Arc<RunHandle>,
    mut body: Body,
    mut cancel_rx: oneshot::Receiver<()>,
    keeper: Arc<crate::chat_detach::Detach>,
) {
    let mut buf: Vec<u8> = Vec::new();
    let mut cancelled = false;
    loop {
        let frame_res = tokio::select! {
            biased;
            _ = &mut cancel_rx => {
                cancelled = true;
                break;
            }
            frame = body.frame() => frame,
        };
        let Some(frame) = frame_res else {
            break;
        };
        let frame = match frame {
            Ok(f) => f,
            Err(err) => {
                eprintln!("specialist run NDJSON stream frame error: {err}");
                break;
            }
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        buf.extend_from_slice(&data);
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
            let line = match std::str::from_utf8(&line_bytes) {
                Ok(s) => s.trim(),
                Err(err) => {
                    eprintln!("specialist run skipped non-UTF-8 NDJSON line: {err}");
                    continue;
                }
            };
            if line.is_empty() {
                continue;
            }
            match wtf16::parse(line) {
                Ok(ev) => {
                    if handle.push_ndjson(&ev) {
                        drain(body).await;
                        return;
                    }
                }
                Err(err) => {
                    eprintln!(
                        "specialist run skipped malformed NDJSON line (len={}): {err:?}",
                        line.len()
                    );
                }
            }
        }
    }
    if cancelled {
        // noevia#4088: a run the person cancelled is saved as stopped; one paused for approval as interrupted.
        if handle.cancelled() {
            keeper.stop();
        }
        drop(body);
        return;
    }
    if !buf.is_empty() {
        match std::str::from_utf8(&buf) {
            Ok(s) => {
                let line = s.trim();
                if !line.is_empty() {
                    match wtf16::parse(line) {
                        Ok(ev) => {
                            if handle.push_ndjson(&ev) {
                                return;
                            }
                        }
                        Err(err) => {
                            eprintln!("specialist run skipped malformed trailing NDJSON line (len={}): {err:?}", line.len());
                        }
                    }
                }
            }
            Err(err) => {
                eprintln!("specialist run skipped non-UTF-8 trailing NDJSON line: {err}");
            }
        }
    }
    handle.finish_eof();
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    /// noevia#4088: after the terminal event the turn's stream is still read to its end: the turn saves its reply
    /// after that event, and a reader gone by then would have it saved as interrupted.
    #[tokio::test]
    async fn a_finished_run_reads_its_turn_to_the_end() {
        let reg = RunRegistry::new();
        let res = reg
            .reserve("u1", "s1", "r1".into(), "c1".into())
            .expect("reserve");
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let CommitOutcome::Started(handle, _) = res.commit(cancel_tx) else {
            panic!("starts");
        };
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Vec<u8>, std::io::Error>>();
        let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        }));
        let keeper = crate::chat_detach::Detach::held_by_front("u1", "c1");
        let run = tokio::spawn(drive_run(handle, body, cancel_rx, keeper));
        tx.send(Ok(b"{\"type\":\"done\"}\n".to_vec()))
            .expect("the run reads");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            !run.is_finished() && !tx.is_closed(),
            "the stream is still being read"
        );
        drop(tx);
        tokio::time::timeout(std::time::Duration::from_secs(5), run)
            .await
            .expect("ends with the stream")
            .expect("no panic");
    }

    #[test]
    fn pre_commit_cancel_never_emits_run_started() {
        let reg = RunRegistry::new();
        let res = reg
            .reserve("u1", "s1", "r1".into(), "c1".into())
            .expect("reserve");
        assert!(matches!(
            reg.cancel("u1", "s1", "r1"),
            CancelOutcome::Cancelled
        ));
        let (tx, _rx) = oneshot::channel();
        match res.commit(tx) {
            CommitOutcome::CancelledBeforeStart(summary) => {
                assert_eq!(summary.status, RunStatus::Cancelled);
            }
            CommitOutcome::Started(_, _) => panic!("must not start after pre-commit cancel"),
        }

        let SubscribeOutcome::Stream(mut stream) = reg.subscribe("u1", "s1", "r1", None) else {
            panic!("expected stream");
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let frames: Vec<String> = rt.block_on(async {
            let mut out = Vec::new();
            while let Some(item) = stream.next().await {
                out.push(String::from_utf8(item.unwrap().to_vec()).unwrap());
            }
            out
        });
        assert_eq!(frames.len(), 1);
        assert!(frames[0].contains("id: r1:0\n"));
        assert!(frames[0].contains("\"type\":\"RUN_ERROR\""));
        assert!(frames[0].contains("\"code\":\"cancelled\""));
        assert!(!frames[0].contains("RUN_STARTED"));
    }

    #[test]
    fn bucket_evicts_oldest_terminal_runs_beyond_limit() {
        let reg = RunRegistry::new();
        for i in 0..25usize {
            let rid = format!("r-{i:02}");
            let res = reg
                .reserve("u1", "s1", rid.clone(), "c1".into())
                .expect("reserve");
            let (tx, _rx) = oneshot::channel();
            assert!(matches!(res.commit(tx), CommitOutcome::Started(_, _)));
            assert!(matches!(
                reg.cancel("u1", "s1", &rid),
                CancelOutcome::Cancelled
            ));
        }
        let (runs, active) = reg.list("u1", "s1");
        assert!(active.is_none());
        assert_eq!(runs.len(), LIST_RUNS_LIMIT);
        for i in 0..5usize {
            assert!(reg.get("u1", "s1", &format!("r-{i:02}")).is_none());
        }
        for i in 5..25usize {
            assert!(reg.get("u1", "s1", &format!("r-{i:02}")).is_some());
        }
    }

    #[test]
    fn empty_buckets_removed_on_drop_and_prune() {
        let reg = RunRegistry::new();
        {
            let _res = reg
                .reserve("u1", "s1", "r1".into(), "c1".into())
                .expect("reserve");
            assert_eq!(reg.state.lock().unwrap().buckets.len(), 1);
        }
        assert_eq!(reg.state.lock().unwrap().buckets.len(), 0);

        let res = reg
            .reserve("u1", "s1", "r2".into(), "c1".into())
            .expect("reserve");
        let (tx, _rx) = oneshot::channel();
        let (handle, _) = match res.commit(tx) {
            CommitOutcome::Started(h, s) => (h, s),
            CommitOutcome::CancelledBeforeStart(_) => panic!("expected started"),
        };
        assert!(matches!(
            reg.cancel("u1", "s1", "r2"),
            CancelOutcome::Cancelled
        ));
        {
            let mut inner = handle.inner.lock().unwrap();
            inner.finished_instant =
                Some(Instant::now() - FINISHED_RUN_TTL - Duration::from_secs(1));
        }
        let (runs, _) = reg.list("u1", "s1");
        assert!(runs.is_empty());
        assert_eq!(reg.state.lock().unwrap().buckets.len(), 0);
    }

    #[test]
    fn amortized_cross_bucket_sweep_reaps_idle_expired_buckets() {
        let reg = RunRegistry::new();
        let mut handles = Vec::new();
        for i in 0..8usize {
            let sid = format!("s-{i}");
            let rid = format!("r-{i}");
            let res = reg
                .reserve("u1", &sid, rid.clone(), "c1".into())
                .expect("reserve");
            let (tx, _rx) = oneshot::channel();
            let CommitOutcome::Started(h, _) = res.commit(tx) else {
                panic!("expected started");
            };
            assert!(matches!(
                reg.cancel("u1", &sid, &rid),
                CancelOutcome::Cancelled
            ));
            handles.push(h);
        }
        let expired_at = Instant::now() - FINISHED_RUN_TTL - Duration::from_secs(1);
        for h in handles {
            h.inner.lock().unwrap().finished_instant = Some(expired_at);
        }
        assert_eq!(reg.state.lock().unwrap().buckets.len(), 8);

        let _res = reg
            .reserve("u1", "s-fresh", "r-fresh".into(), "c1".into())
            .expect("reserve");
        // SWEEP_BUCKETS_PER_RESERVE = 16 >= 8, so all 8 expired idle buckets are reaped.
        assert_eq!(reg.state.lock().unwrap().buckets.len(), 1);
    }

    #[test]
    fn global_cap_returns_busy_after_pruning() {
        let reg = RunRegistry::with_limits(2, 2);
        let _r1 = reg
            .reserve("u1", "s1", "r1".into(), "c1".into())
            .expect("r1");
        let _r2 = reg
            .reserve("u1", "s2", "r2".into(), "c2".into())
            .expect("r2");
        let err = match reg.reserve("u1", "s3", "r3".into(), "c3".into()) {
            Ok(_) => panic!("expected busy"),
            Err(e) => e,
        };
        assert_eq!(err, ConflictKind::Busy);
    }

    #[test]
    fn global_cap_evicts_oldest_terminal_runs_before_busy() {
        let reg = RunRegistry::with_limits(2, 2);
        let res1 = reg
            .reserve("u1", "s1", "r1".into(), "c1".into())
            .expect("r1");
        let (tx1, _) = oneshot::channel();
        let CommitOutcome::Started(h1, _) = res1.commit(tx1) else {
            panic!("expected started");
        };
        assert!(matches!(
            reg.cancel("u1", "s1", "r1"),
            CancelOutcome::Cancelled
        ));

        let res2 = reg
            .reserve("u1", "s2", "r2".into(), "c2".into())
            .expect("r2");
        let (tx2, _) = oneshot::channel();
        let CommitOutcome::Started(h2, _) = res2.commit(tx2) else {
            panic!("expected started");
        };
        assert!(matches!(
            reg.cancel("u1", "s2", "r2"),
            CancelOutcome::Cancelled
        ));

        // Make r1 strictly older than r2, both still inside TTL.
        let now = Instant::now();
        h1.inner.lock().unwrap().finished_instant = Some(now - Duration::from_secs(20));
        h2.inner.lock().unwrap().finished_instant = Some(now - Duration::from_secs(5));

        // Reserving s3/r3 should evict oldest terminal run r1 (and its bucket s1), keeping r2.
        let _r3 = reg
            .reserve("u1", "s3", "r3".into(), "c3".into())
            .expect("r3");
        assert!(reg.get("u1", "s1", "r1").is_none());
        assert!(reg.get("u1", "s2", "r2").is_some());
    }

    #[tokio::test]
    async fn uncommitted_reservation_drop_terminates_premature_subscriber() {
        let reg = RunRegistry::new();
        let res = reg
            .reserve("u1", "s1", "r1".into(), "c1".into())
            .expect("r1");
        let SubscribeOutcome::Stream(mut stream) = reg.subscribe("u1", "s1", "r1", None) else {
            panic!("expected stream");
        };
        drop(res);
        let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("stream must not hang")
            .expect("expected RUN_ERROR frame")
            .unwrap();
        let text = String::from_utf8_lossy(&first);
        assert!(text.contains(r#""type":"RUN_ERROR""#));
        let end = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("stream must close");
        assert!(end.is_none());
    }

    #[test]
    fn interrupt_active_run_emits_run_finished_paused() {
        let reg = RunRegistry::new();
        let res = reg
            .reserve("u1", "s1", "r1".into(), "c1".into())
            .expect("r1");
        let (tx, mut rx) = oneshot::channel();
        let CommitOutcome::Started(handle, _) = res.commit(tx) else {
            panic!("expected started");
        };
        assert!(matches!(
            reg.interrupt("u1", "s1", "r1"),
            InterruptOutcome::Interrupted(RunStatus::Finished)
        ));
        assert!(rx.try_recv().is_ok());
        assert!(matches!(
            reg.interrupt("u1", "s1", "r1"),
            InterruptOutcome::AlreadyTerminal
        ));
        let summary = handle.summary();
        assert_eq!(summary.status, RunStatus::Finished);
        assert_eq!(summary.result.unwrap()["paused"]["reason"], "stopped");
    }

    #[test]
    fn prepare_resume_validates_unknown_and_double_resume() {
        let reg = RunRegistry::new();
        let res = reg
            .reserve("u1", "s1", "r1".into(), "c1".into())
            .expect("r1");
        let (tx, _) = oneshot::channel();
        let CommitOutcome::Started(handle, _) = res.commit(tx) else {
            panic!("expected started");
        };
        let ev = wtf16::parse(
            r#"{"type":"tool_pending","id":"q-1","index":0,"name":"space_page_save"}"#,
        )
        .unwrap();
        assert!(!handle.push_ndjson(&ev));

        assert!(matches!(
            reg.prepare_resume("u1", "s1", "r1", "wrong", "r1-call-0"),
            PrepareResumeOutcome::UnknownInterrupt
        ));
        assert!(matches!(
            reg.prepare_resume("u1", "s1", "r1", "r1-interrupt-0", "wrong"),
            PrepareResumeOutcome::UnknownInterrupt
        ));
        match reg.prepare_resume("u1", "s1", "r1", "r1-interrupt-0", "r1-call-0") {
            PrepareResumeOutcome::Ready { approval_id } => assert_eq!(approval_id, "q-1"),
            _ => panic!("expected Ready"),
        }
        assert!(matches!(
            reg.prepare_resume("u1", "s1", "r1", "r1-interrupt-0", "r1-call-0"),
            PrepareResumeOutcome::AlreadyResolved
        ));
    }

    #[test]
    fn finish_resume_rolls_back_on_failure_and_completes_on_success() {
        let reg = RunRegistry::new();
        let res = reg
            .reserve("u1", "s1", "r1".into(), "c1".into())
            .expect("r1");
        let (tx, _) = oneshot::channel();
        let CommitOutcome::Started(handle, _) = res.commit(tx) else {
            panic!("expected started");
        };
        let ev = wtf16::parse(
            r#"{"type":"tool_pending","id":"q-1","index":0,"name":"space_page_save"}"#,
        )
        .unwrap();
        assert!(!handle.push_ndjson(&ev));

        // 1. prepare_resume -> InFlight; concurrent double-submit -> AlreadyResolved (409).
        assert!(matches!(
            reg.prepare_resume("u1", "s1", "r1", "r1-interrupt-0", "r1-call-0"),
            PrepareResumeOutcome::Ready { .. }
        ));
        assert!(matches!(
            reg.prepare_resume("u1", "s1", "r1", "r1-interrupt-0", "r1-call-0"),
            PrepareResumeOutcome::AlreadyResolved
        ));

        // 2. Roll back on decide failure -> returns Pending; retry succeeds.
        assert_eq!(
            reg.finish_resume("u1", "s1", "r1", "r1-interrupt-0", "r1-call-0", false),
            Some(RunStatus::Running)
        );
        assert!(matches!(
            reg.prepare_resume("u1", "s1", "r1", "r1-interrupt-0", "r1-call-0"),
            PrepareResumeOutcome::Ready { .. }
        ));

        // 3. Complete on decide success -> Resolved; subsequent resume -> AlreadyResolved.
        assert_eq!(
            reg.finish_resume("u1", "s1", "r1", "r1-interrupt-0", "r1-call-0", true),
            Some(RunStatus::Running)
        );
        assert!(matches!(
            reg.prepare_resume("u1", "s1", "r1", "r1-interrupt-0", "r1-call-0"),
            PrepareResumeOutcome::AlreadyResolved
        ));

        // 4. finish_resume re-reads terminal status if the run finished before decide returned.
        let res2 = reg
            .reserve("u1", "s2", "r2".into(), "c2".into())
            .expect("r2");
        let (tx2, _) = oneshot::channel();
        let CommitOutcome::Started(handle2, _) = res2.commit(tx2) else {
            panic!("expected started");
        };
        assert!(!handle2.push_ndjson(&ev));
        assert!(matches!(
            reg.prepare_resume("u1", "s2", "r2", "r2-interrupt-0", "r2-call-0"),
            PrepareResumeOutcome::Ready { .. }
        ));
        assert!(matches!(
            reg.interrupt("u1", "s2", "r2"),
            InterruptOutcome::Interrupted(RunStatus::Finished)
        ));
        assert_eq!(
            reg.finish_resume("u1", "s2", "r2", "r2-interrupt-0", "r2-call-0", true),
            Some(RunStatus::Finished)
        );
    }
}
