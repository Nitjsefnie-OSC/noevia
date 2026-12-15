//! Top-level `reasoning_effort` per-model mapping, clamping, header reporting, and 400 fallback
//! retry inside `noevia-inference-gate`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use serde_json::{json, Value};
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

async fn start_effort_router(props_ok: bool) -> (String, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let seen_srv = Arc::clone(&seen);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let seen_c = Arc::clone(&seen_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let first_line = text.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("/");
                let body_str = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                let resp = if target == "/v1/models" {
                    let b = json!({
                        "data": [
                            {"id": MODEL, "status": {"value": "loaded"}},
                            {"id": UNLOADED, "status": {"value": "unloaded"}}
                        ]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/props") {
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
                } else if target == "/v1/chat/completions" {
                    let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                    let top_effort = parsed
                        .get("reasoning_effort")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    seen_c.lock().unwrap().chat_bodies.push(parsed);

                    if top_effort.as_deref() == Some("medium") {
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

    (format!("http://{addr}"), seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_maps_top_level_effort_from_props_and_clamps_without_grant() {
    let (router_url, seen) = start_effort_router(true).await;
    let mut cfg = test_config(router_url);
    cfg.admin_token = Some(ADMIN.into());
    let gate = start_gate(cfg).await;

    // 1. medium -> low via /props; enable_thinking: false survives untouched.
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
    // /props queried once and cached for subsequent requests.
    assert_eq!(s.props_queries.len(), 1, "{:?}", s.props_queries);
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
async fn gate_retries_once_with_mapped_effort_on_400_when_props_unavailable() {
    let (router_url, seen) = start_effort_router(false).await;
    let gate = start_gate(test_config(router_url)).await;

    // 1. /props returns 404 -> first call gets 400 supported levels -> retries once with "low" and keeps enable_thinking.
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

    // 2. Second request uses cached caps from the 400 parse: succeeds in 1 upstream call.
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
    assert_eq!(s.chat_bodies.len(), 3);
    assert_eq!(s.chat_bodies[0]["reasoning_effort"], "medium");
    assert_eq!(s.chat_bodies[1]["reasoning_effort"], "low");
    assert_eq!(
        s.chat_bodies[1]["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert_eq!(s.chat_bodies[2]["reasoning_effort"], "low");
}
