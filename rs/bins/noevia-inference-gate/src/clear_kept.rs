//! `POST /gate/v1/clear-kept`: puts every kept chat out of the chat engine's memory, once nobody
//! needs it. `GET` on the same path says how far it is.
//!
//! The engine keeps read chats in memory (its slots and its prompt cache) and has no limit of time
//! for them. Unloading the model is what surely ends all of it, so that is what happens here: the
//! model is unloaded, the listing is read until it says `unloaded`, and it is loaded again if it was
//! there.
//!
//! The same token opens it as the scheduled wake (`x-noevia-wake-token`) and it exists only with
//! that one. A request names nothing: no model, no chat, no reason; a body is not read. It is noted
//! and answered at once; asking again while it is open joins it. It starts only on an idle engine,
//! under a maintenance hold of the gate's own, never beside a claim on the GPU, and after a minute
//! without a new request, so that it does not fall between two steps of somebody's work. After half
//! an hour of waiting for that minute, the first idle moment is enough.
//!
//! `done` speaks of the kept chats alone. Whether the model came back stands beside it (`reload`): it
//! does not when a claim on the GPU was opened in between, or when the engine fails.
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
/// What is asked for and done, and how patient the gate is. Shared by all copies of the settings.
#[derive(Clone)]
pub struct ClearKept {
    note: Arc<Mutex<Note>>,
    /// How often the gate looks whether it can begin.
    every: Duration,
    /// How long the engine must have been idle before it does.
    quiet: Duration,
    /// After this long, any idle moment will do.
    patience: Duration,
    /// Longest a model may take to be gone after its unload was asked for.
    gone_within: Duration,
}

impl Default for ClearKept {
    fn default() -> Self {
        Self::with_times(
            Duration::from_secs(1),
            Duration::from_secs(60),
            Duration::from_secs(1_800),
            Duration::from_secs(60),
        )
    }
}

/// How it went with the model that was unloaded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Reload {
    /// Nothing to load again (yet).
    #[default]
    None,
    Loading,
    Loaded,
    /// The engine did not do it, or not in time.
    Failed,
    /// Somebody claimed the GPU in between, or it can't be told.
    Skipped,
}

impl Reload {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Loading => "loading",
            Self::Loaded => "loaded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Note {
    /// Unix seconds.
    asked_at: Option<u64>,
    /// Unix seconds; set once the chats kept for everybody who had asked are gone.
    done_at: Option<u64>,
    reload: Reload,
    /// Whether a task looks after it.
    running: bool,
}

impl Note {
    /// Notes a request; `true` when a task has to be started for it. After `done` it is a new one.
    fn ask(&mut self, now: u64) -> bool {
        if !self.open() {
            self.asked_at = Some(now);
            self.done_at = None;
            self.reload = Reload::None;
        }
        !std::mem::replace(&mut self.running, true)
    }

    fn open(&self) -> bool {
        self.asked_at.is_some() && self.done_at.is_none()
    }

    fn done(&mut self, now: u64, reload: Reload) {
        self.done_at = Some(now);
        self.reload = reload;
    }

    /// Says nothing about a request that came after the one this reload belongs to.
    fn reloaded(&mut self, reload: Reload) {
        if !self.open() {
            self.reload = reload;
        }
    }

    fn json(&self) -> serde_json::Value {
        let state = match (self.asked_at, self.done_at) {
            (None, _) => "none",
            (_, None) => "noted",
            _ => "done",
        };
        serde_json::json!({ "state": state, "asked_at": self.asked_at, "done_at": self.done_at, "reload": self.reload.as_str() })
    }
}

impl ClearKept {
    /// With times of its own; [`Default`] has those of production.
    pub fn with_times(
        every: Duration,
        quiet: Duration,
        patience: Duration,
        gone_within: Duration,
    ) -> Self {
        Self {
            note: Arc::default(),
            every,
            quiet,
            patience,
            gone_within,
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

/// The engine at a glance: how many requests it ever admitted, and whether chat work is under way.
fn work(gate: &Arc<Gate>) -> (u64, bool) {
    gate.with(|inner, now| {
        let status = inner.sched.status(now);
        let busy = status.leases > 0
            || status.session_holds > 0
            || !status.queue.is_empty()
            || status
                .in_flight
                .iter()
                .any(|(model, n)| *n > 0 && !inner.sched.exempt(model));
        (status.counters.admitted, busy)
    })
}

/// Tries until nothing is asked for any more.
async fn look_after(gate: Arc<Gate>, cfg: ScheduledWake) {
    let mut began = Instant::now();
    let (mut seen, mut since) = (work(&gate).0, Instant::now());
    // The chat model this has unloaded and not loaded again yet, also across failed tries.
    let mut owed: Option<String> = None;
    loop {
        tokio::time::sleep(cfg.clear.every).await;
        // The rest counts from the end of the last work, not from its start.
        let (count, busy) = work(&gate);
        if busy || count != seen {
            (seen, since) = (count, Instant::now());
        }
        if since.elapsed() < cfg.clear.quiet && began.elapsed() < cfg.clear.patience {
            continue;
        }
        match attempt(&gate, &cfg, &mut owed).await {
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

/// Whether nobody claims the GPU. A file that can't be read counts as a claim.
async fn unclaimed(cfg: &ScheduledWake) -> bool {
    let file = cfg.claims_file.clone();
    tokio::task::spawn_blocking(move || gpu_claimed(&file, SystemTime::now()))
        .await
        .ok()
        .flatten()
        == Some(false)
}

async fn attempt(gate: &Arc<Gate>, cfg: &ScheduledWake, owed: &mut Option<String>) -> Tried {
    let limit = cfg.timeout + cfg.clear.gone_within * 4;
    let Ok(hold) = OwnHold::take(gate, limit, "clearing kept chats") else {
        return Tried::NotNow;
    };
    if !unclaimed(cfg).await || !gate.refresh_listing().await {
        return Tried::NotNow;
    }
    let Some(there) = resident(gate) else {
        return Tried::NotNow;
    };
    if there.iter().any(|(_, s, _)| *s == RowStatus::Loading) {
        return Tried::NotNow;
    }
    // One after the other: the gate lets only one unload run at a time.
    for (model, status, chat) in &there {
        if !unload(gate, model, &hold.token).await {
            return Tried::Failed("unload_refused");
        }
        // There is one place for a chat model: the one that was awake gets it back.
        if *chat && (owed.is_none() || *status == RowStatus::Loaded) {
            *owed = Some(model.clone());
        }
        // The answer to an unload only says that it began. The listing says when the process is gone.
        let until = Instant::now() + cfg.clear.gone_within;
        while !(gate.refresh_listing().await && gone(gate, model)) {
            if Instant::now() >= until {
                return Tried::Failed("not_gone");
            }
            tokio::time::sleep(cfg.clear.every.min(Duration::from_millis(500))).await;
        }
    }
    if !resident(gate).is_some_and(|r| r.is_empty()) {
        return Tried::Failed("not_gone");
    }
    let back = owed.take();
    let first = match back {
        Some(_) => Reload::Loading,
        None => Reload::None,
    };
    cfg.clear.note().done(unix_now(), first);
    log(gate, "done");
    // Cleared from here on. A model that does not come back now is loaded by the next request.
    if let Some(model) = back {
        let (reload, result) = if unclaimed(cfg).await {
            let woke = wake(gate, &model, &hold.token, "clear-kept");
            match tokio::time::timeout(cfg.timeout, woke).await {
                Ok(Woke::Yes) => (Reload::Loaded, "loaded_again"),
                _ => (Reload::Failed, "not_loaded_again"),
            }
        } else {
            (Reload::Skipped, "gpu_claimed_not_loaded_again")
        };
        cfg.clear.note().reloaded(reload);
        log(gate, result);
    }
    Tried::Done
}

/// Whether the last listing says that `model` has no process: `unloaded`, or no row at all. Any other
/// word, also one the gate does not know, is not gone.
fn gone(gate: &Arc<Gate>, model: &str) -> bool {
    gate.with(|inner, _| inner.sched.row_status(model))
        .is_none_or(|s| s == RowStatus::Unloaded)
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
    // Mark as internal clear-kept privacy-hygiene unload so INFERENCE_GATE_PINNED_MODEL does not
    // block /gate/v1/clear-kept (#4875) while external callers still require explicit break-glass.
    request
        .extensions_mut()
        .insert(crate::forward::InternalClearKeptUnload);
    // Strict token mode asks every unload for a token; the gate has its own.
    if let Some(Ok(admin)) = gate.cfg.admin_token.as_deref().map(HeaderValue::from_str) {
        request.headers_mut().insert("x-noevia-gate-admin", admin);
    }
    let response = crate::forward::proxy(Arc::clone(gate), request).await;
    let refused = response.headers().contains_key("x-noevia-gate-refusal");
    // The router answers 400 or 404 when it is not running: then the listing decides, as always.
    let ok = response.status().is_success()
        || (!refused && matches!(response.status().as_u16(), 400 | 404));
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
            serde_json::json!({"state": "noted", "asked_at": 100, "done_at": null, "reload": "none"})
        );
        note.done(170, Reload::Loading);
        assert_eq!(
            note.json(),
            serde_json::json!({"state": "done", "asked_at": 100, "done_at": 170, "reload": "loading"})
        );
        // Also in the same second: what was said since then is not covered by the last one. The task
        // of the last one still runs (it loads the model again) and goes on with this.
        assert!(!note.ask(170));
        assert!(note.open());
        assert_eq!(note.json()["asked_at"], 170);
        // The reload of the last one ends now: nothing about the new one.
        note.reloaded(Reload::Loaded);
        assert_eq!(note.json()["reload"], "none");
        note.done(180, Reload::Loading);
        note.reloaded(Reload::Failed);
        assert_eq!(note.json()["reload"], "failed");
        note.running = false;
        assert!(note.ask(190));
    }
}
