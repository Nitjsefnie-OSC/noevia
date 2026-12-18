#![allow(clippy::indexing_slicing)]
//! Native inference-machines ready and probe checks (`NOEVIA_RUST_MACHINE_PROBES=1`, default OFF;
//! sbstndalton/noevia#3247 Models slice B).
//!
//! Replaces the two remaining Node bridges in [`crate::machine_service`]:
//! - `POST /internal/inference-machines/ready` (Core `chat-machines.cjs` `ready`)
//! - `POST /internal/inference-machines/probes` (Core `routes/inference-machines.cjs` `withUrls`
//!   + `healthOf`, `machine-health.cjs`, `local-engine-target.cjs`)
//!
//! # Security posture (sbstndalton/noevia#3281)
//! Matching Node's `machine-health.cjs` / `chat-machines.cjs`, machine probes deliberately do NOT
//! enforce a port allow-list: an administrator may configure an inference machine on any local
//! `host:port`, and probes issue `GET /health`, `/v1/models`, and `/props` to it.
//! Active guards enforced on every probe:
//! - Admin-only authentication (`401` anonymous, `403` non-admin member).
//! - On-this-network DNS guard (`LocalOnly`, rejecting non-local/public targets).
//! - `redirect::Policy::none()` and `no_proxy()` (no open-redirect SSRF or proxy pivots).
//! - Bounded per-request timeouts and response-body caps.
//! - Machine auth tokens sent strictly to the configured target origin only.
//!
//! Any future port allow-list is deferred until after Node removal to keep contract parity.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::decision_settings_routes::{parse_service_url, LocalOnly};
use crate::decision_state::{DecisionEnv, DecisionState};
use crate::document_workers::{self, Kind as WorkerKind};
use crate::identity;
use crate::inference_machines as registry;
use crate::App;

/// Strict opt-in switch: `1` enables native machine ready/probe checks; unset, empty or `0` keeps
/// Node's `/internal/inference-machines/{ready,probes}` bridges; any other value refuses startup
/// without echoing the raw value.
pub const SWITCH: &str = "NOEVIA_RUST_MACHINE_PROBES";

/// Startup line printed once when `NOEVIA_RUST_MACHINE_PROBES=1` (no secrets).
pub const STARTUP_LOG: &str =
    "noevia-server: Rust owns inference machine ready and probe checks (NOEVIA_RUST_MACHINE_PROBES=1)";

const PROBE_TTL: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
const MODELS_TIMEOUT: Duration = Duration::from_secs(5);
const PROPS_TIMEOUT: Duration = Duration::from_millis(2500);
const MODELS_BODY_CAP: usize = 256 * 1024;
const PROPS_BODY_CAP: usize = 1024 * 1024;
const MAX_MODELS: usize = 200;
const MAX_CACHE_ENTRIES: usize = 32;
const CONTEXT_MIN: u64 = 2048;
const CONTEXT_MAX: u64 = 2_000_000;

const NOT_MEASURED_ON_MACHINES: &[&str] = &[
    "autotune",
    "speculativeDecoding",
    "longContextProfile",
    "presets",
];

const CHAT_SERVICES: &[(&str, &str)] = &[
    ("chatFast", "fast"),
    ("chatSmart", "smart"),
    ("chatCode", "code"),
    ("chatCreative", "creative"),
    ("vision", "vision"),
];

/// Strict opt-in parser for [`SWITCH`]: unset, empty or `0` is off; `1` is on; any other value
/// refuses startup without echoing the invalid value.
pub fn parse_switch(raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{SWITCH} must be unset, 0 or 1")),
    }
}

fn role_label(role: &str) -> &'static str {
    match role {
        "fast" => "Fast",
        "smart" => "Smart",
        "code" => "Code",
        "creative" => "Creative",
        "vision" => "Vision",
        _ => "Chat",
    }
}

#[derive(Clone, Default)]
pub(crate) struct MachineFacts {
    pub models: Option<Vec<String>>,
    pub context_tokens: Option<u64>,
    pub thinking: Option<bool>,
    pub vision: Option<bool>,
}

/// Bounded 30 s probe and facts cache owned by [`crate::machine_service::Service`].
const LOADER_HOST_HIT_TTL: Duration = Duration::from_secs(60);
const LOADER_HOST_MISS_TTL: Duration = Duration::from_secs(15);
const LOADER_HOST_TIMEOUT: Duration = Duration::from_millis(1500);
const LOADER_HOST_BODY_CAP: usize = 64 * 1024;

#[derive(Default)]
pub(crate) struct ProbeCache {
    health: Mutex<HashMap<String, (Instant, Value)>>,
    facts: Mutex<HashMap<String, (Instant, MachineFacts)>>,
    loader_hostname: Mutex<Option<(Instant, String, Option<String>)>>,
}

impl ProbeCache {
    pub fn clear(&self) {
        if let Ok(mut g) = self.health.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.facts.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.loader_hostname.lock() {
            *g = None;
        }
    }

    fn get_loader_hostname(&self, base_url: &str) -> Option<Option<String>> {
        let g = self.loader_hostname.lock().ok()?;
        let (at, cached_url, val) = g.as_ref()?;
        if cached_url != base_url {
            return None;
        }
        let ttl = if val.is_some() {
            LOADER_HOST_HIT_TTL
        } else {
            LOADER_HOST_MISS_TTL
        };
        (at.elapsed() < ttl).then(|| val.clone())
    }

    fn put_loader_hostname(&self, base_url: String, val: Option<String>) {
        if let Ok(mut g) = self.loader_hostname.lock() {
            *g = Some((Instant::now(), base_url, val));
        }
    }

    fn get_health(&self, key: &str) -> Option<Value> {
        let g = self.health.lock().ok()?;
        let (at, val) = g.get(key)?;
        (at.elapsed() < PROBE_TTL).then(|| val.clone())
    }

    fn put_health(&self, key: String, val: Value) {
        if let Ok(mut g) = self.health.lock() {
            evict_if_full(&mut g);
            g.insert(key, (Instant::now(), val));
        }
    }

    fn get_facts(&self, key: &str) -> (Option<MachineFacts>, Option<MachineFacts>) {
        let Ok(g) = self.facts.lock() else {
            return (None, None);
        };
        match g.get(key) {
            Some((at, val)) if at.elapsed() < PROBE_TTL => (Some(val.clone()), Some(val.clone())),
            Some((_, val)) => (None, Some(val.clone())),
            None => (None, None),
        }
    }

    fn put_facts(&self, key: String, val: MachineFacts) {
        if let Ok(mut g) = self.facts.lock() {
            evict_if_full(&mut g);
            g.insert(key, (Instant::now(), val));
        }
    }
}

fn evict_if_full<V>(map: &mut HashMap<String, (Instant, V)>) {
    while map.len() >= MAX_CACHE_ENTRIES {
        let oldest = map
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            map.remove(&k);
        } else {
            break;
        }
    }
}

/// Core `machine-health.cjs` `healthUrl(base, path)`: origin + path for `http:`/`https:`.
pub fn health_url(base: &str, path: &str) -> Option<String> {
    let u = url::Url::parse(base.trim()).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    let host = u.host_str()?;
    let host_part = match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    };
    Some(format!("{}://{host_part}{path}", u.scheme()))
}

fn public_error(error: &reqwest::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = source {
        let s = err.to_string();
        if s.contains("publicAddress")
            || s.contains("does not resolve only to addresses on this network")
        {
            return true;
        }
        source = err.source();
    }
    false
}

fn classify_reqwest_error(error: &reqwest::Error) -> &'static str {
    if public_error(error) {
        return "not-on-this-network";
    }
    if error.is_timeout() {
        return "timeout";
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = source {
        if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
            match io_err.kind() {
                std::io::ErrorKind::ConnectionRefused => return "refused",
                std::io::ErrorKind::TimedOut => return "timeout",
                _ => {}
            }
        }
        let msg = err.to_string().to_ascii_lowercase();
        if msg.contains("connection refused") {
            return "refused";
        }
        if msg.contains("failed to lookup address")
            || msg.contains("dns error")
            || msg.contains("no such host")
            || msg.contains("name or service not known")
        {
            return "not-found";
        }
        source = err.source();
    }
    "network"
}

fn probe_client(decision: bool, timeout: Duration) -> Option<crate::egress::Client> {
    crate::egress::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(LocalOnly {
            link_local: decision,
        }))
        .timeout(timeout)
        .build()
        .ok()
}

async fn probe_url(
    url: &str,
    decision: bool,
    headers: &[(String, String)],
) -> (&'static str, Option<String>) {
    let Ok(parsed) = url::Url::parse(url) else {
        return ("unreachable", Some("network".into()));
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return ("unreachable", Some("network".into()));
    }
    let origin = parsed.origin().ascii_serialization();
    if parse_service_url(&origin, decision).is_none() {
        return ("unreachable", Some("not-on-this-network".into()));
    }
    let Some(client) = probe_client(decision, PROBE_TIMEOUT) else {
        return ("unreachable", Some("network".into()));
    };
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            drop(resp);
            if status.is_success() {
                ("up", None)
            } else if matches!(status.as_u16(), 401 | 403) && headers.is_empty() {
                ("up", Some("needs-auth".into()))
            } else {
                ("down", Some(format!("http-{}", status.as_u16())))
            }
        }
        Err(err) => ("unreachable", Some(classify_reqwest_error(&err).into())),
    }
}

async fn probe_once(
    url: &str,
    decision: bool,
    headers: &[(String, String)],
    fallback_url: Option<&str>,
) -> (&'static str, Option<String>) {
    let first = probe_url(url, decision, headers).await;
    if let Some(fb) = fallback_url {
        if first.0 == "down" && first.1.as_deref() == Some("http-404") {
            return probe_url(fb, decision, headers).await;
        }
    }
    first
}

async fn probe_cached(
    cache: &ProbeCache,
    base: &str,
    decision: bool,
    headers: &[(String, String)],
    path: &str,
    fallback_path: Option<&str>,
) -> Value {
    let Some(url) = health_url(base, path) else {
        return json!({ "state": "unknown" });
    };
    if let Some(hit) = cache.get_health(&url) {
        return hit;
    }
    let fallback_url = fallback_path.and_then(|p| health_url(base, p));
    let (state, reason) = probe_once(&url, decision, headers, fallback_url.as_deref()).await;
    let checked_at = server_export::js_date::iso(identity::now_ms() as f64);
    let out = match reason {
        Some(r) => json!({ "state": state, "reason": r, "checkedAt": checked_at }),
        None => json!({ "state": state, "checkedAt": checked_at }),
    };
    cache.put_health(url, out.clone());
    out
}

/// Core `machine-health.cjs` `machineState`.
pub fn machine_state(states: &[&Value]) -> &'static str {
    let probed: Vec<&Value> = states
        .iter()
        .copied()
        .filter(|s| s.get("state").and_then(Value::as_str) != Some("unknown"))
        .collect();
    if probed.is_empty() {
        return "idle";
    }
    if probed
        .iter()
        .any(|s| s.get("state").and_then(Value::as_str) == Some("unreachable"))
    {
        return "unreachable";
    }
    if probed
        .iter()
        .any(|s| s.get("state").and_then(Value::as_str) == Some("down"))
    {
        return "down";
    }
    "up"
}

/// Core `machine-health.cjs` `machineReason`.
pub fn machine_reason(states: &[&Value]) -> String {
    let probed: Vec<&Value> = states
        .iter()
        .copied()
        .filter(|s| s.get("state").and_then(Value::as_str) != Some("unknown"))
        .collect();
    let worst = probed
        .iter()
        .find(|s| s.get("state").and_then(Value::as_str) == Some("unreachable"))
        .or_else(|| {
            probed
                .iter()
                .find(|s| s.get("state").and_then(Value::as_str) == Some("down"))
        });
    worst
        .and_then(|s| s.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// Core `machine-health.cjs` `machineFailing`.
pub fn machine_failing(entries: &[(&str, &Value)]) -> String {
    let probed: Vec<(&str, &Value)> = entries
        .iter()
        .copied()
        .filter(|(_, r)| r.get("state").and_then(Value::as_str) != Some("unknown"))
        .collect();
    let worst = probed
        .iter()
        .find(|(_, r)| r.get("state").and_then(Value::as_str) == Some("unreachable"))
        .or_else(|| {
            probed
                .iter()
                .find(|(_, r)| r.get("state").and_then(Value::as_str) == Some("down"))
        });
    worst
        .map(|(service, _)| (*service).to_owned())
        .unwrap_or_default()
}

fn has_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let before_ok = abs == 0 || !is_word(bytes[abs - 1]);
        let after_ok = abs + nlen >= bytes.len() || !is_word(bytes[abs + nlen]);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Core `chat-machines.cjs` `propsFactsOf(body)`.
pub fn props_facts_of(body: &Value) -> (Option<u64>, Option<bool>, Option<bool>) {
    let ctx = body
        .get("default_generation_settings")
        .and_then(|g| g.get("n_ctx"))
        .and_then(|v| {
            if let Some(u) = v.as_u64() {
                Some(u)
            } else if let Some(f) = v.as_f64() {
                (f.is_finite() && f >= 0.0 && f.fract() == 0.0).then_some(f as u64)
            } else {
                None
            }
        })
        .filter(|n| (*n >= CONTEXT_MIN) && (*n <= CONTEXT_MAX));
    let thinking = body
        .get("chat_template")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| has_word(s, "enable_thinking"));
    let vision = body
        .get("modalities")
        .and_then(|m| m.get("vision"))
        .and_then(Value::as_bool);
    (ctx, thinking, vision)
}

/// Core `chat-machines.cjs` `modelIds(body)`.
pub fn model_ids(body: &Value) -> Vec<String> {
    let rows = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.get("models").and_then(Value::as_array));
    let Some(rows) = rows else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for r in rows {
        let id = r
            .as_str()
            .or_else(|| r.get("id").and_then(Value::as_str))
            .or_else(|| r.get("model").and_then(Value::as_str))
            .or_else(|| r.get("name").and_then(Value::as_str));
        let Some(id) = id else {
            continue;
        };
        if id.trim().is_empty()
            || id.len() > 200
            || id.bytes().any(|b| b <= 0x1f || b == 0x7f)
            || out.iter().any(|x| x == id)
        {
            continue;
        }
        out.push(id.to_owned());
        if out.len() >= MAX_MODELS {
            break;
        }
    }
    out
}

async fn fetch_json_capped(url: &str, timeout: Duration, cap: usize) -> Option<Value> {
    let parsed = url::Url::parse(url).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let origin = parsed.origin().ascii_serialization();
    parse_service_url(&origin, false)?;
    let client = probe_client(false, timeout)?;
    let mut resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if bytes.len() + chunk.len() > cap {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    registry::parse_json(&String::from_utf8_lossy(&bytes))
}

async fn facts_cached(cache: &ProbeCache, base_url: &str, model: &str) -> MachineFacts {
    let key = format!("{base_url}#facts#{model}");
    let (fresh, prev) = cache.get_facts(&key);
    if let Some(hit) = fresh {
        return hit;
    }
    let mut out = prev.unwrap_or_default();
    let models_url = format!("{}/v1/models", base_url.trim_end_matches('/'));
    let encoded_model: String = url::form_urlencoded::byte_serialize(model.as_bytes()).collect();
    let props_url = format!(
        "{}/props?model={encoded_model}&autoload=false",
        base_url.trim_end_matches('/')
    );
    let (models_res, props_res) = tokio::join!(
        fetch_json_capped(&models_url, MODELS_TIMEOUT, MODELS_BODY_CAP),
        fetch_json_capped(&props_url, PROPS_TIMEOUT, PROPS_BODY_CAP),
    );
    if let Some(body) = models_res {
        out.models = Some(model_ids(&body));
    }
    if let Some(body) = props_res {
        let (ctx, thinking, vision) = props_facts_of(&body);
        if ctx.is_some() {
            out.context_tokens = ctx;
        }
        if thinking.is_some() {
            out.thinking = thinking;
        }
        if vision.is_some() {
            out.vision = vision;
        }
    }
    cache.put_facts(key, out.clone());
    out
}

fn unreachable_text(
    role: &str,
    machine_name: &str,
    model: &str,
    port: &str,
    detail: &str,
) -> String {
    let label = role_label(role);
    let suffix = if detail.is_empty() {
        String::new()
    } else {
        format!(": {detail}")
    };
    format!(
        "{label} model’s machine ({machine_name}) is unreachable{suffix}. Check that it is on and serving {model} on port {port}, or move the {label} role back to this machine in Settings → Inference machines."
    )
}

fn wrong_model_text(
    role: &str,
    machine_name: &str,
    model: &str,
    port: &str,
    served: &[String],
) -> String {
    let label = role_label(role);
    let list = if served.is_empty() {
        "no model".to_owned()
    } else {
        let first: Vec<&str> = served.iter().take(3).map(String::as_str).collect();
        let more = if served.len() > 3 { " and more" } else { "" };
        format!("{}{more}", first.join(", "))
    };
    format!(
        "The {label} machine ({machine_name}) serves {list}, not {model}. Start {model} on port {port}, or choose the model it serves for the {label} role in Settings → Inference machines."
    )
}

/// Native equivalent of `POST /internal/inference-machines/ready` (`chat-machines.cjs` `ready`).
pub(crate) async fn ready(app: &Arc<App>, target: &Value) -> Value {
    let base_url = target
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if base_url.is_empty() {
        return json!({ "ok": true });
    }
    let role = target.get("role").and_then(Value::as_str).unwrap_or("");
    let machine_name = target
        .get("machine")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let model = target.get("model").and_then(Value::as_str).unwrap_or("");
    let port = match target.get("port") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };

    let probe = probe_cached(&app.machines.probes, base_url, false, &[], "/health", None).await;
    let state = probe
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unreachable");
    if state != "up" {
        let reason = probe.get("reason").and_then(Value::as_str).unwrap_or("");
        let detail = if reason == "not-on-this-network" {
            "its address is not on this network".to_owned()
        } else if state == "down" {
            format!("it answered {}", reason.replace("http-", "HTTP "))
                .trim()
                .to_owned()
        } else if reason == "timeout" {
            "no answer in time".to_owned()
        } else {
            String::new()
        };
        return json!({
            "ok": false,
            "state": state,
            "code": "machineUnreachable",
            "error": unreachable_text(role, machine_name, model, &port, &detail),
        });
    }

    let facts = facts_cached(&app.machines.probes, base_url, model).await;
    if let Some(models) = facts.models.as_deref() {
        if !models.iter().any(|m| m == model) {
            return json!({
                "ok": false,
                "state": "wrongModel",
                "code": "machineWrongModel",
                "error": wrong_model_text(role, machine_name, model, &port, models),
            });
        }
    }
    json!({ "ok": true })
}

struct EngineTarget {
    url: String,
    path: String,
    headers: Vec<(String, String)>,
}

fn local_engine_target(env: &impl Fn(&str) -> Option<String>) -> Option<EngineTarget> {
    if let Some(loader) = env("MODEL_LOADER_URL").filter(|s| !s.trim().is_empty()) {
        let u = url::Url::parse(loader.trim()).ok()?;
        let origin = u.origin().ascii_serialization();
        let path = format!("{}/api/v1/health", u.path().trim_end_matches('/'));
        let headers = env("MODEL_LOADER_TOKEN")
            .filter(|s| !s.is_empty())
            .map(|t| vec![("X-Model-Loader-Token".to_owned(), t)])
            .unwrap_or_default();
        return Some(EngineTarget {
            url: origin,
            path,
            headers,
        });
    }
    let base = env("INFERENCE_BASE_URL")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env("LEMONADE_BASE_URL").filter(|s| !s.trim().is_empty()))?;
    let stripped = base
        .trim()
        .trim_end_matches('/')
        .strip_suffix("/v1")
        .unwrap_or(base.trim().trim_end_matches('/'));
    let u = url::Url::parse(stripped).ok()?;
    let origin = u.origin().ascii_serialization();
    let path = format!("{}/v1/models", u.path().trim_end_matches('/'));
    let token = ["INFERENCE_API_KEY", "LEMONADE_API_KEY"]
        .iter()
        .find_map(|k| env(k).filter(|s| !s.trim().is_empty()))
        .filter(|s| s != "local");
    let headers = token
        .map(|t| vec![("Authorization".to_owned(), format!("Bearer {t}"))])
        .unwrap_or_default();
    Some(EngineTarget {
        url: origin,
        path,
        headers,
    })
}

fn same_origin(a: &str, b: &str) -> bool {
    match (url::Url::parse(a), url::Url::parse(b)) {
        (Ok(ua), Ok(ub)) => ua.origin() == ub.origin(),
        _ => false,
    }
}

struct ProbesContext {
    registry_state: Value,
    effective: HashMap<String, Option<String>>,
    auth_headers: HashMap<String, Vec<(String, String)>>,
    chat_targets: HashMap<String, Value>,
    engine: Option<EngineTarget>,
    tune_results: Vec<Value>,
}

fn unavailable() -> registry::Refusal {
    registry::fail(
        503,
        "machinesUnavailable",
        "Inference machines are unavailable.",
    )
}

/// Fetches the model-loader's self-reported `hostname` from `GET ${MODEL_LOADER_URL}/api/v1/host`,
/// cached on `app.machines.probes`, with bounded timeout, body cap and `LocalOnly` SSRF guard.
pub(crate) async fn loader_hostname(app: &Arc<App>) -> Option<String> {
    let raw = app
        .config
        .host_identity_env
        .get("MODEL_LOADER_URL")
        .or_else(|| std::env::var("MODEL_LOADER_URL").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())?;
    if let Some(cached) = app.machines.probes.get_loader_hostname(&raw) {
        return cached;
    }
    let parsed = url::Url::parse(&raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        app.machines.probes.put_loader_hostname(raw, None);
        return None;
    }
    let origin = parsed.origin().ascii_serialization();
    if parse_service_url(&origin, false).is_none() {
        app.machines.probes.put_loader_hostname(raw, None);
        return None;
    }
    let host_url = format!("{}/api/v1/host", raw.trim_end_matches('/'));
    let client = probe_client(false, LOADER_HOST_TIMEOUT)?;
    let mut req = client.get(&host_url);
    if let Some(tok) = app
        .config
        .host_identity_env
        .get("MODEL_LOADER_TOKEN")
        .or_else(|| std::env::var("MODEL_LOADER_TOKEN").ok())
    {
        if !tok.is_empty() {
            req = req.header("X-Model-Loader-Token", tok);
        }
    }
    let mut found: Option<String> = None;
    if let Ok(mut resp) = req.send().await {
        if resp.status().is_success() {
            let mut buf = Vec::new();
            let mut ok = true;
            while let Ok(Some(chunk)) = resp.chunk().await {
                if buf.len() + chunk.len() > LOADER_HOST_BODY_CAP {
                    ok = false;
                    break;
                }
                buf.extend_from_slice(&chunk);
            }
            if ok {
                if let Ok(body) = serde_json::from_slice::<Value>(&buf) {
                    found = body
                        .get("hostname")
                        .and_then(Value::as_str)
                        .and_then(registry::sanitize_hostname);
                }
            }
        }
    }
    app.machines.probes.put_loader_hostname(raw, found.clone());
    found
}

/// Collects each service's effective URL from SQLite, `embedding-config.json` and env.
/// Blocking: run on `spawn_blocking`.
pub(crate) fn collect_effective_urls(
    app: &App,
    registry_state: &Value,
) -> HashMap<String, Option<String>> {
    let env = |k: &str| {
        app.config
            .host_identity_env
            .get(k)
            .or_else(|| std::env::var(k).ok())
    };
    let mut effective: HashMap<String, Option<String>> = HashMap::new();
    if let Ok(store) = app.identity.store_blocking() {
        let _ = store.read(|r| {
            let ds = DecisionState::new(DecisionEnv::from_lookup(&env));
            if let Ok(dec_b) = ds.backend(r) {
                effective.insert("decision".into(), dec_b.map(|b| b.base_url));
            }
            let sens_m = crate::decision_settings_routes::machine_url_for(r, "sensitivity")
                .ok()
                .flatten();
            let sens_url = sens_m.or_else(|| {
                env("COWORK_SENSITIVITY_DECISION_URL")
                    .as_deref()
                    .and_then(|u| parse_service_url(u.trim(), false))
                    .map(|u| u.base_url)
            });
            effective.insert("sensitivity".into(), sens_url);
            Ok(())
        });
    }
    if let Ok(workers) = document_workers::read(app.config.data_dir.as_deref()) {
        let ocr_u = workers
            .resolve(WorkerKind::Ocr)
            .url
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env("OCR_BASE_URL").filter(|s| !s.trim().is_empty()));
        let doc_u = workers
            .resolve(WorkerKind::Documents)
            .url
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env("DOCLING_BASE_URL").filter(|s| !s.trim().is_empty()));
        effective.insert("ocr".into(), ocr_u);
        effective.insert("documents".into(), doc_u);
    }
    let emb_url = app.config.data_dir.as_deref().and_then(|dir| {
        let seed = embedding_worker::runtime::seed(env).ok()?;
        let cfg = embedding_worker::runtime::load_config(dir, &seed).ok()?;
        cfg.active.base_url.filter(|s| !s.trim().is_empty())
    });
    effective.insert("embedding".into(), emb_url);
    if let Ok(snap) = crate::reranker_routes::read(app, None) {
        let t = snap.rerank_target();
        effective.insert(
            "reranker".into(),
            if t.enabled {
                t.base_url.filter(|s| !s.trim().is_empty())
            } else {
                None
            },
        );
    }
    for (service, role) in CHAT_SERVICES {
        let t = registry::target(registry_state, role);
        if !t.is_null() {
            if let Some(u) = t.get("baseUrl").and_then(Value::as_str) {
                effective.insert((*service).to_owned(), Some(u.to_owned()));
            }
        }
    }
    effective
}

/// Native equivalent of `POST /internal/inference-machines/probes`
/// (`routes/inference-machines.cjs` `withUrls` + `healthOf`).
pub(crate) async fn public_view(
    app: &Arc<App>,
    mut view: Value,
    health: bool,
    changed: Vec<String>,
) -> Result<Value, registry::Refusal> {
    if !changed.is_empty() {
        app.machines.probes.clear();
    }

    let app_clone = Arc::clone(app);
    let ctx = tokio::task::spawn_blocking(move || -> Result<ProbesContext, registry::Refusal> {
        let env = |k: &str| {
            app_clone
                .config
                .host_identity_env
                .get(k)
                .or_else(|| std::env::var(k).ok())
        };
        let store = app_clone
            .identity
            .store_blocking()
            .map_err(|_| unavailable())?;
        let (registry_state, dec_backend, sens_backend, sens_machine, tune_results) = store
            .read(|r| {
                let raw_machines = r.row(
                    "SELECT CAST(value AS TEXT) FROM settings WHERE key=?1",
                    [registry::KEY],
                    |row| row.get::<_, String>(0),
                )?;
                let state = registry::state(raw_machines.as_deref());
                let ds = DecisionState::new(DecisionEnv::from_lookup(&env));
                let dec_b = ds.backend(r)?;
                let sens_b = ds.sensitivity_backend(r)?;
                let sens_m = crate::decision_settings_routes::machine_url_for(r, "sensitivity")?;
                let tune_raw = r.row(
                    "SELECT CAST(value AS TEXT) FROM settings WHERE key=?1",
                    ["inference:machineTune"],
                    |row| row.get::<_, String>(0),
                )?;
                let tune_list = tune_raw
                    .as_deref()
                    .and_then(registry::parse_json)
                    .and_then(|v| v.get("results").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                Ok((state, dec_b, sens_b, sens_m, tune_list))
            })
            .map_err(|_| unavailable())?;

        let mut effective: HashMap<String, Option<String>> = HashMap::new();
        let mut auth_headers: HashMap<String, Vec<(String, String)>> = HashMap::new();

        // decision
        let dec_url = dec_backend.as_ref().map(|b| b.base_url.clone());
        if let (Some(url), Some(b)) = (dec_url.as_deref(), dec_backend.as_ref()) {
            if same_origin(&b.base_url, url) && !b.health_headers().is_empty() {
                auth_headers.insert("decision".into(), b.health_headers().to_vec());
            }
        }
        effective.insert("decision".into(), dec_url);

        // sensitivity: its own address (machine, else COWORK_SENSITIVITY_DECISION_URL), or None while shared
        let sens_url = sens_machine.or_else(|| {
            env("COWORK_SENSITIVITY_DECISION_URL")
                .as_deref()
                .and_then(|u| parse_service_url(u.trim(), false))
                .map(|u| u.base_url)
        });
        if let (Some(url), Some(b)) = (sens_url.as_deref(), sens_backend.as_ref()) {
            if same_origin(&b.base_url, url) && !b.health_headers().is_empty() {
                auth_headers.insert("sensitivity".into(), b.health_headers().to_vec());
            }
        }
        effective.insert("sensitivity".into(), sens_url);

        // ocr & documents
        let workers = document_workers::read(app_clone.config.data_dir.as_deref())
            .map_err(|_| unavailable())?;
        effective.insert(
            "ocr".into(),
            workers
                .resolve(WorkerKind::Ocr)
                .url
                .filter(|s| !s.trim().is_empty())
                .or_else(|| env("OCR_BASE_URL").filter(|s| !s.trim().is_empty())),
        );
        let doc_resolved = workers.resolve(WorkerKind::Documents);
        let doc_url = doc_resolved
            .url
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env("DOCLING_BASE_URL").filter(|s| !s.trim().is_empty()));
        if let Some(ref url) = doc_url {
            let own_doc_host = env("DOCLING_BASE_URL")
                .as_deref()
                .map(crate::decision_state::host_of)
                .unwrap_or_default();
            let same_host = !doc_resolved.machine
                || (!own_doc_host.is_empty()
                    && crate::decision_state::host_of(url) == own_doc_host);
            if same_host {
                if let Some(key) = env("DOCLING_API_KEY").and_then(|k| {
                    let trimmed = k.trim();
                    ((1..=256).contains(&trimmed.len())
                        && trimmed.bytes().all(|b| (0x21..=0x7e).contains(&b)))
                    .then(|| trimmed.to_owned())
                }) {
                    auth_headers.insert(
                        "documents".into(),
                        vec![("Authorization".into(), format!("Bearer {key}"))],
                    );
                }
            }
        }
        effective.insert("documents".into(), doc_url);

        // embedding
        let emb_url = app_clone.config.data_dir.as_deref().and_then(|dir| {
            let seed = embedding_worker::runtime::seed(env).ok()?;
            let cfg = embedding_worker::runtime::load_config(dir, &seed).ok()?;
            cfg.active.base_url.filter(|s| !s.trim().is_empty())
        });
        effective.insert("embedding".into(), emb_url);

        // reranker
        let rerank_url = match crate::reranker_routes::read(&app_clone, None) {
            Ok(snap) => {
                let t = snap.rerank_target();
                if t.enabled {
                    t.base_url.filter(|s| !s.trim().is_empty())
                } else {
                    None
                }
            }
            Err(_) => return Err(unavailable()),
        };
        effective.insert("reranker".into(), rerank_url);

        // chat roles
        let mut chat_targets = HashMap::new();
        for (service, role) in CHAT_SERVICES {
            let t = registry::target(&registry_state, role);
            if !t.is_null() {
                if let Some(u) = t.get("baseUrl").and_then(Value::as_str) {
                    effective.insert((*service).to_owned(), Some(u.to_owned()));
                }
                chat_targets.insert((*service).to_owned(), t);
            }
        }

        let engine = local_engine_target(&env);

        Ok(ProbesContext {
            registry_state,
            effective,
            auth_headers,
            chat_targets,
            engine,
            tune_results,
        })
    })
    .await
    .map_err(|_| unavailable())??;

    // Attach effective `url` to each service row (`withUrls`).
    if let Some(services) = view.get_mut("services").and_then(Value::as_array_mut) {
        for s in services.iter_mut() {
            if let Some(id) = s.get("id").and_then(Value::as_str).map(ToOwned::to_owned) {
                if let Some(url_opt) = ctx.effective.get(&id) {
                    if let Some(obj) = s.as_object_mut() {
                        obj.insert(
                            "url".into(),
                            url_opt
                                .as_ref()
                                .map_or(Value::Null, |u| Value::String(u.clone())),
                        );
                    }
                }
            }
        }
    }

    let loader_host = loader_hostname(app).await;
    let host_identity = registry::HostIdentity::from_env(
        &|k| {
            app.config
                .host_identity_env
                .get(k)
                .or_else(|| std::env::var(k).ok())
        },
        loader_host,
        ctx.effective.clone(),
    );
    view = registry::apply_host_identity(view, &ctx.registry_state, &host_identity);

    if !health {
        return Ok(view);
    }

    struct ProbeTarget {
        service: String,
        url: Option<String>,
        decision: bool,
        headers: Vec<(String, String)>,
        path: String,
        fallback: Option<String>,
    }

    // Build probe targets
    let mut target_specs: Vec<ProbeTarget> = Vec::new();
    for service in [
        "decision",
        "sensitivity",
        "embedding",
        "reranker",
        "ocr",
        "documents",
    ] {
        let url = ctx.effective.get(service).cloned().flatten();
        let headers = ctx.auth_headers.get(service).cloned().unwrap_or_default();
        let fallback = matches!(service, "decision" | "sensitivity").then(|| "/v1/models".into());
        target_specs.push(ProbeTarget {
            service: service.to_owned(),
            url,
            decision: service == "decision",
            headers,
            path: "/health".into(),
            fallback,
        });
    }
    for (service, _) in CHAT_SERVICES {
        if let Some(Some(url)) = ctx.effective.get(*service) {
            target_specs.push(ProbeTarget {
                service: (*service).to_owned(),
                url: Some(url.clone()),
                decision: false,
                headers: Vec::new(),
                path: "/health".into(),
                fallback: None,
            });
        }
    }
    if let Some(eng) = ctx.engine {
        target_specs.push(ProbeTarget {
            service: "engine".to_owned(),
            url: Some(eng.url),
            decision: false,
            headers: eng.headers,
            path: eng.path,
            fallback: None,
        });
    }

    // Probe all targets in parallel
    let mut join_set = tokio::task::JoinSet::new();
    for spec in target_specs {
        let app_for_probe = Arc::clone(app);
        join_set.spawn(async move {
            let res = match spec.url.as_deref() {
                Some(base) => {
                    probe_cached(
                        &app_for_probe.machines.probes,
                        base,
                        spec.decision,
                        &spec.headers,
                        &spec.path,
                        spec.fallback.as_deref(),
                    )
                    .await
                }
                None => json!({ "state": "unknown" }),
            };
            (spec.service, res)
        });
    }

    let mut services_health = serde_json::Map::new();
    while let Some(joined) = join_set.join_next().await {
        if let Ok((service, res)) = joined {
            services_health.insert(service, res);
        }
    }

    let mut machines_health = serde_json::Map::new();
    let mut reasons = serde_json::Map::new();
    let mut failing = serde_json::Map::new();
    if let Some(machines) = view.get("machines").and_then(Value::as_array) {
        for m in machines {
            let Some(m_id) = m.get("id").and_then(Value::as_str) else {
                continue;
            };
            let mut list: Vec<&Value> = Vec::new();
            let mut named: Vec<(&str, &Value)> = Vec::new();
            if let Some(svcs) = m.get("services").and_then(Value::as_array) {
                for s in svcs {
                    if let Some(sid) = s.as_str() {
                        if let Some(val) = services_health.get(sid) {
                            list.push(val);
                            named.push((sid, val));
                        }
                    }
                }
            }
            let is_engine_host = m_id == "local"
                || m_id == "engine"
                || m.get("engineHost").and_then(Value::as_bool) == Some(true);
            if is_engine_host {
                if let Some(eng) = services_health.get("engine") {
                    list.push(eng);
                    named.push(("engine", eng));
                }
            }
            machines_health.insert(m_id.to_owned(), Value::String(machine_state(&list).into()));
            let why = machine_reason(&list);
            if !why.is_empty() {
                reasons.insert(m_id.to_owned(), Value::String(why));
                let bad = machine_failing(&named);
                if !bad.is_empty() {
                    failing.insert(m_id.to_owned(), Value::String(bad));
                }
            }
        }
    }

    // Measurements for active chat roles whose machine is up
    let mut measured = serde_json::Map::new();
    let mut meas_set = tokio::task::JoinSet::new();
    for (service, _) in CHAT_SERVICES {
        if services_health
            .get(*service)
            .and_then(|v| v.get("state"))
            .and_then(Value::as_str)
            != Some("up")
        {
            continue;
        }
        let Some(target) = ctx.chat_targets.get(*service).cloned() else {
            continue;
        };
        let app_for_meas = Arc::clone(app);
        let svc_id = (*service).to_owned();
        meas_set.spawn(async move {
            let base = target.get("baseUrl").and_then(Value::as_str).unwrap_or("");
            let model = target.get("model").and_then(Value::as_str).unwrap_or("");
            let f = facts_cached(&app_for_meas.machines.probes, base, model).await;
            (svc_id, target, f)
        });
    }
    while let Some(joined) = meas_set.join_next().await {
        if let Ok((svc_id, target, f)) = joined {
            let machine_id = target
                .get("machine")
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let model = target.get("model").and_then(Value::as_str).unwrap_or("");
            let tuned = ctx.tune_results.iter().find(|r| {
                r.get("machineId").and_then(Value::as_str) == Some(machine_id)
                    && r.get("model").and_then(Value::as_str) == Some(model)
            });
            let mut not_measured: Vec<&str> = NOT_MEASURED_ON_MACHINES.to_vec();
            let mut entry = json!({
                "contextTokens": f.context_tokens,
                "thinking": f.thinking,
                "vision": f.vision,
                "notMeasured": not_measured,
            });
            if let Some(t) = tuned {
                let spec_measured = t
                    .get("speculative")
                    .and_then(|s| s.get("measured"))
                    .and_then(Value::as_bool)
                    == Some(true);
                not_measured.retain(|k| {
                    *k != "autotune" && !(*k == "speculativeDecoding" && spec_measured)
                });
                entry["tune"] = t.clone();
                entry["notMeasured"] = json!(not_measured);
            }
            measured.insert(svc_id, entry);
        }
    }

    let mut health_obj = serde_json::Map::new();
    health_obj.insert("services".into(), Value::Object(services_health));
    health_obj.insert("machines".into(), Value::Object(machines_health));
    health_obj.insert("reasons".into(), Value::Object(reasons));
    health_obj.insert("failing".into(), Value::Object(failing));
    if !measured.is_empty() {
        health_obj.insert("measured".into(), Value::Object(measured));
    }

    if let Some(obj) = view.as_object_mut() {
        obj.insert("health".into(), Value::Object(health_obj));
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parse_switch_is_strict_and_never_echoes_bad_values() {
        assert_eq!(parse_switch(None), Ok(false));
        assert_eq!(parse_switch(Some("")), Ok(false));
        assert_eq!(parse_switch(Some("0")), Ok(false));
        assert_eq!(parse_switch(Some("1")), Ok(true));
        for bad in ["true", "rust", "yes", "on", "2", "secret-probe-val"] {
            let res = parse_switch(Some(bad));
            assert!(res.is_err(), "expected error for {bad:?}");
            if let Err(err) = res {
                assert!(err.contains(SWITCH), "{err}");
                assert!(!err.contains(bad), "must not echo raw value: {err}");
            }
        }
    }

    #[test]
    fn health_url_extracts_origin_and_appends_path() {
        assert_eq!(
            health_url("http://192.168.1.50:8080/v1", "/health").as_deref(),
            Some("http://192.168.1.50:8080/health")
        );
        assert_eq!(
            health_url("https://box.local/api", "/v1/models").as_deref(),
            Some("https://box.local/v1/models")
        );
        assert_eq!(health_url("ftp://192.168.1.50", "/health"), None);
        assert_eq!(health_url("not-a-url", "/health"), None);
    }

    #[test]
    fn props_facts_of_matches_node_contract() {
        let body = json!({
            "default_generation_settings": { "n_ctx": 32768 },
            "chat_template": "{% if enable_thinking %}think{% endif %}",
            "modalities": { "vision": true }
        });
        assert_eq!(props_facts_of(&body), (Some(32768), Some(true), Some(true)));

        // Out-of-range context and partial word must not match
        let edge = json!({
            "default_generation_settings": { "n_ctx": 1024 },
            "chat_template": "disable_enable_thinking_flag",
            "modalities": { "vision": "yes" }
        });
        assert_eq!(props_facts_of(&edge), (None, Some(false), None));

        // Huge n_ctx (> 2_000_000) rejected
        let huge = json!({ "default_generation_settings": { "n_ctx": 99_999_999 } });
        assert_eq!(props_facts_of(&huge), (None, None, None));
    }

    #[test]
    fn machine_state_reason_and_failing_match_node_precedence() {
        let up = json!({"state": "up"});
        let down = json!({"state": "down", "reason": "http-503"});
        let unreach = json!({"state": "unreachable", "reason": "timeout"});
        let unknown = json!({"state": "unknown"});

        assert_eq!(machine_state(&[&unknown]), "idle");
        assert_eq!(machine_state(&[&up, &unknown]), "up");
        assert_eq!(machine_state(&[&up, &down]), "down");
        assert_eq!(machine_state(&[&down, &unreach]), "unreachable");

        assert_eq!(machine_reason(&[&up, &down, &unreach]), "timeout");
        assert_eq!(machine_reason(&[&up, &down]), "http-503");
        assert_eq!(machine_reason(&[&up]), "");

        assert_eq!(
            machine_failing(&[("decision", &down), ("embedding", &unreach)]),
            "embedding"
        );
        assert_eq!(
            machine_failing(&[("decision", &up), ("reranker", &down)]),
            "reranker"
        );
    }

    #[tokio::test]
    async fn facts_cached_requests_props_with_autoload_false() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_srv = std::sync::Arc::clone(&seen);
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let seen_srv = std::sync::Arc::clone(&seen_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let target = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_owned();
                    seen_srv.lock().unwrap().push(target.clone());
                    let body = if target.starts_with("/props") {
                        r#"{"default_generation_settings":{"n_ctx":32768},"modalities":{"vision":true}}"#
                    } else {
                        r#"{"data":[{"id":"qa-m"}]}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let cache = ProbeCache::default();
        let facts = facts_cached(&cache, &format!("http://{addr}"), "qa-m").await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), srv).await;
        assert_eq!(facts.context_tokens, Some(32768));
        assert_eq!(facts.vision, Some(true));
        let targets = seen.lock().unwrap().clone();
        assert!(
            targets
                .iter()
                .any(|t| t == "/props?model=qa-m&autoload=false"),
            "expected /props?model=qa-m&autoload=false, saw {targets:?}"
        );
    }
}
