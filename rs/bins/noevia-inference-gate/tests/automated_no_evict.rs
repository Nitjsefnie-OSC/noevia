//! Binding owner rules for Item 7 (automated/background callers never evict or load GPU models)
//! and Item 6/2 (Hermes/OpenRouter `reasoning: {enabled, effort}` normalization + budget mapping).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use axum::body::Bytes;
use axum::extract::State as AxumState;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use support::*;

const NEMOCHONK: &str = "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE";
const HELPER_4B: &str = "Huihui-Qwen3.5-4B-abliterated.Q6_K";
const NPU_RESIDENT: &str = "resident-npu-classifier";
const USER_SECRET: &str = "synthetic-user-secret-01";
const AGENT_SECRET: &str = "synthetic-agent-secret-02";
const HERMES_SECRET: &str = "synthetic-hermes-secret-03";

fn loaded_set(router: &FakeRouter) -> BTreeSet<String> {
    router
        .state
        .lock()
        .unwrap()
        .models
        .iter()
        .filter(|(_, m)| m.status == St::Loaded)
        .map(|(k, _)| k.clone())
        .collect()
}

fn chat_models_seen(router: &FakeRouter) -> Vec<String> {
    router
        .state
        .lock()
        .unwrap()
        .events
        .iter()
        .filter_map(|ev| match ev {
            Event::Request { model, path } if path.contains("/chat/completions") => {
                Some(model.clone())
            }
            _ => None,
        })
        .collect()
}

fn unloads_seen(router: &FakeRouter) -> Vec<String> {
    router
        .state
        .lock()
        .unwrap()
        .events
        .iter()
        .filter_map(|ev| match ev {
            Event::Unload { model, .. } | Event::Evict(model) => Some(model.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automated_call_while_nemochonk_loaded_never_changes_loaded_set() {
    let router = FakeRouter::start(
        &[
            (NEMOCHONK, St::Loaded, false),
            (HELPER_4B, St::Unloaded, false),
            (NPU_RESIDENT, St::Loaded, true),
        ],
        FakeConfig::default(),
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.automated_no_load = true;
    cfg.admission.exempt.insert(NPU_RESIDENT.into());
    let gate = start_gate(cfg).await;

    let before = loaded_set(&router);
    assert!(before.contains(NEMOCHONK));
    assert!(!before.contains(HELPER_4B));

    // 1. Automated Lane::Agent call requesting 4B helper -> rerouted to NemoChonk, 200 OK, 0 unloads
    let r_agent = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(chat_body(HELPER_4B, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_agent.status().as_u16(), 200);
    let _ = r_agent.text().await;

    // 2. Unauthenticated background call requesting 4B helper -> rerouted to NemoChonk, 200 OK
    let r_bg = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(chat_body(HELPER_4B, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_bg.status().as_u16(), 200);
    let _ = r_bg.text().await;

    // 3. Automated call to exempt/resident NPU model -> passes directly without touching NemoChonk
    let r_npu = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(chat_body(NPU_RESIDENT, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_npu.status().as_u16(), 200);
    let _ = r_npu.text().await;

    assert_eq!(loaded_set(&router), before, "loaded set must not change");
    assert!(
        unloads_seen(&router).is_empty(),
        "must never unload active GPU model"
    );
    let seen = chat_models_seen(&router);
    assert_eq!(seen, vec![NEMOCHONK, NEMOCHONK, NPU_RESIDENT]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automated_call_when_idle_refuses_409_and_never_loads() {
    let router = FakeRouter::start(
        &[
            (NEMOCHONK, St::Unloaded, false),
            (HELPER_4B, St::Unloaded, false),
        ],
        FakeConfig::default(),
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.automated_no_load = true;
    let gate = start_gate(cfg).await;

    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(chat_body(HELPER_4B, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409);
    let body = r.text().await.unwrap();
    assert!(body.contains("automated_load_denied"), "{body}");
    assert!(
        loaded_set(&router).is_empty(),
        "idle GPU must remain unloaded"
    );
    assert!(chat_models_seen(&router).is_empty());

    // Hermes interactive lane CAN still load NemoChonk normally (even though its scheduler
    // priority is Background so Noevia interactive User stays ahead of it).
    let r_hermes = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
        .body(chat_body(NEMOCHONK, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_hermes.status().as_u16(), 200);
    let _ = r_hermes.text().await;
    assert!(loaded_set(&router).contains(NEMOCHONK));
}

#[derive(Default)]
struct Capture {
    bodies: Vec<Value>,
}

fn json_resp(status: StatusCode, val: Value) -> axum::response::Response {
    (
        status,
        [("content-type", "application/json")],
        val.to_string(),
    )
        .into_response()
}

async fn start_nemochonk_props_router() -> (String, Arc<Mutex<Capture>>) {
    let cap = Arc::new(Mutex::new(Capture::default()));
    let c = Arc::clone(&cap);
    let app = Router::new()
        .route(
            "/models",
            get(|| async {
                json_resp(
                    StatusCode::OK,
                    json!({
                        "object": "list",
                        "data": [{
                            "id": NEMOCHONK,
                            "status": { "value": "loaded" }
                        }]
                    }),
                )
            }),
        )
        .route(
            "/props",
            get(|| async {
                json_resp(
                    StatusCode::OK,
                    json!({
                        "chat_template_caps": {
                            "supports_reasoning_effort": true,
                            "supports_enable_thinking": false,
                            "reasoning_effort_levels": ["low", "high", "max"],
                            "reasoning_effort_rejected": ["minimal", "medium", "xhigh"]
                        }
                    }),
                )
            }),
        )
        .route(
            "/v1/chat/completions",
            post(
                |AxumState(cap): AxumState<Arc<Mutex<Capture>>>, body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    cap.lock().unwrap().bodies.push(v);
                    json_resp(
                        StatusCode::OK,
                        json!({"choices": [{"message": {"role": "assistant", "content": "ok"}}]}),
                    )
                },
            ),
        )
        .with_state(c);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), cap)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_maps_hermes_reasoning_object_for_nemochonk_none_low_high() {
    let (router_url, cap) = start_nemochonk_props_router().await;
    let mut cfg = test_config(router_url);
    cfg.low_reasoning_budget_tokens = Some(192);
    let gate = start_gate(cfg).await;

    // 1. Hermes compaction: reasoning: {enabled: false, effort: "none"} -> low + budget 0
    let r_none = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "compress"}],
                "reasoning": {"enabled": false, "effort": "none"}
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_none.status().as_u16(), 200);
    assert_eq!(
        r_none.headers().get("x-noevia-reasoning-effort").unwrap(),
        "none"
    );

    // 2. Hermes normal chat: reasoning: {enabled: true, effort: "low"} -> low + budget 192
    let r_low = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "Hello :)"}],
                "reasoning": {"enabled": true, "effort": "low"}
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_low.status().as_u16(), 200);
    assert_eq!(
        r_low.headers().get("x-noevia-reasoning-effort").unwrap(),
        "low"
    );

    // 3. High reasoning: reasoning: {enabled: true, effort: "high"} -> high, NO budget cap
    let r_high = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "Hard problem"}],
                "reasoning": {"enabled": true, "effort": "high"}
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_high.status().as_u16(), 200);
    assert_eq!(
        r_high.headers().get("x-noevia-reasoning-effort").unwrap(),
        "high"
    );

    let bodies = cap.lock().unwrap().bodies.clone();
    assert_eq!(bodies.len(), 3);
    // Compaction (none): reasoning stripped, reasoning_effort="low", reasoning_budget_tokens=0
    assert!(bodies[0].get("reasoning").is_none());
    assert_eq!(bodies[0]["reasoning_effort"], "none");
    assert_eq!(bodies[0]["reasoning_budget_tokens"], 0);
    // Normal low: reasoning stripped, reasoning_effort="low", reasoning_budget_tokens=192
    assert!(bodies[1].get("reasoning").is_none());
    assert_eq!(bodies[1]["reasoning_effort"], "low");
    assert_eq!(bodies[1]["reasoning_budget_tokens"], 192);
    // High: reasoning stripped, reasoning_effort="high", no budget cap
    assert!(bodies[2].get("reasoning").is_none());
    assert_eq!(bodies[2]["reasoning_effort"], "high");
    assert!(bodies[2].get("reasoning_budget_tokens").is_none());
}
