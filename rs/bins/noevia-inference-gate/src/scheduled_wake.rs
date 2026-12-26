//! `POST /gate/v1/scheduled-wake` `{"purpose": "sleep-hour"}`: wakes or loads one fixed chat model for
//! a planned task, when nothing else needs the engine. `{"purpose": "round"}` does the same for an
//! agent that starts a round of its own, at most once every five minutes.
//!
//! Only its own token opens it (`x-noevia-wake-token`), the model is a setting and never part of the
//! request, and it never takes the place of anything: a chat model that is awake, asleep or in use, a
//! maintenance hold and an open claim on the GPU all win. Not configured: the route does not exist.
//!
//! The wake itself is one tiny request that runs under a maintenance hold of the gate's own, so it
//! starts only on an idle engine, nobody else gets the slot in between, and it goes through the same
//! admission as any request. The hold ends with the wake, also when the caller hangs up.

use crate::queue::{single, token_matches};
use crate::{respond, Gate};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, Method};
use axum::response::Response;
use http_body_util::BodyExt;
use inference_admission::{HoldKey, Refusal, RowStatus};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const PATH: &str = "/gate/v1/scheduled-wake";
pub(crate) const TOKEN_HEADER: &str = "x-noevia-wake-token";
/// What a wake may be for.
const PURPOSES: [&str; 2] = ["sleep-hour", ROUND];
const ROUND: &str = "round";
/// The least time between two wakes for a round. Finding the model awake is no wake.
const ROUND_EVERY: Duration = Duration::from_secs(300);
const BODY_LIMIT: usize = 1024;
/// A claims file older than this says nothing.
const CLAIMS_MAX_AGE: Duration = Duration::from_secs(300);
/// How far ahead of the gate's clock its time may be.
const CLAIMS_MAX_AHEAD: Duration = Duration::from_secs(60);

/// The settings of the scheduled wake, all or none (`INFERENCE_GATE_SCHEDULED_WAKE_*`).
#[derive(Clone)]
pub struct ScheduledWake {
    /// Opens this route and `/gate/v1/clear-kept`, nothing else. Never logged.
    pub token: String,
    /// The one model it wakes.
    pub model: String,
    /// `open` or `none`, a space and the time in Unix seconds, written every minute by the engine host.
    pub claims_file: PathBuf,
    /// Longest it waits for the model.
    pub timeout: Duration,
    /// When the last wake for a round began.
    pub last_round: LastRound,
    /// What `/gate/v1/clear-kept` has to do and has done; it goes with this token.
    pub clear: crate::clear_kept::ClearKept,
}

/// Shared by all copies of the settings, so there is one clock per gate.
#[derive(Clone, Default)]
pub struct LastRound(Arc<Mutex<Option<Instant>>>);

impl LastRound {
    /// Begins a wake for a round now, or says how long to wait for the next one.
    fn begin(&self, now: Instant) -> Result<(), Duration> {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let left = last.map_or(Duration::ZERO, |at| {
            ROUND_EVERY.saturating_sub(now.saturating_duration_since(at))
        });
        if left.is_zero() {
            *last = Some(now);
            Ok(())
        } else {
            Err(left)
        }
    }
}

/// Whether the GPU is claimed. `None`: the file is missing, damaged or too old to tell.
pub(crate) fn gpu_claimed(path: &Path, now: SystemTime) -> Option<bool> {
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(64)
        .read_to_string(&mut text)
        .ok()?;
    let (state, at) = text.trim_end().split_once(' ')?;
    let at = Duration::from_secs(at.parse().ok()?);
    let now = now.duration_since(UNIX_EPOCH).ok()?;
    if now.saturating_sub(at) > CLAIMS_MAX_AGE || at.saturating_sub(now) > CLAIMS_MAX_AHEAD {
        return None;
    }
    match state {
        "open" => Some(true),
        "none" => Some(false),
        _ => None,
    }
}

/// The gate's own maintenance hold, given back when this is dropped.
pub(crate) struct OwnHold {
    gate: Arc<Gate>,
    key: HoldKey,
    pub(crate) token: String,
}

impl OwnHold {
    pub(crate) fn take(gate: &Arc<Gate>, idle: Duration, reason: &str) -> Result<Self, Refusal> {
        let (key, token) = crate::leases::take_own_hold(gate, idle, reason)?;
        Ok(Self {
            gate: Arc::clone(gate),
            key,
            token,
        })
    }
}

impl Drop for OwnHold {
    fn drop(&mut self) {
        crate::leases::end_own_hold(&self.gate, self.key);
    }
}

enum Seen {
    Awake(String),
    Go,
    No(u16, &'static str),
}

/// What a new listing says. Embedding and reranking models do not count. A listing that cannot be read
/// is a no: an old one may miss a model somebody has just begun to use.
async fn look(gate: &Arc<Gate>, model: &str) -> Seen {
    if !gate.refresh_listing().await {
        return Seen::No(503, "engine_unavailable");
    }
    let (rows, holder) = gate.with(|inner, _| {
        (
            inner.sched.slot_rows().unwrap_or_default(),
            inner.sched.holder().map(str::to_owned),
        )
    });
    if let Some((id, _, chat)) = rows.iter().find(|(_, s, _)| *s == RowStatus::Loaded) {
        return if *chat {
            Seen::Awake(id.clone())
        } else {
            Seen::No(409, "engine_busy")
        };
    }
    if !rows.iter().any(|(id, _, chat)| id == model && *chat) {
        return Seen::No(409, "model_missing");
    }
    if rows
        .iter()
        .any(|(id, s, _)| *s == RowStatus::Sleeping && id != model)
    {
        return Seen::No(409, "other_model_asleep");
    }
    // The gate itself may know more than the listing: a model it has just given the slot to.
    if rows
        .iter()
        .any(|(_, s, _)| matches!(s, RowStatus::Loading | RowStatus::Unloading))
        || holder.is_some_and(|h| h != model)
    {
        return Seen::No(409, "engine_busy");
    }
    Seen::Go
}

fn purpose_of(body: &[u8]) -> Option<&'static str> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let map = value.as_object().filter(|m| m.len() == 1)?;
    let asked = map.get("purpose")?.as_str()?;
    PURPOSES.into_iter().find(|p| *p == asked)
}

fn answer(gate: &Arc<Gate>, purpose: &str, status: u16, result: &str) -> Response {
    gate.emit_log(
        "gate.scheduled_wake",
        &[("purpose", purpose.into()), ("result", result.into())],
    );
    respond::json(
        status,
        &serde_json::json!({ "error": { "code": result, "message": "The model was not woken.", "type": "gate_error", "retryable": status >= 409 } }),
    )
}

fn awake(gate: &Arc<Gate>, purpose: &str, result: &str, model: &str) -> Response {
    gate.emit_log(
        "gate.scheduled_wake",
        &[("purpose", purpose.into()), ("result", result.into())],
    );
    respond::json(
        200,
        &serde_json::json!({ "state": "awake", "model": model }),
    )
}

pub(crate) async fn serve(gate: Arc<Gate>, request: Request) -> Response {
    let Some(cfg) = gate.cfg.scheduled_wake.clone() else {
        return respond::json(
            404,
            &serde_json::json!({ "error": { "code": "not_found", "message": "No such gate endpoint.", "type": "gate_error", "retryable": false } }),
        );
    };
    if !single(request.headers(), TOKEN_HEADER).is_some_and(|t| token_matches(t, &cfg.token)) {
        return answer(&gate, "unknown", 401, "wake_token_required");
    }
    let body = tokio::time::timeout(
        gate.cfg.body_timeout,
        http_body_util::Limited::new(request.into_body(), BODY_LIMIT).collect(),
    )
    .await;
    let purpose = match body {
        Ok(Ok(body)) => purpose_of(&body.to_bytes()),
        _ => None,
    };
    let Some(purpose) = purpose else {
        return answer(&gate, "unknown", 400, "invalid_purpose");
    };
    match look(&gate, &cfg.model).await {
        Seen::Awake(id) => return awake(&gate, purpose, "already_awake", &id),
        Seen::No(status, code) => return answer(&gate, purpose, status, code),
        Seen::Go => {}
    }
    // Longer than the wake may take: the hold must not run out under it.
    let hold = match OwnHold::take(
        &gate,
        cfg.timeout + Duration::from_secs(30),
        "scheduled wake",
    ) {
        Ok(hold) => hold,
        Err(Refusal::MaintenanceHeld) => return answer(&gate, purpose, 409, "maintenance_held"),
        Err(_) => return answer(&gate, purpose, 409, "engine_busy"),
    };
    let file = cfg.claims_file.clone();
    let claimed = tokio::task::spawn_blocking(move || gpu_claimed(&file, SystemTime::now()))
        .await
        .ok()
        .flatten();
    match claimed {
        Some(false) => {}
        Some(true) => return answer(&gate, purpose, 409, "gpu_claimed"),
        None => return answer(&gate, purpose, 409, "claims_unknown"),
    }
    // Once more, now that nobody can start anything through the gate.
    match look(&gate, &cfg.model).await {
        Seen::Awake(id) => return awake(&gate, purpose, "already_awake", &id),
        Seen::No(status, code) => return answer(&gate, purpose, status, code),
        Seen::Go => {}
    }
    // Last of all, so that only a wake that really starts counts.
    if purpose == ROUND {
        if let Err(left) = cfg.last_round.begin(Instant::now()) {
            let mut response = answer(&gate, purpose, 429, "too_soon");
            let seconds = left.as_secs().saturating_add(1);
            response
                .headers_mut()
                .insert("retry-after", HeaderValue::from(seconds));
            return response;
        }
    }
    let woke = tokio::time::timeout(
        cfg.timeout,
        wake(&gate, &cfg.model, &hold.token, "scheduled-wake"),
    )
    .await;
    drop(hold);
    match woke {
        Ok(Woke::Yes) => awake(&gate, purpose, "woken", &cfg.model),
        Ok(Woke::Refused) => answer(&gate, purpose, 409, "engine_busy"),
        Ok(Woke::Failed) => answer(&gate, purpose, 503, "engine_unavailable"),
        Err(_) => answer(&gate, purpose, 504, "wake_timeout"),
    }
}

pub(crate) enum Woke {
    Yes,
    /// The gate itself did not let it through.
    Refused,
    Failed,
}

/// One tiny request on the model, as the holder of the hold `token`. It writes no text and uses no
/// chat; the engine loads or wakes the model before it answers.
///
/// On an idle engine it gets the slot at once. It does not wait for it: what it would wait for is
/// another model, and that one would be unloaded for it.
pub(crate) async fn wake(gate: &Arc<Gate>, model: &str, token: &str, client: &str) -> Woke {
    let body = serde_json::json!({ "model": model, "content": "a" }).to_string();
    let request = Request::builder()
        .method(Method::POST)
        .uri("/tokenize")
        .header("content-type", "application/json")
        .header("x-noevia-client", client)
        .header("x-noevia-maintenance", token)
        .header("x-noevia-max-wait-ms", "1")
        .body(Body::from(body));
    let Ok(mut request) = request else {
        return Woke::Failed;
    };
    // Strict token mode asks every load for a token; the gate has its own.
    if let Some(Ok(admin)) = gate.cfg.admin_token.as_deref().map(HeaderValue::from_str) {
        request.headers_mut().insert("x-noevia-gate-admin", admin);
    }
    let response = crate::forward::proxy(Arc::clone(gate), request).await;
    if response.headers().contains_key("x-noevia-gate-refusal") {
        return Woke::Refused;
    }
    let ok = response.status().is_success();
    if response.into_body().collect().await.is_ok() && ok {
        Woke::Yes
    } else {
        Woke::Failed
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_claims_file_counts_only_while_it_is_fresh() {
        let path = std::env::temp_dir().join(format!("gate-claims-{}", std::process::id()));
        let now = UNIX_EPOCH + Duration::from_secs(10_000);
        for (text, want) in [
            ("none 10000\n", Some(false)),
            ("open 10000\n", Some(true)),
            ("none 9700", Some(false)),
            ("none 9699", None),
            ("none 10060", Some(false)),
            ("none 10061", None),
            ("maybe 10000", None),
            ("none", None),
            ("none x", None),
            ("", None),
        ] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(gpu_claimed(&path, now), want, "{text:?}");
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(gpu_claimed(&path, now), None);
    }

    #[test]
    fn a_round_wakes_at_most_every_five_minutes() {
        let (clock, start) = (LastRound::default(), Instant::now());
        let at = |s: u64| start + Duration::from_secs(s);
        assert_eq!(clock.begin(at(0)), Ok(()));
        // A copy of the settings has the same clock, and a refusal does not move it.
        assert_eq!(clock.clone().begin(at(1)), Err(Duration::from_secs(299)));
        assert_eq!(clock.begin(at(299)), Err(Duration::from_secs(1)));
        assert_eq!(clock.begin(at(300)), Ok(()));
        assert_eq!(clock.begin(at(301)), Err(Duration::from_secs(299)));
    }

    #[test]
    fn a_body_names_one_known_purpose_and_nothing_else() {
        assert_eq!(
            purpose_of(br#"{"purpose":"sleep-hour"}"#),
            Some("sleep-hour")
        );
        assert_eq!(purpose_of(br#"{"purpose":"round"}"#), Some("round"));
        for bad in [
            "",
            "{}",
            "[]",
            r#""sleep-hour""#,
            r#"{"purpose":"other"}"#,
            r#"{"purpose":"Round"}"#,
            r#"{"purpose":"round","model":"x"}"#,
            r#"{"purpose":1}"#,
            r#"{"purpose":"sleep-hour","model":"x"}"#,
        ] {
            assert_eq!(purpose_of(bad.as_bytes()), None, "{bad}");
        }
    }
}
