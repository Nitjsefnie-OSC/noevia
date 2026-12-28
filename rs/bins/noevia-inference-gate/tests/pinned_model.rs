//! Integration tests for A97 G1/G3 opt-in pinned brain protection (`INFERENCE_GATE_PINNED_MODEL`):
//! - Unset env (`pinned_model = None`): exact baseline behavior (other chat model switches and
//!   ordinary `POST /models/unload` works unchanged).
//! - Enabled (`pinned_model = Some(BRAIN)`):
//!   - Protects against User, Agent, HermesAgent, and Background requests (chat, `/models/load`,
//!     and `/gate/v1/leases`) naming a different chat model -> `409 pinned_model_protected`,
//!     sanitized `gate.refused` structured log emitted, and ZERO `POST /models/unload` sent upstream.
//!   - Requests for the pinned model itself succeed (`200 OK`) for both `Lane::User` and
//!     `Lane::HermesAgent` without restriction or slowdown.
//!   - Truly exempt models (`GATE_EXEMPT_MODELS` and `--embedding` / small models) still pass
//!     cleanly alongside the pinned brain with zero unloads, while non-exempt
//!     `INFERENCE_GATE_NON_CHAT_MODELS` are blocked cleanly with `409 pinned_model_protected` so
//!     they cannot LRU-evict the pinned brain on a `--models-max 1` router.
//!   - `POST /models/unload` targeting the pinned model (even with `X-Noevia-Gate-Admin` +
//!     `force: true`, or via router alias) is refused with `409 pinned_model_protected` unless
//!     `"allow_pinned_unload": true` is explicitly included in the JSON body; external
//!     `"allow_pinned_unload": true` ALWAYS requires `X-Noevia-Gate-Admin` (`403 admin_required`
//!     even when `force: false`), strips `"allow_pinned_unload"` on all unload bodies before
//!     forwarding upstream, and emits `gate.pinned_unload_break_glass` without leaking secrets.
//!   - `/gate/v1/clear-kept` (#4875) continues working 100% cleanly when `pinned_model` is enabled.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use noevia_inference_gate::clear_kept::ClearKept;
use noevia_inference_gate::scheduled_wake::{LastRound, ScheduledWake};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::*;

const BRAIN: &str = "synthetic-brain-35b";
const OTHER: &str = "synthetic-other-26b";
const EMBED_EXEMPT: &str = "synthetic-embed-exempt";
const EXEMPT_CFG: &str = "synthetic-exempt-cfg";
const NON_CHAT: &str = "synthetic-non-chat-side";
const USER_SECRET: &str = "synthetic-user-secret-a97";
const AGENT_SECRET: &str = "synthetic-agent-secret-a97";
const HERMES_SECRET: &str = "synthetic-hermes-secret-a97";
const ADMIN_SECRET: &str = "synthetic-admin-secret-a97";
const WAKE_SECRET: &str = "synthetic-wake-secret-a97";

fn unloads_of(router: &FakeRouter) -> Vec<String> {
    router
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Unload { model, .. } | Event::Evict(model) => Some(model),
            _ => None,
        })
        .collect()
}

fn base_cfg(
    router_url: String,
    pinned: Option<&str>,
    logs: Arc<Mutex<Vec<Value>>>,
) -> noevia_inference_gate::GateConfig {
    let mut cfg = test_config(router_url);
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.admin_token = Some(ADMIN_SECRET.into());
    cfg.admission.pinned_model = pinned.map(str::to_owned);
    cfg.admission.exempt.insert(EXEMPT_CFG.into());
    cfg.admission.not_chat.insert(NON_CHAT.into());
    cfg.log_sink = Some(Arc::new(move |entry: &Value| {
        logs.lock().unwrap().push(entry.clone());
    }));
    cfg
}

fn claims_file(name: &str, state: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("gate-a97-{}-{name}", std::process::id()));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(&path, format!("{state} {now}\n")).unwrap();
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unset_pinned_model_preserves_exact_baseline_switch_and_unload_behavior() {
    let router = FakeRouter::start(
        &[(BRAIN, St::Loaded, false), (OTHER, St::Unloaded, false)],
        FakeConfig::default(),
    )
    .await;
    let logs = Arc::new(Mutex::new(Vec::new()));
    let gate = start_gate(base_cfg(router.url(), None, Arc::clone(&logs))).await;
    assert!(eventually(2_000, || router.listings() > 0).await);

    // Without INFERENCE_GATE_PINNED_MODEL, requesting OTHER switches away from BRAIN as before.
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body(OTHER, 1, 10))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let _ = resp.text().await.unwrap();
    assert!(
        unloads_of(&router).iter().any(|m| m == BRAIN),
        "baseline switch should unload BRAIN"
    );

    // Ordinary POST /models/unload without allow_pinned_unload succeeds as before.
    let unload = client()
        .post(gate.url("/models/unload"))
        .header("content-type", "application/json")
        .header("x-noevia-gate-admin", ADMIN_SECRET)
        .body(json!({ "model": OTHER, "force": true }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(unload.status(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pinned_model_blocks_other_chat_models_from_user_agent_and_hermes_with_zero_unloads() {
    let router = FakeRouter::start(
        &[
            (BRAIN, St::Loaded, false),
            (OTHER, St::Unloaded, false),
            (EMBED_EXEMPT, St::Loaded, true),
            (NON_CHAT, St::Loaded, false),
        ],
        FakeConfig {
            models_max: 3,
            ..FakeConfig::default()
        },
    )
    .await;
    let logs = Arc::new(Mutex::new(Vec::new()));
    let gate = start_gate(base_cfg(router.url(), Some(BRAIN), Arc::clone(&logs))).await;
    assert!(eventually(2_000, || router.listings() > 0).await);

    // 1. User, Agent, HermesAgent, and Background requests for OTHER are all refused 409
    //    `pinned_model_protected` with sanitized `gate.refused` logs and ZERO unloads!
    for (class, token, client_name) in [
        ("user", Some(USER_SECRET), "web-user"),
        ("agent", Some(AGENT_SECRET), "coding-agent"),
        ("agent", Some(HERMES_SECRET), "novie-hermes"),
        ("background", None, "bg-worker"),
    ] {
        let mut req = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", class)
            .header("x-noevia-client", client_name)
            .body(chat_body(OTHER, 1, 10));
        if let Some(tok) = token {
            req = req.header("x-noevia-class-token", tok);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 409, "{client_name}");
        assert_eq!(
            resp.headers()
                .get("x-noevia-gate-refusal")
                .and_then(|v| v.to_str().ok()),
            Some("pinned_model_protected"),
            "{client_name}"
        );
        let body = json_of(resp).await;
        assert_eq!(body["error"]["code"], "pinned_model_protected");
        assert_eq!(body["error"]["retryable"], false);
    }

    // 2. Explicit `POST /models/load` for OTHER is also refused 409 pinned_model_protected.
    let load_resp = client()
        .post(gate.url("/models/load"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(json!({ "model": OTHER }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(load_resp.status(), 409);
    assert_eq!(
        json_of(load_resp).await["error"]["code"],
        "pinned_model_protected"
    );

    // 3. `POST /gate/v1/leases` for OTHER is also refused 409 pinned_model_protected.
    let lease_resp = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(json!({ "model": OTHER }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(lease_resp.status(), 409);
    assert_eq!(
        json_of(lease_resp).await["error"]["code"],
        "pinned_model_protected"
    );

    // Zero unloads of BRAIN (or anything) were sent upstream, and BRAIN remains Loaded.
    assert!(
        unloads_of(&router).is_empty(),
        "no upstream unload should occur: {:?}",
        unloads_of(&router)
    );
    assert_eq!(router.status(BRAIN), St::Loaded);

    // Verify sanitized `gate.refused` structured log entries were emitted (no secret tokens).
    let refused_events: Vec<Value> = logs
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "gate.refused" && e["code"] == "pinned_model_protected")
        .cloned()
        .collect();
    assert!(
        refused_events.len() >= 6,
        "expected >= 6 gate.refused events, got {}",
        refused_events.len()
    );
    let dumped = serde_json::to_string(&refused_events).unwrap();
    for secret in [USER_SECRET, AGENT_SECRET, HERMES_SECRET, ADMIN_SECRET] {
        assert!(!dumped.contains(secret), "secret leaked in log");
    }

    // 4. Requests for the pinned BRAIN itself succeed for BOTH User and HermesAgent!
    for (class, token, label) in [
        ("user", USER_SECRET, "user-brain"),
        ("agent", HERMES_SECRET, "hermes-brain"),
    ] {
        let resp = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", class)
            .header("x-noevia-class-token", token)
            .header("x-noevia-client", label)
            .body(chat_body(BRAIN, 1, 10))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "{label}");
        let _ = resp.text().await.unwrap();
    }

    // 5. Truly exempt models (--embedding) pass cleanly, while non-exempt
    //    INFERENCE_GATE_NON_CHAT_MODELS are blocked with 409 pinned_model_protected.
    let embed_resp = client()
        .post(gate.url("/v1/embeddings"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({ "model": EMBED_EXEMPT, "input": "hello" }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(embed_resp.status(), 200, "exempt model should pass cleanly");
    let _ = embed_resp.text().await.unwrap();

    let non_chat_resp = client()
        .post(gate.url("/v1/embeddings"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({ "model": NON_CHAT, "input": "hello" }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(non_chat_resp.status(), 409);
    assert_eq!(
        json_of(non_chat_resp).await["error"]["code"],
        "pinned_model_protected"
    );
    assert!(unloads_of(&router).is_empty());
    assert_eq!(router.status(BRAIN), St::Loaded);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pinned_model_models_max_one_allows_exempt_and_blocks_non_exempt_not_chat() {
    // Real `--models-max 1` router: if an unloaded non-exempt `not_chat` model slipped past the
    // pinned guard, llama-server's LRU would immediately evict BRAIN!
    let router = FakeRouter::start(
        &[
            (BRAIN, St::Loaded, false),
            (EMBED_EXEMPT, St::Loaded, true),
            (EXEMPT_CFG, St::Loaded, false),
            (NON_CHAT, St::Unloaded, false),
        ],
        FakeConfig {
            models_max: 1,
            ..FakeConfig::default()
        },
    )
    .await;
    let logs = Arc::new(Mutex::new(Vec::new()));
    let gate = start_gate(base_cfg(router.url(), Some(BRAIN), Arc::clone(&logs))).await;
    assert!(eventually(2_000, || router.listings() > 0).await);

    // (a) Truly exempt models (router `--embedding` and `GATE_EXEMPT_MODELS`) pass cleanly
    //     for both direct requests and leased requests without evicting BRAIN.
    for exempt_model in [EMBED_EXEMPT, EXEMPT_CFG] {
        let resp = client()
            .post(gate.url("/v1/embeddings"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .body(json!({ "model": exempt_model, "input": "hello" }).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "{exempt_model} direct request");
        let _ = resp.text().await.unwrap();

        let lease_id = acquire_lease(&gate, exempt_model)
            .await
            .unwrap_or_else(|e| panic!("{exempt_model} lease acquire failed: {e}"));

        let leased_req = client()
            .post(gate.url("/v1/embeddings"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .header("x-noevia-lease", &lease_id)
            .body(json!({ "model": exempt_model, "input": "leased" }).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(leased_req.status(), 200, "{exempt_model} leased request");
        let _ = leased_req.text().await.unwrap();

        assert_eq!(release_lease(&gate, &lease_id).await, 204);
    }

    // (b) Non-exempt `not_chat` model is blocked cleanly with 409 `pinned_model_protected`
    //     across chat, embeddings, explicit load, and lease endpoints rather than LRU-evicting BRAIN.
    for (path, body, label) in [
        (
            "/v1/embeddings",
            json!({ "model": NON_CHAT, "input": "hi" }),
            "not-chat-embeddings",
        ),
        (
            "/v1/chat/completions",
            json!({ "model": NON_CHAT, "messages": [{ "role": "user", "content": "hi" }] }),
            "not-chat-chat",
        ),
        (
            "/models/load",
            json!({ "model": NON_CHAT }),
            "not-chat-load",
        ),
        (
            "/gate/v1/leases",
            json!({ "model": NON_CHAT }),
            "not-chat-lease",
        ),
    ] {
        let resp = client()
            .post(gate.url(path))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 409, "{label}");
        assert_eq!(
            json_of(resp).await["error"]["code"],
            "pinned_model_protected",
            "{label}"
        );
    }

    // BRAIN was never evicted or unloaded and still serves requests cleanly.
    assert!(
        unloads_of(&router).is_empty(),
        "no eviction or unload may occur: {:?}",
        unloads_of(&router)
    );
    assert_eq!(router.status(BRAIN), St::Loaded);
    assert_eq!(router.status(NON_CHAT), St::Unloaded);

    let brain_resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body(BRAIN, 1, 10))
        .send()
        .await
        .unwrap();
    assert_eq!(brain_resp.status(), 200);
    let _ = brain_resp.text().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pinned_model_unload_requires_allow_pinned_unload_break_glass() {
    let router = FakeRouter::start(
        &[(BRAIN, St::Loaded, false), (OTHER, St::Loaded, false)],
        FakeConfig {
            models_max: 2,
            ..FakeConfig::default()
        },
    )
    .await;
    router.set_aliases(BRAIN, &["brain-alias"]);
    let logs = Arc::new(Mutex::new(Vec::new()));
    let gate = start_gate(base_cfg(router.url(), Some(BRAIN), Arc::clone(&logs))).await;
    assert!(eventually(2_000, || router.listings() > 0).await);

    // 1. Ordinary unload, admin force unload, explicit false, and alias unload are ALL refused 409!
    for (body, with_admin, label) in [
        (json!({ "model": BRAIN }), false, "plain"),
        (
            json!({ "model": BRAIN, "force": true }),
            true,
            "admin-force",
        ),
        (
            json!({ "model": BRAIN, "force": true, "allow_pinned_unload": false }),
            true,
            "explicit-false",
        ),
        (
            json!({ "model": "brain-alias", "force": true }),
            true,
            "alias-force",
        ),
    ] {
        let mut req = client()
            .post(gate.url("/models/unload"))
            .header("content-type", "application/json")
            .body(body.to_string());
        if with_admin {
            req = req.header("x-noevia-gate-admin", ADMIN_SECRET);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 409, "{label}");
        assert_eq!(
            json_of(resp).await["error"]["code"],
            "pinned_model_protected",
            "{label}"
        );
    }
    assert!(unloads_of(&router).is_empty());
    assert_eq!(router.status(BRAIN), St::Loaded);

    // 1b. External `"allow_pinned_unload": true` with `force: false` WITHOUT valid admin header
    //     (unauthenticated, agent token, wrong admin token, or via router alias) MUST return
    //     403 `admin_required` and never unload BRAIN!
    for (body, extra_header, label) in [
        (
            json!({ "model": BRAIN, "allow_pinned_unload": true }),
            None,
            "unauth-break-glass-no-force",
        ),
        (
            json!({ "model": BRAIN, "force": false, "allow_pinned_unload": true }),
            Some(("x-noevia-class-token", AGENT_SECRET)),
            "agent-break-glass-force-false",
        ),
        (
            json!({ "model": "brain-alias", "force": false, "allow_pinned_unload": true }),
            Some(("x-noevia-gate-admin", "wrong-admin-secret")),
            "alias-bad-admin-break-glass",
        ),
    ] {
        let mut req = client()
            .post(gate.url("/models/unload"))
            .header("content-type", "application/json")
            .body(body.to_string());
        if let Some((k, v)) = extra_header {
            req = req.header(k, v);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 403, "{label}");
        assert_eq!(
            resp.headers()
                .get("x-noevia-gate-refusal")
                .and_then(|v| v.to_str().ok()),
            Some("admin_required"),
            "{label}"
        );
        assert_eq!(
            json_of(resp).await["error"]["code"],
            "admin_required",
            "{label}"
        );
    }
    assert!(unloads_of(&router).is_empty());
    assert_eq!(router.status(BRAIN), St::Loaded);

    // 2. Unloading a NON-pinned model still works without allow_pinned_unload, AND even if the
    //    caller sends `"allow_pinned_unload": false`, the gate strips the key before forwarding.
    let other_unload = client()
        .post(gate.url("/models/unload"))
        .header("content-type", "application/json")
        .header("x-noevia-gate-admin", ADMIN_SECRET)
        .body(json!({ "model": OTHER, "allow_pinned_unload": false }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(other_unload.status(), 200);
    assert!(eventually(2_000, || router.status(OTHER) == St::Unloaded).await);
    {
        let bodies = router.state.lock().unwrap().unload_bodies.clone();
        assert_eq!(bodies.len(), 1);
        assert!(
            !bodies[0].contains("allow_pinned_unload"),
            "gate-only allow_pinned_unload must be stripped on non-pinned unloads too: {}",
            bodies[0]
        );
    }
    // Wait for the gate's listing poll to observe OTHER gone so the scheduler returns to idle.
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while status(&gate).await["scheduler"]["switch"] != "idle" {
        assert!(
            std::time::Instant::now() < until,
            "scheduler stayed busy after OTHER unload"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(router.status(BRAIN), St::Loaded);

    // 3. Explicit break-glass with admin header + `"allow_pinned_unload": true` (even with
    //    `force: false`) succeeds, strips `"allow_pinned_unload"`, and logs cleanly without secrets.
    let bg_unload = client()
        .post(gate.url("/models/unload"))
        .header("content-type", "application/json")
        .header("x-noevia-gate-admin", ADMIN_SECRET)
        .header("x-noevia-client", "ops-break-glass")
        .body(json!({ "model": BRAIN, "force": false, "allow_pinned_unload": true }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(bg_unload.status(), 200);
    assert!(eventually(2_000, || router.status(BRAIN) == St::Unloaded).await);
    {
        let bodies = router.state.lock().unwrap().unload_bodies.clone();
        assert_eq!(bodies.len(), 2);
        assert!(
            !bodies[1].contains("allow_pinned_unload"),
            "gate-only allow_pinned_unload must be stripped on pinned break-glass unloads: {}",
            bodies[1]
        );
    }

    let bg_logs: Vec<Value> = logs
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "gate.pinned_unload_break_glass")
        .cloned()
        .collect();
    assert_eq!(bg_logs.len(), 1);
    assert_eq!(bg_logs[0]["model"], BRAIN);
    assert_eq!(bg_logs[0]["force"], false);
    assert_eq!(bg_logs[0]["admin"], true);
    assert_eq!(bg_logs[0]["client"], "ops-break-glass");
    let dumped = serde_json::to_string(&bg_logs).unwrap();
    assert!(!dumped.contains(ADMIN_SECRET));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clear_kept_remains_fully_functional_when_pinned_model_is_enabled() {
    let router = FakeRouter::start(
        &[
            (BRAIN, St::Loaded, false),
            (OTHER, St::Unloaded, false),
            (EMBED_EXEMPT, St::Loaded, true),
        ],
        FakeConfig {
            stop_ms: 80,
            models_max: 3,
            ..FakeConfig::default()
        },
    )
    .await;
    let logs = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = base_cfg(router.url(), Some(BRAIN), Arc::clone(&logs));
    cfg.automated_no_load = true;
    cfg.require_token = true;
    cfg.scheduled_wake = Some(ScheduledWake {
        token: WAKE_SECRET.to_owned(),
        model: BRAIN.to_owned(),
        claims_file: claims_file("pinned-clear-kept", "none"),
        timeout: Duration::from_secs(5),
        last_round: LastRound::default(),
        clear: ClearKept::with_times(
            Duration::from_millis(20),
            Duration::from_millis(0),
            Duration::from_millis(0),
            Duration::from_millis(600),
        ),
    });
    let gate = start_gate(cfg).await;
    assert!(eventually(2_000, || router.listings() > 0).await);

    let ask = client()
        .post(gate.url("/gate/v1/clear-kept"))
        .header("x-noevia-wake-token", WAKE_SECRET)
        .send()
        .await
        .unwrap();
    assert_eq!(ask.status(), 202);

    // Wait for clear-kept to complete unload + reload cleanly!
    let until = std::time::Instant::now() + Duration::from_secs(5);
    let mut final_state = Value::Null;
    while std::time::Instant::now() < until {
        let resp = client()
            .get(gate.url("/gate/v1/clear-kept"))
            .header("x-noevia-wake-token", WAKE_SECRET)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        final_state = json_of(resp).await;
        if final_state["state"] == "done" && final_state["reload"] == "loaded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(final_state["state"], "done", "clear-kept must finish");
    assert_eq!(final_state["reload"], "loaded", "brain must reload");
    assert!(eventually(2_000, || router.status(BRAIN) == St::Loaded).await);
    assert_eq!(unloads_of(&router), vec![BRAIN.to_owned()]);
}
