//! Where a chat turn stands in the inference gate's priority queue, and what the front tells people
//! about it.
//!
//! A turn that needs the local model takes a lease from the inference gate (`model_maint::gate`).
//! While the gate holds it in its queue the front reads its place once a second
//! (`GET /internal/queue?ticket=<id>`) and puts a `queue` event on the turn's own stream, so a person
//! sees "waiting, 2nd in line" instead of silence:
//!
//! `{"type":"queue","state":"queued"|"swapping"|"prefill","position":N,"etaS":E|null,
//!   "model":"<name>"|null,"reason":"busy"|"swap"|null,"lane":"user"|"agent"|"background"}`
//!
//! `prefill` (position 0, reason null) follows once the gate admitted the turn: the model loads and
//! reads the prompt, no answer yet. It lasts until the first answer token.
//!
//! An event goes out only while the turn is not yet running, only when its state, position or
//! estimate changed, and never after the first token. A gate that has no such route (404), does not
//! answer, or says nothing is queued produces no event at all.
//!
//! `GET /api/inference/queue` answers the same gate's global counts to any signed-in user (`waiting`,
//! `userWaiting`, `running`, `swapping`, `etaS`, `updatedAt`; nothing about models or other people's turns), so a
//! background agent can see that somebody waits and pause between steps. A gate that cannot be reached
//! answers all zeros.

use chat_turn::js;
use js_json::JValue;
use serde_json::{json, Value};

pub const PATH: &str = "/api/inference/queue";

/// The header that names a turn's ticket to the gate.
pub const TICKET_HEADER: &str = "x-noevia-ticket";

/// The class a request is sent to the gate in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    User,
    Agent,
    Background,
}

impl Lane {
    pub fn as_str(self) -> &'static str {
        match self {
            Lane::User => "user",
            Lane::Agent => "agent",
            Lane::Background => "background",
        }
    }
}

/// The lane and ticket of the lease request being made in this task (see `model_maint::gate`).
#[derive(Clone, Debug)]
pub struct Queued {
    pub lane: Lane,
    pub ticket: String,
}

tokio::task_local! {
    /// Set around a lease request so the gate client names the request's class and ticket. Work that
    /// does not set it sends neither, and the gate serves it as its default class.
    pub static QUEUED: Queued;
}

/// A new opaque, unguessable ticket id: `q` and 128 random bits in hex (33 characters of
/// `[0-9a-f]`). Nobody who has not seen it can name it.
pub fn new_ticket() -> String {
    use rand_core::{OsRng, RngCore};
    let mut raw = [0u8; 16];
    OsRng.fill_bytes(&mut raw);
    let mut out = String::with_capacity(33);
    out.push('q');
    for b in raw {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// What the gate says about one request it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketState {
    pub state: String,
    pub position: u64,
    pub eta_s: Option<u64>,
}

/// Reads the gate's per-ticket answer; `None` when it is not one (or the request is not waiting).
pub fn parse_ticket(answer: &Value) -> Option<TicketState> {
    let state = answer.get("state")?.as_str()?;
    if !matches!(state, "queued" | "switching" | "prefill") {
        return None;
    }
    Some(TicketState {
        state: state.to_owned(),
        position: answer.get("position")?.as_u64()?,
        eta_s: answer.get("etaS").and_then(Value::as_u64),
    })
}

/// The stream event for a request the gate tracks: `queued` while it waits, `swapping` while its model
/// loads, `prefill` once it is admitted and reads the prompt. `None` for any other gate state.
pub fn queue_event(state: &TicketState, lane: Lane, model: Option<&str>) -> Option<JValue> {
    // `prefill`: admitted and reading the prompt, the answer has not started.
    let (name, reason) = match state.state.as_str() {
        "queued" => ("queued", js::s("busy")),
        "switching" => ("swapping", js::s("swap")),
        "prefill" => ("prefill", JValue::Null),
        _ => return None,
    };
    #[allow(clippy::cast_precision_loss)]
    let number = |n: u64| js::n(n as f64);
    Some(js::obj([
        ("type", js::s("queue")),
        ("state", js::s(name)),
        ("position", number(state.position)),
        ("etaS", state.eta_s.map_or(JValue::Null, number)),
        ("model", model.map_or(JValue::Null, js::s)),
        ("reason", reason),
        ("lane", js::s(lane.as_str())),
    ]))
}

/// Decides which polls of the gate become events: only changes, and nothing once the first token
/// has gone out.
#[derive(Debug, Default)]
pub struct Reporter {
    last: Option<TicketState>,
}

impl Reporter {
    pub fn offer(
        &mut self,
        answer: Option<TicketState>,
        lane: Lane,
        model: Option<&str>,
        first_token_sent: bool,
    ) -> Option<JValue> {
        if first_token_sent {
            return None;
        }
        let answer = answer?;
        if self.last.as_ref() == Some(&answer) {
            return None;
        }
        let event = queue_event(&answer, lane, model);
        self.last = Some(answer);
        event
    }
}

/// Counts of local-engine chat turns observed directly by this front (`LocalQueue::counts`).
///
/// The web UI shows "Waiting for the model…" from the moment a turn enters the model path until its
/// first answer token arrives. When the inference gate has no slot limit (`INFERENCE_GATE_SLOTS=0`),
/// is unreachable, or a turn waits in admission, in `load_wait`, or in the engine's single model slot
/// behind an already-streaming turn, the gate's own `/internal/queue` reports 0 waiting. Tracking the
/// front's active local turns (pending before first token vs streaming, plus explicit busy-load waits)
/// keeps `GET /api/inference/queue` and the waiting line on the same source, counts only (noevia#3776).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LocalCounts {
    pub waiting: usize,
    pub running: usize,
}

#[derive(Default)]
struct LocalState {
    /// Local user turns waiting before their first answer token (in lease, load, or engine prefill/slot wait).
    pending: usize,
    /// Local user turns actively streaming tokens from the engine (first token emitted, stream still open).
    streaming: usize,
    /// Subset of `pending` turns explicitly blocked in `load_wait::retry_while_busy` on a busy engine.
    busy_load_wait: usize,
}

/// Per-`App` tracker of local-engine chat turns in flight on this front.
#[derive(Default)]
pub struct LocalQueue {
    state: std::sync::Mutex<LocalState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotPhase {
    Pending { busy_load_wait: bool },
    Streaming,
}

/// RAII handle for one local-engine model round (from lease/load/request until the response stream ends
/// or the turn aborts). Never leaks on cancel, error, or panic.
#[must_use]
pub struct TurnSlot {
    queue: std::sync::Arc<LocalQueue>,
    phase: std::sync::Mutex<SlotPhase>,
}

impl LocalQueue {
    /// Records a local user turn entering the model path (before its first answer token).
    pub fn enter_pending(self: &std::sync::Arc<Self>) -> TurnSlot {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s.pending = s.pending.saturating_add(1);
        drop(s);
        TurnSlot {
            queue: std::sync::Arc::clone(self),
            phase: std::sync::Mutex::new(SlotPhase::Pending {
                busy_load_wait: false,
            }),
        }
    }

    /// Snapshot of local waiting and running counts derived from active local turns.
    pub fn counts(&self) -> LocalCounts {
        let s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let running = if s.streaming > 0 {
            s.streaming
        } else if s.pending > s.busy_load_wait {
            1
        } else {
            0
        };
        let waiting = if s.streaming > 0 {
            // At least one turn is streaming from the model; every turn still waiting for its first
            // token is waiting behind it.
            s.pending
        } else if s.pending > 1 {
            // One pending turn holds the slot (prefill); every other pending turn waits behind it.
            (s.pending - 1).max(s.busy_load_wait)
        } else {
            // Single pending turn: counted as waiting only while explicitly blocked in busy-load wait.
            s.busy_load_wait
        };
        LocalCounts { waiting, running }
    }
}

impl TurnSlot {
    /// Marks this pending turn as explicitly waiting on a busy engine (`load_wait::retry_while_busy`).
    pub fn mark_busy_load_wait(&self) {
        let mut phase = self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(
            *phase,
            SlotPhase::Pending {
                busy_load_wait: false
            }
        ) {
            let mut s = self
                .queue
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.busy_load_wait = s.busy_load_wait.saturating_add(1);
            *phase = SlotPhase::Pending {
                busy_load_wait: true,
            };
        }
    }

    /// Clears the explicit busy-load wait flag once `load_wait` finishes.
    pub fn clear_busy_load_wait(&self) {
        let mut phase = self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(
            *phase,
            SlotPhase::Pending {
                busy_load_wait: true
            }
        ) {
            let mut s = self
                .queue
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.busy_load_wait = s.busy_load_wait.saturating_sub(1);
            *phase = SlotPhase::Pending {
                busy_load_wait: false,
            };
        }
    }

    /// Transitions this turn from pending to actively streaming once its first answer token arrives.
    /// Idempotent across subsequent tokens.
    pub fn mark_streaming(&self) {
        let mut phase = self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let SlotPhase::Pending { busy_load_wait } = *phase {
            let mut s = self
                .queue
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.pending = s.pending.saturating_sub(1);
            if busy_load_wait {
                s.busy_load_wait = s.busy_load_wait.saturating_sub(1);
            }
            s.streaming = s.streaming.saturating_add(1);
            *phase = SlotPhase::Streaming;
        }
    }
}

impl Drop for TurnSlot {
    fn drop(&mut self) {
        let phase = *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut s = self
            .queue
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match phase {
            SlotPhase::Pending { busy_load_wait } => {
                s.pending = s.pending.saturating_sub(1);
                if busy_load_wait {
                    s.busy_load_wait = s.busy_load_wait.saturating_sub(1);
                }
            }
            SlotPhase::Streaming => {
                s.streaming = s.streaming.saturating_sub(1);
            }
        }
    }
}

/// Merges the gate's counts with this front's own local turn counts: a turn the gate already counts is
/// in both, so the larger of the two wins and nobody is counted twice. Counts only (`waiting`,
/// `userWaiting`, `running`).
pub fn with_local_counts(mut body: Value, local: LocalCounts) -> Value {
    let Some(obj) = body.as_object_mut() else {
        return body;
    };
    let waiting = u64::try_from(local.waiting).unwrap_or(u64::MAX);
    for key in ["waiting", "userWaiting"] {
        let seen = obj.get(key).and_then(Value::as_u64).unwrap_or(0);
        if waiting > seen {
            obj.insert(key.to_owned(), json!(waiting));
        }
    }
    let running = u64::try_from(local.running).unwrap_or(u64::MAX);
    let seen_running = obj.get("running").and_then(Value::as_u64).unwrap_or(0);
    if running > seen_running {
        obj.insert("running".to_owned(), json!(running));
    }
    body
}

fn empty_global_body(now_ms: u64) -> Value {
    json!({
        "waiting": 0,
        "userWaiting": 0,
        "running": 0,
        "swapping": false,
        "etaS": null,
        "ownerHold": false,
        "ownerHoldRemainingS": 0,
        "updatedAt": now_ms,
    })
}

fn parse_global_body(answer: &Value, now_ms: u64) -> Option<Value> {
    let (Some(waiting), Some(running), Some(swapping)) = (
        answer.get("waiting").and_then(Value::as_u64),
        answer.get("running").and_then(Value::as_u64),
        answer.get("swapping").and_then(Value::as_bool),
    ) else {
        return None;
    };
    let owner_hold = match answer.get("ownerHold") {
        Some(value) => value.as_bool()?,
        None => false,
    };
    Some(json!({
        "waiting": waiting,
        "userWaiting": answer.get("userWaiting").and_then(Value::as_u64).unwrap_or(0),
        "running": running,
        "swapping": swapping,
        "etaS": answer.get("etaS").and_then(Value::as_u64),
        "ownerHold": owner_hold,
        "ownerHoldRemainingS": answer.get("ownerHoldRemainingS").and_then(Value::as_u64).unwrap_or(0),
        "updatedAt": answer.get("updatedAt").and_then(Value::as_u64).unwrap_or(now_ms),
    }))
}

/// The body of `GET /api/inference/queue`: the gate's global counts, or all zeros when the gate
/// cannot be reached or did not answer as expected. Exactly these eight fields, whatever the gate
/// adds.
pub fn global_body(answer: Option<&Value>, now_ms: u64) -> Value {
    answer
        .and_then(|a| parse_global_body(a, now_ms))
        .unwrap_or_else(|| empty_global_body(now_ms))
}

/// Builds the global queue body for a request, failing closed (`ownerHold: true`) when a gate is
/// configured and either did not answer or answered with a malformed payload.
pub fn global_body_for_gate(answer: Option<&Value>, now_ms: u64, gate_configured: bool) -> Value {
    let parsed = answer.and_then(|a| parse_global_body(a, now_ms));
    let gate_answered = parsed.is_some();
    let body = parsed.unwrap_or_else(|| empty_global_body(now_ms));
    fail_closed_owner_hold(body, gate_configured, gate_answered)
}

/// Marks `ownerHold: true` when an inference gate is configured but did not answer (fail-closed:
/// background runners treat unknown owner activity as active while the web UI still sees zero
/// waiting/running counts).
pub fn fail_closed_owner_hold(
    mut body: Value,
    gate_configured: bool,
    gate_answered: bool,
) -> Value {
    if gate_configured && !gate_answered {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("ownerHold".to_owned(), json!(true));
        }
    }
    body
}

/// `GET /api/inference/queue`. Any signed-in user; the caller has already checked the session.
pub async fn serve(app: &std::sync::Arc<crate::App>) -> axum::http::Response<axum::body::Body> {
    let gate_configured = app.config.maint.gate.is_some();
    let answer = match app.config.maint.gate.as_ref() {
        Some(gate) => gate.queue_global().await,
        None => None,
    };
    let body = with_local_counts(
        global_body_for_gate(
            answer.as_ref(),
            u64::try_from(crate::identity::now_ms()).unwrap_or(0),
            gate_configured,
        ),
        app.inference_queue.counts(),
    );
    crate::reply::json(axum::http::StatusCode::OK, &body, true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn state(state: &str, position: u64, eta: Option<u64>) -> TicketState {
        TicketState {
            state: state.into(),
            position,
            eta_s: eta,
        }
    }

    #[test]
    fn the_event_has_exactly_the_documented_fields() {
        let e = queue_event(&state("queued", 2, Some(40)), Lane::User, Some("Model A")).unwrap();
        assert_eq!(
            js::stringify(&e),
            r#"{"type":"queue","state":"queued","position":2,"etaS":40,"model":"Model A","reason":"busy","lane":"user"}"#
        );
        let e = queue_event(&state("switching", 1, None), Lane::Agent, None).unwrap();
        assert_eq!(
            js::stringify(&e),
            r#"{"type":"queue","state":"swapping","position":1,"etaS":null,"model":null,"reason":"swap","lane":"agent"}"#
        );
        // Admitted and reading the prompt: reported as `prefill` until the first token.
        let e = queue_event(&state("prefill", 0, None), Lane::User, Some("Model A")).unwrap();
        assert_eq!(
            js::stringify(&e),
            r#"{"type":"queue","state":"prefill","position":0,"etaS":null,"model":"Model A","reason":null,"lane":"user"}"#
        );
    }

    #[test]
    fn a_ticket_answer_is_read_strictly() {
        let ok =
            json!({"state": "queued", "position": 3, "etaS": 12, "lane": "user", "updatedAt": 1});
        assert_eq!(parse_ticket(&ok), Some(state("queued", 3, Some(12))));
        let null_eta = json!({"state": "switching", "position": 1, "etaS": null});
        assert_eq!(parse_ticket(&null_eta), Some(state("switching", 1, None)));
        for bad in [
            json!({"state": "done", "position": 1}),
            json!({"state": "queued"}),
            json!({"state": "queued", "position": "1"}),
            json!({"state": 3, "position": 1}),
            json!({"error": {"code": "not_found"}}),
            json!([]),
        ] {
            assert_eq!(parse_ticket(&bad), None, "{bad}");
        }
    }

    #[test]
    fn events_repeat_only_when_something_changed() {
        let mut r = Reporter::default();
        let a = state("queued", 3, Some(30));
        assert!(r.offer(Some(a.clone()), Lane::User, None, false).is_some());
        assert!(r.offer(Some(a.clone()), Lane::User, None, false).is_none());
        // Position, estimate and state each count as a change.
        for next in [
            state("queued", 2, Some(30)),
            state("queued", 2, Some(20)),
            state("switching", 2, Some(20)),
        ] {
            assert!(r
                .offer(Some(next.clone()), Lane::User, None, false)
                .is_some());
            assert!(r.offer(Some(next), Lane::User, None, false).is_none());
        }
    }

    #[test]
    fn nothing_is_said_when_the_gate_says_nothing() {
        let mut r = Reporter::default();
        // 404, unreachable or not queued: no answer, no event.
        assert!(r.offer(None, Lane::User, None, false).is_none());
        // Once running, the prefill is reported once, and nothing after the first token.
        assert!(r
            .offer(Some(state("prefill", 0, None)), Lane::User, None, false)
            .is_some());
        assert!(r
            .offer(Some(state("prefill", 0, None)), Lane::User, None, false)
            .is_none());
        assert!(r
            .offer(Some(state("prefill", 0, None)), Lane::User, None, true)
            .is_none());
    }

    #[test]
    fn never_after_the_first_token() {
        let mut r = Reporter::default();
        assert!(r
            .offer(Some(state("queued", 1, None)), Lane::User, None, true)
            .is_none());
        // Not even a changed state (a lease renewed in the middle of the turn).
        assert!(r
            .offer(Some(state("queued", 5, Some(9))), Lane::Agent, None, true)
            .is_none());
    }

    #[test]
    fn tickets_are_valid_gate_ids_and_distinct() {
        let a = new_ticket();
        let b = new_ticket();
        assert_ne!(a, b);
        for t in [&a, &b] {
            assert!((1..=64).contains(&t.len()));
            assert!(t
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'));
        }
    }

    #[test]
    fn the_global_answer_has_exactly_eight_fields() {
        let gate = json!({
            "waiting": 2, "userWaiting": 1, "running": 1, "swapping": true, "etaS": 15,
            "ownerHold": true, "ownerHoldRemainingS": 95, "updatedAt": 99,
            "model": "leak-a", "tickets": ["leak-b"],
        });
        let body = global_body(Some(&gate), 5);
        assert_eq!(
            body,
            json!({"waiting": 2, "userWaiting": 1, "running": 1, "swapping": true, "etaS": 15, "ownerHold": true, "ownerHoldRemainingS": 95, "updatedAt": 99})
        );
        let no_eta = json!({"waiting": 0, "running": 1, "swapping": false, "etaS": null});
        assert_eq!(
            global_body(Some(&no_eta), 5),
            json!({"waiting": 0, "userWaiting": 0, "running": 1, "swapping": false, "etaS": null, "ownerHold": false, "ownerHoldRemainingS": 0, "updatedAt": 5})
        );
        // Fail-closed: configured gate unreachable marks ownerHold true while keeping UI counts 0.
        let unreachable = fail_closed_owner_hold(global_body(None, 5), true, false);
        assert_eq!(unreachable["ownerHold"], true);
        assert_eq!(unreachable["waiting"], 0);
        assert_eq!(unreachable["running"], 0);
    }

    #[test]
    fn local_queue_tracks_single_turn_and_two_chat_contention() {
        let q = std::sync::Arc::new(LocalQueue::default());
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 0,
                running: 0
            }
        );

        // Single turn prefilling alone: running=1, waiting=0 (nobody is waiting behind anyone).
        let chat1 = q.enter_pending();
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 0,
                running: 1
            }
        );

        // Second turn arrives before chat1 emits its first token: 1 holds the slot, 1 waits.
        let chat2 = q.enter_pending();
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 1,
                running: 1
            }
        );

        // Chat1 starts streaming: chat1 runs, chat2 still waits before its first token.
        chat1.mark_streaming();
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 1,
                running: 1
            }
        );
        // Idempotent on subsequent tokens.
        chat1.mark_streaming();
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 1,
                running: 1
            }
        );

        // Chat1 finishes; chat2 moves onto the slot and then streams.
        drop(chat1);
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 0,
                running: 1
            }
        );
        chat2.mark_streaming();
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 0,
                running: 1
            }
        );

        // Chat2 finishes: back to idle.
        drop(chat2);
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 0,
                running: 0
            }
        );
    }

    #[test]
    fn busy_load_wait_counts_as_waiting_even_when_sole_local_turn() {
        let q = std::sync::Arc::new(LocalQueue::default());
        let turn = q.enter_pending();
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 0,
                running: 1
            }
        );
        turn.mark_busy_load_wait();
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 1,
                running: 0
            }
        );
        turn.clear_busy_load_wait();
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 0,
                running: 1
            }
        );
        // Dropping while busy_load_wait is set leaves zero residual counts.
        turn.mark_busy_load_wait();
        drop(turn);
        assert_eq!(
            q.counts(),
            LocalCounts {
                waiting: 0,
                running: 0
            }
        );
    }

    #[test]
    fn with_local_counts_merges_without_double_counting() {
        let zeros = global_body(None, 1);
        let held = with_local_counts(
            zeros.clone(),
            LocalCounts {
                waiting: 1,
                running: 1,
            },
        );
        assert_eq!(held["waiting"], 1);
        assert_eq!(held["userWaiting"], 1);
        assert_eq!(held["running"], 1);
        // Gate already reports larger counts: gate wins and nobody is counted twice.
        let gate = json!({"waiting": 2, "userWaiting": 2, "running": 1, "swapping": false, "etaS": 4, "updatedAt": 9});
        assert_eq!(
            with_local_counts(
                gate.clone(),
                LocalCounts {
                    waiting: 1,
                    running: 1
                }
            ),
            gate
        );
        // Gate has slots=0 (waiting=0, running=2) while local sees 1 waiting: local lifts waiting/userWaiting.
        let gate_no_slots = json!({"waiting": 0, "userWaiting": 0, "running": 2, "swapping": false, "etaS": null, "updatedAt": 9});
        let merged = with_local_counts(
            gate_no_slots,
            LocalCounts {
                waiting: 1,
                running: 1,
            },
        );
        assert_eq!(merged["waiting"], 1);
        assert_eq!(merged["userWaiting"], 1);
        assert_eq!(merged["running"], 2);
        assert_eq!(
            with_local_counts(zeros, LocalCounts::default())["waiting"],
            0
        );
    }

    #[test]
    fn an_unreachable_or_odd_gate_answers_zeros() {
        let zeros = json!({"waiting": 0, "userWaiting": 0, "running": 0, "swapping": false, "etaS": null, "ownerHold": false, "ownerHoldRemainingS": 0, "updatedAt": 7});
        assert_eq!(global_body(None, 7), zeros);
        assert_eq!(global_body(Some(&json!({"error": "x"})), 7), zeros);
        assert_eq!(
            global_body(
                Some(&json!({"waiting": -1, "running": 0, "swapping": false})),
                7
            ),
            zeros
        );
        assert_eq!(global_body(Some(&json!("text")), 7), zeros);
    }

    #[test]
    fn configured_gate_malformed_200_body_fails_closed_with_owner_hold() {
        for malformed in [
            None,
            Some(json!({"error": "x"})),
            Some(json!({"waiting": -1, "running": 0, "swapping": false})),
            Some(json!({"waiting": 0, "running": 0})),
            Some(json!({"waiting": 0, "running": 0, "swapping": false, "ownerHold": "yes"})),
            Some(json!("text")),
            Some(json!([])),
        ] {
            let body = global_body_for_gate(malformed.as_ref(), 7, true);
            assert_eq!(body["ownerHold"], true, "malformed={malformed:?} -> {body}");
            assert_eq!(body["waiting"], 0);
            assert_eq!(body["running"], 0);

            // When no gate is configured, do not fail closed.
            let unconfigured = global_body_for_gate(malformed.as_ref(), 7, false);
            assert_eq!(unconfigured["ownerHold"], false);
        }

        // A valid gate response with ownerHold: false stays false.
        let valid_false =
            json!({"waiting": 0, "running": 0, "swapping": false, "ownerHold": false});
        assert_eq!(
            global_body_for_gate(Some(&valid_false), 7, true)["ownerHold"],
            false
        );

        // A valid gate response with ownerHold: true stays true.
        let valid_true = json!({"waiting": 0, "running": 1, "swapping": false, "ownerHold": true, "ownerHoldRemainingS": 42});
        let body_true = global_body_for_gate(Some(&valid_true), 7, true);
        assert_eq!(body_true["ownerHold"], true);
        assert_eq!(body_true["ownerHoldRemainingS"], 42);
    }
}
