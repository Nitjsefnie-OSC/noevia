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
use server_stats::activity::{self, Activity, Meter};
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
    let (readings, activity) = tokio::join!(readings, doing);
    Arc::new(Snapshot {
        measured_at: crate::project_config_routes::iso(identity::now_ms()),
        readings,
        activity,
    })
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
/// the configured label only, never the host's own name.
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
    (merged.unwrap_or_else(|| "engine".into()), name)
}

/// Fill missing GPU `memTotalBytes` from the engine host's already-cached GPU capacities
/// (`inference_budget.cached_gpus()`, read-only — never triggers a probe or model load, #4010).
/// Never fabricates `memUsedBytes`.
fn backfill_gpu_totals(devices: &mut [Value], cached_gpus: Option<&[(String, f64)]>) {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let Some(gpus) = cached_gpus.filter(|g| !g.is_empty()) else {
        return;
    };
    let mut gpu_idx = 0usize;
    for dev in devices.iter_mut() {
        let Some(obj) = dev.as_object_mut() else {
            continue;
        };
        if obj.get("kind").and_then(Value::as_str) != Some("gpu") {
            continue;
        }
        let idx = gpu_idx;
        gpu_idx += 1;
        if !obj.get("memTotalBytes").is_none_or(Value::is_null) {
            continue;
        }
        let dev_id = obj.get("id").and_then(Value::as_str).unwrap_or_default();
        let matched = gpus
            .iter()
            .find(|(gid, _)| gid == dev_id)
            .or_else(|| gpus.get(idx));
        if let Some((_, gib)) = matched.filter(|(_, g)| g.is_finite() && *g > 0.0) {
            let bytes = (*gib * GIB).round();
            if bytes.is_finite() && bytes > 0.0 && bytes < 9.0e15 {
                obj.insert("memTotalBytes".into(), json!(bytes as u64));
            }
        }
    }
}

fn view(
    snapshot: &Snapshot,
    id: &str,
    name: &str,
    admin: bool,
    cached_gpus: Option<&[(String, f64)]>,
) -> Value {
    let readings = snapshot.readings.as_ref();
    let mut devices: Vec<Value> = readings
        .and_then(|r| match r.get("devices") {
            JValue::Arr(devices) => Some(devices),
            _ => None,
        })
        .into_iter()
        .flatten()
        .take(MAX_DEVICES)
        .filter_map(|d| device(d, admin))
        .collect();
    backfill_gpu_totals(&mut devices, cached_gpus);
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
            json!({
                "model": a.model,
                "machineId": id,
                "state": a.state.as_str(),
                "tokensPerSecond": a.tokens_per_second,
            })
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
    if app.identity.authenticator().is_some() && !server_auth::request::could_authenticate(&creds) {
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
    let cached_gpus = app
        .config
        .inference_budget
        .as_ref()
        .and_then(|(_, r)| r.cached_gpus());
    reply::json(
        StatusCode::OK,
        &view(&shared, &id, &name, admin, cached_gpus.as_deref()),
        true,
    )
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

    #[test]
    fn backfill_gpu_totals_fills_missing_total_without_inventing_used_4010() {
        let snap = Snapshot {
            measured_at: "2026-12-17T00:00:00Z".into(),
            readings: js_json::wtf16::parse(
                r#"{"windowMs":500,"devices":[
                    {"id":"gpu0","kind":"gpu","inference":true,"utilPct":48,"memUsedBytes":null,"memTotalBytes":null},
                    {"id":"gpu1","kind":"gpu","inference":true,"utilPct":36,"memUsedBytes":null,"memTotalBytes":25769803776}
                ]}"#,
            )
            .ok(),
            activity: Vec::new(),
        };
        let cached = vec![("card0".to_owned(), 16.0), ("card1".to_owned(), 16.0)];
        let out = view(&snap, "engine", "Engine", true, Some(&cached));
        let devs = out["machines"][0]["devices"].as_array().unwrap();
        assert_eq!(devs[0]["memUsedBytes"], Value::Null);
        assert_eq!(devs[0]["memTotalBytes"], json!(16u64 * 1024 * 1024 * 1024));
        // Already-reported memTotalBytes is preserved untouched.
        assert_eq!(devs[1]["memTotalBytes"], json!(25769803776u64));
    }
}
