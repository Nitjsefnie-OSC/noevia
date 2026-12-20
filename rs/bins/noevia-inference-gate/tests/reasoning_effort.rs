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
                } else if target.starts_with("/models?reload=")
                    || target.starts_with("/v1/models?reload=")
                {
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
                    let content = parsed
                        .get("messages")
                        .and_then(|m| m.get(0))
                        .and_then(|m| m.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    seen_c.lock().unwrap().chat_bodies.push(parsed);
                    if content == "oversized-400" {
                        let pad = "x".repeat(6000);
                        let b = format!(r#"{{"error":{{"message":"oversized-marker-{pad}"}}}}"#);
                        format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    } else if always_400_supported
                        || matches!(top_effort.as_deref(), Some("medium") | Some("minimal"))
                    {
                        let rej = top_effort.as_deref().unwrap_or("medium");
                        let b = format!(
                            r#"{{"error":{{"code":400,"message":"reasoning_effort \"{rej}\" is not supported by the chat template, supported levels: low, high, xhigh","type":"invalid_request_error"}}}}"#
                        );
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
    assert_eq!(
        s.props_queries.len(),
        1,
        "negative/partial cache should prevent repeat /props"
    );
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
    assert_eq!(
        s.chat_bodies.len(),
        2,
        "must retry at most once: {:?}",
        s.chat_bodies
    );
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

    // POST /models/unload invalidates model entry; wait until the gate's poller confirms
    // the unload completed before flipping the mock back to loaded, then wait until the
    // scheduler observes the reloaded holder (kills M9 deterministically).
    let unl = client()
        .post(gate.url("/models/unload"))
        .header("content-type", "application/json")
        .header("x-noevia-gate-admin", ADMIN)
        .body(json!({"model": MODEL}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(unl.status().as_u16(), 200);

    let wait_status = |want_holder: Option<&str>| {
        let gate_url = gate.url("/gate/v1/status");
        let want = want_holder.map(str::to_owned);
        async move {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let body = client()
                    .get(&gate_url)
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap();
                let st: Value = serde_json::from_str(&body).unwrap();
                let holder = st["scheduler"]["holder"].as_str().map(str::to_owned);
                let switch = st["scheduler"]["switch"].as_str().unwrap_or("");
                if holder == want && switch == "idle" {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for holder={want:?} idle; last status={st}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
    };

    wait_status(None).await;
    loaded.store(true, Ordering::SeqCst);
    wait_status(Some(MODEL)).await;

    send_chat().await;
    let s = seen.lock().unwrap();
    assert_eq!(s.props_queries.len(), 3, "queries: {:?}", s.props_queries);
    assert!(
        s.props_queries.iter().all(|q| q.contains("autoload=false")),
        "every /props probe must carry autoload=false: {:?}",
        s.props_queries
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_negative_cache_partial_merge_and_oversized_400_prefix() {
    let (router_url, seen, _loaded) = start_effort_router(false, false).await;
    let gate = start_gate(test_config(router_url)).await;

    // 1) First request with "medium": /props returns 404 (negative-cached), chat 400s and retries "low" (200),
    //    inserting a partial EffortCaps entry.
    let r1 = client()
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
    assert_eq!(r1.status().as_u16(), 200);
    assert_eq!(
        r1.headers().get("x-noevia-reasoning-effort").unwrap(),
        "low"
    );

    // 2) Second request with a different rejected level ("minimal"): partial entry allows 400 retry
    //    and merges "minimal" into rejected (kills N4a). Still only 1 /props query total!
    let r2 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "minimal"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status().as_u16(), 200);
    assert_eq!(
        r2.headers().get("x-noevia-reasoning-effort").unwrap(),
        "low"
    );

    // 3) Third request with "minimal": merged partial caps remap it proactively without a 400!
    let r3 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "minimal"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status().as_u16(), 200);

    // 4) Oversized (>4 KiB) non-effort 400 body must NOT be replaced with an empty body (Finding 5).
    let r4 = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "oversized-400"}],
                "reasoning_effort": "low"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r4.status().as_u16(), 400);
    let body4 = r4.text().await.unwrap();
    assert!(
        body4.contains("oversized-marker-"),
        "oversized 400 body was lost: len={}",
        body4.len()
    );

    let s = seen.lock().unwrap();
    assert_eq!(
        s.props_queries.len(),
        1,
        "failed /props must not be re-probed: {:?}",
        s.props_queries
    );
    assert!(s.props_queries[0].contains("autoload=false"));
    // Calls: r1 (medium 400 + low 200) + r2 (minimal 400 + low 200) + r3 (low 200) + r4 (oversized 400) = 6
    assert_eq!(s.chat_bodies.len(), 6, "chat bodies: {:?}", s.chat_bodies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_negative_cache_suppresses_repeated_failed_props_probes() {
    let (router_url, seen, _loaded) = start_effort_router(false, false).await;
    let gate = start_gate(test_config(router_url)).await;

    // Two consecutive requests with a supported level ("low") when /props returns 404:
    // the second request must hit the 60s negative cache (kills N2a and N2c).
    for _ in 0..2 {
        let r = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(
                json!({
                    "model": MODEL,
                    "messages": [{"role": "user", "content": "hi"}],
                    "reasoning_effort": "low"
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
    }
    let s = seen.lock().unwrap();
    assert_eq!(
        s.props_queries.len(),
        1,
        "second request should hit negative cache: {:?}",
        s.props_queries
    );
    assert!(s.props_queries[0].contains("autoload=false"));
}

async fn start_custom_props_router(props_body: Value) -> (String, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let seen_srv = Arc::clone(&seen);
    let props_str = Arc::new(props_body.to_string());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let seen_c = Arc::clone(&seen_srv);
            let props_c = Arc::clone(&props_str);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let first_line = text.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("/");
                let body_str = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                let resp = if target == "/v1/models" || target == "/models" {
                    let b = json!({
                        "data": [{"id": MODEL, "status": {"value": "loaded"}}]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/props") {
                    seen_c.lock().unwrap().props_queries.push(target.to_owned());
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        props_c.len(),
                        props_c
                    )
                } else {
                    let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                    seen_c.lock().unwrap().chat_bodies.push(parsed);
                    let b = json!({
                        "id": "chatcmpl-et",
                        "model": MODEL,
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}}]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}"), seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_maps_none_and_off_to_enable_thinking_false_for_capable_template() {
    let props = json!({
        "chat_template": "{%- set enable_thinking = enable_thinking | default(none) -%}{%- if enable_thinking is false -%}</think>{%- endif -%}",
        "chat_template_caps": {
            "supports_reasoning_effort": true,
            "reasoning_effort_levels": ["low", "high", "xhigh"],
            "reasoning_effort_rejected": ["minimal", "medium", "max"]
        }
    });
    let (router_url, seen) = start_custom_props_router(props).await;
    let gate = start_gate(test_config(router_url)).await;

    // 1. reasoning_effort: "none" -> dropped + chat_template_kwargs.enable_thinking = false
    let r_none = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "2+2"}],
                "reasoning_effort": "none"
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

    // 2. reasoning_effort: "off" -> dropped + chat_template_kwargs.enable_thinking = false
    let r_off = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "2+2"}],
                "reasoning_effort": "off"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_off.status().as_u16(), 200);
    assert_eq!(
        r_off.headers().get("x-noevia-reasoning-effort").unwrap(),
        "none"
    );

    // 3. Existing chat_template_kwargs preserved when adding enable_thinking = false
    let r_merge = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "2+2"}],
                "reasoning_effort": "NONE",
                "chat_template_kwargs": {"preserve_thinking": true}
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_merge.status().as_u16(), 200);

    // 4. low / medium / high do not inject enable_thinking
    for (req, expected) in [("low", "low"), ("medium", "low"), ("high", "high")] {
        let r = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(
                json!({
                    "model": MODEL,
                    "messages": [{"role": "user", "content": "hi"}],
                    "reasoning_effort": req
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(
            r.headers().get("x-noevia-reasoning-effort").unwrap(),
            expected
        );
    }

    let s = seen.lock().unwrap();
    assert_eq!(s.props_queries.len(), 1, "{:?}", s.props_queries);
    assert!(s.props_queries[0].contains("autoload=false"));
    assert_eq!(s.chat_bodies.len(), 6);

    assert!(s.chat_bodies[0].get("reasoning_effort").is_none());
    assert_eq!(
        s.chat_bodies[0]["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert!(s.chat_bodies[1].get("reasoning_effort").is_none());
    assert_eq!(
        s.chat_bodies[1]["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert!(s.chat_bodies[2].get("reasoning_effort").is_none());
    assert_eq!(
        s.chat_bodies[2]["chat_template_kwargs"],
        json!({"preserve_thinking": true, "enable_thinking": false})
    );
    assert_eq!(s.chat_bodies[3]["reasoning_effort"], "low");
    assert!(s.chat_bodies[3].get("chat_template_kwargs").is_none());
    assert_eq!(s.chat_bodies[4]["reasoning_effort"], "low");
    assert!(s.chat_bodies[4].get("chat_template_kwargs").is_none());
    assert_eq!(s.chat_bodies[5]["reasoning_effort"], "high");
    assert!(s.chat_bodies[5].get("chat_template_kwargs").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_maps_none_and_off_for_enable_thinking_only_template() {
    let props = json!({
        "chat_template": "{% if enable_thinking is defined and enable_thinking is false %}</think>{% endif %}",
        "chat_template_caps": {
            "supports_reasoning_effort": false
        }
    });
    let (router_url, seen) = start_custom_props_router(props).await;
    let gate = start_gate(test_config(router_url)).await;

    for req in ["none", "off"] {
        let r = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(
                json!({
                    "model": MODEL,
                    "messages": [{"role": "user", "content": "hi"}],
                    "reasoning_effort": req
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(
            r.headers().get("x-noevia-reasoning-effort").unwrap(),
            "none"
        );
    }

    let r_low = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            json!({
                "model": MODEL,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "low"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_low.status().as_u16(), 200);
    assert_eq!(
        r_low.headers().get("x-noevia-reasoning-effort").unwrap(),
        "dropped"
    );

    let s = seen.lock().unwrap();
    assert_eq!(s.chat_bodies.len(), 3);
    for idx in [0, 1] {
        assert!(s.chat_bodies[idx].get("reasoning_effort").is_none());
        assert_eq!(
            s.chat_bodies[idx]["chat_template_kwargs"],
            json!({"enable_thinking": false})
        );
    }
    assert!(s.chat_bodies[2].get("reasoning_effort").is_none());
    assert!(s.chat_bodies[2].get("chat_template_kwargs").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_leaves_models_without_enable_thinking_capability_unchanged() {
    let props = json!({
        "chat_template": "{% for m in messages %}{{ m.content }}{% endfor %}",
        "chat_template_caps": {
            "supports_reasoning_effort": true,
            "reasoning_effort_levels": ["none", "low", "medium", "high"],
            "reasoning_effort_rejected": []
        }
    });
    let (router_url, seen) = start_custom_props_router(props).await;
    let gate = start_gate(test_config(router_url)).await;

    for req in ["none", "low", "medium", "high"] {
        let r = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(
                json!({
                    "model": MODEL,
                    "messages": [{"role": "user", "content": "hi"}],
                    "reasoning_effort": req
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(r.headers().get("x-noevia-reasoning-effort").unwrap(), req);
    }

    let s = seen.lock().unwrap();
    assert_eq!(s.chat_bodies.len(), 4);
    for (idx, req) in ["none", "low", "medium", "high"].into_iter().enumerate() {
        assert_eq!(s.chat_bodies[idx]["reasoning_effort"], req);
        assert!(s.chat_bodies[idx].get("chat_template_kwargs").is_none());
    }
}

async fn wait_for_gate_holder(gate_url: String, want_holder: Option<&str>) {
    let want = want_holder.map(str::to_owned);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let body = client()
            .get(&gate_url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let st: Value = serde_json::from_str(&body).unwrap();
        let holder = st["scheduler"]["holder"].as_str().map(str::to_owned);
        let switch = st["scheduler"]["switch"].as_str().unwrap_or("");
        if holder == want && switch == "idle" {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for holder={want:?} idle; last status={st}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn read_http_request(s: &mut tokio::net::TcpStream) -> (String, String) {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = s.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return (String::new(), String::new());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let content_len = head
        .lines()
        .skip(1)
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buf.len() < body_start + content_len {
        let n = s.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_end = (body_start + content_len).min(buf.len());
    let body = String::from_utf8_lossy(&buf[body_start..body_end]).into_owned();
    let target = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_owned();
    (target, body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_props_timeout_negative_caches_and_clamps_n7() {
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
                let (target, body_str) = read_http_request(&mut s).await;
                if target.is_empty() {
                    return;
                }
                let resp = if target == "/v1/models" || target == "/models" {
                    let b = json!({
                        "data": [{"id": MODEL, "status": {"value": "loaded"}}]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/props") {
                    seen_c.lock().unwrap().props_queries.push(target);
                    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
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
                } else if target == "/v1/chat/completions" {
                    let parsed: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                    seen_c.lock().unwrap().chat_bodies.push(parsed);
                    let b = json!({
                        "id": "chatcmpl-n7",
                        "model": MODEL,
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}}]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned()
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let gate = start_gate(test_config(format!("http://{addr}"))).await;
    wait_for_gate_holder(gate.url("/gate/v1/status"), Some(MODEL)).await;

    // First call: /props stalls 2.5 s, so fetch_effort_caps must abort at ~1 s,
    // insert a negative cache entry, and forward with clamp-only behavior (xhigh -> high).
    let t1 = std::time::Instant::now();
    let r1 = client()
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
    let elapsed1 = t1.elapsed();
    assert_eq!(r1.status().as_u16(), 200);
    assert!(
        elapsed1 >= std::time::Duration::from_millis(900)
            && elapsed1 < std::time::Duration::from_millis(2200),
        "expected /props probe timeout near 1s (well below 2.5s stall / 30s), got {elapsed1:?}"
    );
    assert_eq!(
        r1.headers()
            .get("x-noevia-reasoning-effort")
            .and_then(|v| v.to_str().ok()),
        Some("high")
    );

    // Second call: negative cache must suppress a second /props stall, and "medium" must
    // stay "medium" (clamp-only) rather than being remapped to "low" from the late /props reply.
    let t2 = std::time::Instant::now();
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
    let elapsed2 = t2.elapsed();
    assert_eq!(r2.status().as_u16(), 200);
    assert!(
        elapsed2 < std::time::Duration::from_millis(500),
        "expected negative-cache hit without re-stalling, got {elapsed2:?}"
    );
    assert_eq!(
        r2.headers()
            .get("x-noevia-reasoning-effort")
            .and_then(|v| v.to_str().ok()),
        Some("medium")
    );

    let s = seen.lock().unwrap();
    assert_eq!(
        s.props_queries.len(),
        1,
        "timed-out /props must be negative-cached: {:?}",
        s.props_queries
    );
    assert!(
        s.props_queries[0].contains("autoload=false"),
        "every /props probe must carry autoload=false: {:?}",
        s.props_queries
    );
    assert_eq!(s.chat_bodies.len(), 2, "chat bodies: {:?}", s.chat_bodies);
    assert_eq!(s.chat_bodies[0]["reasoning_effort"], "high");
    assert_eq!(s.chat_bodies[1]["reasoning_effort"], "medium");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_400_error_sniff_respects_max_wait_bound_n9() {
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
                let (target, body_str) = read_http_request(&mut s).await;
                if target.is_empty() {
                    return;
                }
                if target == "/v1/models" || target == "/models" {
                    let b = json!({
                        "data": [{"id": MODEL, "status": {"value": "loaded"}}]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                } else if target.starts_with("/props") {
                    seen_c.lock().unwrap().props_queries.push(target);
                    let b = r#"{"error":"not found"}"#;
                    let resp = format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                } else if target == "/v1/chat/completions" {
                    let parsed: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                    seen_c.lock().unwrap().chat_bodies.push(parsed);
                    let head = "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                    let chunk1 = r#"{"error":{"message":"slow-prefix-marker-"#;
                    let frame1 = format!("{:x}\r\n{chunk1}\r\n", chunk1.len());
                    if s.write_all(head.as_bytes()).await.is_err()
                        || s.write_all(frame1.as_bytes()).await.is_err()
                        || s.flush().await.is_err()
                    {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                    let chunk2 = "late-tail-marker";
                    let frame2 = format!("{:x}\r\n{chunk2}\r\n", chunk2.len());
                    if s.write_all(frame2.as_bytes()).await.is_err() || s.flush().await.is_err() {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5000)).await;
                    let chunk3 = r#""}}"#;
                    let frame3 = format!("{:x}\r\n{chunk3}\r\n0\r\n\r\n", chunk3.len());
                    let _ = s.write_all(frame3.as_bytes()).await;
                    let _ = s.flush().await;
                } else {
                    let _ = s
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        )
                        .await;
                }
            });
        }
    });

    let gate = start_gate(test_config(format!("http://{addr}"))).await;
    wait_for_gate_holder(gate.url("/gate/v1/status"), Some(MODEL)).await;

    // Caller supplies X-Noevia-Max-Wait-Ms: 150 (below the 5 s sniff cap). The gate must stop
    // sniffing at ~150 ms and return the prefix bytes already read without waiting for the
    // 1.2 s late chunk or the 5 s cap.
    let t0 = std::time::Instant::now();
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-max-wait-ms", "150")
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
    let status = r.status().as_u16();
    let body = r.text().await.unwrap();
    let elapsed = t0.elapsed();

    assert_eq!(status, 400);
    assert!(
        elapsed >= std::time::Duration::from_millis(100)
            && elapsed < std::time::Duration::from_millis(1000),
        "expected 400 sniff to stop near 150ms max_wait bound (not 5s), got {elapsed:?}"
    );
    assert!(
        body.contains("slow-prefix-marker-"),
        "expected already-read prefix bytes in 400 response, got: {body:?}"
    );
    assert!(
        !body.contains("late-tail-marker"),
        "sniff waited past max_wait and consumed late chunk: {body:?}"
    );

    let s = seen.lock().unwrap();
    assert_eq!(
        s.props_queries.len(),
        1,
        "props queries: {:?}",
        s.props_queries
    );
    assert!(s.props_queries[0].contains("autoload=false"));
    assert_eq!(
        s.chat_bodies.len(),
        1,
        "non-effort trickling 400 must not retry: {:?}",
        s.chat_bodies
    );
}
