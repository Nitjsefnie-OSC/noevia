//! Engine Live: what each model on the llama.cpp router is doing right now.
//!
//! Reading this must not change what it reads. The engine's `/slots` wakes a sleeping model and
//! restarts its idle-sleep timer, so **it is never asked**: not even of a busy model, whose
//! request may end between two reads. `/metrics` does neither. A sleeping model is asked
//! nothing, and `autoload=false` keeps a read from loading a model.
//!
//! What `/metrics` can say: whether a request is being processed (`requests_processing`) and,
//! from counters that move when a reply ends, the speed of replies finished since the previous
//! read. It cannot say whether a running request is still reading its prompt or already writing
//! (those counters only move when a phase ends), so a working model is `busy`, not guessed at.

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

#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub model: String,
    pub state: State,
    /// Generation speed over the replies that finished since the previous read; `None` when none did.
    pub tokens_per_second: Option<f64>,
}

impl Activity {
    fn of(model: &str, state: State) -> Activity {
        Activity {
            model: model.to_owned(),
            state,
            tokens_per_second: None,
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

/// What earlier reads saw: the counters a rate is measured against, and who was listed.
#[derive(Default)]
pub struct Meter {
    totals: Mutex<HashMap<String, Totals>>,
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

/// A loaded model's state from its counters; `None` when they cannot be read.
async fn counters(engine: &Engine, id: &Value, name: &str, meter: &Meter) -> Option<Activity> {
    let query = js::encode_uri_component(Some(id)).ok()?;
    let body = ok_body(engine, format!("/metrics?model={query}&autoload=false")).await?;
    let metrics = parse_metrics(&js::to_string(Some(&body)).ok()?);
    let working = *metrics.get("requests_processing")? > 0.0;
    let totals = metrics
        .get("tokens_predicted_total")
        .zip(metrics.get("tokens_predicted_seconds_total"))
        .map(|(tokens, seconds)| Totals {
            tokens: *tokens,
            seconds: *seconds,
            at: Instant::now(),
        });
    Some(Activity {
        tokens_per_second: meter.rate(name, totals),
        ..Activity::of(name, if working { State::Busy } else { State::Idle })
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
    let models: Vec<(&Value, String, Listed)> = entries
        .iter()
        .filter_map(|entry| {
            let id = field(entry, "id")?;
            let listed = match text(field(field(entry, "status")?, "value")?)?.as_str() {
                "sleeping" => Listed::Sleeping,
                "loading" => Listed::Loading,
                "loaded" => Listed::Loaded,
                _ => return None,
            };
            Some((id, text(id)?, listed))
        })
        .take(MAX_MODELS)
        .collect();
    meter.remember(models.iter().map(|(_, name, _)| name.clone()).collect());
    futures_join(models.iter().map(|(id, name, listed)| async move {
        match listed {
            Listed::Sleeping => return Activity::of(name, State::Idle),
            Listed::Loading => return Activity::of(name, State::Loading),
            Listed::Loaded => {}
        }
        tokio::time::timeout_at(deadline, counters(engine, id, name, meter))
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| Activity::of(name, State::Unknown))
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
}
