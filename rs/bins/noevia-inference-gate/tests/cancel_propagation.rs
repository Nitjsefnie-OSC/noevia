//! Loopback TCP integration tests for cancel propagation and `gate.done` / `gate.client_gone`
//! observability (Fix A).
//!
//! Covers:
//! - Client A drops its raw TCP socket mid-prefill while upstream is silent before headers
//!   (`phase: "await_headers"`) and after SSE headers with zero chunks (`phase: "streaming"`).
//! - Upstream observes EOF within 2 s, `gate.done` carries `finish: "client_gone"` and
//!   `client_gone: true`, scheduler `in_flight` and `leases` return to 0, and queued Request B
//!   is granted and answered HTTP 200 within 2 s.
//! - Negative controls: upstream closes before headers or mid-chunked-stream while client stays
//!   connected -> `finish: "upstream_ended"`, `client_gone: false`, no `gate.client_gone`.
//! - Completed request -> `finish: "completed"`, `client_gone: false`, no `gate.client_gone`.
//! - Preempted request (decode budget) -> `finish: "preempted"`, `client_gone: false`,
//!   `yielded_for_user: true`, no `gate.client_gone`.
//! - `client_source`: `"header"` (including explicit `"relay"`) vs `"default"` (missing, repeated,
//!   invalid).
//! - Golden superset check on pre-existing `gate.done` field keys, and no prompt/secret leakage.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{client, start_gate, status, test_config, GateHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

const MODEL_A: &str = "synth-model-a";
const MODEL_B: &str = "synth-model-b";
const USER_SECRET: &str = "synthetic-user-token-cancel-01";
const PROMPT_SENTINEL: &str = "SYNTHETIC_PROMPT_NEVER_LOG_CANCEL_9f3a";
const HEADER_SENTINEL: &str = "SYNTHETIC_HEADER_NEVER_LOG_CANCEL_7c2e";

const OLD_GATE_DONE_KEYS: &[&str] = &[
    "event",
    "class",
    "client",
    "model",
    "total_ms",
    "client_gone",
];

type Logs = Arc<Mutex<Vec<Value>>>;

#[derive(Clone, Copy, Debug)]
enum ModelAMode {
    SilentPreHeader,
    SilentPostSseHeader,
    ClosePreHeader,
    CloseMidStream,
    Complete,
    StreamTokens,
}

struct MockUpstream {
    addr: SocketAddr,
    req_a_arrived: Arc<Notify>,
    upstream_a_saw_eof: Arc<Notify>,
    a_eof: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read_http_request(sock: &mut TcpStream) -> Option<(String, String, String)> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 65536 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let first_line = head.lines().next()?;
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let content_len = head
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while buf.len() - header_end < content_len {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_end = (header_end + content_len).min(buf.len());
    let body = String::from_utf8_lossy(&buf[header_end..body_end]).into_owned();
    Some((method, path, body))
}

async fn write_json(sock: &mut TcpStream, code: u16, reason: &str, body: &Value) {
    let payload = serde_json::to_vec(body).unwrap();
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(&payload).await;
    let _ = sock.flush().await;
}

async fn write_sse_chunk(sock: &mut TcpStream, data: &[u8]) -> bool {
    let prefix = format!("{:x}\r\n", data.len());
    sock.write_all(prefix.as_bytes()).await.is_ok()
        && sock.write_all(data).await.is_ok()
        && sock.write_all(b"\r\n").await.is_ok()
        && sock.flush().await.is_ok()
}

async fn start_mock_upstream(mode_a: ModelAMode) -> MockUpstream {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let req_a_arrived = Arc::new(Notify::new());
    let upstream_a_saw_eof = Arc::new(Notify::new());
    let a_eof = Arc::new(AtomicBool::new(false));
    let models: Arc<Mutex<BTreeMap<String, &'static str>>> =
        Arc::new(Mutex::new(BTreeMap::from([
            (MODEL_A.to_owned(), "loaded"),
            (MODEL_B.to_owned(), "unloaded"),
        ])));

    let req_a_arrived_srv = Arc::clone(&req_a_arrived);
    let upstream_a_saw_eof_srv = Arc::clone(&upstream_a_saw_eof);
    let a_eof_srv = Arc::clone(&a_eof);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let models = Arc::clone(&models);
            let req_a_arrived = Arc::clone(&req_a_arrived_srv);
            let upstream_a_saw_eof = Arc::clone(&upstream_a_saw_eof_srv);
            let a_eof = Arc::clone(&a_eof_srv);
            tokio::spawn(async move {
                if let Some((method, path, body)) = read_http_request(&mut sock).await {
                    let bare_path = path.split('?').next().unwrap_or(&path);
                    match (method.as_str(), bare_path) {
                        ("GET", "/health") => {
                            write_json(&mut sock, 200, "OK", &serde_json::json!({"status": "ok"}))
                                .await;
                        }
                        ("GET", "/models") => {
                            let data: Vec<Value> = models
                                .lock()
                                .unwrap()
                                .iter()
                                .map(|(id, st)| {
                                    serde_json::json!({
                                        "id": id,
                                        "aliases": [],
                                        "status": { "value": st, "args": ["--ctx-size", "4096"] }
                                    })
                                })
                                .collect();
                            write_json(&mut sock, 200, "OK", &serde_json::json!({"data": data}))
                                .await;
                        }
                        ("GET", "/v1/models") => {
                            let data: Vec<Value> = models
                                .lock()
                                .unwrap()
                                .keys()
                                .map(|id| serde_json::json!({"id": id, "object": "model"}))
                                .collect();
                            write_json(
                                &mut sock,
                                200,
                                "OK",
                                &serde_json::json!({"object": "list", "data": data}),
                            )
                            .await;
                        }
                        ("POST", "/models/unload") => {
                            let val: Value = serde_json::from_str(&body).unwrap_or_default();
                            if let Some(m) = val["model"].as_str() {
                                if let Some(slot) = models.lock().unwrap().get_mut(m) {
                                    *slot = "unloaded";
                                }
                            }
                            write_json(&mut sock, 200, "OK", &serde_json::json!({"success": true}))
                                .await;
                        }
                        ("POST", "/models/load") => {
                            let val: Value = serde_json::from_str(&body).unwrap_or_default();
                            if let Some(m) = val["model"].as_str() {
                                if let Some(slot) = models.lock().unwrap().get_mut(m) {
                                    *slot = "loaded";
                                }
                            }
                            write_json(&mut sock, 200, "OK", &serde_json::json!({"success": true}))
                                .await;
                        }
                        ("POST", "/v1/chat/completions") => {
                            let val: Value = serde_json::from_str(&body).unwrap_or_default();
                            let model = val["model"].as_str().unwrap_or("");
                            let is_user = body.contains("user-turn-marker");
                            if model == MODEL_B || is_user {
                                if let Some(slot) = models.lock().unwrap().get_mut(model) {
                                    *slot = "loaded";
                                }
                                let _ = sock
                                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                                    .await;
                                let _ = write_sse_chunk(
                                    &mut sock,
                                    b"data: {\"choices\":[{\"delta\":{\"content\":\"b-ok\"}}]}\n\n",
                                )
                                .await;
                                let _ = write_sse_chunk(&mut sock, b"data: [DONE]\n\n").await;
                                let _ = sock.write_all(b"0\r\n\r\n").await;
                                let _ = sock.flush().await;
                                return;
                            }
                            // Request A
                            match mode_a {
                                ModelAMode::SilentPreHeader => {
                                    req_a_arrived.notify_one();
                                    let mut drain = [0u8; 64];
                                    loop {
                                        match sock.read(&mut drain).await {
                                            Ok(0) | Err(_) => break,
                                            Ok(_) => {}
                                        }
                                    }
                                    a_eof.store(true, Ordering::SeqCst);
                                    upstream_a_saw_eof.notify_waiters();
                                }
                                ModelAMode::SilentPostSseHeader => {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = sock.flush().await;
                                    req_a_arrived.notify_one();
                                    let mut drain = [0u8; 64];
                                    loop {
                                        match sock.read(&mut drain).await {
                                            Ok(0) | Err(_) => break,
                                            Ok(_) => {}
                                        }
                                    }
                                    a_eof.store(true, Ordering::SeqCst);
                                    upstream_a_saw_eof.notify_waiters();
                                }
                                ModelAMode::ClosePreHeader => {
                                    let _ = sock.shutdown().await;
                                    drop(sock);
                                }
                                ModelAMode::CloseMidStream => {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = write_sse_chunk(
                                        &mut sock,
                                        b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                                    )
                                    .await;
                                    // Close TCP without sending terminating `0\r\n\r\n` chunk.
                                    let _ = sock.shutdown().await;
                                    drop(sock);
                                }
                                ModelAMode::Complete => {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = write_sse_chunk(
                                        &mut sock,
                                        b"data: {\"choices\":[{\"delta\":{\"content\":\"done-ok\"}}]}\n\n",
                                    )
                                    .await;
                                    let _ = write_sse_chunk(&mut sock, b"data: [DONE]\n\n").await;
                                    let _ = sock.write_all(b"0\r\n\r\n").await;
                                    let _ = sock.flush().await;
                                }
                                ModelAMode::StreamTokens => {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = sock.flush().await;
                                    req_a_arrived.notify_one();
                                    for i in 0..50 {
                                        let chunk = format!(
                                            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"tok{i}\"}}}}]}}\n\n"
                                        );
                                        if !write_sse_chunk(&mut sock, chunk.as_bytes()).await {
                                            break;
                                        }
                                        tokio::time::sleep(Duration::from_millis(25)).await;
                                    }
                                    let _ = write_sse_chunk(&mut sock, b"data: [DONE]\n\n").await;
                                    let _ = sock.write_all(b"0\r\n\r\n").await;
                                    let _ = sock.flush().await;
                                }
                            }
                        }
                        _ => {
                            write_json(
                                &mut sock,
                                404,
                                "Not Found",
                                &serde_json::json!({"error": "not found"}),
                            )
                            .await;
                        }
                    }
                }
            });
        }
    });

    MockUpstream {
        addr,
        req_a_arrived,
        upstream_a_saw_eof,
        a_eof,
        task,
    }
}

async fn setup(
    mode_a: ModelAMode,
    configure: impl FnOnce(&mut noevia_inference_gate::GateConfig),
) -> (MockUpstream, GateHandle, Logs) {
    let upstream = start_mock_upstream(mode_a).await;
    let logs: Logs = Arc::default();
    let sink_logs = Arc::clone(&logs);
    let mut cfg = test_config(format!("http://{}", upstream.addr));
    cfg.user_token = Some(USER_SECRET.into());
    cfg.admission.residency_grace_ms = 50;
    cfg.log_sink = Some(Arc::new(move |val| {
        sink_logs.lock().unwrap().push(val.clone());
    }));
    configure(&mut cfg);
    let gate = start_gate(cfg).await;
    // Wait until the gate has observed the initial model list from our mock upstream.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if client()
            .get(gate.url("/v1/models"))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "gate never listed models"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (upstream, gate, logs)
}

async fn wait_for_event(logs: &Logs, name: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(found) = logs
            .lock()
            .unwrap()
            .iter()
            .find(|e| e["event"] == name && pred(e))
            .cloned()
        {
            return found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {name}; logs={:?}",
            *logs.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn events(logs: &Logs, name: &str) -> Vec<Value> {
    logs.lock()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == name)
        .cloned()
        .collect()
}

fn assert_done_invariants(ev: &Value, expected_extra_old_keys: &[&str]) {
    let finish = ev["finish"]
        .as_str()
        .expect("gate.done must carry string field `finish`");
    assert!(
        matches!(
            finish,
            "completed" | "client_gone" | "upstream_ended" | "preempted"
        ),
        "unexpected finish value {finish:?} in {ev}"
    );
    assert_eq!(
        ev["client_gone"].as_bool(),
        Some(finish == "client_gone"),
        "client_gone and finish must agree: {ev}"
    );
    let source = ev["client_source"]
        .as_str()
        .expect("gate.done must carry string field `client_source`");
    assert!(
        matches!(source, "header" | "default"),
        "unexpected client_source value {source:?} in {ev}"
    );

    let keys: BTreeSet<&str> = ev.as_object().unwrap().keys().map(String::as_str).collect();
    let mut old_keys: BTreeSet<&str> = OLD_GATE_DONE_KEYS.iter().copied().collect();
    old_keys.extend(expected_extra_old_keys.iter().copied());
    assert!(
        old_keys.is_subset(&keys),
        "missing pre-existing gate.done keys; old={old_keys:?} actual={keys:?}"
    );
    assert!(
        keys.len() > old_keys.len(),
        "emitted gate.done keys must be a strict superset of old keys; old={old_keys:?} actual={keys:?}"
    );
}

fn assert_no_leaks(logs: &Logs, extra_forbidden: &[&str]) {
    for ev in logs.lock().unwrap().iter() {
        let raw = ev.to_string();
        assert!(!raw.contains(PROMPT_SENTINEL), "prompt leaked in {raw}");
        assert!(!raw.contains(HEADER_SENTINEL), "header leaked in {raw}");
        assert!(!raw.contains(USER_SECRET), "token leaked in {raw}");
        for s in extra_forbidden {
            assert!(!raw.contains(s), "forbidden value {s:?} leaked in {raw}");
        }
    }
}

async fn assert_scheduler_idle(gate: &GateHandle) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let st = status(gate).await;
        let in_flight_empty = st["scheduler"]["in_flight"]
            .as_object()
            .is_some_and(|m| m.values().all(|v| v.as_u64() == Some(0)));
        let leases_zero = st["scheduler"]["leases"].as_u64() == Some(0);
        if in_flight_empty && leases_zero {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "scheduler did not return to 0 in_flight/leases: {st}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn open_raw_chat(addr: SocketAddr, model: &str, client_hdr: &str, ticket: &str) -> TcpStream {
    let body = serde_json::json!({
        "model": model,
        "stream": true,
        "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
    })
    .to_string();
    let req = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Noevia-Client: {client_hdr}\r\nX-Noevia-Ticket: {ticket}\r\nX-Extra-Secret: {HEADER_SENTINEL}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.set_nodelay(true).unwrap();
    sock.write_all(req.as_bytes()).await.unwrap();
    sock.flush().await.unwrap();
    sock
}

#[tokio::test]
async fn pre_header_client_tcp_close_cancels_upstream_and_grants_queued_request() {
    let (upstream, gate, logs) = setup(ModelAMode::SilentPreHeader, |_| {}).await;

    let sock_a = open_raw_chat(gate.addr, MODEL_A, "client-a", "t-pre-a").await;
    tokio::time::timeout(Duration::from_secs(2), upstream.req_a_arrived.notified())
        .await
        .expect("request A must reach mock upstream");

    // Queue Request B behind A on a different model.
    let g_b = gate.url("/v1/chat/completions");
    let b_task = tokio::spawn(async move {
        let resp = client()
            .post(g_b)
            .header("content-type", "application/json")
            .header("x-noevia-client", "client-b")
            .header("x-noevia-ticket", "t-pre-b")
            .body(
                serde_json::json!({
                    "model": MODEL_B,
                    "stream": true,
                    "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        let status_code = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status_code, text)
    });

    let _queued = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-pre-b").await;

    // Client A closes its TCP socket mid-prefill (before upstream sent any headers).
    let cancel_started = tokio::time::Instant::now();
    drop(sock_a);

    if !upstream.a_eof.load(Ordering::SeqCst) {
        tokio::time::timeout(
            Duration::from_secs(2),
            upstream.upstream_a_saw_eof.notified(),
        )
        .await
        .expect("mock upstream must observe EOF on client A socket within 2 s");
    }

    let cg = wait_for_event(&logs, "gate.client_gone", |e| e["client"] == "client-a").await;
    assert_eq!(cg["phase"], "await_headers");
    assert!(cg["elapsed_ms"].is_u64());
    assert_eq!(cg["client_source"], "header");
    assert_eq!(
        events(&logs, "gate.client_gone").len(),
        1,
        "gate.client_gone must be emitted exactly once"
    );

    let done_a = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-pre-a").await;
    assert_done_invariants(&done_a, &["ticket"]);
    assert_eq!(done_a["finish"], "client_gone");
    assert_eq!(done_a["client_gone"], true);
    assert_eq!(done_a["client_source"], "header");

    let _grant_b = wait_for_event(&logs, "gate.grant", |e| e["ticket"] == "t-pre-b").await;
    let (status_b, body_b) = tokio::time::timeout(Duration::from_secs(2), b_task)
        .await
        .expect("queued request B must complete within 2 s")
        .unwrap();
    assert_eq!(status_b, 200);
    assert!(body_b.contains("b-ok"), "unexpected body_b: {body_b}");
    assert!(
        cancel_started.elapsed() < Duration::from_secs(2),
        "cancel-to-grant took too long: {:?}",
        cancel_started.elapsed()
    );

    let done_b = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-pre-b").await;
    assert_done_invariants(&done_b, &["ticket"]);
    assert_eq!(done_b["finish"], "completed");
    assert_eq!(done_b["client_gone"], false);

    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &[]);
}

#[tokio::test]
async fn post_sse_header_client_tcp_close_cancels_upstream_and_grants_queued_request() {
    let (upstream, gate, logs) = setup(ModelAMode::SilentPostSseHeader, |_| {}).await;

    let mut sock_a = open_raw_chat(gate.addr, MODEL_A, "client-a", "t-sse-a").await;
    // Wait until client A has actually received the HTTP 200 SSE headers from the gate.
    let mut head_buf = Vec::new();
    let mut tmp = [0u8; 512];
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let n = sock_a.read(&mut tmp).await.unwrap();
            assert!(n > 0, "unexpected early EOF before SSE headers");
            head_buf.extend_from_slice(&tmp[..n]);
            if head_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
    })
    .await
    .expect("client A must receive SSE headers");
    let head = String::from_utf8_lossy(&head_buf);
    assert!(
        head.starts_with("HTTP/1.1 200 OK"),
        "unexpected head: {head}"
    );

    // Queue Request B behind A.
    let g_b = gate.url("/v1/chat/completions");
    let b_task = tokio::spawn(async move {
        let resp = client()
            .post(g_b)
            .header("content-type", "application/json")
            .header("x-noevia-client", "client-b")
            .header("x-noevia-ticket", "t-sse-b")
            .body(
                serde_json::json!({
                    "model": MODEL_B,
                    "stream": true,
                    "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        let status_code = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status_code, text)
    });

    let _queued = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-sse-b").await;

    // Client A drops its TCP socket after SSE headers while upstream sends zero chunks.
    drop(sock_a);

    if !upstream.a_eof.load(Ordering::SeqCst) {
        tokio::time::timeout(
            Duration::from_secs(2),
            upstream.upstream_a_saw_eof.notified(),
        )
        .await
        .expect("mock upstream must observe EOF on client A socket within 2 s");
    }

    let cg = wait_for_event(&logs, "gate.client_gone", |e| e["client"] == "client-a").await;
    assert_eq!(cg["phase"], "streaming");
    assert!(cg["elapsed_ms"].is_u64());
    assert_eq!(cg["client_source"], "header");
    assert_eq!(
        events(&logs, "gate.client_gone").len(),
        1,
        "gate.client_gone must be emitted exactly once"
    );

    let done_a = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-sse-a").await;
    assert_done_invariants(&done_a, &["ticket"]);
    assert_eq!(done_a["finish"], "client_gone");
    assert_eq!(done_a["client_gone"], true);
    assert_eq!(done_a["client_source"], "header");

    let _grant_b = wait_for_event(&logs, "gate.grant", |e| e["ticket"] == "t-sse-b").await;
    let (status_b, body_b) = tokio::time::timeout(Duration::from_secs(2), b_task)
        .await
        .expect("queued request B must complete within 2 s")
        .unwrap();
    assert_eq!(status_b, 200);
    assert!(body_b.contains("b-ok"), "unexpected body_b: {body_b}");

    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &[]);
}

#[tokio::test]
async fn upstream_close_pre_header_logs_upstream_ended_without_client_gone() {
    let (_upstream, gate, logs) = setup(ModelAMode::ClosePreHeader, |_| {}).await;

    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "neg-pre")
        .header("x-noevia-ticket", "t-neg-pre")
        .body(
            serde_json::json!({
                "model": MODEL_A,
                "stream": true,
                "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert!(
        resp.status().as_u16() == 502 || resp.status().as_u16() == 503,
        "unexpected status {}",
        resp.status()
    );
    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-neg-pre").await;
    assert_done_invariants(&done, &["ticket"]);
    assert_eq!(done["finish"], "upstream_ended");
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["client_source"], "header");
    assert!(
        events(&logs, "gate.client_gone").is_empty(),
        "upstream close must not emit gate.client_gone"
    );
    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &[]);
}

#[tokio::test]
async fn upstream_close_mid_stream_logs_upstream_ended_without_client_gone() {
    let (_upstream, gate, logs) = setup(ModelAMode::CloseMidStream, |_| {}).await;

    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "neg-mid")
        .header("x-noevia-ticket", "t-neg-mid")
        .body(
            serde_json::json!({
                "model": MODEL_A,
                "stream": true,
                "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    // Client stays connected and attempts to drain to end; upstream truncates chunked body.
    let _ = resp.text().await;

    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-neg-mid").await;
    assert_done_invariants(&done, &["ticket"]);
    assert_eq!(done["finish"], "upstream_ended");
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["client_source"], "header");
    assert!(
        events(&logs, "gate.client_gone").is_empty(),
        "upstream mid-stream close must not emit gate.client_gone"
    );
    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &[]);
}

#[tokio::test]
async fn completed_and_client_source_cases_match_contract() {
    let (_upstream, gate, logs) = setup(ModelAMode::Complete, |_| {}).await;

    // 1. Explicit non-relay header.
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "web-ui")
        .header("x-noevia-ticket", "t-hdr")
        .body(
            serde_json::json!({
                "model": MODEL_A,
                "stream": true,
                "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let _ = r.text().await.unwrap();
    let d1 = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-hdr").await;
    assert_done_invariants(&d1, &["ticket"]);
    assert_eq!(d1["finish"], "completed");
    assert_eq!(d1["client_gone"], false);
    assert_eq!(d1["client"], "web-ui");
    assert_eq!(d1["client_source"], "header");

    // 2. Explicit "relay" header -> client: "relay", client_source: "header".
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "relay")
        .header("x-noevia-ticket", "t-exp-relay")
        .body(
            serde_json::json!({
                "model": MODEL_A,
                "stream": true,
                "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let _ = r.text().await.unwrap();
    let d2 = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-exp-relay").await;
    assert_done_invariants(&d2, &["ticket"]);
    assert_eq!(d2["client"], "relay");
    assert_eq!(d2["client_source"], "header");

    // 3. Missing header -> client: "relay", client_source: "default".
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-ticket", "t-missing")
        .body(
            serde_json::json!({
                "model": MODEL_A,
                "stream": true,
                "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let _ = r.text().await.unwrap();
    let d3 = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-missing").await;
    assert_done_invariants(&d3, &["ticket"]);
    assert_eq!(d3["client"], "relay");
    assert_eq!(d3["client_source"], "default");

    // 4. Repeated header -> client: "relay", client_source: "default".
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "first-dup")
        .header("x-noevia-client", "second-dup")
        .header("x-noevia-ticket", "t-repeat")
        .body(
            serde_json::json!({
                "model": MODEL_A,
                "stream": true,
                "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let _ = r.text().await.unwrap();
    let d4 = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-repeat").await;
    assert_done_invariants(&d4, &["ticket"]);
    assert_eq!(d4["client"], "relay");
    assert_eq!(d4["client_source"], "default");

    // 5. Invalid header -> client: "relay", client_source: "default".
    let bad_client = "BAD_CLIENT!";
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", bad_client)
        .header("x-noevia-ticket", "t-bad")
        .body(
            serde_json::json!({
                "model": MODEL_A,
                "stream": true,
                "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let _ = r.text().await.unwrap();
    let d5 = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-bad").await;
    assert_done_invariants(&d5, &["ticket"]);
    assert_eq!(d5["client"], "relay");
    assert_eq!(d5["client_source"], "default");

    assert!(events(&logs, "gate.client_gone").is_empty());
    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &["first-dup", "second-dup", bad_client]);
}

#[tokio::test]
async fn preempted_stream_logs_finish_preempted_without_client_gone() {
    let (upstream, gate, logs) = setup(ModelAMode::StreamTokens, |cfg| {
        cfg.user_queued_decode_budget_secs = 5;
        cfg.user_queued_decode_budget_tokens = 2;
        cfg.user_queued_tool_grace_secs = 0;
    })
    .await;

    let bg_url = gate.url("/v1/chat/completions");
    let bg_task = tokio::spawn(async move {
        let resp = client()
            .post(bg_url)
            .header("content-type", "application/json")
            .header("x-noevia-client", "bg-worker")
            .header("x-noevia-ticket", "t-bg")
            .body(
                serde_json::json!({
                    "model": MODEL_A,
                    "stream": true,
                    "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (code, text)
    });

    tokio::time::timeout(Duration::from_secs(2), upstream.req_a_arrived.notified())
        .await
        .expect("background request must reach upstream");

    let user_resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("x-noevia-client", "user-ui")
        .header("x-noevia-ticket", "t-user")
        .body(
            serde_json::json!({
                "model": MODEL_B,
                "stream": true,
                "messages": [{"role": "user", "content": "user-turn-marker"}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(user_resp.status().as_u16(), 200);
    let user_text = user_resp.text().await.unwrap();
    assert!(
        user_text.contains("b-ok"),
        "unexpected user_text: {user_text}"
    );

    let (bg_code, bg_text) = tokio::time::timeout(Duration::from_secs(2), bg_task)
        .await
        .expect("preempted background stream must end promptly")
        .unwrap();
    assert_eq!(bg_code, 200);
    assert!(
        bg_text.contains("data: [DONE]"),
        "unexpected bg_text: {bg_text}"
    );

    let done_bg = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-bg").await;
    assert_done_invariants(&done_bg, &["ticket", "yielded_for_user"]);
    assert_eq!(done_bg["finish"], "preempted");
    assert_eq!(done_bg["client_gone"], false);
    assert_eq!(done_bg["yielded_for_user"], true);
    assert_eq!(done_bg["client_source"], "header");
    assert!(
        events(&logs, "gate.client_gone").is_empty(),
        "preemption must not emit gate.client_gone"
    );

    let done_user = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-user").await;
    assert_done_invariants(&done_user, &["ticket"]);
    assert_eq!(done_user["finish"], "completed");
    assert_eq!(done_user["client_gone"], false);

    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &[]);
}
