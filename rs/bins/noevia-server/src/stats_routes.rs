//! Native `GET /api/stats` (M6, sbstndalton/noevia#1650): the engine statistics every open page
//! polls (crates/server-stats). Node's session gate first (signed out 401; any signed-in member or
//! admin is answered, as in Node), then the shared answer: concurrent polls share one engine read,
//! and it is kept for 2 s after it lands (routes/models.cjs `statsRead`). Only GET is owned
//! (routes.toml); every other method, a trailing-slash path and every request without
//! NOEVIA_RUST_AUTH=1 go to Node (its old switch NOEVIA_RUST_STATS is retired, #1071).
//!
//! A write Node would let through to its model routes (any method but GET/HEAD under
//! `/api/models`, `/api/model-manager`, `/api/auto-roles`, past the session and CSRF gate) drops
//! the shared answer before it is proxied, as Node's handler drops its own before the write runs;
//! a request the gate refuses drops nothing, so a signed-out client cannot force engine reads.
//! Those gate reads are bounded too ([`INVALIDATION_PERMITS`]); past the bound the drop is skipped,
//! which costs at most one answer up to [`STATS_TTL`] old, never an engine read.
//!
//! A request with no credential at all (no `cowork_session` cookie, no Authorization header) gets
//! Node's 401 before it takes a gate permit, so signed-out polls can neither see 503 nor use up the
//! permits signed-in polls need.
//!
//! HEAD stays Node's on purpose (sbstndalton/noevia#1654): nothing in the app sends it, Node's gate
//! refuses it signed out, and owning it would add a second contract for no caller.
//!
//! The engine address is configuration (config.rs); nothing from the request reaches it.
//!
//! Host figures (sbstndalton/noevia#3417): the llama.cpp router reports no CPU, GPU or memory use,
//! so for that kind `cpuPercent`, `gpuPercent`, `vramGb` and `memoryGb` come from the model
//! manager's backend sampler (`MODEL_LOADER_URL` `GET /api/v1/backends`, the read the budget watch
//! already makes), restricted to the main engine containers ([`host_from_backends`]). That read is
//! bounded ([`HOST_TIMEOUT`]) and shared for [`HOST_TTL`], so the polls of every open page cost the
//! model manager one read per [`HOST_TTL`]; without a model manager, or when it does not answer in
//! time, the four fields are `null` as before.
use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use js_json::JValue;
use server_stats::compose::{GpuVram, Host};
use server_stats::{Engine, Reply, SharedRead, STATS_TTL};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// How long one model manager reading of the host figures is shared.
pub const HOST_TTL: Duration = Duration::from_secs(10);
/// The longest an answer waits for the host figures (the engine read runs alongside).
pub const HOST_TIMEOUT: Duration = Duration::from_millis(1500);

const ROUTE: &str = "/api/stats";

/// Identity checks (blocking SQLite reads) in flight at once; a poll past that is refused with
/// 503 rather than queued (every open page polls every 2-3 s and simply asks again).
const GATE_PERMITS: usize = 32;

/// Gate reads in flight at once for model and role writes (see the module documentation).
pub const INVALIDATION_PERMITS: usize = 4;

pub struct StatsLayer {
    engine: Arc<Engine>,
    read: SharedRead<Arc<Reply>>,
    gate: Arc<Semaphore>,
    invalidation_gate: Arc<Semaphore>,
    /// How many times the shared answer was dropped (tests read it through [`Self::drops`]).
    drops: std::sync::atomic::AtomicU64,
    /// Where the llama.cpp kind's host figures come from (sbstndalton/noevia#3417).
    host: Option<Arc<HostSource>>,
}

/// The model manager and which of its backends are the main engine.
struct HostSource {
    loader: crate::model_manager_scan::Loader,
    containers: Vec<String>,
    read: SharedRead<Host>,
}

impl HostSource {
    async fn read(self: Arc<Self>) -> Host {
        let me = Arc::clone(&self);
        self.read
            .get(move || async move {
                let deadline = tokio::time::Instant::now() + HOST_TIMEOUT;
                let mut host = match tokio::time::timeout_at(deadline, me.loader.backends()).await {
                    Ok(Some(backends)) => host_from_backends(&backends, &me.containers),
                    Ok(None) => Host::default(),
                    // Skip the devices fallback when backends() timed out so a slow/down model
                    // manager never doubles the worst-case /api/stats stall.
                    Err(_) => return Host::default(),
                };
                // Backends only sample AMD sysfs cards; fall back to /api/v1/devices (which reads
                // Intel xe GPUs, CPU and RAM) within the same shared HOST_TIMEOUT deadline
                // whenever GPU, VRAM or CPU figures are still missing.
                if (host.gpu_percent.is_none()
                    || host.vram_gb.is_none()
                    || host.vram_total_gb.is_none()
                    || host.gpus.is_empty()
                    || host.cpu_percent.is_none())
                    && tokio::time::Instant::now() < deadline
                {
                    if let Ok(Some(devices)) =
                        tokio::time::timeout_at(deadline, me.loader.devices()).await
                    {
                        host = merge_host(host, host_from_devices(&devices));
                    }
                }
                host
            })
            .await
            .unwrap_or_default()
    }
}

fn finite(v: &JValue) -> Option<f64> {
    v.as_num().filter(|n| n.is_finite())
}

/// The host figures from a model manager `/api/v1/backends` list (sbstndalton/noevia#3417). Only the
/// main engine's backends count: the ones `INFERENCE_ENGINE_CONTAINER` names, else the `llama`
/// container naming rule (the budget watch's `is_engine_container`), and only those whose sample
/// succeeded (`stats.ok`). CPU percent and memory are the containers' own (summed over them); GPU
/// busy percent and GPU memory (VRAM plus the shared GTT an integrated GPU loads models into) are
/// device-wide readings that every container on the device repeats, so the largest is taken, and
/// only from a GPU sample the manager marks `measured`. A figure nothing reported stays `None`.
pub fn host_from_backends(backends: &[JValue], containers: &[String]) -> Host {
    let mut host = Host::default();
    let add = |slot: &mut Option<f64>, v: Option<f64>| {
        if let Some(v) = v {
            *slot = Some(slot.unwrap_or(0.0) + v);
        }
    };
    let max = |slot: &mut Option<f64>, v: Option<f64>| {
        if let Some(v) = v {
            *slot = Some(slot.map_or(v, |s| s.max(v)));
        }
    };
    for b in backends {
        let name = b.get("name").as_str().unwrap_or_default();
        let stats = b.get("stats");
        if name.is_empty()
            || stats.get("ok").as_bool() != Some(true)
            || !crate::model_maint::budget_watch::is_engine_container(name, containers)
        {
            continue;
        }
        let container = stats.get("container");
        add(&mut host.cpu_percent, finite(container.get("cpu_pct")));
        add(&mut host.memory_gb, finite(container.get("mem_used_gb")));
        let gpu = stats.get("gpu");
        if gpu.get("measured").as_bool() == Some(true) {
            max(&mut host.gpu_percent, finite(gpu.get("util_pct")));
            let vram = finite(gpu.get("vram_used_gb"));
            let shared = finite(gpu.get("shared_used_gb"));
            let used = match (vram, shared) {
                (None, None) => None,
                (v, s) => Some(v.unwrap_or(0.0) + s.unwrap_or(0.0)),
            };
            max(&mut host.vram_gb, used);
            let total = finite(gpu.get("vram_total_gb")).filter(|n| *n > 0.0);
            max(&mut host.vram_total_gb, total);
            if host.gpus.is_empty() {
                if let JValue::Arr(cards) = gpu.get("cards") {
                    for (idx, c) in cards.iter().enumerate() {
                        let cu = finite(c.get("vram_used_gb")).filter(|n| *n >= 0.0);
                        let ct = finite(c.get("vram_total_gb")).filter(|n| *n > 0.0);
                        if cu.is_some() || ct.is_some() {
                            host.gpus.push(GpuVram {
                                id: format!("gpu{idx}"),
                                vram_used_gb: cu,
                                vram_total_gb: ct,
                            });
                        }
                    }
                }
            }
        }
    }
    let round2 = |v: Option<f64>| v.map(|n| (n * 100.0).round() / 100.0);
    Host {
        cpu_percent: round2(host.cpu_percent),
        gpu_percent: round2(host.gpu_percent),
        vram_gb: round2(host.vram_gb),
        memory_gb: round2(host.memory_gb),
        vram_total_gb: round2(host.vram_total_gb),
        gpus: host
            .gpus
            .into_iter()
            .map(|g| GpuVram {
                id: g.id,
                vram_used_gb: round2(g.vram_used_gb),
                vram_total_gb: round2(g.vram_total_gb),
            })
            .collect(),
    }
}

/// The host figures from a model manager `/api/v1/devices` snapshot (`devices` array). Used as a
/// fallback when `/api/v1/backends` has no measured GPU figures (for example, Intel `xe` GPUs).
/// Discrete and integrated GPU busy percentages take the maximum across cards; GPU memory takes
/// the sum of discrete GPU `memUsedBytes` (or integrated GPU `memUsedBytes` when no discrete GPU
/// reports it) converted to GiB. Unmeasured fields stay `None`.
pub fn host_from_devices(raw: &JValue) -> Host {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let JValue::Arr(devices) = raw.get("devices") else {
        return Host::default();
    };
    let mut cpu_percent: Option<f64> = None;
    let mut gpu_percent: Option<f64> = None;
    let mut discrete_vram_bytes: Option<f64> = None;
    let mut igpu_vram_bytes: Option<f64> = None;
    let mut discrete_total_bytes: Option<f64> = None;
    let mut igpu_total_bytes: Option<f64> = None;
    let mut discrete_gpus: Vec<GpuVram> = Vec::new();
    let mut igpu_gpus: Vec<GpuVram> = Vec::new();
    let round2 = |v: Option<f64>| v.map(|n| (n * 100.0).round() / 100.0);
    for d in devices {
        let kind = d.get("kind").as_str().unwrap_or_default();
        match kind {
            "gpu" | "igpu" => {
                if let Some(u) = finite(d.get("utilPct"))
                    .filter(|n| *n >= 0.0)
                    .map(|n| n.min(100.0))
                {
                    gpu_percent = Some(gpu_percent.map_or(u, |s| s.max(u)));
                }
                let used = finite(d.get("memUsedBytes")).filter(|n| *n >= 0.0);
                let total = finite(d.get("memTotalBytes")).filter(|n| *n > 0.0);
                if let Some(bytes) = used {
                    let slot = if kind == "gpu" {
                        &mut discrete_vram_bytes
                    } else {
                        &mut igpu_vram_bytes
                    };
                    *slot = Some(slot.unwrap_or(0.0) + bytes);
                }
                if let Some(bytes) = total {
                    let slot = if kind == "gpu" {
                        &mut discrete_total_bytes
                    } else {
                        &mut igpu_total_bytes
                    };
                    *slot = Some(slot.unwrap_or(0.0) + bytes);
                }
                if used.is_some() || total.is_some() {
                    let id = d.get("id").as_str().unwrap_or("gpu").to_owned();
                    let list = if kind == "gpu" { &mut discrete_gpus } else { &mut igpu_gpus };
                    list.push(GpuVram {
                        id,
                        vram_used_gb: round2(used.map(|b| b / GIB)),
                        vram_total_gb: round2(total.map(|b| b / GIB)),
                    });
                }
            }
            "cpu" => {
                if let Some(u) = finite(d.get("utilPct"))
                    .filter(|n| *n >= 0.0)
                    .map(|n| n.min(100.0))
                {
                    cpu_percent = Some(cpu_percent.map_or(u, |s| s.max(u)));
                }
            }
            _ => {}
        }
    }
    let gpus = if !discrete_gpus.is_empty() { discrete_gpus } else { igpu_gpus };
    Host {
        cpu_percent: round2(cpu_percent),
        gpu_percent: round2(gpu_percent),
        vram_gb: round2(discrete_vram_bytes.or(igpu_vram_bytes).map(|b| b / GIB)),
        memory_gb: None,
        vram_total_gb: round2(discrete_total_bytes.or(igpu_total_bytes).map(|b| b / GIB)),
        gpus,
    }
}

/// Fill any missing host figures in `primary` from `fallback` without overwriting measured values.
pub fn merge_host(primary: Host, fallback: Host) -> Host {
    Host {
        cpu_percent: primary.cpu_percent.or(fallback.cpu_percent),
        gpu_percent: primary.gpu_percent.or(fallback.gpu_percent),
        vram_gb: primary.vram_gb.or(fallback.vram_gb),
        memory_gb: primary.memory_gb.or(fallback.memory_gb),
        vram_total_gb: primary.vram_total_gb.or(fallback.vram_total_gb),
        gpus: if !primary.gpus.is_empty() { primary.gpus } else { fallback.gpus },
    }
}

impl StatsLayer {
    pub fn new(engine: Arc<Engine>) -> Self {
        StatsLayer {
            engine,
            read: SharedRead::new(STATS_TTL),
            gate: Arc::new(Semaphore::new(GATE_PERMITS)),
            invalidation_gate: Arc::new(Semaphore::new(INVALIDATION_PERMITS)),
            drops: std::sync::atomic::AtomicU64::new(0),
            host: None,
        }
    }

    /// The llama.cpp kind's host figures come from this model manager (none configured: they stay
    /// `null`), from the backends `containers` names (empty: the naming rule).
    #[must_use]
    pub fn with_host(
        mut self,
        loader: crate::model_manager_scan::Loader,
        containers: Vec<String>,
    ) -> Self {
        self.host = loader.configured().then(|| {
            Arc::new(HostSource {
                loader,
                containers,
                read: SharedRead::new(HOST_TTL),
            })
        });
        self
    }

    /// The shared answer (or a fresh one when there is none in flight or still fresh).
    pub async fn answer(&self) -> Option<Arc<Reply>> {
        let engine = Arc::clone(&self.engine);
        let host = self.host.clone();
        self.read
            .get(move || async move {
                Arc::new(
                    engine
                        .read_with_host(async move {
                            match host {
                                Some(h) => h.read().await,
                                None => Host::default(),
                            }
                        })
                        .await,
                )
            })
            .await
    }

    /// Drops the shared answer.
    pub fn clear(&self) {
        self.drops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.read.clear();
    }

    /// How many times the shared answer has been dropped: lets tests tell a drop from the TTL
    /// running out on a slow runner (sbstndalton/noevia#1970).
    #[doc(hidden)]
    pub fn drops(&self) -> u64 {
        self.drops.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Takes every gate permit (poll and invalidation) until the returned guards drop: what a
    /// burst of slow identity reads looks like, for tests.
    #[doc(hidden)]
    pub fn hold_every_permit(&self) -> Vec<tokio::sync::OwnedSemaphorePermit> {
        [&self.gate, &self.invalidation_gate]
            .into_iter()
            .filter_map(|g| {
                let n = u32::try_from(g.available_permits()).ok()?;
                Arc::clone(g).try_acquire_many_owned(n).ok()
            })
            .collect()
    }
}

fn busy() -> Response<Body> {
    reply::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Engine statistics are busy. Try again shortly.",
        true,
    )
}

pub async fn serve(
    app: &Arc<App>,
    conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    let Some(stats) = app.stats.as_ref().map(Arc::clone) else {
        return app.proxy.forward(conn.peer, req).await;
    };
    // Node matches the exact pathname only; routes.toml matching also accepts a trailing slash.
    if path != ROUTE || req.method() != Method::GET {
        return app.proxy.forward(conn.peer, req).await;
    }
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    if app.identity.authenticator().is_some() && !server_auth::request::could_authenticate(&creds) {
        return identity::Rejection::Refused(server_auth::Refusal::Unauthorized).into_response();
    }
    let Ok(permit) = Arc::clone(&stats.gate).try_acquire_owned() else {
        return busy();
    };
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gated = tokio::task::spawn_blocking(move || {
        let _p = permit;
        layer.gate_blocking(&creds, ROUTE, now)
    })
    .await;
    match gated {
        Ok(Ok(_identity)) => {}
        Ok(Err(r)) => return r.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    }
    match stats.answer().await {
        Some(r) => reply::json_text(
            StatusCode::from_u16(r.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            r.body.clone(),
            true,
        ),
        None => reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true),
    }
}

/// A model or role write the shared answer may have to be dropped for: Node drops it only for a
/// write its gate lets through (see the module documentation), so [`Invalidation::run`] runs the
/// same gate first.
pub struct Invalidation {
    stats: Arc<StatsLayer>,
    creds: server_auth::Creds,
    path: String,
}

/// Called for every request before it is dispatched (synchronously, so no borrow of the request is
/// held across an await).
pub fn invalidation(app: &App, req: &Request<Body>, whatwg: Option<&str>) -> Option<Invalidation> {
    let stats = app.stats.as_ref()?;
    let path = whatwg?;
    if !server_stats::write_invalidates(req.method().as_str(), path) {
        return None;
    }
    Some(Invalidation {
        stats: Arc::clone(stats),
        creds: server_auth::Creds::from_headers(
            req.method().as_str(),
            req.headers()
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_bytes())),
        ),
        path: path.to_string(),
    })
}

impl Invalidation {
    pub async fn run(self, app: &Arc<App>) {
        if !server_auth::request::could_authenticate(&self.creds) {
            return;
        }
        let Ok(permit) = Arc::clone(&self.stats.invalidation_gate).try_acquire_owned() else {
            return;
        };
        let layer = Arc::clone(&app.identity);
        let (creds, path) = (self.creds, self.path);
        let now = identity::now_ms();
        let passed = tokio::task::spawn_blocking(move || {
            let _p = permit;
            layer.gate_blocking(&creds, &path, now)
        })
        .await
        .is_ok_and(|r| r.is_ok());
        if passed {
            self.stats.clear();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use js_json::wtf16;

    fn backends(text: &str) -> Vec<JValue> {
        match wtf16::parse(text).unwrap() {
            JValue::Arr(items) => items,
            _ => panic!("not an array"),
        }
    }

    /// sbstndalton/noevia#3417: the engine containers' figures, from a synthetic backends list.
    #[test]
    fn host_figures_come_from_the_engine_backends_only() {
        let list = backends(
            r#"[
            {"name":"syn-llama-1","stats":{"ok":true,"gpu":{"measured":true,"util_pct":37,"vram_used_gb":0.5,"shared_used_gb":11.25},"container":{"cpu_pct":140.5,"mem_used_gb":3.5}}},
            {"name":"syn-llama-2","stats":{"ok":true,"gpu":{"measured":true,"util_pct":12,"vram_used_gb":0.5,"shared_used_gb":11.25},"container":{"cpu_pct":2,"mem_used_gb":0.25}}},
            {"name":"syn-embed-1","stats":{"ok":true,"gpu":{"measured":true,"util_pct":99,"vram_used_gb":40},"container":{"cpu_pct":300,"mem_used_gb":30}}},
            {"name":"syn-llama-3","stats":{"ok":false,"error":"x","gpu":null,"container":null}},
            {"stats":{"ok":true,"container":{"cpu_pct":1000}}}
        ]"#,
        );
        let host = host_from_backends(&list, &[]);
        assert_eq!(
            host,
            Host {
                cpu_percent: Some(142.5),
                gpu_percent: Some(37.0),
                vram_gb: Some(11.75),
                memory_gb: Some(3.75),
                vram_total_gb: None,
                gpus: Vec::new(),
            }
        );
        // A configured name list replaces the naming rule.
        let only = host_from_backends(&list, &["syn-llama-2".to_owned()]);
        assert_eq!(only.cpu_percent, Some(2.0));
        assert_eq!(only.memory_gb, Some(0.25));
    }

    #[test]
    fn an_unmeasured_gpu_and_missing_figures_stay_null() {
        // The manager marks a GPU it could not read (no sysfs profile) measured:false with zeros.
        let list = backends(
            r#"[{"name":"llama","stats":{"ok":true,"gpu":{"measured":false,"util_pct":0,"vram_used_gb":0},"container":{"cpu_pct":5.5,"mem_used_gb":"3"}}}]"#,
        );
        assert_eq!(
            host_from_backends(&list, &[]),
            Host {
                cpu_percent: Some(5.5),
                gpu_percent: None,
                vram_gb: None,
                memory_gb: None,
                vram_total_gb: None,
                gpus: Vec::new(),
            }
        );
        assert_eq!(host_from_backends(&[], &[]), Host::default());
        assert_eq!(
            host_from_backends(
                &backends(
                    r#"[{"name":"cowork-model-loader-1","stats":{"ok":true,"container":{"cpu_pct":9}}}]"#
                ),
                &[]
            ),
            Host::default(),
            "only engine containers count"
        );
    }

    #[test]
    fn devices_fallback_fills_unmeasured_gpu_without_overwriting_container_readings() {
        let backends_list = backends(
            r#"[{"name":"llama","stats":{"ok":true,"gpu":{"measured":false,"util_pct":0,"vram_used_gb":0},"container":{"cpu_pct":14.2,"mem_used_gb":8.1}}}]"#,
        );
        let primary = host_from_backends(&backends_list, &[]);
        assert_eq!(primary.gpu_percent, None);
        assert_eq!(primary.memory_gb, Some(8.1));

        let devices = wtf16::parse(
            r#"{"windowMs":500,"devices":[
                {"id":"gpu0","kind":"gpu","utilPct":42.3,"memUsedBytes":8589934592},
                {"id":"gpu1","kind":"gpu","utilPct":78.6,"memUsedBytes":4294967296},
                {"id":"cpu","kind":"cpu","utilPct":29.4},
                {"id":"ram","kind":"ram","memUsedBytes":17179869184,"memTotalBytes":68719476736}
            ]}"#,
        )
        .unwrap();
        let merged = merge_host(primary, host_from_devices(&devices));
        assert_eq!(
            merged,
            Host {
                cpu_percent: Some(14.2),
                gpu_percent: Some(78.6),
                vram_gb: Some(12.0),
                memory_gb: Some(8.1),
                vram_total_gb: None,
                gpus: vec![
                    GpuVram { id: "gpu0".into(), vram_used_gb: Some(8.0), vram_total_gb: None },
                    GpuVram { id: "gpu1".into(), vram_used_gb: Some(4.0), vram_total_gb: None },
                ],
            }
        );

        // When devices reports null memUsedBytes (e.g. xe driver without VRAM counter), utilPct
        // still populates gpu_percent while vram_gb stays None (never fabricated as 0).
        let util_only = wtf16::parse(
            r#"{"windowMs":500,"devices":[
                {"id":"gpu0","kind":"gpu","utilPct":31.5,"memUsedBytes":null},
                {"id":"cpu","kind":"cpu","utilPct":9.0}
            ]}"#,
        )
        .unwrap();
        let from_util_only = host_from_devices(&util_only);
        assert_eq!(from_util_only.gpu_percent, Some(31.5));
        assert_eq!(from_util_only.vram_gb, None);
        assert_eq!(from_util_only.cpu_percent, Some(9.0));
        assert_eq!(host_from_devices(&JValue::Null), Host::default());
    }

    #[test]
    fn devices_util_pct_is_clamped_to_100() {
        let devices = wtf16::parse(
            r#"{"windowMs":500,"devices":[
                {"id":"gpu0","kind":"gpu","utilPct":142.5},
                {"id":"cpu","kind":"cpu","utilPct":215.0}
            ]}"#,
        )
        .unwrap();
        let host = host_from_devices(&devices);
        assert_eq!(host.gpu_percent, Some(100.0));
        assert_eq!(host.cpu_percent, Some(100.0));
    }

    #[tokio::test]
    async fn host_source_read_skips_devices_when_backends_times_out() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let reqs_bg = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                reqs_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                // Hold the connection open longer than HOST_TIMEOUT so backends() times out.
                tokio::time::sleep(HOST_TIMEOUT + Duration::from_secs(2)).await;
            }
        });

        let url = format!("http://{addr}");
        let loader = crate::model_manager_scan::Loader::from_lookup(|k| match k {
            "MODEL_LOADER_URL" => Some(url.clone()),
            _ => None,
        })
        .unwrap();
        let src = Arc::new(HostSource {
            loader,
            containers: Vec::new(),
            read: SharedRead::new(HOST_TTL),
        });
        let started = tokio::time::Instant::now();
        let host = Arc::clone(&src).read().await;
        let elapsed = started.elapsed();
        server.abort();

        assert_eq!(host, Host::default());
        assert!(
            elapsed < HOST_TIMEOUT + Duration::from_millis(600),
            "read() must share one HOST_TIMEOUT deadline (took {elapsed:?})"
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            1,
            "devices() must not be requested after backends() times out"
        );
    }
}
