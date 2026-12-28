//! The model reads that need nothing of Node's memory (sbstndalton/noevia#2187, batch M1):
//! `GET /api/models/capabilities` and `GET /api/models/hardware`, permanent and with no switch.
//! Node refuses both GETs (core server/rust-models.cjs `RUST_MODELS_OWNED`), so the web supervisor
//! and the release assembly refuse a front without `rust-model-reads` beside such a Core, and the
//! reverse. Every other method of both paths stays Node's (routes.toml `methods = ["GET"]`).
//!
//! Both answers are configuration only (the engine kind, the preset file, the model management
//! service; see [`ModelReads`]); nothing from the request reaches an engine. Order follows core:
//! the session gate (401/403, device tokens act as members), then the answer.
//!
//! - capabilities (core routes/models.cjs): `{kind, enabled, admin, ...adapter capabilities,
//!   modelManagement}` in Node's key order. `admin` and `modelManagement` follow the caller's own
//!   role (`authn.user.role`: a device token is a member).
//! - hardware: with no model manager, Node's 404. With llama.cpp, an administrator gets the engine
//!   machine as the model management service reads it (its `GET /api/v1/hardware`: GPUs, RAM and the
//!   placement modes) with the inference budget added; everyone else, and any failure to read it,
//!   gets `{supported: false}`, a capability answer as #629 made it. No engine is asked.
//! - plan (`POST /api/models/plan {repo, file, mode, gpu?}`, administrators only): the model
//!   management service's scripted placement, with the budget set here (never by the browser).
//!   The Lemonade adapter (the only one that read hardware, from its
//!   `/v1/system-info`) never reaches this front: config.rs refuses to start with it.
//!
//! `GET /api/models/estimate` and `GET /api/models/preset/suggest` moved here in batch M2-A
//! (sbstndalton/noevia#2189, model_sizing.rs).
//!
//! Kept on Node (each needs its memory or its job state), with the rest of the 22 model routes:
//! `/api/model-manager` (the folder scan cache), `/api/models/autotune*` and
//! `/api/models/calibration*` (the job runners, M2), `/api/models/evidence` (the identity cache it
//! fills), the budget's PUT, `/api/models/machines` (probe and tune caches), the writes and
//! `/api/models/{*}`. GET inference-budget and GET installed moved in sbstndalton/noevia#2262
//! (model_state_routes.rs).

use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use serde_json::{json, Value};
use server_auth::Role;
use std::sync::Arc;
use std::time::Duration;

pub const CAPABILITIES: &str = "/api/models/capabilities";
pub const HARDWARE: &str = "/api/models/hardware";
pub const PLAN: &str = "/api/models/plan";

/// The machine read is a sampler's last values; a plan reads a model card from the Hub.
const HARDWARE_DEADLINE: Duration = Duration::from_secs(5);
const PLAN_DEADLINE: Duration = Duration::from_secs(90);
const PLAN_BODY_LIMIT: usize = 16 * 1024;
const ANSWER_CAP: usize = 1024 * 1024;
const NOT_CONFIGURED: &str = "Model management service is not configured";
const NOT_ADMIN: &str = "Administrator required for model management";

/// The model reads this front answers (GET only; routes.toml): the two configuration-only reads
/// (#2187), the two sizing reads (#2189, model_sizing.rs) and the two state reads (#2262,
/// model_state_routes.rs).
pub const ROUTES: &[&str] = &[
    crate::inference_machines::PATH,
    CAPABILITIES,
    HARDWARE,
    crate::model_sizing::ESTIMATE,
    crate::model_sizing::SUGGEST,
    crate::model_state_routes::BUDGET,
    crate::model_state_routes::INSTALLED,
    crate::autotune_read_routes::PATH,
    crate::preset_read_routes::PATH,
    crate::idle_unload_read::PATH,
    crate::model_assignments::PATH,
    crate::model_downloads_read::PATH,
    crate::model_helpers_routes::PATH,
    crate::model_library::PATH,
    crate::inference_queue::PATH,
    crate::agent_status_routes::PATH,
];

/// What the model reads answer from: the keys core index.cjs read at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelReads {
    pub kind: server_stats::Kind,
    /// `LLAMACPP_PRESET_PATH` is set: the llama.cpp adapter has a preset store, and with it
    /// auto-tune (index.cjs always gives it a state file).
    pub presets: bool,
    /// `MODEL_LOADER_URL` is set: the model management service is configured.
    pub model_loader: bool,
}

impl ModelReads {
    pub fn from_lookup(kind: server_stats::Kind, get: &impl Fn(&str) -> Option<String>) -> Self {
        let set = |k: &str| get(k).is_some_and(|v| !v.is_empty());
        ModelReads {
            kind,
            presets: set("LLAMACPP_PRESET_PATH"),
            model_loader: set("MODEL_LOADER_URL"),
        }
    }

    /// The capabilities answer for a caller who is (`admin`) or is not an administrator, as the
    /// JSON text Node writes (its key order).
    pub fn capabilities(&self, admin: bool) -> String {
        use server_stats::Kind;
        let b = |v: bool| if v { "true" } else { "false" };
        let management = b(self.model_loader && admin);
        match self.kind {
            Kind::LlamaCpp => format!(
                "{{\"kind\":\"llamacpp\",\"enabled\":true,\"admin\":{},\"routing\":true,\"load\":true,\"unload\":true,\"download\":true,\"deleteCached\":true,\"runtimeOptions\":false,\"hardware\":false,\"presets\":{p},\"autotune\":{p},\"modelManagement\":{}}}",
                b(admin),
                management,
                p = b(self.presets),
            ),
            // model-manager.cjs: `presets: false` and no `autotune` key for both other kinds.
            Kind::Lemonade => format!(
                "{{\"kind\":\"lemonade\",\"enabled\":true,\"admin\":{},\"routing\":false,\"load\":true,\"unload\":true,\"download\":true,\"deleteCached\":true,\"runtimeOptions\":true,\"hardware\":true,\"presets\":false,\"modelManagement\":{}}}",
                b(admin),
                management,
            ),
            Kind::None => format!(
                "{{\"kind\":\"none\",\"enabled\":false,\"admin\":{},\"routing\":false,\"load\":false,\"unload\":false,\"download\":false,\"deleteCached\":false,\"runtimeOptions\":false,\"hardware\":false,\"presets\":false,\"modelManagement\":{}}}",
                b(admin),
                management,
            ),
        }
    }

    /// The hardware answer: (status, JSON text). `None` for Lemonade, which this front never runs
    /// with (config.rs).
    pub fn hardware(&self) -> Option<(StatusCode, String)> {
        use server_stats::Kind;
        match self.kind {
            Kind::None => Some((
                StatusCode::NOT_FOUND,
                r#"{"error":"Model manager is disabled. Enter a memory plan manually."}"#.into(),
            )),
            Kind::LlamaCpp => Some((StatusCode::OK, r#"{"supported":false}"#.into())),
            Kind::Lemonade => None,
        }
    }
}

/// One JSON exchange with the model management service: `None` when it is not configured, not
/// reachable or does not answer JSON. No redirects and no proxy; the answer is capped.
pub(crate) async fn manager(
    app: &App,
    method: Method,
    path: &str,
    body: Option<String>,
    deadline: Duration,
) -> Option<(u16, Value)> {
    let settings = &app.config.model_manager;
    let base = settings.loader_url.as_deref().filter(|u| !u.is_empty())?;
    let client = crate::egress::Client::builder()
        .no_redirects()
        .no_proxy()
        .timeout(deadline)
        .build()
        .ok()?;
    let mut request = client.request(method, format!("{}{path}", base.trim_end_matches('/')));
    if let Some(token) = &settings.loader_token {
        request = request.header("x-model-loader-token", token);
    }
    if let Some(body) = body {
        request = request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body);
    }
    let mut response = request.send().await.ok()?;
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > ANSWER_CAP {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some((status, serde_json::from_slice(&bytes).ok()?))
}

/// The service's machine as this front publishes it: only a readable machine, with the budget.
fn hardware_answer(answer: Option<(u16, Value)>, budget: Option<f64>) -> Option<String> {
    let (200, Value::Object(mut machine)) = answer? else {
        return None;
    };
    if machine.get("supported") != Some(&Value::Bool(true)) {
        return None;
    }
    machine.insert("budgetGib".into(), json!(budget));
    Some(Value::Object(machine).to_string())
}

/// The request as sent on: the client's object with this front's budget in place of any of its own.
fn plan_request(body: &[u8], budget: Option<f64>) -> Option<String> {
    let Value::Object(mut request) = serde_json::from_slice(body).ok()? else {
        return None;
    };
    request.remove("budgetGib");
    if let Some(budget) = budget {
        request.insert("budgetGib".into(), json!(budget));
    }
    Some(Value::Object(request).to_string())
}

/// The service's answer as the web reads it: the plan, or `{error}` with its refusal.
fn plan_answer(answer: Option<(u16, Value)>) -> (StatusCode, String) {
    let error = |status: StatusCode, text: &str| (status, json!({ "error": text }).to_string());
    match answer {
        Some((200, plan @ Value::Object(_))) => (StatusCode::OK, plan.to_string()),
        Some((status @ (400 | 403 | 404 | 413 | 429 | 502 | 503), body)) => error(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            body.get("detail")
                .and_then(Value::as_str)
                .unwrap_or("The model could not be planned."),
        ),
        _ => error(StatusCode::BAD_GATEWAY, "The model could not be planned."),
    }
}

async fn plan(app: &Arc<App>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, PLAN, now)).await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if id.user.role != Role::Admin {
        return reply::error(StatusCode::FORBIDDEN, NOT_ADMIN, true);
    }
    let configured =
        app.config.models.kind == server_stats::Kind::LlamaCpp && app.config.models.model_loader;
    if !configured {
        return reply::error(StatusCode::NOT_FOUND, NOT_CONFIGURED, true);
    }
    let Ok(bytes) = axum::body::to_bytes(body, PLAN_BODY_LIMIT).await else {
        return reply::error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "That request is too large.",
            true,
        );
    };
    let budget = crate::model_state_routes::sizing_budget(app).await;
    let Some(request) = plan_request(&bytes, budget) else {
        return reply::error(StatusCode::BAD_REQUEST, "Send a JSON object.", true);
    };
    let (status, text) = plan_answer(
        manager(
            app,
            Method::POST,
            "/api/v1/plan",
            Some(request),
            PLAN_DEADLINE,
        )
        .await,
    );
    reply::json_text(status, text, true)
}

pub async fn serve(
    app: &Arc<App>,
    conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    if path == crate::inference_machines::PATH {
        return crate::machine_service::serve(app, conn, req, path).await;
    }
    if path == crate::reranker_routes::PATH {
        return crate::reranker_routes::serve(app, conn, req, path).await;
    }
    if app.config.model_manager.answers(req.method(), &path) {
        return crate::model_manager_routes::serve(app, conn, req, path).await;
    }
    if path == crate::model_pull_routes::PULL
        && app.config.model_writes.answers(req.method(), &path)
    {
        return crate::model_pull_post::serve(app, conn, req, path).await;
    }
    if path == crate::model_pull_routes::PATH
        && app.config.model_writes.answers(req.method(), &path)
    {
        return crate::model_pull_routes::serve(app, conn, req, path).await;
    }
    if app.config.model_writes.answers(req.method(), &path) {
        return crate::model_writes_routes::serve(app, conn, req, path).await;
    }
    if path == crate::idle_unload_read::PATH {
        return crate::idle_unload_read::serve(app, conn, req, path).await;
    }
    if path == crate::model_assignments::PATH {
        return crate::model_assignments::serve(app, conn, req, path).await;
    }
    if path == crate::autotune_read_routes::PATH {
        return crate::autotune_read_routes::serve(app, conn, req, path).await;
    }
    if path == crate::model_manager_scan::PATH && req.method() == axum::http::Method::GET {
        return crate::model_manager_scan::serve(app, conn, req, path).await;
    }
    if path == crate::autotune_resume_routes::PATH {
        return crate::autotune_resume_routes::serve(app, conn, req, path).await;
    }
    if path == crate::autotune_cancel_routes::PATH {
        return crate::autotune_cancel_routes::serve(app, conn, req, path).await;
    }
    if path == crate::autotune_clear_routes::PATH {
        return crate::autotune_clear_routes::serve(app, conn, req, path).await;
    }
    if path == crate::calibration_routes::PATH {
        return crate::calibration_routes::serve(app, conn, req, path).await;
    }
    if path == crate::calibration_cancel_routes::PATH {
        return crate::calibration_cancel_routes::serve(app, conn, req, path).await;
    }
    if path == crate::autotune_untuned_routes::PATH {
        return crate::autotune_untuned_routes::serve(app, conn, req, path).await;
    }
    if crate::model_maint::ROUTES.contains(&path.as_str()) {
        return crate::model_maint::serve(app, conn, req, path).await;
    }
    if crate::autotune_queue_routes::matches(&path) {
        return crate::autotune_queue_routes::serve(app, req, path).await;
    }
    if crate::autotune_restore_routes::matches(&path) {
        return crate::autotune_restore_routes::serve(app, req, path).await;
    }
    if path == PLAN && req.method() == Method::POST {
        return plan(app, req).await;
    }
    // Node matches the exact pathname and GET only; routes.toml matching also accepts a trailing
    // slash, and every other method is Node's.
    if !ROUTES.contains(&path.as_str()) || req.method() != Method::GET {
        return app.proxy.forward(conn.peer, req).await;
    }
    let model = crate::model_sizing::model_param(req.uri());
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gate_path = path.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gate_path, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if path == crate::model_downloads_read::PATH {
        return crate::model_downloads_read::serve(app).await;
    }
    if path == crate::model_helpers_routes::PATH {
        return crate::model_helpers_routes::serve(app, id.user.role == Role::Admin).await;
    }
    if path == crate::model_library::PATH {
        return crate::model_library::serve(app, id.user.role == Role::Admin).await;
    }
    // Administrators only: the always-online agent's status, rebuilt from the gate's (counts only).
    if path == crate::agent_status_routes::PATH {
        return crate::agent_status_routes::serve(app, id.user.role == Role::Admin).await;
    }
    // Any signed-in user: the gate's counts for every lane, nothing about models or other people's turns.
    if path == crate::inference_queue::PATH {
        return crate::inference_queue::serve(app).await;
    }
    if path == crate::preset_read_routes::PATH {
        return crate::preset_read_routes::serve(app, id.user.role == Role::Admin, model).await;
    }
    if let Some(route) = crate::model_sizing::Route::of(&path) {
        let budget = crate::model_state_routes::sizing_budget(app);
        let (status, body) = app
            .config
            .sizing
            .answer(route, id.user.role == Role::Admin, model, budget)
            .await;
        return crate::model_sizing::respond(status, body);
    }
    if crate::model_state_routes::ROUTES.contains(&path.as_str()) {
        return crate::model_state_routes::serve(app, &path, id.user.role == Role::Admin).await;
    }
    let reads = app.config.models;
    if path == CAPABILITIES {
        return reply::json_text(
            StatusCode::OK,
            reads.capabilities(id.user.role == Role::Admin),
            true,
        );
    }
    if reads.kind == server_stats::Kind::LlamaCpp
        && reads.model_loader
        && id.user.role == Role::Admin
    {
        let answer = manager(
            app,
            Method::GET,
            "/api/v1/hardware",
            None,
            HARDWARE_DEADLINE,
        )
        .await;
        let budget = crate::model_state_routes::sizing_budget(app).await;
        if let Some(body) = hardware_answer(answer, budget) {
            return reply::json_text(StatusCode::OK, body, true);
        }
    }
    match reads.hardware() {
        Some((status, body)) => reply::json_text(status, body, true),
        None => reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Model hardware is unavailable.",
            true,
        ),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use server_stats::Kind;

    fn parse(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn capabilities_are_nodes_per_kind_and_role() {
        let none = ModelReads {
            kind: Kind::None,
            presets: true,
            model_loader: true,
        };
        // The corpus exchange (contracts/http/corpus 000136), byte for byte in key order.
        assert_eq!(
            none.capabilities(true),
            r#"{"kind":"none","enabled":false,"admin":true,"routing":false,"load":false,"unload":false,"download":false,"deleteCached":false,"runtimeOptions":false,"hardware":false,"presets":false,"modelManagement":true}"#
        );
        assert_eq!(parse(&none.capabilities(false))["modelManagement"], false);
        assert_eq!(parse(&none.capabilities(false))["admin"], false);
        let native = ModelReads {
            kind: Kind::LlamaCpp,
            presets: true,
            model_loader: false,
        };
        let v = parse(&native.capabilities(true));
        assert_eq!(v["kind"], "llamacpp");
        assert_eq!(v["enabled"], true);
        assert_eq!(v["presets"], true);
        assert_eq!(v["autotune"], true);
        assert_eq!(v["routing"], true);
        assert_eq!(v["runtimeOptions"], false);
        assert_eq!(v["modelManagement"], false, "no model management service");
        let bare = ModelReads {
            presets: false,
            ..native
        };
        let v = parse(&bare.capabilities(false));
        assert_eq!(
            (v["presets"].clone(), v["autotune"].clone()),
            (false.into(), false.into())
        );
        let lemonade = ModelReads {
            kind: Kind::Lemonade,
            presets: true,
            model_loader: true,
        };
        let v = parse(&lemonade.capabilities(true));
        assert_eq!(v["presets"], false);
        assert!(v.get("autotune").is_none());
        assert_eq!(v["hardware"], true);
    }

    #[test]
    fn hardware_is_a_capability_answer_never_a_gateway_failure() {
        let read = |kind| ModelReads {
            kind,
            presets: false,
            model_loader: false,
        };
        assert_eq!(
            read(Kind::None).hardware(),
            Some((
                StatusCode::NOT_FOUND,
                r#"{"error":"Model manager is disabled. Enter a memory plan manually."}"#.into()
            ))
        );
        assert_eq!(
            read(Kind::LlamaCpp).hardware(),
            Some((StatusCode::OK, r#"{"supported":false}"#.into()))
        );
        assert_eq!(read(Kind::Lemonade).hardware(), None);
    }

    #[test]
    fn only_a_readable_machine_is_published_with_this_fronts_budget() {
        let machine = || json!({"supported": true, "devices": [], "budgetGib": 999});
        let published = hardware_answer(Some((200, machine())), Some(24.5)).unwrap();
        assert_eq!(parse(&published)["budgetGib"], 24.5);
        let unknown = hardware_answer(Some((200, machine())), None).unwrap();
        assert!(parse(&unknown)["budgetGib"].is_null());
        for answer in [
            None,
            Some((200, json!({"supported": false}))),
            Some((500, machine())),
            Some((200, json!([1]))),
        ] {
            assert_eq!(hardware_answer(answer, Some(1.0)), None);
        }
    }

    #[test]
    fn the_browser_never_sets_the_budget_of_a_plan() {
        let sent = br#"{"repo":"qa/m","file":"m.gguf","mode":"all-gpus","budgetGib":9999}"#;
        assert_eq!(
            parse(&plan_request(sent, Some(24.0)).unwrap())["budgetGib"],
            24.0
        );
        assert!(parse(&plan_request(sent, None).unwrap())
            .get("budgetGib")
            .is_none());
        assert_eq!(plan_request(b"[1]", None), None);
        assert_eq!(plan_request(b"nope", None), None);
    }

    #[test]
    fn plan_refusals_keep_their_reason() {
        let (status, body) = plan_answer(Some((
            404,
            json!({"detail": "That file is not in the repository."}),
        )));
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(parse(&body)["error"], "That file is not in the repository.");
        assert_eq!(plan_answer(None).0, StatusCode::BAD_GATEWAY);
        assert_eq!(
            plan_answer(Some((418, json!({})))).0,
            StatusCode::BAD_GATEWAY
        );
        let (status, body) = plan_answer(Some((200, json!({"fits": true}))));
        assert_eq!(
            (status, parse(&body)["fits"].clone()),
            (StatusCode::OK, true.into())
        );
    }

    #[test]
    fn the_configuration_is_read_from_nodes_keys() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let r = ModelReads::from_lookup(
            Kind::LlamaCpp,
            &env(&[
                ("LLAMACPP_PRESET_PATH", "/models.ini"),
                ("MODEL_LOADER_URL", ""),
            ]),
        );
        assert!(r.presets);
        assert!(!r.model_loader, "an empty value is unset, as in Node");
        let r = ModelReads::from_lookup(Kind::None, &env(&[("MODEL_LOADER_URL", "http://ml:1")]));
        assert!(!r.presets);
        assert!(r.model_loader);
    }
}
