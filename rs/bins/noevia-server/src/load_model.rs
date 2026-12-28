//! `POST /api/models/load` and `POST /api/models/unload` (core `routes/models.cjs`, #545, #548, #697, #2115): load or
//! unload one model on the llama.cpp router, through the inference gate and the inference budget, never around them.
//!
//! Load, in Core's order: the body (400), management disabled (404), the system-model and sidecar refusals (409),
//! a preset whose file is gone (409, #545), speculative decoding asked for (400), then the work. The work is: the
//! budget decision (Core's own, `loadRefusal`, over the fence of the memory watchdog; a refusal is a 409 whose text
//! the route does not pass on, so it answers 502 `load failed: 409`; except the machine's own refusal, `reason:
//! machineRam` (not enough real free memory), which is a 409 with its `error`, `code`, `reason` and `machine`), a lease from the gate (the one-model-at-a-time
//! queue; a refusal of the gate is passed on as it is), the router's listing (a sleeping model is left to wake on
//! its next request), the router's load under that lease, and the wait for the model to become ready. The router's
//! own fence ([`crate::model_maint::router::Router`]) stands under every native load, so a model the watchdog
//! unloaded stays refused even when Core does not answer. The lease is given back when the work ends; a client that
//! leaves while the load waits in the queue starts no switch (the handler is not spawned, so its future is dropped).
//!
//! Unload: the router's unload (the gate refuses a model that is answering a request: 409 `model_in_use`, with
//! `canForce` when this process has the gate's admin token), or with `force: true` the forced unload that ends what
//! the model is answering (admin token needed).
//!
//! Differences from Core, on purpose: a body of JSON `null` is `name required` (Core threw a TypeError); a name that is
//! not a string is `name required`. Same as the delete and prune routes, an engine other than llama.cpp is "model
//! management is disabled" here, which includes Core's `mtp` path for those engines (the llama.cpp answer, 400, is
//! native).
//! While a job of this process holds the engine (a reload, a calibration) both verbs answer Core's 503 `Internal
//! error` (the thrown maintenance refusal, as its error handler shows it).
use crate::delete_model::{answer, refusal_of, refuse, Answer};
use crate::model_maint::router::{self, Router};
use crate::App;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const LOAD: &str = "/api/models/load";
pub const UNLOAD: &str = "/api/models/unload";

const SYSTEM_MODEL_LOAD_REASON: &str =
    "System routing model runs in its own service — it is not loaded or unloaded here";
const SIDECAR_MODEL_LOAD_REASON: &str = "A running sidecar (embedding or reranking) manages this model — it is not loaded or unloaded here";
const MISSING_MODEL_FILE_REASON: &str =
    "This preset points at a model file that is not in the models folder — it cannot be loaded";
const PINNED_MODEL_UNLOAD_REASON: &str =
    "The pinned brain model is protected from unloads unless allowPinnedUnload is set.";
const LOAD_UNCHECKED: &str = "The load could not be checked against the inference memory budget.";
const START_WAIT: Duration = Duration::from_secs(120);
const READY_WAIT: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, PartialEq)]
pub enum Verb {
    Load,
    Unload,
}

/// Core's thrown-error answer (`errorResponse`): the text of an internal failure is never shown.
fn internal(status: u16) -> Answer {
    refuse(status, "Internal error")
}

fn failed(verb: Verb, status: u16) -> Answer {
    let what = if verb == Verb::Load { "load" } else { "unload" };
    refuse(502, &format!("{what} failed: {status}"))
}

/// A refusal of the gate (or the engine) as the route answers it, with `extra` pairs after Node's own.
fn refused(status: u16, body: &Option<Value>, extra: &[(&str, Value)]) -> Option<Answer> {
    let (status, code, error, retryable) = refusal_of(status, body)?;
    let mut pairs = vec![
        ("error", json!(error)),
        ("code", json!(code)),
        ("retryable", json!(retryable)),
    ];
    pairs.extend(extra.iter().map(|(k, v)| (*k, v.clone())));
    Some(answer(status, &pairs))
}

/// `alreadyRunning`: the router says it already runs the model.
fn already_running(status: u16, body: &Option<Value>) -> bool {
    status == 400
        && body.as_ref().is_some_and(|b| {
            b.to_string()
                .to_ascii_lowercase()
                .contains("already running")
        })
}

pub async fn run(app: &Arc<App>, verb: Verb, raw: &str) -> Answer {
    run_with(app, verb, raw, false).await
}

/// The load a waiting agent run asks for (noevia#4085). Nobody pressed a button, so it is refused for now (503) when
/// a chat model is loaded or loading once the gate's lease is held: a chat can get there while the load queues.
pub async fn load_if_free(app: &Arc<App>, raw: &str) -> Answer {
    run_with(app, Verb::Load, raw, true).await
}

async fn run_with(app: &Arc<App>, verb: Verb, raw: &str, only_if_free: bool) -> Answer {
    let Ok(body) = serde_json::from_str::<Value>(raw) else {
        return refuse(400, "invalid JSON");
    };
    let Some(name) = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
    else {
        return refuse(400, "name required");
    };
    let maint = Arc::clone(&app.config.maint);
    let (true, Some(router)) = (
        app.config.sizing.kind() == server_stats::Kind::LlamaCpp,
        maint.router.as_ref(),
    ) else {
        return refuse(404, "model management is disabled");
    };
    // #548: Laya and the in-use embedding/reranker models are run by their own services.
    let roles = crate::model_kind::roles_beside(app.config.sizing.presets_path());
    if crate::model_kind::is_system_model(&roles, name) {
        return refuse(409, SYSTEM_MODEL_LOAD_REASON);
    }
    let mut is_pinned_unload = verb == Verb::Unload && maint.is_pinned_brain(name);
    if verb == Verb::Unload && !is_pinned_unload && maint.pinned_brain_model.is_some() {
        if let Ok(listing) = router.models(None).await {
            if listing.ok {
                if let Some(rows) = router::rows(&listing.body) {
                    if rows.iter().any(|r| {
                        crate::model_maint::Maint::row_matches_name(r, name)
                            && maint.is_pinned_brain_row(r)
                    }) {
                        is_pinned_unload = true;
                    }
                }
            }
        }
    }
    let allow_pinned_unload = body.get("allowPinnedUnload") == Some(&Value::Bool(true));
    if is_pinned_unload && !allow_pinned_unload {
        return answer(
            409,
            &[
                ("error", json!(PINNED_MODEL_UNLOAD_REASON)),
                ("code", json!(crate::delete_model::PINNED_MODEL_CODE)),
                ("retryable", json!(false)),
            ],
        );
    }
    // The sidecar names are Core's; when it cannot say, nothing is touched.
    match crate::model_state_routes::sidecar_names(app).await {
        Some(sidecars) if !sidecars.contains(name.trim()) => {}
        _ => return refuse(409, SIDECAR_MODEL_LOAD_REASON),
    }
    if verb == Verb::Load {
        // #545: a preset whose file is gone can only fail to load; an unreadable list skips the check.
        if let Ok(list) = crate::model_state_routes::installed_cached(app).await {
            let row = list.iter().find(|m| m.get("name").as_str() == Some(name));
            if row.is_some_and(|m| m.get("missingFile").as_bool() == Some(true)) {
                return refuse(409, MISSING_MODEL_FILE_REASON);
            }
            // noevia#3551: the projector file cannot go with this text model; loading would evict the
            // resident model and then fail.
            if row.is_some_and(|m| {
                m.get("loadProblem").as_str() == Some(crate::model_files_fit::PROJECTOR_MISMATCH)
            }) {
                return answer(
                    409,
                    &[
                        ("error", json!(crate::model_files_fit::MISMATCH_TEXT)),
                        ("code", json!(crate::model_files_fit::MISMATCH_CODE)),
                        ("retryable", json!(false)),
                    ],
                );
            }
            // noevia#3575: the model type is one the engine cannot run (also when Core, not this front,
            // makes the budget decision): refused before the router is touched.
            if let Some(arch) = row
                .filter(|m| {
                    m.get("loadProblem").as_str() == Some(crate::engine_architectures::LOAD_PROBLEM)
                })
                .and_then(|m| m.get("architecture").as_str())
            {
                maint.watch_architecture_build();
                let body = crate::engine_architectures::refusal(name, arch);
                let pick = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
                return answer(
                    409,
                    &[
                        ("error", pick("error")),
                        ("code", pick("code")),
                        ("reason", pick("reason")),
                        ("architecture", pick("architecture")),
                    ],
                );
            }
        }
        if body.get("mtp").is_some() {
            return refuse(
                400,
                "Use the native preset editor to configure speculative decoding.",
            );
        }
    }
    // `maintenance.enter()`: a job of this process holds the engine.
    if maint.local_held() {
        return internal(503);
    }
    if verb == Verb::Unload {
        return unload(
            app,
            router,
            name,
            body.get("force") == Some(&Value::Bool(true)),
            is_pinned_unload && allow_pinned_unload,
        )
        .await;
    }
    load(app, router, name, only_if_free).await
}

async fn unload(
    app: &Arc<App>,
    router: &Router,
    name: &str,
    force: bool,
    allow_pinned_unload: bool,
) -> Answer {
    let gate = app.config.maint.gate.as_ref();
    let has_admin = gate.is_some_and(|g| g.has_admin());
    let model = json!({ "model": name });
    if force {
        // The forced unload ends a request in progress; it needs the gate's admin token.
        let Some((header, value)) = gate.and_then(|g| g.admin_header()) else {
            return refused(
                403,
                &Some(json!({"error": "Unloading a model in use is not set up on this server.", "code": "admin_required"})),
                &[],
            )
            .unwrap_or_else(|| failed(Verb::Unload, 403));
        };
        let forced = if allow_pinned_unload {
            json!({ "model": name, "force": true, "allow_pinned_unload": true })
        } else {
            json!({ "model": name, "force": true })
        };
        return match router
            .request_with(
                reqwest::Method::POST,
                "/models/unload",
                Some(&forced),
                None,
                &[(header, value)],
                Duration::from_secs(60),
            )
            .await
        {
            Ok(r) if r.ok => {
                app.config.maint.loads.forget_held(name);
                answer(200, &[("ok", json!(true)), ("forced", json!(true))])
            }
            Ok(r) => refused(r.status, &r.body, &[])
                .unwrap_or_else(|| refuse(502, &format!("unload failed: {}", r.status))),
            Err(_) => internal(500),
        };
    }
    let reply = if allow_pinned_unload {
        let payload = json!({ "model": name, "allow_pinned_unload": true });
        if let Some((header, value)) = gate.and_then(|g| g.admin_header()) {
            router
                .request_with(
                    reqwest::Method::POST,
                    "/models/unload",
                    Some(&payload),
                    None,
                    &[(header, value)],
                    START_WAIT,
                )
                .await
        } else {
            router
                .request(
                    reqwest::Method::POST,
                    "/models/unload",
                    Some(&payload),
                    None,
                    START_WAIT,
                )
                .await
        }
    } else {
        router
            .request(
                reqwest::Method::POST,
                "/models/unload",
                Some(&model),
                None,
                START_WAIT,
            )
            .await
    };
    match reply {
        Ok(r) if r.ok => {
            app.config.maint.loads.forget_held(name);
            answer(200, &[("ok", json!(true))])
        }
        Ok(r) => {
            let can_force = json!(has_admin);
            let extra: Vec<(&str, Value)> = match refusal_of(r.status, &r.body) {
                Some((_, code, _, _)) if code == "model_in_use" => vec![("canForce", can_force)],
                _ => Vec::new(),
            };
            refused(r.status, &r.body, &extra).unwrap_or_else(|| failed(Verb::Unload, r.status))
        }
        Err(_) => internal(500),
    }
}

/// noevia#3575: a load failed: if the model's type is one the engine's log says it does not know, the
/// verdict is kept (in the background; the answer does not wait for it).
fn look_into_failure(app: &Arc<App>, name: &str) {
    let Some(arch) = crate::model_files_fit::cached_architecture(name) else {
        return;
    };
    let verdicts = Arc::clone(&app.config.maint.architectures);
    tokio::spawn(async move { verdicts.observe_failure(&arch).await });
}

async fn load(app: &Arc<App>, router: &Router, name: &str, only_if_free: bool) -> Answer {
    let maint = Arc::clone(&app.config.maint);
    // #697: the memory budget first, before anything is switched or queued (Core's own decision; with no answer from
    // it nothing loads unchecked).
    match maint.load_decision(name, None).await {
        crate::model_maint::node_lease::LoadDecision::Proceed => {}
        crate::model_maint::node_lease::LoadDecision::Refused(body) => {
            // The machine's own refusal (not enough real free memory, whatever the budget says) is
            // passed on with its words and numbers: a named difference from Core, whose budget
            // refusal the route never passed on (the budget the owner set explains that one).
            // noevia#3575: so is the refusal of a model type the engine cannot run (it names the model type).
            if body.get("code").and_then(Value::as_str) == Some(crate::engine_architectures::CODE) {
                let pick = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
                return answer(
                    409,
                    &[
                        ("error", pick("error")),
                        ("code", pick("code")),
                        ("reason", pick("reason")),
                        ("architecture", pick("architecture")),
                    ],
                );
            }
            if body.get("reason").and_then(Value::as_str)
                == Some(crate::model_maint::load_refusal::MACHINE_RAM)
            {
                let pick = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
                return answer(
                    409,
                    &[
                        ("error", pick("error")),
                        ("code", pick("code")),
                        ("reason", pick("reason")),
                        ("machine", pick("machine")),
                    ],
                );
            }
            return failed(Verb::Load, 409);
        }
        crate::model_maint::node_lease::LoadDecision::Unavailable => {
            return refuse(503, LOAD_UNCHECKED)
        }
    }
    // noevia#2115: the gate's queue; leaving it (this future dropped) starts no switch.
    let lease = match maint.gate.as_ref() {
        Some(gate) => {
            let queued = crate::inference_queue::Queued {
                lane: crate::inference_queue::Lane::User,
                ticket: crate::inference_queue::new_ticket(),
            };
            match crate::inference_queue::QUEUED
                .scope(queued, gate.lease(name))
                .await
            {
                Ok(lease) => lease,
                Err(f) => {
                    let mut pairs = vec![("error", json!(f.message)), ("code", json!(f.code))];
                    if f.retryable {
                        pairs.push(("retryable", json!(true)));
                    }
                    let body: serde_json::Map<String, Value> =
                        pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
                    return refused(f.status, &Some(Value::Object(body)), &[])
                        .unwrap_or_else(|| failed(Verb::Load, f.status));
                }
            }
        }
        None => None,
    };
    let answer = loaded(app, router, name, lease.as_ref(), only_if_free).await;
    if let Some(lease) = lease {
        lease.release().await;
    }
    answer
}

async fn loaded(
    app: &Arc<App>,
    router: &Router,
    name: &str,
    lease: Option<&crate::model_maint::gate::Lease>,
    only_if_free: bool,
) -> Answer {
    let held: Vec<_> = lease.map(|l| l.header()).into_iter().collect();
    let before = match router.models(None).await {
        Ok(r) => r,
        Err(_) => return internal(500),
    };
    if only_if_free
        && !(before.ok
            && router::rows(&before.body)
                .is_some_and(|rows| !crate::agents_runner::chat_model_up(rows)))
    {
        return refuse(503, "Another chat model is in use.");
    }
    // #1758: never ask the router to load a sleeping model; the next request wakes it.
    let row_status = |rows: &Vec<Value>| {
        rows.iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(name))
            .and_then(|m| m.get("status"))
            .cloned()
    };
    if before.ok {
        if let Some(rows) = router::rows(&before.body) {
            if row_status(rows)
                .and_then(|s| s.get("value").and_then(Value::as_str).map(str::to_owned))
                .as_deref()
                == Some("sleeping")
            {
                return answer(200, &[("ok", json!(true))]);
            }
        }
    }
    let started = match router
        .request_with(
            reqwest::Method::POST,
            "/models/load",
            Some(&json!({ "model": name })),
            None,
            &held,
            START_WAIT,
        )
        .await
    {
        Ok(r) => r,
        Err(_) => return internal(500),
    };
    // Woke or slept between the listing and the load: the router already runs it.
    if !started.ok && !already_running(started.status, &started.body) {
        look_into_failure(app, name);
        return refused(started.status, &started.body, &[])
            .unwrap_or_else(|| failed(Verb::Load, started.status));
    }
    // Native load acknowledges launch; readiness is observed here.
    let deadline = tokio::time::Instant::now() + READY_WAIT;
    while tokio::time::Instant::now() < deadline {
        let listing = match router.models(None).await {
            Ok(l) => l,
            Err(_) => return internal(500),
        };
        if !listing.ok {
            return failed(Verb::Load, listing.status);
        }
        let entry = router::rows(&listing.body).and_then(|rows| {
            rows.iter()
                .find(|m| m.get("id").and_then(Value::as_str) == Some(name))
        });
        match entry {
            Some(e) => {
                let status = e.get("status");
                let value = status.and_then(|s| s.get("value")).and_then(Value::as_str);
                if matches!(value, Some("loaded" | "sleeping")) {
                    return answer(200, &[("ok", json!(true))]);
                }
                let failed_flag = status
                    .and_then(|s| s.get("failed"))
                    .is_some_and(|f| !matches!(f, Value::Null | Value::Bool(false)));
                if failed_flag || value == Some("unloaded") {
                    look_into_failure(app, name);
                    return failed(Verb::Load, 502);
                }
            }
            None => return failed(Verb::Load, 502),
        }
        tokio::time::sleep(POLL).await;
    }
    failed(Verb::Load, 504)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[allow(clippy::unwrap_used, clippy::indexing_slicing)]
    async fn unload_respects_pinned_brain_and_forwards_allow_pinned_unload() {
        use axum::{body::Body, http::Request, http::Response};
        use std::sync::Mutex;

        type SeenUnloads = Arc<Mutex<Vec<(Option<String>, Value)>>>;
        let seen: SeenUnloads = Arc::new(Mutex::new(Vec::new()));
        let seen_srv = Arc::clone(&seen);
        let listing_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let listing_calls_srv = Arc::clone(&listing_calls);
        let engine_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine_base = format!("http://{}", engine_listener.local_addr().unwrap());
        let engine_router = axum::Router::new().fallback(move |req: Request<Body>| {
            let seen = Arc::clone(&seen_srv);
            let listing_calls = Arc::clone(&listing_calls_srv);
            async move {
                let (parts, body) = req.into_parts();
                if parts.method == "GET" && parts.uri.path() == "/models" {
                    listing_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    return Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"data":[{"id":"synthetic-brain","aliases":["brain-alias"],"status":{"value":"loaded"}},{"id":"synthetic-other","status":{"value":"loaded"}}]}"#,
                        ))
                        .unwrap();
                }
                let admin = parts
                    .headers
                    .get("x-noevia-gate-admin")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let bytes = axum::body::to_bytes(body, 4096).await.unwrap();
                let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                seen.lock().unwrap().push((admin, parsed));
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"success":true}"#))
                    .unwrap()
            }
        });
        let engine_srv = crate::egress::spawn_in_context(async move {
            axum::serve(engine_listener, engine_router).await.unwrap();
        });

        let core_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let core_base = format!("http://{}", core_listener.local_addr().unwrap());
        let core_router = axum::Router::new().fallback(move |_req: Request<Body>| async move {
            Response::builder()
                .status(200)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"sidecarNames":[]}"#))
                .unwrap()
        });
        let core_srv = crate::egress::spawn_in_context(async move {
            axum::serve(core_listener, core_router).await.unwrap();
        });

        let make_app = |pinned: Option<&str>, admin: Option<&str>| {
            let dir = tempfile::tempdir().unwrap();
            let db = server_store::rusqlite::Connection::open(server_store::db_path(dir.path()))
                .unwrap();
            db.execute_batch(include_str!(
                "../../../crates/server-store/tests/fixtures/node-schema.sql"
            ))
            .unwrap();
            drop(db);
            let data = dir.path().to_string_lossy().into_owned();
            let cfg = crate::config::Config::from_lookup(|k| match k {
                "NOEVIA_LEGACY_UPSTREAM" => Some(core_base.clone()),
                "NOEVIA_PROJECT_STORE_TOKEN" => {
                    Some("synthetic-store-token-0123456789abcdef".into())
                }
                "UI_DATA_DIR" => Some(data.clone()),
                "MODEL_MANAGER_KIND" => Some("llamacpp".into()),
                "MODEL_MANAGER_BASE_URL" => Some(engine_base.clone()),
                "NOEVIA_PINNED_BRAIN_MODEL" => pinned.map(str::to_owned),
                "INFERENCE_GATE_ADMIN_TOKEN" => admin.map(str::to_owned),
                _ => None,
            })
            .unwrap();
            (dir, App::new(cfg))
        };

        // 1. Pinned brain set: unload without allowPinnedUnload:true -> 409 pinned_model_protected, 0 router calls.
        let (_d1, app_pinned) = make_app(Some(" synthetic-brain "), Some("synthetic-admin-0001"));
        for raw in [
            r#"{"name":"synthetic-brain"}"#,
            r#"{"name":"synthetic-brain","allowPinnedUnload":false}"#,
            r#"{"name":"synthetic-brain","allowPinnedUnload":"true"}"#,
            r#"{"name":"synthetic-brain","force":true}"#,
        ] {
            let reply = run(&app_pinned, Verb::Unload, raw).await;
            assert_eq!(reply.status, 409);
            let parsed: Value = serde_json::from_str(&reply.body).unwrap();
            assert_eq!(parsed["code"], "pinned_model_protected");
            assert_eq!(parsed["retryable"], false);
        }
        assert!(seen.lock().unwrap().is_empty());

        // 2. Non-pinned model unloads normally without allow_pinned_unload key.
        let reply = run(&app_pinned, Verb::Unload, r#"{"name":"synthetic-other"}"#).await;
        assert_eq!(reply.status, 200);
        assert_eq!(
            seen.lock().unwrap().pop().unwrap(),
            (None, json!({ "model": "synthetic-other" }))
        );

        // 3. Pinned brain with allowPinnedUnload:true forwards allow_pinned_unload:true (with admin token) and succeeds.
        let reply = run(
            &app_pinned,
            Verb::Unload,
            r#"{"name":"synthetic-brain","allowPinnedUnload":true}"#,
        )
        .await;
        assert_eq!(reply.status, 200);
        assert_eq!(
            seen.lock().unwrap().pop().unwrap(),
            (
                Some("synthetic-admin-0001".into()),
                json!({ "model": "synthetic-brain", "allow_pinned_unload": true })
            )
        );

        // 4. Pinned brain with force:true + allowPinnedUnload:true forwards both keys with admin token.
        let reply = run(
            &app_pinned,
            Verb::Unload,
            r#"{"name":"synthetic-brain","force":true,"allowPinnedUnload":true}"#,
        )
        .await;
        assert_eq!(reply.status, 200);
        assert_eq!(
            seen.lock().unwrap().pop().unwrap(),
            (
                Some("synthetic-admin-0001".into()),
                json!({ "model": "synthetic-brain", "force": true, "allow_pinned_unload": true })
            )
        );

        // 4b. Router alias for pinned brain enforces 409 without allowPinnedUnload, and forwards
        //     allow_pinned_unload:true + X-Noevia-Gate-Admin when allowPinnedUnload:true is set.
        let reply = run(&app_pinned, Verb::Unload, r#"{"name":"brain-alias"}"#).await;
        assert_eq!(reply.status, 409);
        let parsed: Value = serde_json::from_str(&reply.body).unwrap();
        assert_eq!(parsed["code"], "pinned_model_protected");
        assert_eq!(parsed["retryable"], false);
        assert!(seen.lock().unwrap().is_empty());

        let reply = run(
            &app_pinned,
            Verb::Unload,
            r#"{"name":"brain-alias","allowPinnedUnload":true}"#,
        )
        .await;
        assert_eq!(reply.status, 200);
        assert_eq!(
            seen.lock().unwrap().pop().unwrap(),
            (
                Some("synthetic-admin-0001".into()),
                json!({ "model": "brain-alias", "allow_pinned_unload": true })
            )
        );

        // 5. Unset NOEVIA_PINNED_BRAIN_MODEL: exact baseline unload behavior (no /models lookup, no allow_pinned_unload).
        let before_unset_listings = listing_calls.load(std::sync::atomic::Ordering::SeqCst);
        let (_d2, app_unset) = make_app(None, Some("synthetic-admin-0001"));
        let reply = run(&app_unset, Verb::Unload, r#"{"name":"synthetic-brain"}"#).await;
        assert_eq!(reply.status, 200);
        assert_eq!(
            listing_calls.load(std::sync::atomic::Ordering::SeqCst),
            before_unset_listings,
            "unset pinned brain must not call GET /models on unload"
        );
        assert_eq!(
            seen.lock().unwrap().pop().unwrap(),
            (None, json!({ "model": "synthetic-brain" }))
        );

        engine_srv.abort();
        core_srv.abort();
    }
}
