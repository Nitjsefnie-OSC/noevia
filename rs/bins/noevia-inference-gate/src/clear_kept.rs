//! `POST /gate/v1/clear-kept`: puts every kept chat out of the chat engine's memory, once nobody
//! needs it. `GET` on the same path says how far it is.
//!
//! The engine keeps read chats in memory (its slots and its prompt cache) and has no limit of time
//! for them. Unloading the model is what surely ends all of it, so that is what happens here: the
//! model is unloaded, the listing is read until it is gone, and it is loaded again if it was there.
//!
//! The same token opens it as the scheduled wake (`x-noevia-wake-token`) and it exists only with
//! that one. A request names nothing: no model, no chat, no reason; a body is not read. It is noted
//! and answered at once; asking again while it is open joins it. It starts only on an idle engine,
//! under a maintenance hold of the gate's own, never beside a claim on the GPU, and after a minute
//! without a new request, so that it does not fall between two steps of somebody's work. After half
//! an hour of waiting for that minute, the first idle moment is enough.
//!
//! The note is in memory only: after a restart of the gate the state is `none`, and whoever still
//! waits for `done` asks again.

use crate::queue::{single, token_matches};
use crate::scheduled_wake::{gpu_claimed, wake, OwnHold, ScheduledWake, Woke, TOKEN_HEADER};
use crate::{respond, Gate};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method};
use axum::response::Response;
use http_body_util::BodyExt;
use inference_admission::RowStatus;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const PATH: &str = "/gate/v1/clear-kept";
/// Longest the model may take to be gone after its unload was asked for.
const GONE_WITHIN: Duration = Duration::from_secs(60);

/// What is asked for and done, and how patient the gate is. Shared by all copies of the settings.
#[derive(Clone)]
pub struct ClearKept {
    note: Arc<Mutex<Note>>,
    /// How often the gate looks whether it can begin.
    every: Duration,
    /// How long nothing new may have begun before it does.
    quiet: Duration,
    /// After this long, any idle moment will do.
    patience: Duration,
}

impl Default for ClearKept {
    fn default() -> Self {
        Self::with_times(
            Duration::from_secs(1),
            Duration::from_secs(60),
            Duration::from_secs(1_800),
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Note {
    /// Unix seconds.
    asked_at: Option<u64>,
    /// Unix seconds; set once the chats kept for everybody who had asked are gone.
    done_at: Option<u64>,
    /// Whether a task looks after it.
    running: bool,
}

impl Note {
    /// Notes a request; `true` when a task has to be started for it. After `done` it is a new one.
    fn ask(&mut self, now: u64) -> bool {
        if !self.open() {
            self.asked_at = Some(now);
            self.done_at = None;
        }
        !std::mem::replace(&mut self.running, true)
    }

    fn open(&self) -> bool {
        self.asked_at.is_some() && self.done_at.is_none()
    }

    fn json(&self) -> serde_json::Value {
        let state = match (self.asked_at, self.done_at) {
            (None, _) => "none",
            (_, None) => "noted",
            _ => "done",
        };
        serde_json::json!({ "state": state, "asked_at": self.asked_at, "done_at": self.done_at })
    }
}

impl ClearKept {
    /// With times of its own; [`Default`] has those of production.
    pub fn with_times(every: Duration, quiet: Duration, patience: Duration) -> Self {
        Self {
            note: Arc::default(),
            every,
            quiet,
            patience,
        }
    }

    fn note(&self) -> MutexGuard<'_, Note> {
        self.note.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn serve(gate: &Arc<Gate>, method: &Method, headers: &HeaderMap) -> Response {
    let Some(cfg) = gate.cfg.scheduled_wake.clone() else {
        return respond::json(
            404,
            &serde_json::json!({ "error": { "code": "not_found", "message": "No such gate endpoint.", "type": "gate_error", "retryable": false } }),
        );
    };
    if !single(headers, TOKEN_HEADER).is_some_and(|t| token_matches(t, &cfg.token)) {
        return respond::json(
            401,
            &serde_json::json!({ "error": { "code": "wake_token_required", "message": "Nothing was cleared.", "type": "gate_error", "retryable": false } }),
        );
    }
    if *method != Method::POST {
        return respond::json(200, &cfg.clear.note().json());
    }
    let (start, answer) = {
        let mut note = cfg.clear.note();
        (note.ask(unix_now()), note.json())
    };
    log(gate, "noted");
    if start {
        tokio::spawn(look_after(Arc::clone(gate), cfg));
    }
    respond::json(202, &answer)
}

fn log(gate: &Arc<Gate>, result: &str) {
    gate.emit_log("gate.clear_kept", &[("result", result.into())]);
}

/// Tries until nothing is asked for any more.
async fn look_after(gate: Arc<Gate>, cfg: ScheduledWake) {
    let admitted = || gate.with(|inner, now| inner.sched.status(now).counters.admitted);
    let mut began = Instant::now();
    let (mut seen, mut since) = (admitted(), Instant::now());
    loop {
        tokio::time::sleep(cfg.clear.every).await;
        let count = admitted();
        if count != seen {
            (seen, since) = (count, Instant::now());
        }
        if since.elapsed() < cfg.clear.quiet && began.elapsed() < cfg.clear.patience {
            continue;
        }
        match attempt(&gate, &cfg).await {
            Tried::NotNow => continue,
            Tried::Failed(why) => {
                log(&gate, why);
                // The engine did not do as asked: no hammering.
                tokio::time::sleep(cfg.clear.every.saturating_mul(30)).await;
                continue;
            }
            Tried::Done => {}
        }
        let mut note = cfg.clear.note();
        if !note.open() {
            // Under the same lock as the next request's `ask`, which then starts a new task.
            note.running = false;
            return;
        }
        // Somebody asked while the model was loaded again: from the start for them.
        began = Instant::now();
    }
}

enum Tried {
    Done,
    /// Somebody needs the engine, or it can't be told.
    NotNow,
    Failed(&'static str),
}

async fn attempt(gate: &Arc<Gate>, cfg: &ScheduledWake) -> Tried {
    let Ok(hold) = OwnHold::take(gate, cfg.timeout + GONE_WITHIN * 2, "clearing kept chats") else {
        return Tried::NotNow;
    };
    let file = cfg.claims_file.clone();
    let claimed = tokio::task::spawn_blocking(move || gpu_claimed(&file, SystemTime::now()))
        .await
        .ok()
        .flatten();
    if claimed != Some(false) || !gate.refresh_listing().await {
        return Tried::NotNow;
    }
    let Some(there) = resident(gate) else {
        return Tried::NotNow;
    };
    if there.iter().any(|(_, s, _)| *s == RowStatus::Loading) {
        return Tried::NotNow;
    }
    for (model, _, _) in &there {
        if !unload(gate, model, &hold.token).await {
            return Tried::Failed("unload_refused");
        }
    }
    // The answer to an unload only says that it began. The listing says when the process is gone.
    let until = Instant::now() + GONE_WITHIN;
    while !(gate.refresh_listing().await && resident(gate).is_some_and(|r| r.is_empty())) {
        if Instant::now() >= until {
            return Tried::Failed("not_gone");
        }
        tokio::time::sleep(cfg.clear.every.min(Duration::from_millis(500))).await;
    }
    cfg.clear.note().done_at = Some(unix_now());
    log(gate, "done");
    // Cleared from here on. A model that does not come back now is loaded by the next request.
    for (model, _, _) in there.iter().filter(|(_, _, chat)| *chat) {
        let back = tokio::time::timeout(cfg.timeout, wake(gate, model, &hold.token)).await;
        log(
            gate,
            if matches!(back, Ok(Woke::Yes)) {
                "loaded_again"
            } else {
                "not_loaded_again"
            },
        );
    }
    Tried::Done
}

/// The models that take the chat slot and have a process of their own, which is where chats are
/// kept, each with whether it is one to chat with.
fn resident(gate: &Arc<Gate>) -> Option<Vec<(String, RowStatus, bool)>> {
    let rows = gate.with(|inner, _| inner.sched.slot_rows())?;
    Some(rows.into_iter().filter(|(_, s, _)| s.resident()).collect())
}

/// An ordinary unload as the holder of the hold `token`: it never ends a running answer.
async fn unload(gate: &Arc<Gate>, model: &str, token: &str) -> bool {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/models/unload")
        .header("content-type", "application/json")
        .header("x-noevia-client", "clear-kept")
        .header("x-noevia-maintenance", token)
        .body(Body::from(
            serde_json::json!({ "model": model }).to_string(),
        ));
    let Ok(mut request) = request else {
        return false;
    };
    // Strict token mode asks every unload for a token; the gate has its own.
    if let Some(Ok(admin)) = gate.cfg.admin_token.as_deref().map(HeaderValue::from_str) {
        request.headers_mut().insert("x-noevia-gate-admin", admin);
    }
    let response = crate::forward::proxy(Arc::clone(gate), request).await;
    let ok = response.status().is_success();
    response.into_body().collect().await.is_ok() && ok
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn asking_again_joins_until_it_is_done() {
        let mut note = Note::default();
        assert_eq!(note.json()["state"], "none");
        assert!(!note.open());
        assert!(note.ask(100));
        assert!(!note.ask(160));
        assert_eq!(
            note.json(),
            serde_json::json!({"state": "noted", "asked_at": 100, "done_at": null})
        );
        note.done_at = Some(170);
        assert_eq!(
            note.json(),
            serde_json::json!({"state": "done", "asked_at": 100, "done_at": 170})
        );
        // Also in the same second: what was said since then is not covered by the last one. The task
        // of the last one still runs (it loads the model again) and goes on with this.
        assert!(!note.ask(170));
        assert!(note.open());
        assert_eq!(note.json()["asked_at"], 170);
        note.done_at = Some(180);
        note.running = false;
        assert!(note.ask(190));
    }
}
