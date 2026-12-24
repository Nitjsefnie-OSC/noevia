//! Engine Live: what each model on the llama.cpp router is doing right now.
//!
//! Reading this must not change what it reads. The engine's `/slots` wakes a sleeping model and
//! restarts its idle-sleep timer, so **it is never asked**: not even of a busy model, whose
//! request may end between two reads. `/metrics` does neither. A sleeping model is asked
//! nothing, and `autoload=false` keeps a read from loading a model.
//!
//! What `/metrics` can say: newer engines (sbstndalton/noevia#3621) publish timer-neutral
//! `requests_prompt`, `requests_generating`, `tokens_predicted_live_total` and
//! `predicted_tokens_seconds_live`, so a working model reports phase `prompt` or `generating` and a
//! live generation speed. Older engines only publish `requests_processing` and end-of-reply
//! counters, so they still fall back cleanly to `busy` (no phase) and finished-reply speed.

use crate::compose::Read;
use crate::engine::{futures_join, Engine, Kind};
use crate::js;
use crate::metrics::parse_metrics;
use prompt_framing::json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The whole read, every model together.
pub const TOTAL: Duration = Duration::from_millis(2000);
const MAX_MODELS: usize = 8;
/// A token count older than this is not subtracted from.
const FRESH: Duration = Duration::from_secs(5);
/// How long the models of the last listing are still named when the router stops listing.
const REMEMBER: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Busy,
    /// The engine reports the model is still loading; asked nothing more about it (#3619).
    Loading,
    /// The read failed or ran out of time. Never reported as idle.
    Unknown,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Busy => "busy",
            State::Loading => "loading",
            State::Unknown => "unknown",
        }
    }
}

/// Active request phase reported by live `/metrics` (`requests_prompt` / `requests_generating`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Prompt,
    Generating,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Prompt => "prompt",
            Phase::Generating => "generating",
        }
    }
}

/// The engine process that serves a loaded model, as the router started it: what is needed to find
/// its slots in the engine's log (`engine_devices_routes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Process {
    pub port: u16,
    /// `--parallel`: how many slots it has.
    pub slots: Option<u32>,
    /// `--ctx-size`, when `--kv-unified` lets every slot use all of it.
    pub shared_context: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub model: String,
    pub state: State,
    /// Live request phase when published by `/metrics`; `None` when idle, loading, unknown, or on
    /// legacy engines that omit `requests_prompt` / `requests_generating`.
    pub phase: Option<Phase>,
    /// Live generation speed (`predicted_tokens_seconds_live` when > 0, or delta of
    /// `tokens_predicted_live_total` while generating), falling back to the speed of replies that
    /// finished since the previous read; `None` when unavailable.
    pub tokens_per_second: Option<f64>,
    /// `None` for a model that is not loaded, or when the router does not say how it was started.
    pub process: Option<Process>,
}

impl Activity {
    fn of(model: &str, state: State) -> Activity {
        Activity {
            model: model.to_owned(),
            state,
            phase: None,
            tokens_per_second: None,
            process: None,
        }
    }
}

/// `tokens_predicted_total` and `tokens_predicted_seconds_total` of one read.
#[derive(Clone, Copy)]
struct Totals {
    tokens: f64,
    seconds: f64,
    at: Instant,
}

/// `tokens_predicted_live_total` of one read.
#[derive(Clone, Copy)]
struct LiveTotal {
    tokens: f64,
    at: Instant,
}

/// What earlier reads saw: the counters a rate is measured against, and who was listed.
#[derive(Default)]
pub struct Meter {
    totals: Mutex<HashMap<String, Totals>>,
    live_totals: Mutex<HashMap<String, LiveTotal>>,
    listed: Mutex<Option<(Instant, Vec<String>)>>,
}

impl Meter {
    fn rate(&self, model: &str, now: Option<Totals>) -> Option<f64> {
        let mut totals = self.totals.lock().unwrap_or_else(PoisonError::into_inner);
        let before = match now {
            Some(now) => totals.insert(model.to_owned(), now),
            None => totals.remove(model),
        };
        let (before, now) = (before?, now?);
        let tokens = now.tokens - before.tokens;
        let seconds = now.seconds - before.seconds;
        (now.at.saturating_duration_since(before.at) < FRESH && tokens > 0.0 && seconds > 0.0)
            .then(|| (tokens / seconds * 10.0).round() / 10.0)
    }

    fn live_rate(&self, model: &str, now: Option<LiveTotal>) -> Option<f64> {
        let mut live = self
            .live_totals
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let before = match now {
            Some(now) => live.insert(model.to_owned(), now),
            None => live.remove(model),
        };
        let (before, now) = (before?, now?);
        let dt = now.at.saturating_duration_since(before.at);
        let tokens = now.tokens - before.tokens;
        let seconds = dt.as_secs_f64();
        (dt < FRESH && tokens > 0.0 && seconds > 0.0)
            .then(|| (tokens / seconds * 10.0).round() / 10.0)
    }

    fn remember(&self, models: Vec<String>) {
        *self.listed.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((Instant::now(), models));
    }

    /// The last listed models, as `unknown`.
    fn unknown(&self) -> Vec<Activity> {
        let listed = self.listed.lock().unwrap_or_else(PoisonError::into_inner);
        listed
            .iter()
            .filter(|(at, _)| at.elapsed() < REMEMBER)
            .flat_map(|(_, models)| models)
            .map(|model| Activity::of(model, State::Unknown))
            .collect()
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Obj(entries) => entries
            .iter()
            .find(|(k, _)| k.iter().copied().eq(key.encode_utf16()))
            .map(|(_, v)| v),
        _ => None,
    }
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::Str(units) => Some(String::from_utf16_lossy(units)),
        _ => None,
    }
}

async fn ok_body(engine: &Engine, path: String) -> Option<Value> {
    match engine.fetch(path, TOTAL).await {
        Read::Done { ok: true, body } => Some(body),
        _ => None,
    }
}

/// Compute a loaded model's [`Activity`] from parsed Prometheus `/metrics` values at `at`.
/// Returns `None` when no state metric (`requests_processing`, `requests_prompt`, or
/// `requests_generating`) is present.
pub fn from_metrics(
    name: &str,
    metrics: &HashMap<String, f64>,
    meter: &Meter,
    at: Instant,
) -> Option<Activity> {
    let finite_nonneg = |key: &str| {
        metrics
            .get(key)
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.0)
    };
    let req_processing = finite_nonneg("requests_processing");
    let req_prompt = finite_nonneg("requests_prompt");
    let req_generating = finite_nonneg("requests_generating");

    let (state, phase) = if req_generating.is_some_and(|n| n > 0.0) {
        (State::Busy, Some(Phase::Generating))
    } else if req_prompt.is_some_and(|n| n > 0.0) {
        (State::Busy, Some(Phase::Prompt))
    } else if req_processing.is_some_and(|n| n > 0.0) {
        (State::Busy, None)
    } else if req_processing.is_some() || req_prompt.is_some() || req_generating.is_some() {
        (State::Idle, None)
    } else {
        return None;
    };

    let totals = finite_nonneg("tokens_predicted_total")
        .zip(finite_nonneg("tokens_predicted_seconds_total"))
        .map(|(tokens, seconds)| Totals {
            tokens,
            seconds,
            at,
        });
    let live_tokens =
        finite_nonneg("tokens_predicted_live_total").map(|tokens| LiveTotal { tokens, at });
    let live_tps = finite_nonneg("predicted_tokens_seconds_live").filter(|v| *v > 0.0);

    let finished_rate = meter.rate(name, totals);
    let live_delta_rate = meter.live_rate(name, live_tokens);
    let tokens_per_second = if state == State::Idle {
        finished_rate
    } else {
        live_tps
            .or(if phase == Some(Phase::Generating) {
                live_delta_rate
            } else {
                None
            })
            .or(finished_rate)
    };

    Some(Activity {
        model: name.to_owned(),
        state,
        phase,
        tokens_per_second,
        process: None,
    })
}

/// A loaded model's state from its counters; `None` when they cannot be read.
async fn counters(engine: &Engine, id: &Value, name: &str, meter: &Meter) -> Option<Activity> {
    let query = js::encode_uri_component(Some(id)).ok()?;
    let body = ok_body(engine, format!("/metrics?model={query}&autoload=false")).await?;
    let metrics = parse_metrics(&js::to_string(Some(&body)).ok()?);
    from_metrics(name, &metrics, meter, Instant::now())
}

/// The arguments the router started a model with (`status.args`).
fn process_of(entry: &Value) -> Option<Process> {
    let Some(Value::Arr(args)) = field(field(entry, "status")?, "args") else {
        return None;
    };
    let args: Vec<String> = args.iter().map(|a| text(a).unwrap_or_default()).collect();
    // The last one counts, as it does for the engine.
    let value = |flag: &str| {
        let at = args.iter().rposition(|a| a == flag)?;
        args.get(at + 1)
    };
    Some(Process {
        port: value("--port")?.parse().ok()?,
        slots: value("--parallel").and_then(|n| n.parse().ok()),
        shared_context: args
            .iter()
            .any(|a| a == "--kv-unified")
            .then(|| value("--ctx-size")?.parse().ok())
            .flatten(),
    })
}

#[derive(Clone, Copy)]
enum Listed {
    Sleeping,
    Loading,
    Loaded,
}

/// Every loaded, loading, or sleeping model's state, within [`TOTAL`]. A loading or sleeping model
/// is reported without asking the engine for counters; a loaded model whose read fails stays, as
/// `unknown`; so do the last listed ones when the router stops listing. Empty for engines other
/// than the llama.cpp router.
pub async fn read(engine: &Engine, meter: &Meter) -> Vec<Activity> {
    if engine.kind() != Kind::LlamaCpp {
        return Vec::new();
    }
    let deadline = tokio::time::Instant::now() + TOTAL;
    let listing = tokio::time::timeout_at(deadline, ok_body(engine, "/models".into()))
        .await
        .ok()
        .flatten();
    let Some(Value::Arr(entries)) = listing.as_ref().and_then(|l| field(l, "data")) else {
        return meter.unknown();
    };
    let models: Vec<(&Value, String, Listed, Option<Process>)> = entries
        .iter()
        .filter_map(|entry| {
            let id = field(entry, "id")?;
            let listed = match text(field(field(entry, "status")?, "value")?)?.as_str() {
                "sleeping" => Listed::Sleeping,
                "loading" => Listed::Loading,
                "loaded" => Listed::Loaded,
                _ => return None,
            };
            Some((id, text(id)?, listed, process_of(entry)))
        })
        .take(MAX_MODELS)
        .collect();
    meter.remember(models.iter().map(|(_, name, ..)| name.clone()).collect());
    futures_join(models.iter().map(|(id, name, listed, process)| async move {
        match listed {
            Listed::Sleeping => return Activity::of(name, State::Idle),
            Listed::Loading => return Activity::of(name, State::Loading),
            Listed::Loaded => {}
        }
        let activity = tokio::time::timeout_at(deadline, counters(engine, id, name, meter))
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| Activity::of(name, State::Unknown));
        Activity {
            process: *process,
            ..activity
        }
    }))
    .await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_is_only_measured_between_fresh_counts_that_moved() {
        let meter = Meter::default();
        let t0 = Instant::now();
        let at = |tokens, seconds, after| {
            Some(Totals {
                tokens,
                seconds,
                at: t0 + Duration::from_secs(after),
            })
        };
        assert_eq!(meter.rate("qa", at(100.0, 10.0, 0)), None);
        assert_eq!(meter.rate("qa", at(150.0, 12.0, 2)), Some(25.0));
        // Nothing finished.
        assert_eq!(meter.rate("qa", at(150.0, 12.0, 3)), None);
        // Too long since the previous read.
        assert_eq!(meter.rate("qa", at(200.0, 14.0, 9)), None);
        // The counters restarted with the model.
        assert_eq!(meter.rate("qa", at(10.0, 1.0, 10)), None);
        assert_eq!(meter.rate("qa", None), None);
        assert_eq!(meter.rate("qa", at(60.0, 3.0, 11)), None);
    }

    fn map(pairs: &[(&str, f64)]) -> HashMap<String, f64> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    #[test]
    fn live_phase_and_speed_follow_new_metrics_with_legacy_fallback() {
        let meter = Meter::default();
        let t0 = Instant::now();

        // Live prompt phase
        let prompt = from_metrics(
            "m",
            &map(&[
                ("requests_processing", 1.0),
                ("requests_prompt", 1.0),
                ("requests_generating", 0.0),
                ("predicted_tokens_seconds_live", 0.0),
            ]),
            &meter,
            t0,
        )
        .unwrap();
        assert_eq!(prompt.state, State::Busy);
        assert_eq!(prompt.phase, Some(Phase::Prompt));
        assert_eq!(prompt.tokens_per_second, None);

        // Live generating phase with explicit gauge
        let gen = from_metrics(
            "m",
            &map(&[
                ("requests_processing", 1.0),
                ("requests_prompt", 0.0),
                ("requests_generating", 1.0),
                ("predicted_tokens_seconds_live", 42.5),
                ("tokens_predicted_live_total", 10.0),
            ]),
            &meter,
            t0 + Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(gen.state, State::Busy);
        assert_eq!(gen.phase, Some(Phase::Generating));
        assert_eq!(gen.tokens_per_second, Some(42.5));

        // Mixed prompt + generating reports generating
        let mixed = from_metrics(
            "m",
            &map(&[
                ("requests_processing", 2.0),
                ("requests_prompt", 1.0),
                ("requests_generating", 1.0),
                ("predicted_tokens_seconds_live", 88.25),
            ]),
            &meter,
            t0 + Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(mixed.state, State::Busy);
        assert_eq!(mixed.phase, Some(Phase::Generating));
        assert_eq!(mixed.tokens_per_second, Some(88.25));

        // Idle with live gauges at 0 (even if stale non-zero gauge were sent, idle suppresses live tps)
        let idle = from_metrics(
            "m",
            &map(&[
                ("requests_processing", 0.0),
                ("requests_prompt", 0.0),
                ("requests_generating", 0.0),
                ("predicted_tokens_seconds_live", 0.0),
            ]),
            &meter,
            t0 + Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(idle.state, State::Idle);
        assert_eq!(idle.phase, None);
        assert_eq!(idle.tokens_per_second, None);

        let idle_stale_gauge = from_metrics(
            "m",
            &map(&[
                ("requests_processing", 0.0),
                ("requests_prompt", 0.0),
                ("requests_generating", 0.0),
                ("predicted_tokens_seconds_live", 19.0),
            ]),
            &meter,
            t0 + Duration::from_secs(4),
        )
        .unwrap();
        assert_eq!(idle_stale_gauge.state, State::Idle);
        assert_eq!(idle_stale_gauge.tokens_per_second, None);

        // Legacy engine omitting the 4 new metrics
        let legacy_busy =
            from_metrics("old", &map(&[("requests_processing", 1.0)]), &meter, t0).unwrap();
        assert_eq!(legacy_busy.state, State::Busy);
        assert_eq!(legacy_busy.phase, None);
        assert_eq!(legacy_busy.tokens_per_second, None);

        let legacy_idle =
            from_metrics("old", &map(&[("requests_processing", 0.0)]), &meter, t0).unwrap();
        assert_eq!(legacy_idle.state, State::Idle);
        assert_eq!(legacy_idle.phase, None);

        // Missing all state metrics returns None (caller reports Unknown)
        assert_eq!(
            from_metrics(
                "none",
                &map(&[("predicted_tokens_seconds_live", 10.0)]),
                &meter,
                t0
            ),
            None
        );
    }

    #[test]
    fn live_token_delta_and_bad_value_sanitization() {
        let meter = Meter::default();
        let t0 = Instant::now();

        // First sample seeds live counter; gauge is 0 so speed is None
        let first = from_metrics(
            "d",
            &map(&[
                ("requests_prompt", 0.0),
                ("requests_generating", 1.0),
                ("tokens_predicted_live_total", 100.0),
                ("predicted_tokens_seconds_live", 0.0),
            ]),
            &meter,
            t0,
        )
        .unwrap();
        assert_eq!(first.phase, Some(Phase::Generating));
        assert_eq!(first.tokens_per_second, None);

        // Second sample 2 s later with +50 live tokens and NaN gauge -> falls back to delta (25.0)
        let second = from_metrics(
            "d",
            &map(&[
                ("requests_prompt", 0.0),
                ("requests_generating", 1.0),
                ("tokens_predicted_live_total", 150.0),
                ("predicted_tokens_seconds_live", f64::NAN),
            ]),
            &meter,
            t0 + Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(second.tokens_per_second, Some(25.0));

        // Infinity and negative values are ignored
        let third = from_metrics(
            "d",
            &map(&[
                ("requests_prompt", 0.0),
                ("requests_generating", 1.0),
                ("tokens_predicted_live_total", 150.0),
                ("predicted_tokens_seconds_live", f64::INFINITY),
            ]),
            &meter,
            t0 + Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(third.tokens_per_second, None);

        let neg = from_metrics(
            "d",
            &map(&[
                ("requests_prompt", -1.0),
                ("requests_generating", f64::NAN),
                ("requests_processing", 1.0),
                ("predicted_tokens_seconds_live", -5.0),
            ]),
            &meter,
            t0 + Duration::from_secs(4),
        )
        .unwrap();
        assert_eq!(neg.state, State::Busy);
        assert_eq!(neg.phase, None);
        assert_eq!(neg.tokens_per_second, None);

        // Counter reset (lower live total) yields None rather than negative speed
        let reset = from_metrics(
            "d",
            &map(&[
                ("requests_generating", 1.0),
                ("tokens_predicted_live_total", 5.0),
                ("predicted_tokens_seconds_live", 0.0),
            ]),
            &meter,
            t0 + Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(reset.tokens_per_second, None);

        // Stale delta (>= FRESH) is ignored
        let stale = from_metrics(
            "d",
            &map(&[
                ("requests_generating", 1.0),
                ("tokens_predicted_live_total", 100.0),
                ("predicted_tokens_seconds_live", 0.0),
            ]),
            &meter,
            t0 + Duration::from_secs(12),
        )
        .unwrap();
        assert_eq!(stale.tokens_per_second, None);
    }
}
