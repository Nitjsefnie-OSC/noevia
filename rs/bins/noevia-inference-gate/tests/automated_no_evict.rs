//! Comprehensive integration tests for PR #4303 r2:
//! - H1: `POST /gate/v1/leases` enforces `automated_no_load`
//! - H2 / L1: authenticated lane & live `Priority::User` lease classification; explicit
//!   `x-noevia-class: background` restriction even with user token; `automated_no_load=false` &
//!   maintenance hold bypass
//! - H3: same-capability chat completions only (never rewrite `/v1/embeddings`, `/tokenize`,
//!   `/models/load`, vision, tools, or long-context onto incapable models)
//! - H4: scoped low reasoning budget (never global, never rounds `medium` down, preserves caller
//!   explicit budget, consistent on 400 retry)
//! - H5: `autoload=false` appended on upstream URI; strict `Loaded`-only routing (`Loading` ->
//!   `409 engine_busy`, `Sleeping` -> `409 automated_load_denied`); alias resolution; fail-closed
//! - H6: per-request `chat_template_kwargs.preserve_reasoning = false` for Hermes only
//! - M1 / M2 / M3 / M5: live NemoChonk `/props` `DisableWithBudgetZero`, `reasoning_effort: null`
//!   precedence & stale `"reasoning"` cleanup, `x-noevia-rerouted` headers, cold-start Qwen4 parity
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use axum::body::Bytes;
use axum::extract::State as AxumState;
use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use support::*;

const NEMOCHONK: &str = "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE";
const QWEN4: &str = "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M";
const HELPER_4B: &str = "Huihui-Qwen3.5-4B-abliterated.Q6_K";
const EMBED_MODEL: &str = "embeddinggemma-2-Q8_0";
const NPU_RESIDENT: &str = "resident-npu-classifier";
const USER_SECRET: &str = "synthetic-user-secret-01";
const AGENT_SECRET: &str = "synthetic-agent-secret-02";
const HERMES_SECRET: &str = "synthetic-hermes-secret-03";
const ADMIN_SECRET: &str = "synthetic-admin-secret-04";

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

fn full_auth_cfg(router_url: String) -> noevia_inference_gate::GateConfig {
    let mut cfg = test_config(router_url);
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.admin_token = Some(ADMIN_SECRET.into());
    cfg.automated_no_load = true;
    cfg.admission.exempt.insert(NPU_RESIDENT.into());
    cfg
}

fn json_resp(status: StatusCode, val: Value) -> axum::response::Response {
    (
        status,
        [("content-type", "application/json")],
        val.to_string(),
    )
        .into_response()
}

#[derive(Default)]
struct Capture {
    requests: Vec<(String, Value)>, // (uri_with_query, json_body)
}

struct MockRouterSpec {
    models: Value,
    props_by_model: HashMap<String, Value>,
    props_fail_503: bool,
}

async fn start_capture_router(spec: MockRouterSpec) -> (String, Arc<Mutex<Capture>>) {
    let cap = Arc::new(Mutex::new(Capture::default()));
    let state = Arc::new((cap.clone(), spec));
    let app = Router::new()
        .route(
            "/models",
            get(|AxumState(st): AxumState<Arc<(Arc<Mutex<Capture>>, MockRouterSpec)>>| async move {
                json_resp(StatusCode::OK, st.1.models.clone())
            }),
        )
        .route(
            "/props",
            get(
                |AxumState(st): AxumState<Arc<(Arc<Mutex<Capture>>, MockRouterSpec)>>,
                 uri: Uri| async move {
                    if st.1.props_fail_503 {
                        return json_resp(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "loading"}));
                    }
                    let model = uri
                        .query()
                        .unwrap_or("")
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("model="))
                        .unwrap_or("")
                        .to_owned();
                    if let Some(p) = st.1.props_by_model.get(&model) {
                        json_resp(StatusCode::OK, p.clone())
                    } else {
                        json_resp(StatusCode::NOT_FOUND, json!({"error": "no props"}))
                    }
                },
            ),
        )
        .route(
            "/v1/chat/completions",
            post(
                |AxumState(st): AxumState<Arc<(Arc<Mutex<Capture>>, MockRouterSpec)>>,
                 uri: Uri,
                 body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let model = v
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    st.0.lock().unwrap().requests.push((uri.to_string(), v));
                    json_resp(
                        StatusCode::OK,
                        json!({"model": model, "choices": [{"message": {"role": "assistant", "content": "ok"}}]}),
                    )
                },
            ),
        )
        .route(
            "/v1/embeddings",
            post(
                |AxumState(st): AxumState<Arc<(Arc<Mutex<Capture>>, MockRouterSpec)>>,
                 uri: Uri,
                 body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    st.0.lock().unwrap().requests.push((uri.to_string(), v));
                    json_resp(StatusCode::OK, json!({"data": [{"embedding": [0.1]}]}))
                },
            ),
        )
        .route(
            "/tokenize",
            post(
                |AxumState(st): AxumState<Arc<(Arc<Mutex<Capture>>, MockRouterSpec)>>,
                 uri: Uri,
                 body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    st.0.lock().unwrap().requests.push((uri.to_string(), v));
                    json_resp(StatusCode::OK, json!({"tokens": [1, 2, 3]}))
                },
            ),
        )
        .route(
            "/models/load",
            post(
                |AxumState(st): AxumState<Arc<(Arc<Mutex<Capture>>, MockRouterSpec)>>,
                 uri: Uri,
                 body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    st.0.lock().unwrap().requests.push((uri.to_string(), v));
                    json_resp(StatusCode::OK, json!({"ok": true}))
                },
            ),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), cap)
}

fn nemochonk_props() -> Value {
    json!({
        "modalities": { "vision": true },
        "default_generation_settings": { "n_ctx": 524288 },
        "chat_template_caps": {
            "supports_reasoning_effort": true,
            "supports_enable_thinking": false,
            "supports_tools": true,
            "supports_preserve_reasoning": true,
            "reasoning_effort_levels": ["low", "high", "max"],
            "reasoning_effort_rejected": ["minimal", "medium", "xhigh"]
        }
    })
}

fn qwen4_props() -> Value {
    json!({
        "modalities": { "vision": false },
        "default_generation_settings": { "n_ctx": 131072 },
        "chat_template_caps": {
            "supports_reasoning_effort": true,
            "supports_enable_thinking": true,
            "supports_tools": true,
            "supports_preserve_reasoning": false,
            "reasoning_effort_levels": ["low", "high", "xhigh"],
            "reasoning_effort_rejected": ["minimal", "medium", "max"]
        }
    })
}

fn text_only_no_tools_8k_props() -> Value {
    json!({
        "modalities": { "vision": false },
        "default_generation_settings": { "n_ctx": 8192 },
        "chat_template_caps": {
            "supports_reasoning_effort": false,
            "supports_enable_thinking": false,
            "supports_tools": false,
            "supports_preserve_reasoning": false,
            "reasoning_effort_levels": [],
            "reasoning_effort_rejected": []
        }
    })
}

/// Extract granted lease token from `POST /gate/v1/leases` SSE body.
fn parse_granted_lease(sse: &str) -> Option<String> {
    for block in sse.split("\n\n") {
        if block.contains("event: granted") {
            for line in block.lines() {
                if let Some(rest) = line.strip_prefix("data:") {
                    let v: Value = serde_json::from_str(rest.trim()).ok()?;
                    return v.get("lease").and_then(Value::as_str).map(str::to_owned);
                }
            }
        }
    }
    None
}

// ============================================================================
// H1: POST /gate/v1/leases enforces automated_no_load
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h1_leases_enforce_automated_no_load_and_preserve_interactive_switching() {
    let router = FakeRouter::start(
        &[
            (NEMOCHONK, St::Loaded, false),
            (HELPER_4B, St::Unloaded, false),
            (NPU_RESIDENT, St::Loaded, true),
        ],
        FakeConfig::default(),
    )
    .await;
    let gate = start_gate(full_auth_cfg(router.url())).await;
    let before = loaded_set(&router);

    // 1. Automated Agent requesting lease on unloaded side model -> 409 automated_load_denied
    let r_agent = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({"model": HELPER_4B, "holder": "auto-test"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_agent.status().as_u16(), 409);
    assert_eq!(
        r_agent.headers().get("x-noevia-gate-refusal").unwrap(),
        "automated_load_denied"
    );
    assert_eq!(r_agent.headers().get("retry-after").unwrap(), "30");
    assert_eq!(loaded_set(&router), before);
    assert!(unloads_seen(&router).is_empty());

    // 2. Unproven caller requesting lease on unloaded side model -> 409 automated_load_denied
    let r_unproven = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .body(json!({"model": HELPER_4B, "holder": "unproven"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_unproven.status().as_u16(), 409);
    assert_eq!(loaded_set(&router), before);

    // 3. Automated Agent requesting lease on ALREADY-LOADED NemoChonk -> granted (no eviction)
    let r_same = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({"model": NEMOCHONK, "holder": "auto-same"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_same.status().as_u16(), 200);
    let lease_same = parse_granted_lease(&r_same.text().await.unwrap()).unwrap();
    let _ = client()
        .delete(gate.url(&format!("/gate/v1/leases/{lease_same}")))
        .send()
        .await;
    assert!(unloads_seen(&router).is_empty());

    // 4. Automated Agent requesting lease on exempt NPU model -> granted
    let r_npu = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({"model": NPU_RESIDENT, "holder": "auto-npu"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_npu.status().as_u16(), 200);
    let lease_npu = parse_granted_lease(&r_npu.text().await.unwrap()).unwrap();
    let _ = client()
        .delete(gate.url(&format!("/gate/v1/leases/{lease_npu}")))
        .send()
        .await;

    // 5. Interactive User requesting lease on HELPER_4B -> granted (can switch!)
    let r_user = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(json!({"model": HELPER_4B, "holder": "web-user"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_user.status().as_u16(), 200);
    let user_lease = parse_granted_lease(&r_user.text().await.unwrap()).unwrap();

    // H2: Follow-up chat completion carrying ONLY the live Priority::User lease (NO class token,
    // mirroring chat_native.rs) is treated as interactive User — NOT rerouted or refused!
    let r_chat = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-lease", &user_lease)
        .body(chat_body(HELPER_4B, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_chat.status().as_u16(), 200);
    assert!(r_chat.headers().get("x-noevia-rerouted").is_none());
    let _ = r_chat.text().await;
    let _ = client()
        .delete(gate.url(&format!("/gate/v1/leases/{user_lease}")))
        .send()
        .await;
    assert!(chat_models_seen(&router).contains(&HELPER_4B.to_owned()));
}

// ============================================================================
// H2 + L1: Lane::User, Lane::HermesAgent switching, User->background downgrade,
//          feature-flag OFF, and maintenance hold bypass
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h2_l1_interactive_lanes_switch_while_background_downgrade_and_agent_cannot() {
    let router = FakeRouter::start(
        &[
            (NEMOCHONK, St::Loaded, false),
            (HELPER_4B, St::Unloaded, false),
            (QWEN4, St::Unloaded, false),
        ],
        FakeConfig::default(),
    )
    .await;
    let mut cfg = full_auth_cfg(router.url());
    cfg.admission.owner_hold_ms = 0; // allow immediate interactive switch in test
    let gate = start_gate(cfg).await;

    // L1: User token explicitly downgraded via `x-noevia-class: background` MUST NOT evict NemoChonk
    let r_bg = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "background")
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body(HELPER_4B, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_bg.status().as_u16(), 200);
    assert_eq!(r_bg.headers().get("x-noevia-rerouted").unwrap(), "true");
    assert_eq!(
        r_bg.headers().get("x-noevia-routed-model").unwrap(),
        NEMOCHONK
    );
    assert_eq!(
        r_bg.headers().get("x-noevia-requested-model").unwrap(),
        HELPER_4B
    );
    let _ = r_bg.text().await;
    assert!(unloads_seen(&router).is_empty());

    // H2: Interactive Lane::User switches NemoChonk -> QWEN4 cleanly
    let r_user = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body(QWEN4, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_user.status().as_u16(), 200);
    assert!(r_user.headers().get("x-noevia-rerouted").is_none());
    let _ = r_user.text().await;
    assert!(loaded_set(&router).contains(QWEN4));

    // H2: Interactive Lane::HermesAgent (with `x-noevia-class: agent` = Priority::Agent) switches QWEN4 -> NEMOCHONK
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
    assert!(r_hermes.headers().get("x-noevia-rerouted").is_none());
    let _ = r_hermes.text().await;
    assert!(loaded_set(&router).contains(NEMOCHONK));

    // Maintenance hold bypass (`by_hold.is_some()`): admin maintenance hold can load HELPER_4B
    let r_hold = client()
        .post(gate.url("/gate/v1/maintenance"))
        .header("content-type", "application/json")
        .header("x-noevia-gate-admin", ADMIN_SECRET)
        .body(json!({"reason": "test"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_hold.status().as_u16(), 201);
    let hold_json: Value = serde_json::from_str(&r_hold.text().await.unwrap()).unwrap();
    let hold_token = hold_json["hold"].as_str().unwrap().to_owned();

    let r_held_load = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-maintenance", &hold_token)
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(chat_body(HELPER_4B, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_held_load.status().as_u16(), 200);
    assert!(r_held_load.headers().get("x-noevia-rerouted").is_none());
    let _ = r_held_load.text().await;
    let _ = client()
        .delete(gate.url(&format!("/gate/v1/maintenance/{hold_token}")))
        .header("x-noevia-gate-admin", ADMIN_SECRET)
        .send()
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn feature_flag_off_allows_automated_load_as_before() {
    let router =
        FakeRouter::start(&[(HELPER_4B, St::Unloaded, false)], FakeConfig::default()).await;
    let mut cfg = full_auth_cfg(router.url());
    cfg.automated_no_load = false;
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
    assert_eq!(r.status().as_u16(), 200);
    let _ = r.text().await;
    assert!(loaded_set(&router).contains(HELPER_4B));
}

// ============================================================================
// H3 + H5 + M3: Non-chat paths refused, capability mismatches refused,
//               upstream URI carries autoload=false, Loading/Sleeping states
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h3_h5_m3_non_chat_and_capability_mismatch_refused_and_upstream_gets_autoload_false() {
    let mut props = HashMap::new();
    props.insert(HELPER_4B.to_owned(), text_only_no_tools_8k_props());
    let (router_url, cap) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [
                {
                    "id": HELPER_4B,
                    "aliases": ["helper-alias"],
                    "status": { "value": "loaded", "args": ["--ctx-size", "8192"] }
                },
                {
                    "id": NEMOCHONK,
                    "status": { "value": "unloaded", "args": ["--ctx-size", "524288", "--mmproj", "/m.gguf"] }
                },
                {
                    "id": EMBED_MODEL,
                    "status": { "value": "unloaded", "args": ["--ctx-size", "8192"] }
                }
            ]
        }),
        props_by_model: props,
        props_fail_503: false,
    })
    .await;
    let gate = start_gate(full_auth_cfg(router_url)).await;

    // 1. /v1/embeddings for non-exempt model while HELPER_4B loaded -> 409 (NEVER rewritten!)
    let r_emb = client()
        .post(gate.url("/v1/embeddings"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({"model": EMBED_MODEL, "input": "hello"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_emb.status().as_u16(), 409);
    assert!(
        r_emb.headers().get("retry-after").is_none(),
        "R2-L1: non-chat refusal must not send Retry-After"
    );
    let emb_err: Value = serde_json::from_str(&r_emb.text().await.unwrap()).unwrap();
    assert_eq!(emb_err["error"]["retryable"], false);
    assert!(emb_err["error"]["message"]
        .as_str()
        .unwrap()
        .contains("non-chat"));

    // 2. /tokenize for NEMOCHONK while HELPER_4B loaded -> 409 (NEVER rewritten!)
    let r_tok = client()
        .post(gate.url("/tokenize"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({"model": NEMOCHONK, "content": "hello"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_tok.status().as_u16(), 409);

    // 3. /models/load for NEMOCHONK while HELPER_4B loaded -> 409 (NEVER rewritten!)
    let r_load = client()
        .post(gate.url("/models/load"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({"model": NEMOCHONK}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_load.status().as_u16(), 409);

    // 4. Vision chat request targeting NEMOCHONK while text-only HELPER_4B loaded -> 409
    let r_vis = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{
                    "role": "user",
                    "content": [
                        {"type": "text", "text": "describe"},
                        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}}
                    ]
                }]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_vis.status().as_u16(), 409);
    assert!(
        r_vis.headers().get("retry-after").is_none(),
        "R2-L1: capability refusal must not send Retry-After"
    );
    let vis_err: Value = serde_json::from_str(&r_vis.text().await.unwrap()).unwrap();
    assert_eq!(vis_err["error"]["retryable"], false);
    assert!(vis_err["error"]["message"]
        .as_str()
        .unwrap()
        .contains("capabilities"));

    // 5. Tool-calling chat request while supports_tools=false HELPER_4B loaded -> 409
    let r_tools = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "check"}],
                "tools": [{"type": "function", "function": {"name": "ping"}}]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_tools.status().as_u16(), 409);

    // 6. Long-context chat request (>8192 est tokens) while 8k HELPER_4B loaded -> 409
    let long_text = "word ".repeat(6000); // 30,000 chars -> ~10,000 est tokens > 8192
    let r_ctx = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": long_text}]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_ctx.status().as_u16(), 409);

    // Zero requests reached upstream so far!
    assert!(cap.lock().unwrap().requests.is_empty());

    // 7. Plain compatible text chat targeting NEMOCHONK -> rerouted to HELPER_4B with
    //    autoload=false in upstream URI and M3 headers on response
    let r_ok = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "hi"}]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_ok.status().as_u16(), 200);
    assert_eq!(r_ok.headers().get("x-noevia-rerouted").unwrap(), "true");
    assert_eq!(
        r_ok.headers().get("x-noevia-routed-model").unwrap(),
        HELPER_4B
    );
    assert_eq!(
        r_ok.headers().get("x-noevia-requested-model").unwrap(),
        NEMOCHONK
    );

    // 8. Alias matching active model ("helper-alias" == HELPER_4B) -> NOT marked rerouted, still sends autoload=false
    let r_alias = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({
                "model": "helper-alias",
                "messages": [{"role": "user", "content": "hi alias"}]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_alias.status().as_u16(), 200);
    assert!(r_alias.headers().get("x-noevia-rerouted").is_none());

    let reqs = cap.lock().unwrap().requests.clone();
    assert_eq!(reqs.len(), 2);
    assert!(
        reqs[0].0.contains("autoload=false"),
        "H5: upstream URI must carry autoload=false, got {}",
        reqs[0].0
    );
    assert_eq!(reqs[0].1["model"], HELPER_4B);
    assert!(
        reqs[1].0.contains("autoload=false"),
        "H5: alias upstream URI must carry autoload=false, got {}",
        reqs[1].0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h5_loading_and_sleeping_models_are_not_treated_as_loaded_targets() {
    // Loading state -> 409 engine_busy (never concurrently forwards into a loading model)
    let (url_loading, cap_l) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [
                {"id": NEMOCHONK, "status": {"value": "loading"}},
                {"id": HELPER_4B, "status": {"value": "unloaded"}}
            ]
        }),
        props_by_model: HashMap::new(),
        props_fail_503: true,
    })
    .await;
    let gate_l = start_gate(full_auth_cfg(url_loading)).await;
    let r_l = client()
        .post(gate_l.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({"model": HELPER_4B, "messages": [{"role": "user", "content": "hi"}]})
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_l.status().as_u16(), 409);
    assert_eq!(
        r_l.headers().get("x-noevia-gate-refusal").unwrap(),
        "engine_busy"
    );
    assert!(cap_l.lock().unwrap().requests.is_empty());

    // Sleeping state -> 409 automated_load_denied (never wakes a sleeping GPU model)
    let (url_sleep, cap_s) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [
                {"id": NEMOCHONK, "status": {"value": "sleeping"}},
                {"id": HELPER_4B, "status": {"value": "unloaded"}}
            ]
        }),
        props_by_model: HashMap::new(),
        props_fail_503: true,
    })
    .await;
    let gate_s = start_gate(full_auth_cfg(url_sleep)).await;
    let r_s = client()
        .post(gate_s.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({"model": NEMOCHONK, "messages": [{"role": "user", "content": "hi"}]})
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_s.status().as_u16(), 409);
    assert_eq!(
        r_s.headers().get("x-noevia-gate-refusal").unwrap(),
        "automated_load_denied"
    );
    assert!(cap_s.lock().unwrap().requests.is_empty());
}

// ============================================================================
// H4 + H6 + M1 + M2 + M5: Reasoning mapping, scoped low budget, preserve_reasoning,
//                         null-key precedence, Qwen4 parity & cold-start parity
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h4_h6_m1_m2_reasoning_scoping_null_precedence_and_preserve_reasoning() {
    let mut props = HashMap::new();
    props.insert(NEMOCHONK.to_owned(), nemochonk_props());
    let (router_url, cap) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [{"id": NEMOCHONK, "status": {"value": "loaded", "args": ["--mmproj", "/m.gguf"]}}]
        }),
        props_by_model: props,
        props_fail_503: false,
    })
    .await;
    let mut cfg = full_auth_cfg(router_url);
    cfg.low_reasoning_budget_tokens = Some(128);
    cfg.hermes_preserve_reasoning = false;
    let gate = start_gate(cfg).await;

    // 1. M1: Hermes compaction `reasoning: {enabled: false, effort: "none"}` on live NemoChonk
    //    /props (none omitted from both levels and rejected) -> DisableWithBudgetZero("low") +
    //    H6 preserve_reasoning=false
    let r1 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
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
    assert_eq!(r1.status().as_u16(), 200);

    // 2. H4: Hermes `effort: "low"` -> gets 128-token budget + preserve_reasoning=false
    let r2 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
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
    assert_eq!(r2.status().as_u16(), 200);

    // 3. H4: Hermes `effort: "medium"` (remapped to "low") -> NEVER gets 128-token budget!
    let r3 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "plan"}],
                "reasoning_effort": "medium"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status().as_u16(), 200);

    // 4. H4 + H6: Interactive Noevia User on NemoChonk with `effort: "low"` -> NO 128-token cap,
    //    NO preserve_reasoning=false!
    let r4 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "low"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r4.status().as_u16(), 200);

    // 5. M2: `reasoning_effort: null` does NOT shadow `reasoning: {enabled: false, effort: "high"}`
    let r5 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "null check"}],
                "reasoning_effort": null,
                "reasoning": {"enabled": false, "effort": "high"}
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r5.status().as_u16(), 200);

    // 6. M2: Non-empty top-level `reasoning_effort: "low"` wins AND strips stale nested `reasoning`
    //    AND caller-supplied `reasoning_budget_tokens: 512` is preserved!
    let r6 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "precedence"}],
                "reasoning_effort": "low",
                "reasoning": {"enabled": true, "effort": "high"},
                "reasoning_budget_tokens": 512,
                "chat_template_kwargs": {"preserve_reasoning": true}
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r6.status().as_u16(), 200);

    let reqs = cap.lock().unwrap().requests.clone();
    assert_eq!(reqs.len(), 6);

    // Check 1: M1 DisableWithBudgetZero("low") + H6 preserve_reasoning=false
    assert_eq!(reqs[0].1["reasoning_effort"], "low");
    assert_eq!(reqs[0].1["reasoning_budget_tokens"], 0);
    assert!(reqs[0].1.get("reasoning").is_none());
    assert_eq!(
        reqs[0].1["chat_template_kwargs"]["preserve_reasoning"],
        false
    );

    // Check 2: H4 Hermes low -> budget 128
    assert_eq!(reqs[1].1["reasoning_effort"], "low");
    assert_eq!(reqs[1].1["reasoning_budget_tokens"], 128);
    assert!(reqs[1].1.get("reasoning").is_none());
    assert_eq!(
        reqs[1].1["chat_template_kwargs"]["preserve_reasoning"],
        false
    );

    // Check 3: H4 medium rounded to low -> NO 128 cap!
    assert_eq!(reqs[2].1["reasoning_effort"], "low");
    assert!(reqs[2].1.get("reasoning_budget_tokens").is_none());

    // Check 4: H4 + H6 User on NemoChonk -> NO 128 cap, NO preserve_reasoning=false!
    assert_eq!(reqs[3].1["reasoning_effort"], "low");
    assert!(reqs[3].1.get("reasoning_budget_tokens").is_none());
    assert!(reqs[3].1.get("chat_template_kwargs").is_none());

    // Check 5: M2 null reasoning_effort did not shadow reasoning:{enabled:false,effort:"high"}
    assert_eq!(reqs[4].1["reasoning_effort"], "low");
    assert_eq!(reqs[4].1["reasoning_budget_tokens"], 0);
    assert!(reqs[4].1.get("reasoning").is_none());

    // Check 6: M2 stale reasoning stripped, explicit budget 512 & preserve_reasoning=true kept
    assert_eq!(reqs[5].1["reasoning_effort"], "low");
    assert!(reqs[5].1.get("reasoning").is_none());
    assert_eq!(reqs[5].1["reasoning_budget_tokens"], 512);
    assert_eq!(
        reqs[5].1["chat_template_kwargs"]["preserve_reasoning"],
        true
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h4_m5_qwen4_enable_thinking_and_cold_start_match_prior_behavior() {
    // Part A: Warm Qwen4 (supports_enable_thinking: true) — never gets 128 budget even from Hermes
    let mut props = HashMap::new();
    props.insert(QWEN4.to_owned(), qwen4_props());
    let (url_warm, cap_warm) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [{"id": QWEN4, "status": {"value": "loaded"}}]
        }),
        props_by_model: props,
        props_fail_503: false,
    })
    .await;
    let mut cfg = full_auth_cfg(url_warm);
    cfg.low_reasoning_budget_tokens = Some(128);
    let gate = start_gate(cfg).await;

    for effort in ["none", "low", "medium", "high"] {
        let r = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", HERMES_SECRET)
            .body(
                json!({
                    "model": QWEN4,
                    "messages": [{"role": "user", "content": effort}],
                    "reasoning_effort": effort
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
    }
    let reqs = cap_warm.lock().unwrap().requests.clone();
    assert_eq!(reqs.len(), 4);
    // none -> enable_thinking: false, NO reasoning_budget_tokens
    assert_eq!(reqs[0].1["chat_template_kwargs"]["enable_thinking"], false);
    assert!(reqs[0].1.get("reasoning_budget_tokens").is_none());
    // low, medium, high -> NO 128-token budget on Qwen4!
    for req in &reqs[1..] {
        assert!(req.1.get("reasoning_budget_tokens").is_none());
    }

    // Part B (M5): Cold-start Qwen4 (/props 503 -> caps == None) with reasoning_effort="none"
    // must NOT inject reasoning_budget_tokens: 0 (matches prior behavior).
    let (url_cold, cap_cold) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [{"id": QWEN4, "status": {"value": "loaded"}}]
        }),
        props_by_model: HashMap::new(),
        props_fail_503: true,
    })
    .await;
    let gate_cold = start_gate(full_auth_cfg(url_cold)).await;
    let r_cold = client()
        .post(gate_cold.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(
            json!({
                "model": QWEN4,
                "messages": [{"role": "user", "content": "cold"}],
                "reasoning_effort": "none"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_cold.status().as_u16(), 200);
    let cold_reqs = cap_cold.lock().unwrap().requests.clone();
    assert_eq!(cold_reqs.len(), 1);
    assert_eq!(cold_reqs[0].1["reasoning_effort"], "none");
    assert!(cold_reqs[0].1.get("reasoning_budget_tokens").is_none());
}

// ============================================================================
// R2-H1: Fail-closed tools & ctx_size when /props fails/omits, and /props wins
//        over periodic /models status.args heuristic polls
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_h1_capability_check_fails_closed_and_props_win_over_models_polls() {
    let (url_no_props, cap_a) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [
                {"id": HELPER_4B, "status": {"value": "loaded", "args": ["--ctx-size", "32768"]}},
                {"id": NEMOCHONK, "status": {"value": "unloaded"}}
            ]
        }),
        props_by_model: HashMap::new(),
        props_fail_503: true,
    })
    .await;
    let gate_a = start_gate(full_auth_cfg(url_no_props)).await;
    let r_tools = client()
        .post(gate_a.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "call ping"}],
                "tools": [{"type": "function", "function": {"name": "ping"}}]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_tools.status().as_u16(), 409);
    assert!(r_tools.headers().get("retry-after").is_none());
    assert!(cap_a.lock().unwrap().requests.is_empty());

    let (url_no_ctx, cap_b) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [
                {"id": HELPER_4B, "status": {"value": "loaded"}},
                {"id": NEMOCHONK, "status": {"value": "unloaded"}}
            ]
        }),
        props_by_model: HashMap::new(),
        props_fail_503: true,
    })
    .await;
    let gate_b = start_gate(full_auth_cfg(url_no_ctx)).await;
    let r_ctx = client()
        .post(gate_b.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(
            json!({
                "model": NEMOCHONK,
                "messages": [{"role": "user", "content": "hello world"}]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_ctx.status().as_u16(), 409);
    assert!(cap_b.lock().unwrap().requests.is_empty());

    let mut props = HashMap::new();
    props.insert(NEMOCHONK.to_owned(), nemochonk_props());
    let (url_props_win, cap_c) = start_capture_router(MockRouterSpec {
        models: json!({
            "object": "list",
            "data": [
                {"id": NEMOCHONK, "status": {"value": "loaded", "args": ["--ctx-size", "4096"]}},
                {"id": HELPER_4B, "status": {"value": "unloaded"}}
            ]
        }),
        props_by_model: props,
        props_fail_503: false,
    })
    .await;
    let mut cfg_c = full_auth_cfg(url_props_win);
    cfg_c.listing_idle_interval = std::time::Duration::from_millis(50);
    let gate_c = start_gate(cfg_c).await;

    let big_vision_tools_req = json!({
        "model": HELPER_4B,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": "word ".repeat(4000)},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}}
            ]
        }],
        "tools": [{"type": "function", "function": {"name": "ping"}}]
    })
    .to_string();

    let r1 = client()
        .post(gate_c.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(big_vision_tools_req.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 200);
    assert_eq!(r1.headers().get("x-noevia-rerouted").unwrap(), "true");

    tokio::time::sleep(std::time::Duration::from_millis(180)).await;
    let r2 = client()
        .post(gate_c.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(big_vision_tools_req)
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status().as_u16(), 200);
    assert_eq!(r2.headers().get("x-noevia-rerouted").unwrap(), "true");
    assert_eq!(cap_c.lock().unwrap().requests.len(), 2);
}

// ============================================================================
// R2-H2: Automated leases NEVER queue behind owner_hold or maintenance holds
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_h2_automated_lease_never_queues_behind_owner_hold_or_maintenance_hold() {
    let router = FakeRouter::start(
        &[(NEMOCHONK, St::Loaded, false), (QWEN4, St::Unloaded, false)],
        FakeConfig::default(),
    )
    .await;
    let mut cfg = full_auth_cfg(router.url());
    cfg.admission.owner_hold_ms = 60_000;
    let gate = start_gate(cfg).await;

    let r_user = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body(NEMOCHONK, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_user.status().as_u16(), 200);
    let _ = r_user.text().await;

    let r_lease_oh = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({"model": NEMOCHONK, "holder": "auto-oh"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_lease_oh.status().as_u16(), 409);
    assert_eq!(
        r_lease_oh.headers().get("x-noevia-gate-refusal").unwrap(),
        "engine_busy"
    );

    // R3-L1: Isolate maintenance-hold check on a fresh gate with owner_hold_ms = 0 so
    // an active owner_hold cannot mask the maintenance-hold guard in arrive_lease_no_load.
    let mut cfg_mh = full_auth_cfg(router.url());
    cfg_mh.admission.owner_hold_ms = 0;
    let gate_mh = start_gate(cfg_mh).await;

    let r_hold = client()
        .post(gate_mh.url("/gate/v1/maintenance"))
        .header("content-type", "application/json")
        .header("x-noevia-gate-admin", ADMIN_SECRET)
        .body(json!({"reason": "r2-h2-test"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_hold.status().as_u16(), 201);
    let hold_token = serde_json::from_str::<Value>(&r_hold.text().await.unwrap()).unwrap()["hold"]
        .as_str()
        .unwrap()
        .to_owned();

    let r_lease_mh = client()
        .post(gate_mh.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(json!({"model": NEMOCHONK, "holder": "auto-mh"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_lease_mh.status().as_u16(), 409);
    assert_eq!(
        r_lease_mh.headers().get("x-noevia-gate-refusal").unwrap(),
        "engine_busy"
    );

    let _ = client()
        .delete(gate_mh.url(&format!("/gate/v1/maintenance/{hold_token}")))
        .header("x-noevia-gate-admin", ADMIN_SECRET)
        .send()
        .await;
}

// ============================================================================
// R2-H3: Expired chat_native user lease returns 409 lease_unknown (for renewal),
//        NOT automated_load_denied
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_h3_expired_user_lease_returns_lease_unknown_not_automated_load_denied() {
    // Case A: All GPU models are Unloaded (idle) and a client presents a stale/expired
    // X-Noevia-Lease without X-Noevia-Class-Token (matching native chat_native lease path).
    // Must return 409 `lease_unknown` so the client renews, NOT `automated_load_denied`.
    let router = FakeRouter::start(
        &[
            (NEMOCHONK, St::Unloaded, false),
            (QWEN4, St::Unloaded, false),
        ],
        FakeConfig::default(),
    )
    .await;
    let gate = start_gate(full_auth_cfg(router.url())).await;

    let r_idle_expired = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-lease", "0123456789abcdef0123456789abcdef")
        .body(chat_body(NEMOCHONK, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_idle_expired.status().as_u16(), 409);
    assert_eq!(
        r_idle_expired
            .headers()
            .get("x-noevia-gate-refusal")
            .unwrap(),
        "lease_unknown"
    );

    // Case B: A different model (QWEN4) is loaded while the lease for NEMOCHONK expired.
    // Must return 409 `lease_unknown`, NOT silently reroute onto QWEN4 or return `automated_load_denied`.
    let r_qwen = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(json!({"model": QWEN4, "holder": "web-turn"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r_qwen.status().as_u16(), 200);
    let qwen_lease = parse_granted_lease(&r_qwen.text().await.unwrap()).unwrap();

    // Case C: While the QWEN4 lease is still active, requesting NEMOCHONK with it must
    // return 400 `lease_model_mismatch` BEFORE automated_no_load (never silently reroute to QWEN4).
    let r_mismatch = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-lease", &qwen_lease)
        .body(chat_body(NEMOCHONK, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_mismatch.status().as_u16(), 400);
    assert_eq!(
        r_mismatch.headers().get("x-noevia-gate-refusal").unwrap(),
        "lease_model_mismatch"
    );

    let _ = client()
        .delete(gate.url(&format!("/gate/v1/leases/{qwen_lease}")))
        .send()
        .await;

    let r_other_expired = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-lease", &qwen_lease)
        .body(chat_body(NEMOCHONK, 1, 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r_other_expired.status().as_u16(), 409);
    assert_eq!(
        r_other_expired
            .headers()
            .get("x-noevia-gate-refusal")
            .unwrap(),
        "lease_unknown"
    );
}
