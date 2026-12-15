//! Top-level `reasoning_effort` per-model mapping, `autoload=false` swap safety, clamping,
//! header reporting, cache invalidation, and single-retry 400 fallback inside `noevia-inference-gate`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const MODEL: &str = "qa-effort-model";
const UNLOADED: &str = "qa-unloaded-model";

#[derive(Default)]
struct Seen {
    props_queries: Vec<String>,
    chat_bodies: Vec<Value>,
}

async fn start_effort_router(
    props_ok: bool,
    always_400_supported: bool,
) -> (String, Arc<Mutex<Seen>>, Arc<AtomicBool>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let seen_srv = Arc::clone(&seen);
    let model_loaded = Arc::new(AtomicBool::new(true));
    let model_loaded_srv = Arc::clone(&model_loaded);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let seen_c = Arc::clone(&seen_srv);
            let loaded_c = Arc::clone(&model_loaded_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let first_line = text.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("/");
                let body_str = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                let resp = if target == "/v1/models" || target == "/models" {
                    let st = if loaded_c.load(Ordering::SeqCst) {
                        "loaded"
                    } else {
                        "unloaded"
                    };
                    let b = json!({
                        "data": [
                            {"id": MODEL, "status": {"value": st}},
                            {"id": UNLOADED, "status": {"value": "unloaded"}}
                        ]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/props") {
                    // P0 invariant: every /props probe MUST pass autoload=false so the router never loads/swaps.
                    assert!(
                        target.contains("autoload=false"),
                        "missing autoload=false on /props probe: {target}"
                    );
                    seen_c.lock().unwrap().props_queries.push(target.to_owned());
                    if props_ok {
                        let b = json!({
                            "chat_template_caps": {
                                "supports_reasoning_effort": true,
                                "reasoning_effort_levels": ["low", "high", "xhigh"],
                                "reasoning_effort_rejected": ["none", "minimal", "medium", "max"]
                            }
                        })
                        .to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    } else {
                        let b = r#"{"error":"not found"}"#;
                        format!(
                            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    }
                } else if target == "/models/unload" || target == "/unload" {
                    loaded_c.store(false, Ordering::SeqCst);
                    let b = r#"{"success":true}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/models?reload=") || target.starts_with("/v1/models?reload=") {
                    let b = r#"{"data":[]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target == "/v1/chat/completions" {
                    let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                    let top_effort = parsed
                        .get("reasoning_effort")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    seen_c.lock().unwrap().chat_bodies.push(parsed);

                    if always_400_supported || top_effort.as_deref() == Some("medium") {
                        let b = r#"{"error":{"code":400,"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: low, high, xhigh","type":"invalid_request_error"}}"#;
                        format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    } else {
                        let b = r#"{"id":"c1","choices":[{"index":0,"message":{"role":"assistant","content":"ok"}}]}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    }
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned()
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}"), seen, model_loaded)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_maps_top_level_effort_from_props_and_clamps_without_grant() {
    let (router_url, seen, _loaded) = start_effort_router(true, false).await;
    let mut cfg = test_config(router_url);
    cfg.admin_token = Some(ADMIN.into());
    let gate = start_gate(cfg).await;

    // 1. medium -> low via /props?model=...&autoload=false; enable_thinking: false survives untouched.
    let r1 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "medium",
                "chat_template_kwargs": {"enable_thinking": false}
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 200);
    assert_eq!(
        r1.headers()
            .get("x-noevia-reasoning-effort")
            .and_then(|v| v.to_str().ok()),
        Some("low")
    );

    // 2. Non-admin xhigh -> clamped to high.
    let r2 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "xhigh"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status().as_u16(), 200);
    assert_eq!(
        r2.headers()
            .get("x-noevia-reasoning-effort")
            .and_then(|v| v.to_str().ok()),
        Some("high")
    );

    // 3. Admin xhigh -> allowed.
    let r3 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-gate-admin", ADMIN)
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "xhigh"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status().as_u16(), 200);
    assert_eq!(
        r3.headers()
            .get("x-noevia-reasoning-effort")
            .and_then(|v| v.to_str().ok()),
        Some("xhigh")
    );

    let s = seen.lock().unwrap();
    assert_eq!(s.props_queries.len(), 1, "{:?}", s.props_queries);
    assert!(s.props_queries[0].contains("autoload=false"));
    assert_eq!(s.chat_bodies.len(), 3);
    assert_eq!(s.chat_bodies[0]["reasoning_effort"], "low");
    assert_eq!(
        s.chat_bodies[0]["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert_eq!(s.chat_bodies[1]["reasoning_effort"], "high");
    assert_eq!(s.chat_bodies[2]["reasoning_effort"], "xhigh");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_never_queries_props_for_unloaded_model() {
    let (router_url, seen, _loaded) = start_effort_router(true, false).await;
    let gate = start_gate(test_config(router_url)).await;

    // Request targeting UNLOADED (with autoload=false so it won't trigger a swap):
    // gate must NOT call /props for UNLOADED (kills M4a).
    let _ = client()
        .post(gate.url("/v1/chat/completions?autoload=false"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": UNLOADED,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "medium"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();

    let s = seen.lock().unwrap();
    assert!(
        s.props_queries.iter().all(|q| !q.contains(UNLOADED)),
        "must not query /props for unloaded model: {:?}",
        s.props_queries
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_retries_once_with_mapped_effort_on_400_when_props_unavailable() {
    let (router_url, seen, _loaded) = start_effort_router(false, false).await;
    let gate = start_gate(test_config(router_url)).await;

    let r1 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "medium",
                "chat_template_kwargs": {"enable_thinking": false}
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 200);
    assert_eq!(
        r1.headers()
            .get("x-noevia-reasoning-effort")
            .and_then(|v| v.to_str().ok()),
        Some("low")
    );

    // Second request uses cached caps from the 400 parse: succeeds in 1 upstream call, no extra /props.
    let r2 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "medium"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status().as_u16(), 200);
    assert_eq!(
        r2.headers()
            .get("x-noevia-reasoning-effort")
            .and_then(|v| v.to_str().ok()),
        Some("low")
    );

    let s = seen.lock().unwrap();
    assert_eq!(s.props_queries.len(), 1, "negative/partial cache should prevent repeat /props");
    assert_eq!(s.chat_bodies.len(), 3);
    assert_eq!(s.chat_bodies[0]["reasoning_effort"], "medium");
    assert_eq!(s.chat_bodies[1]["reasoning_effort"], "low");
    assert_eq!(
        s.chat_bodies[1]["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert_eq!(s.chat_bodies[2]["reasoning_effort"], "low");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_stops_after_single_retry_when_mapped_retry_also_400s() {
    let (router_url, seen, _loaded) = start_effort_router(false, true).await;
    let gate = start_gate(test_config(router_url)).await;

    // Both initial call and mapped retry return 400 -> must stop at exactly 2 upstream calls
    // and return 400 to the client (kills M5a).
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "medium"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    let s = seen.lock().unwrap();
    assert_eq!(s.chat_bodies.len(), 2, "must retry at most once: {:?}", s.chat_bodies);
    assert_eq!(s.chat_bodies[0]["reasoning_effort"], "medium");
    assert_eq!(s.chat_bodies[1]["reasoning_effort"], "low");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_unload_and_reload_invalidate_effort_caps_cache() {
    let (router_url, seen, loaded) = start_effort_router(true, false).await;
    let mut cfg = test_config(router_url);
    cfg.admin_token = Some(ADMIN.into());
    let gate = start_gate(cfg).await;

    let send_chat = || async {
        let r = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(
                json!({
                    "model": MODEL,
                    "messages": [{"role": "user", "content": "hi"}],
                    "reasoning_effort": "medium"
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
    };

    // Initial chat populates /props cache (1 query).
    send_chat().await;
    assert_eq!(seen.lock().unwrap().props_queries.len(), 1);

    // POST /models/reload clears effort_caps cache -> next chat re-reads /props (kills M10).
    let rel = client()
        .get(gate.url("/models?reload=1"))
        .header("x-noevia-gate-admin", ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(rel.status().as_u16(), 200);
    send_chat().await;
    assert_eq!(seen.lock().unwrap().props_queries.len(), 2);

    // POST /models/unload invalidates model entry; once model is back loaded, next chat re-reads /props (kills M9).
    let unl = client()
        .post(gate.url("/models/unload"))
        .header("content-type", "application/json")
        .header("x-noevia-gate-admin", ADMIN)
        .body(json!({"model": MODEL}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(unl.status().as_u16(), 200);
    loaded.store(true, Ordering::SeqCst);
    // Allow poller/next admission to observe loaded state, then send chat.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    send_chat().await;
    assert_eq!(seen.lock().unwrap().props_queries.len(), 3);
}
