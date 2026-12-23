//! Integration tests for Models slice C (`NOEVIA_RUST_DOWNLOAD_TRACKER=1`,
//! `NOEVIA_RUST_MODEL_STATE_FORGET=1`, `#3261` `last_loaded` retention, `#3280` embedding
//! in-flight mutation staleness).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

#[path = "mcp_support/mod.rs"]
mod support;

use noevia_server::{self as srv, config::Config, App};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use support::*;

/// Registers one Node start with the process-wide admission authority, which grants no pull lease
/// without one. Every test that pulls calls this itself (the same start again changes nothing), so
/// none depends on another having run first.
fn node_started() {
    engine_admission::authority::global()
        .node_session("models-slice-c-test", 1)
        .unwrap();
}

#[test]
fn strict_switches_refuse_invalid_values_without_echoing() {
    let dir = tempfile::tempdir().unwrap();
    for switch in [
        srv::model_downloads_native::SWITCH,
        srv::model_maint::model_state::FORGET_SWITCH,
    ] {
        let secret = "super-secret-bad-token-42";
        let env: HashMap<String, String> = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", dir.path().to_str().unwrap()),
            (switch, secret),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let err = Config::from_lookup(|k| env.get(k).cloned()).unwrap_err();
        assert!(err.contains(switch), "missing switch name: {err}");
        assert!(!err.contains(secret), "must never echo bad value: {err}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_download_tracker_handles_pull_status_sse_and_zero_node_calls() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    node_started();

    let node = upstream().await;
    node.set(|r| {
        if r.method == "PUT" && r.path.starts_with("/internal/inference-admission/lease/") {
            let id = r.path.rsplit('/').next().unwrap_or("lease-1");
            return reply(
                "201 Created",
                &format!(
                    r#"{{"lease":"{id}","ttlMs":60000,"headers":{{"x-noevia-lease":"qaLease1"}}}}"#
                ),
            );
        }
        if r.path.starts_with("/internal/inference-admission/lease/") && r.method == "DELETE" {
            return reply("204 No Content", "");
        }
        reply("200 OK", r#"{"ok":true}"#)
    });

    let router = upstream().await;
    router.set(|r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/models") => reply(
            "200 OK",
            &json!({
                "data": [{
                    "id": "org/active-dl:Q4",
                    "source": "cache",
                    "status": {
                        "value": "downloading",
                        "progress": { "w": { "total": 100, "done": 25 } }
                    }
                }]
            })
            .to_string(),
        ),
        ("POST", "/models") => {
            if r.body.contains("reject") {
                reply("400 Bad Request", r#"{"error":"refused by router"}"#)
            } else {
                reply("200 OK", r#"{"status":"downloading"}"#)
            }
        }
        ("GET", "/models/sse") => {
            let body = "data: {\"event\":\"download_finished\",\"model\":\"org/sse-done:Q4\"}\n\n";
            (
                std::time::Duration::ZERO,
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            )
        }
        _ => reply("404 Not Found", "{}"),
    });

    let f = front_env(
        d.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL", router.base()),
            ("NOEVIA_RUST_MODEL_WRITES", "rust".into()),
            ("NOEVIA_RUST_AUTO_ROLES_NATIVE", "1".into()),
            ("NOEVIA_RUST_MODEL_MANAGER_SCAN", "1".into()),
            ("NOEVIA_RUST_DOWNLOAD_TRACKER", "1".into()),
        ],
    )
    .await;

    // Auth gates: 401 anon on GET downloads, 403 member on POST pull.
    let (st, _) = get(f.addr, "/api/models/downloads", "").await;
    assert_eq!(st, 401);
    let post_extra = format!("Origin: http://{}\r\nX-CSRF-Token: csrf\r\n", f.addr);
    let (st, _) = raw(
        f.addr,
        "POST",
        "/api/models/pull",
        MEMBER,
        &post_extra,
        br#"{"checkpoint":"org/sse-done:Q4"}"#,
    )
    .await;
    assert_eq!(st, 403);

    // Admin pull accepted -> tracked and completed via SSE.
    let (st, body) = raw(
        f.addr,
        "POST",
        "/api/models/pull",
        ADMIN,
        &post_extra,
        br#"{"checkpoint":"org/sse-done:Q4"}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["jobId"], "org/sse-done:Q4");
    assert_eq!(body["modelName"], "org/sse-done:Q4");

    // Admin pull rejected by router -> 502 and tracked as rejected.
    let (st, _) = raw(
        f.addr,
        "POST",
        "/api/models/pull",
        ADMIN,
        &post_extra,
        br#"{"checkpoint":"org/reject-me:Q4"}"#,
    )
    .await;
    assert_eq!(st, 502);

    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let (st, list) = get(f.addr, "/api/models/downloads", ADMIN).await;
    assert_eq!(st, 200, "{list}");
    let rows = list.as_array().unwrap();
    let find = |m: &str| rows.iter().find(|r| r["model"] == m).unwrap();
    assert_eq!(find("org/active-dl:Q4")["status"], "downloading");
    assert_eq!(find("org/active-dl:Q4")["progress"], 0.25);
    assert_eq!(find("org/sse-done:Q4")["status"], "completed");
    assert_eq!(find("org/sse-done:Q4")["progress"], 1);
    assert_eq!(find("org/reject-me:Q4")["status"], "rejected");

    // Zero Node calls to download bridges when ON!
    let dl_hits: Vec<_> = node
        .seen()
        .into_iter()
        .filter(|s| s.path.contains("download"))
        .collect();
    assert!(
        dl_hits.is_empty(),
        "expected 0 Node download bridge calls when ON, saw: {:?}",
        dl_hits.iter().map(|s| &s.path).collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_state_forget_switch_tells_a_live_node_both_on_and_off() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());

    let forget_hits = Arc::new(AtomicUsize::new(0));
    let fh = Arc::clone(&forget_hits);
    let node = upstream().await;
    node.set(move |r| {
        if r.path == "/internal/model-state/forget" {
            fh.fetch_add(1, Ordering::SeqCst);
            return reply("200 OK", r#"{"ok":true}"#);
        }
        reply("404 Not Found", "{}")
    });

    let store_hdrs = format!("X-Noevia-Store-Token: {STORE_TOKEN}\r\n");

    // OFF: calls Node's /internal/model-state/forget.
    let f_off = front_env(
        d.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ],
    )
    .await;
    let (st, body) = raw(
        f_off.store,
        "POST",
        "/v1/model-state/forget",
        "",
        &store_hdrs,
        br#"{"name":"qa-chat"}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["nodeCleared"], true);
    assert_eq!(forget_hits.load(Ordering::SeqCst), 1);

    // ON (#3301): the front clears its own copy AND still tells the live Node, which confirms.
    let f_on = front_env(
        d.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("NOEVIA_RUST_MODEL_STATE_FORGET", "1".into()),
        ],
    )
    .await;
    let (st, body) = raw(
        f_on.store,
        "POST",
        "/v1/model-state/forget",
        "",
        &store_hdrs,
        br#"{"name":"qa-chat"}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        body["nodeCleared"], true,
        "#3301: a live Node is cleared when ON"
    );
    assert_eq!(
        forget_hits.load(Ordering::SeqCst),
        2,
        "ON must still tell a live Node through /internal/model-state/forget"
    );
}

fn forget_on_env(upstream: String) -> Vec<(&'static str, String)> {
    vec![
        ("NOEVIA_LEGACY_UPSTREAM", upstream),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ("NOEVIA_RUST_MODEL_STATE_FORGET", "1".into()),
    ]
}

async fn forget(f: &Front, extra: &str, body: &[u8]) -> (u16, String, String) {
    raw_text(f.store, "POST", "/v1/model-state/forget", "", extra, body).await
}

/// sbstndalton/noevia#3301: with the switch ON and Node live, Node gets exactly the internal call it accepts
/// (POST, the per-start secret in the store-token header, one name), confirms it, and the reply carries
/// `nodeCleared: true` and no secret.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_3301_forget_on_clears_a_live_node_over_the_authenticated_bridge() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let node = upstream().await;
    node.set(|r| {
        if r.path == "/internal/model-state/forget" && r.method == "POST" {
            return reply("200 OK", r#"{"ok":true}"#);
        }
        reply("404 Not Found", "{}")
    });
    let f = front_env(d.path(), true, &forget_on_env(node.base())).await;
    f.app.config.maint.adopt_last_loaded("qa-chat");
    let store_hdrs = format!("X-Noevia-Store-Token: {STORE_TOKEN}\r\n");
    let (st, head, body) = forget(&f, &store_hdrs, br#"{"name":"qa-chat"}"#).await;
    assert_eq!(st, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v, json!({"lastLoadedCleared": true, "nodeCleared": true}));
    assert_eq!(f.app.config.maint.last_loaded(), None);
    assert!(!body.contains(STORE_TOKEN) && !head.contains(STORE_TOKEN));

    let seen: Vec<_> = node
        .seen()
        .into_iter()
        .filter(|r| r.path == "/internal/model-state/forget")
        .collect();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "POST");
    assert_eq!(
        seen[0].header("x-noevia-store-token").as_deref(),
        Some(STORE_TOKEN)
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen[0].body).unwrap(),
        json!({"name": "qa-chat"})
    );
}

/// #3301: a Node that refuses (503) or does not answer within the bound is `nodeCleared: false`, and the
/// forget still succeeds with the front's own copy cleared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_3301_forget_on_failing_or_silent_node_is_uncleared_but_succeeds() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let node = upstream().await;
    node.set(|_| {
        reply(
            "503 Service Unavailable",
            r#"{"error":"Model state is unavailable."}"#,
        )
    });
    let f = front_env(d.path(), true, &forget_on_env(node.base())).await;
    let store_hdrs = format!("X-Noevia-Store-Token: {STORE_TOKEN}\r\n");

    f.app.config.maint.adopt_last_loaded("qa-chat");
    let (st, _, body) = forget(&f, &store_hdrs, br#"{"name":"qa-chat"}"#).await;
    assert_eq!(st, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v, json!({"lastLoadedCleared": true, "nodeCleared": false}));

    // A Node that accepts the connection but never answers: bounded, never the 5 s OFF wait or longer.
    node.hold();
    f.app.config.maint.adopt_last_loaded("qa-chat");
    let t0 = std::time::Instant::now();
    let (st, _, body) = forget(&f, &store_hdrs, br#"{"name":"qa-chat"}"#).await;
    let took = t0.elapsed();
    node.release();
    assert_eq!(st, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v, json!({"lastLoadedCleared": true, "nodeCleared": false}));
    assert!(
        took < std::time::Duration::from_millis(4_000),
        "bounded wait, took {took:?}"
    );
}

/// #3301 Node-off: nothing listens on Node's address. The forget succeeds at once with `nodeCleared:
/// false`, and once Node is provably absent (node_presence.rs) it is not asked at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_3301_forget_on_with_node_off_succeeds_uncleared() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let f = front_env(d.path(), true, &forget_on_env(format!("http://{closed}"))).await;
    let store_hdrs = format!("X-Noevia-Store-Token: {STORE_TOKEN}\r\n");
    for round in 0..2 {
        f.app.config.maint.adopt_last_loaded("qa-chat");
        let t0 = std::time::Instant::now();
        let (st, _, body) = forget(&f, &store_hdrs, br#"{"name":"qa-chat"}"#).await;
        assert_eq!(st, 200, "round {round}: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v, json!({"lastLoadedCleared": true, "nodeCleared": false}));
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(f.app.config.maint.last_loaded(), None);
        if round == 0 {
            // Let the sampler the first call started prove the absence (SETTLE 2.5 s).
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !f.app.config.node_presence.proven_absent().await {
                assert!(std::time::Instant::now() < end, "Node never proven absent");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

/// #3301 security boundary: a caller without the store secret (or with a wrong one) cannot reach the
/// forget and so cannot make the front call Node's internal clear; the switch adds no new entry point.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_3301_forget_on_unauthenticated_caller_cannot_reach_node_clear() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let node = upstream().await;
    node.set(|r| {
        if r.path == "/internal/model-state/forget" {
            return reply("200 OK", r#"{"ok":true}"#);
        }
        reply("404 Not Found", r#"{"error":"Not found"}"#)
    });
    let f = front_env(d.path(), true, &forget_on_env(node.base())).await;
    f.app.config.maint.adopt_last_loaded("qa-chat");
    for extra in [
        String::new(),
        "X-Noevia-Store-Token: synthetic-wrong-token-0123456789abcdef\r\n".to_owned(),
    ] {
        let (st, head, body) = forget(&f, &extra, br#"{"name":"qa-chat"}"#).await;
        assert_ne!(st, 200, "{body}");
        assert!(!body.contains(STORE_TOKEN) && !head.contains(STORE_TOKEN));
    }
    // The public listener has no such route: it is only relayed to Node as an ordinary path, never as the
    // internal clear (and Node answers it 404).
    let (st, _, body) = raw_text(
        f.addr,
        "POST",
        "/v1/model-state/forget",
        "",
        "",
        br#"{"name":"qa-chat"}"#,
    )
    .await;
    assert_ne!(st, 200, "{body}");
    assert_eq!(node.count("/internal/model-state/forget"), 0);
    assert_eq!(f.app.config.maint.last_loaded().as_deref(), Some("qa-chat"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_3261_code_facts_keeps_front_last_loaded_when_model_facts_native() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let env: HashMap<String, String> = [
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
        ("UI_DATA_DIR", dir.path().to_str().unwrap()),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN),
        ("MODEL_MANAGER_KIND", "llamacpp"),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9"),
        ("NOEVIA_RUST_MODEL_FACTS", "1"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let cfg = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let app = App::new(cfg);
    app.config.maint.adopt_last_loaded("qa-loaded-default");
    let record = js_json::JValue::obj([
        ("id", js_json::JValue::from("p1")),
        ("name", js_json::JValue::from("QA")),
    ]);
    // Core returns engine.model = null because MODEL_FACTS=1 never sent firstLoaded to Node.
    let res = srv::code_facts::native(&app, A, &record, || async {
        Some(js_json::JValue::obj([
            ("paused", js_json::JValue::Bool(false)),
            (
                "engine",
                js_json::JValue::obj([("model", js_json::JValue::Null)]),
            ),
        ]))
    })
    .await
    .unwrap();
    assert_eq!(
        res.get("engine").get("model").as_str(),
        Some("qa-loaded-default")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_3280_embedding_intent_pending_marks_embedding_card_stale() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let now_ms = srv::identity::now_ms();
    let start_id = "0123456789abcdef0123456789abcdef";

    fs::write(
        d.path().join("embedding-worker-status.json"),
        serde_json::to_vec(&json!({
            "protocol": "rust-embedding-worker-v1",
            "start": start_id,
            "at": now_ms,
            "serviceAt": now_ms,
            "service": {
                "managed": true,
                "enabled": true,
                "stale": false,
                "running": { "loaded": ["embed-gemma"] }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let router = upstream().await;
    router.set(|r| {
        if r.path == "/models" {
            return reply(
                "200 OK",
                &json!({
                    "data": [{
                        "id": "embed-gemma",
                        "source": "preset",
                        "status": { "value": "unloaded", "args": ["--embeddings"] }
                    }]
                })
                .to_string(),
            );
        }
        reply("404 Not Found", "{}")
    });

    let node = upstream().await;
    let f = front_env(
        d.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL", router.base()),
            ("NOEVIA_RUST_MODEL_FACTS", "1".into()),
            ("EMBEDDING_MODEL", "embed-gemma".into()),
            ("NOEVIA_START_ID", start_id.into()),
        ],
    )
    .await;

    // 1. Without in-flight intent -> loaded: true
    let (st, rows) = get(f.addr, "/api/models/installed", ADMIN).await;
    assert_eq!(st, 200, "{rows}");
    assert_eq!(rows[0]["name"], "embed-gemma");
    assert_eq!(rows[0]["loaded"], true);

    // 2. With in-flight intent (`done: false`) -> stale -> loaded: false
    fs::write(
        d.path().join(srv::embedding_admin_routes::INTENT_FILE),
        serde_json::to_vec(&json!({
            "protocol": srv::embedding_admin_routes::INTENT_PROTOCOL,
            "start": start_id,
            "at": now_ms,
            "models": [{ "model": "embed-gemma" }],
            "done": false
        }))
        .unwrap(),
    )
    .unwrap();
    let (st, rows) = get(f.addr, "/api/models/installed", ADMIN).await;
    assert_eq!(st, 200, "{rows}");
    assert_eq!(
        rows[0]["loaded"], false,
        "in-flight settings change must mark card stale/unloaded"
    );

    // 3. Intent done (`done: true`) -> loaded: true again
    fs::write(
        d.path().join(srv::embedding_admin_routes::INTENT_FILE),
        serde_json::to_vec(&json!({
            "protocol": srv::embedding_admin_routes::INTENT_PROTOCOL,
            "start": start_id,
            "at": now_ms,
            "models": [{ "model": "embed-gemma" }],
            "done": true
        }))
        .unwrap(),
    )
    .unwrap();
    let (st, rows) = get(f.addr, "/api/models/installed", ADMIN).await;
    assert_eq!(st, 200, "{rows}");
    assert_eq!(rows[0]["loaded"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_model_name_is_refused_locally_with_400_before_router() {
    node_started();
    for tracker_on in [true, false] {
        let d = tempfile::tempdir().unwrap();
        seed(d.path());

        let node = upstream().await;
        node.set(|r| match r.path.as_str() {
            "/internal/auto-roles/invalidate" => reply("200 OK", r#"{"ok":true}"#),
            "/internal/model-manager-scan/clear" => reply("200 OK", r#"{"cleared":true}"#),
            p if p.starts_with("/internal/inference-admission/lease/") => {
                if r.method == "PUT" {
                    let id = p.rsplit('/').next().unwrap_or("lease-bad-model");
                    reply(
                        "201 Created",
                        &format!(
                            r#"{{"lease":"{id}","ttlMs":60000,"headers":{{"x-noevia-lease":"qaLease1"}}}}"#
                        ),
                    )
                } else {
                    reply("204 No Content", "")
                }
            }
            _ => reply("200 OK", r#"{"ok":true}"#),
        });

        let router = upstream().await;
        router.set(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/models") => reply("200 OK", r#"{"data":[]}"#),
            ("POST", "/models") => reply(
                "500 Internal Server Error",
                r#"{"error":"router must not be reached"}"#,
            ),
            _ => reply("404 Not Found", "{}"),
        });

        let f = front_env(
            d.path(),
            true,
            &[
                ("NOEVIA_LEGACY_UPSTREAM", node.base()),
                ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
                ("MODEL_MANAGER_KIND", "llamacpp".into()),
                ("MODEL_MANAGER_BASE_URL", router.base()),
                ("NOEVIA_RUST_MODEL_WRITES", "rust".into()),
                ("NOEVIA_RUST_AUTO_ROLES_NATIVE", "1".into()),
                ("NOEVIA_RUST_MODEL_MANAGER_SCAN", "1".into()),
                (
                    "NOEVIA_RUST_DOWNLOAD_TRACKER",
                    if tracker_on { "1" } else { "0" }.into(),
                ),
            ],
        )
        .await;

        let post_extra = format!("Origin: http://{}\r\nX-CSRF-Token: csrf\r\n", f.addr);
        for bad in [
            "bad checkpoint",
            "bad",
            "/qa-model",
            "org/model:",
            "org/model:bad quant",
        ] {
            let payload = serde_json::to_vec(&json!({ "checkpoint": bad })).unwrap();
            let (st, body) = raw(
                f.addr,
                "POST",
                "/api/models/pull",
                ADMIN,
                &post_extra,
                &payload,
            )
            .await;
            assert_eq!(
                st, 400,
                "tracker_on={tracker_on} bad={bad:?} expected local 400, got {st}: {body}"
            );
            assert_eq!(
                body,
                json!({ "error": "Choose a Hugging Face repository and quantization" }),
                "tracker_on={tracker_on} bad={bad:?}"
            );
        }

        let router_pulls: Vec<_> = router
            .seen()
            .into_iter()
            .filter(|s| s.method == "POST" && s.path == "/models")
            .collect();
        assert!(
            router_pulls.is_empty(),
            "bad model names must never reach router POST /models (tracker_on={tracker_on}): {router_pulls:?}"
        );
        let dl_hits: Vec<_> = node
            .seen()
            .into_iter()
            .filter(|s| s.path.contains("/internal/models/downloads/"))
            .collect();
        assert!(
            dl_hits.is_empty(),
            "bad model names must never touch download tracker bridge: {dl_hits:?}"
        );
        if tracker_on {
            let (st, list) = get(f.addr, "/api/models/downloads", ADMIN).await;
            assert_eq!(st, 200, "{list}");
            assert_eq!(list, json!([]), "bad model names must not be tracked");
        }
    }
}
