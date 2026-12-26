//! `GET /api/engine/devices` (Engine Live): the engine machine's GPU, CPU and memory readings and
//! what its models are doing, for the Engine area's live view.
//!
//! Signed-in accounts only, and 404 while the `engineView` switch is off. Administrators get every
//! reading; members get which devices there are and their memory, not load, heat, power or clock.
//!
//! The readings come from the model manager on the engine machine (`GET /api/v1/devices`), the
//! activity from the engine's own counters (server-stats `activity`, which does not wake or keep
//! awake a model). A value neither reports is `null`; nothing is estimated. Only the fields named
//! here are passed on, and a device is never named by its maker or the host by its address.
//!
//! Administrators also get each slot of a loaded model: how much of its context is in use, and how
//! many drafted tokens it kept over its last replies. Those come from the engine's log, which the model
//! manager reads (`GET /api/v1/engine-slots`); a model manager without it leaves `slots` out.
//!
//! Every open page shares one read for a second.

use crate::inference_machines::{engine_label, HostIdentity};
use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use js_json::JValue;
use serde_json::{json, Map, Value};
use server_stats::activity::{self, Activity, Meter, Process};
use server_stats::SharedRead;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

pub const PATH: &str = "/api/engine/devices";
const TTL: Duration = Duration::from_secs(1);
/// The longest an answer waits for the model manager (its first reading takes a quarter second).
const READINGS_TIMEOUT: Duration = Duration::from_millis(2500);
const GATE_PERMITS: usize = 32;
const MAX_DEVICES: usize = 32;
/// The numbers a device may carry.
const GAUGES: [&str; 4] = ["utilPct", "tempC", "powerW", "clockMhz"];
/// The numbers a slot may carry.
const SLOT: [&str; 5] = [
    "contextUsed",
    "contextSize",
    "draftAccepted",
    "draftGenerated",
    "draftReplies",
];
const MAX_SLOTS: u32 = 64;
const MEMORY: [&str; 2] = ["memUsedBytes", "memTotalBytes"];

pub struct Live {
    read: SharedRead<Arc<Snapshot>>,
    meter: Arc<Meter>,
    gate: Arc<Semaphore>,
}

impl Default for Live {
    fn default() -> Self {
        Live {
            read: SharedRead::new(TTL),
            meter: Arc::default(),
            gate: Arc::new(Semaphore::new(GATE_PERMITS)),
        }
    }
}

struct Snapshot {
    measured_at: String,
    /// The model manager's answer; `None`: the engine machine has nothing that reports devices.
    readings: Option<JValue>,
    /// The model manager's `engine-slots` answer.
    slots: Option<JValue>,
    activity: Vec<Activity>,
}

async fn snapshot(
    loader: crate::model_manager_scan::Loader,
    engine: Option<Arc<server_stats::Engine>>,
    meter: Arc<Meter>,
) -> Arc<Snapshot> {
    let readings = async {
        tokio::time::timeout(READINGS_TIMEOUT, loader.devices())
            .await
            .ok()
            .flatten()
    };
    let doing = async {
        match &engine {
            Some(engine) => activity::read(engine, &meter).await,
            None => Vec::new(),
        }
    };
    let (readings, slots, activity) = tokio::join!(readings, loader.engine_slots(), doing);
    Arc::new(Snapshot {
        measured_at: crate::project_config_routes::iso(identity::now_ms()),
        readings,
        slots,
        activity,
    })
}

/// The slots of the engine process that serves one model. `None`: the engine's log says nothing about
/// that process, or two engines on the same port make it unclear which one is meant. Also answers
/// whether the slots draw on one shared context.
fn slots(answer: &JValue, process: Process) -> Option<(Vec<Value>, bool)> {
    let JValue::Arr(engines) = answer.get("engines") else {
        return None;
    };
    let mut on_port = engines
        .iter()
        .filter(|e| e.get("port").as_num() == Some(f64::from(process.port)));
    let engine = on_port.next().filter(|_| on_port.next().is_none())?;
    let JValue::Arr(rows) = engine.get("slots") else {
        return None;
    };
    let row = |id: u32| {
        rows.iter()
            .find(|r| r.get("id").as_num() == Some(f64::from(id)))
    };
    // Every slot the engine has, also one nothing is known about yet.
    let count = process.slots.unwrap_or(MAX_SLOTS).min(MAX_SLOTS);
    let known = (0..count).filter(|id| process.slots.is_some() || row(*id).is_some());
    let missing = JValue::Undefined;
    let shared =
        process.shared_context.is_some() || engine.get("sharedContext").as_bool() == Some(true);
    let slots = known
        .map(|id| {
            let raw = row(id).unwrap_or(&missing);
            let mut out = Map::new();
            out.insert("id".into(), id.into());
            out.insert("working".into(), json!(raw.get("working").as_bool()));
            for field in SLOT {
                out.insert(field.into(), number(raw.get(field)));
            }
            if let (Some(shared), Some(Value::Null)) =
                (process.shared_context, out.get("contextSize"))
            {
                out.insert("contextSize".into(), shared.into());
            }
            Value::Object(out)
        })
        .collect();
    Some((slots, shared))
}

fn number(value: &JValue) -> Value {
    match value.as_num().filter(|n| n.is_finite() && *n >= 0.0) {
        // Whole numbers stay whole (byte counts, clock).
        Some(n) if n.fract() == 0.0 && n < 9.0e15 => json!(n as u64),
        Some(n) => json!(n),
        None => Value::Null,
    }
}

/// One device with only the contract's fields; `None` for an id or kind it does not have.
fn device(raw: &JValue, admin: bool) -> Option<Value> {
    let id = raw.get("id").as_str()?;
    let known_id = matches!(id, "cpu" | "ram")
        || id.strip_prefix("gpu").is_some_and(|n| {
            !n.is_empty() && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit())
        });
    let kind = raw.get("kind").as_str()?;
    if !known_id || !matches!(kind, "gpu" | "igpu" | "cpu" | "ram") {
        return None;
    }
    let mut out = Map::new();
    out.insert("id".into(), id.into());
    out.insert("kind".into(), kind.into());
    out.insert("name".into(), Value::Null);
    for field in MEMORY {
        out.insert(field.into(), number(raw.get(field)));
    }
    out.insert("inference".into(), json!(raw.get("inference").as_bool()));
    if raw.get("sharesMemoryWith").as_str() == Some("ram") {
        out.insert("sharesMemoryWith".into(), "ram".into());
    }
    if admin {
        for field in GAUGES {
            out.insert(field.into(), number(raw.get(field)));
        }
        if raw.get("powerScope").as_str() == Some("package") {
            out.insert("powerScope".into(), "package".into());
        }
    }
    Some(Value::Object(out))
}

/// The engine machine's id and label, as the inference machine settings show them. Members get
/// the configured label only, never the host's own name, and an added machine by the id
/// `/api/ai/machines` shows them.
async fn machine(app: &Arc<App>, admin: bool) -> (String, String) {
    let state = crate::machine_service::read(app)
        .await
        .unwrap_or(Value::Null);
    let env = |key: &str| {
        app.config
            .host_identity_env
            .get(key)
            .or_else(|| std::env::var(key).ok())
    };
    if !HostIdentity::env_configured(&env, &state) {
        return ("local".into(), "engine".into());
    }
    let host = HostIdentity::from_env(&env, None, std::collections::HashMap::new());
    let merged = host.merged_added_machine_id(&state);
    let reported = match (admin, &merged) {
        (true, None) => crate::machine_probes_native::loader_hostname(app).await,
        _ => None,
    };
    let name = reported
        .or_else(|| engine_label(&state, &host))
        .unwrap_or_else(|| "engine".into());
    let id = match merged {
        Some(id) if !admin => shown_id(app, id).await,
        Some(id) => id,
        None => "engine".into(),
    };
    (id, name)
}

/// `id` as members see it; the built-in name if that cannot be worked out.
async fn shown_id(app: &Arc<App>, id: String) -> String {
    use crate::ai_machines_routes::{public_machine_id, IdKey};
    let dir = app.config.data_dir.clone();
    let shown = tokio::task::spawn_blocking(move || {
        let keys = dir
            .as_deref()
            .and_then(crate::provider_deployment::load_keys);
        public_machine_id(&id, &IdKey::of(keys.as_ref()))
    });
    shown.await.unwrap_or_else(|_| "engine".into())
}

fn view(snapshot: &Snapshot, id: &str, name: &str, admin: bool) -> Value {
    let readings = snapshot.readings.as_ref();
    let devices: Vec<Value> = readings
        .and_then(|r| match r.get("devices") {
            JValue::Arr(devices) => Some(devices),
            _ => None,
        })
        .into_iter()
        .flatten()
        .take(MAX_DEVICES)
        .filter_map(|d| device(d, admin))
        .collect();
    let measured = readings.is_some();
    let reason: Value = match readings.and_then(|r| r.get("reason").as_str()) {
        _ if !measured => "noExporter".into(),
        Some("unsupportedDriver") => "unsupportedDriver".into(),
        _ => Value::Null,
    };
    let window = readings.map_or(Value::Null, |r| number(r.get("windowMs")));
    let activity: Vec<Value> = snapshot
        .activity
        .iter()
        .map(|a| {
            let mut row = Map::new();
            row.insert("model".into(), a.model.clone().into());
            row.insert("machineId".into(), id.into());
            row.insert("state".into(), a.state.as_str().into());
            row.insert("tokensPerSecond".into(), json!(a.tokens_per_second));
            if let Some(phase) = a.phase {
                row.insert("phase".into(), phase.as_str().into());
            }
            let known = a.process.filter(|_| admin).zip(snapshot.slots.as_ref());
            if let Some((slots, shared)) = known.and_then(|(p, answer)| slots(answer, p)) {
                row.insert("slots".into(), slots.into());
                row.insert("sharedContext".into(), shared.into());
            }
            Value::Object(row)
        })
        .collect();
    json!({
        "measuredAt": snapshot.measured_at,
        "machines": [{
            "machineId": id,
            "name": name,
            "kind": "engine",
            "source": if measured { "agent" } else { "none" },
            "reason": reason,
            "windowMs": window,
            "devices": devices,
        }],
        "activity": activity,
    })
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let allow_old = app
        .identity
        .authenticator()
        .is_none_or(|a| a.config().old_cookie_names);
    if app.identity.authenticator().is_some()
        && !server_auth::request::could_authenticate_with(&creds, allow_old)
    {
        return identity::Rejection::Refused(server_auth::Refusal::Unauthorized).into_response();
    }
    let Ok(permit) = Arc::clone(&app.engine_live.gate).try_acquire_owned() else {
        return reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The live view is busy. Try again shortly.",
            true,
        );
    };
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gated = tokio::task::spawn_blocking(move || {
        let _p = permit;
        layer.gate_blocking(&creds, &path, now)
    })
    .await;
    let account = match gated {
        Ok(Ok(account)) => account,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if !crate::code_routes::feature(app, server_features::Feature::EngineView) {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    }
    if parts.method != Method::GET {
        return reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true);
    }
    let admin = account.user.role == server_auth::Role::Admin;
    let loader = app.config.model_manager_scan.clone();
    let engine = app.config.rust_stats.clone();
    let meter = Arc::clone(&app.engine_live.meter);
    let Some(shared) = app
        .engine_live
        .read
        .get(move || snapshot(loader, engine, meter))
        .await
    else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true);
    };
    let (id, name) = machine(app, admin).await;
    reply::json(StatusCode::OK, &view(&shared, &id, &name, admin), true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test(start_paused = true)]
    async fn one_read_is_shared_for_a_second() {
        let live = Live::default();
        let loads = Arc::new(AtomicUsize::new(0));
        let read = || async {
            let loads = Arc::clone(&loads);
            let shared = live.read.get(move || async move {
                let n = loads.fetch_add(1, Ordering::SeqCst) + 1;
                Arc::new(Snapshot {
                    measured_at: n.to_string(),
                    readings: None,
                    slots: None,
                    activity: Vec::new(),
                })
            });
            shared.await.unwrap().measured_at.clone()
        };
        assert_eq!(read().await, "1");
        tokio::time::advance(Duration::from_millis(999)).await;
        assert_eq!(read().await, "1");
        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(read().await, "2");
    }
}
