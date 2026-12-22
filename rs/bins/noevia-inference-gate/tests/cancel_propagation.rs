//! Loopback TCP integration tests for cancel propagation, `gate.done` / `gate.client_gone`
//! observability (Fix A), issue #4438 hardening, and the opt-in peer EOF/RST watcher (Repro C).
//!
//! Covers:
//! - Existing Fix A tests hardened to assert exactly ONE `gate.done` per ticket (kills
//!   `r06_double_gate_done`) and using permit/watch synchronization instead of `notify_waiters()`
//!   (no lost wakeups).
//! - Every Repro C variant (`V9a`, `V9b`, `V9d`, `V9e`, `V9f`, `V10b`, `V11`, `V12`, `V13`, `V15`),
//!   verified BOTH with `eof_watch_ms > 0` (must cancel within `< 2 s`, emit `gate.client_gone` +
//!   `gate.done finish:"client_gone" client_gone:true`, release slot/queue) AND with
//!   `eof_watch_ms = 0` (still reproduces the old hyper `read_buf` blind spot).
//! - Clean controls with `eof_watch_ms > 0` (`V1d`, `V2`, `V3`, `V7a`, `V7b`, `V8`, long-lived
//!   idle keep-alive, slow-but-alive client, non-model endpoints, IPv6 loopback if available).
//! - Differential test confirming `eof_watch_ms = 0` emits identical per-request logs/behaviour
//!   to the default config.
//! - 1000-waiter stress test verifying queue accounting and fd/task cleanup.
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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{client, start_gate, status, test_config, GateHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};

const MODEL_A: &str = "synth-model-a";
const MODEL_B: &str = "synth-model-b";
const USER_SECRET: &str = "synthetic-user-token-cancel-01";
const PROMPT_SENTINEL: &str = "SYNTHETIC_PROMPT_NEVER_LOG_CANCEL_9f3a";
const HEADER_SENTINEL: &str = "SYNTHETIC_HEADER_NEVER_LOG_CANCEL_7c2e";
const EOF_WATCH_TEST_MS: u64 = 50;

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
    Remap400ThenSilentSse,
    SseChunkOnSignalThenHold,
    SsePingThenClose {
        ping_interval: Duration,
        close_after: Duration,
    },
    SlowHeadersThenComplete {
        delay: Duration,
    },
}

struct MockUpstream {
    addr: SocketAddr,
    req_a_arrived: Arc<Notify>,
    send_rst_chunk: Arc<Notify>,
    release_a: Arc<Notify>,
    a_eof_rx: watch::Receiver<bool>,
    a_hits: Arc<AtomicUsize>,
    b_hits: Arc<AtomicUsize>,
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
    let body = String::from_utf8_lossy(&buf[header_end..]).into_owned();
    Some((method, path, body))
}

async fn write_json(sock: &mut TcpStream, status_code: u16, reason: &str, body: &Value) {
    let bytes = serde_json::to_vec(body).unwrap();
    let head = format!(
        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(&bytes).await;
    let _ = sock.flush().await;
}

async fn write_sse_chunk(sock: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    let hdr = format!("{:x}\r\n", data.len());
    sock.write_all(hdr.as_bytes()).await?;
    sock.write_all(data).await?;
    sock.write_all(b"\r\n").await?;
    sock.flush().await
}

async fn drain_until_eof(sock: &mut TcpStream, eof_tx: &watch::Sender<bool>) {
    let mut drain = [0u8; 64];
    loop {
        match sock.read(&mut drain).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
    let _ = eof_tx.send(true);
}

async fn wait_for_upstream_eof(rx: &mut watch::Receiver<bool>, limit: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if *rx.borrow() {
            return true;
        }
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return *rx.borrow();
        }
        match tokio::time::timeout(rem, rx.changed()).await {
            Ok(Ok(())) => {}
            _ => return *rx.borrow(),
        }
    }
}

async fn start_mock_upstream(mode_a: ModelAMode) -> MockUpstream {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let req_a_arrived = Arc::new(Notify::new());
    let send_rst_chunk = Arc::new(Notify::new());
    let release_a = Arc::new(Notify::new());
    let (eof_tx, a_eof_rx) = watch::channel(false);
    let a_hits = Arc::new(AtomicUsize::new(0));
    let b_hits = Arc::new(AtomicUsize::new(0));
    let models: Arc<Mutex<BTreeMap<String, &'static str>>> =
        Arc::new(Mutex::new(BTreeMap::from([
            (MODEL_A.to_owned(), "loaded"),
            (MODEL_B.to_owned(), "unloaded"),
        ])));

    let req_a_arrived_srv = Arc::clone(&req_a_arrived);
    let send_rst_chunk_srv = Arc::clone(&send_rst_chunk);
    let release_a_srv = Arc::clone(&release_a);
    let eof_tx_srv = eof_tx.clone();
    let a_hits_srv = Arc::clone(&a_hits);
    let b_hits_srv = Arc::clone(&b_hits);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let models = Arc::clone(&models);
            let req_a_arrived = Arc::clone(&req_a_arrived_srv);
            let send_rst_chunk = Arc::clone(&send_rst_chunk_srv);
            let release_a = Arc::clone(&release_a_srv);
            let eof_tx = eof_tx_srv.clone();
            let a_hits = Arc::clone(&a_hits_srv);
            let b_hits = Arc::clone(&b_hits_srv);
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
                                b_hits.fetch_add(1, Ordering::SeqCst);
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
                            let hit = a_hits.fetch_add(1, Ordering::SeqCst);
                            match mode_a {
                                ModelAMode::SilentPreHeader => {
                                    req_a_arrived.notify_one();
                                    tokio::select! {
                                        () = drain_until_eof(&mut sock, &eof_tx) => {}
                                        () = release_a.notified() => {
                                            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await;
                                            let _ = write_sse_chunk(&mut sock, b"data: [DONE]\n\n").await;
                                            let _ = sock.write_all(b"0\r\n\r\n").await;
                                            let _ = sock.flush().await;
                                        }
                                    }
                                }
                                ModelAMode::SilentPostSseHeader => {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = sock.flush().await;
                                    req_a_arrived.notify_one();
                                    tokio::select! {
                                        () = drain_until_eof(&mut sock, &eof_tx) => {}
                                        () = release_a.notified() => {
                                            let _ = write_sse_chunk(&mut sock, b"data: [DONE]\n\n").await;
                                            let _ = sock.write_all(b"0\r\n\r\n").await;
                                            let _ = sock.flush().await;
                                        }
                                    }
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
                                    let _ = sock.shutdown().await;
                                    drop(sock);
                                }
                                ModelAMode::Complete => {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = write_sse_chunk(
                                        &mut sock,
                                        b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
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
                                    let _ = write_sse_chunk(
                                        &mut sock,
                                        b"data: {\"choices\":[{\"delta\":{\"content\":\"tok1\"}}]}\n\n",
                                    )
                                    .await;
                                    req_a_arrived.notify_one();
                                    for i in 2..=60 {
                                        tokio::time::sleep(Duration::from_millis(25)).await;
                                        let chunk = format!(
                                            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"t{i}\"}}}}]}}\n\n"
                                        );
                                        if write_sse_chunk(&mut sock, chunk.as_bytes())
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                    let _ = write_sse_chunk(&mut sock, b"data: [DONE]\n\n").await;
                                    let _ = sock.write_all(b"0\r\n\r\n").await;
                                    let _ = sock.flush().await;
                                }
                                ModelAMode::Remap400ThenSilentSse => {
                                    if hit == 0 {
                                        let err = serde_json::json!({
                                            "error": {
                                                "code": 400,
                                                "message": "reasoning_effort \"medium\" is not supported by the chat template, supported levels: low, high, xhigh",
                                                "type": "invalid_request_error"
                                            }
                                        });
                                        write_json(&mut sock, 400, "Bad Request", &err).await;
                                    } else {
                                        let _ = sock
                                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
                                            .await;
                                        let _ = sock.flush().await;
                                        req_a_arrived.notify_one();
                                        drain_until_eof(&mut sock, &eof_tx).await;
                                    }
                                }
                                ModelAMode::SseChunkOnSignalThenHold => {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = sock.flush().await;
                                    req_a_arrived.notify_one();
                                    let mut drain = [0u8; 64];
                                    loop {
                                        tokio::select! {
                                            res = sock.read(&mut drain) => {
                                                match res {
                                                    Ok(0) | Err(_) => {
                                                        let _ = eof_tx.send(true);
                                                        return;
                                                    }
                                                    Ok(_) => {}
                                                }
                                            }
                                            () = send_rst_chunk.notified() => {
                                                let _ = write_sse_chunk(&mut sock, b":\n\n").await;
                                                drain_until_eof(&mut sock, &eof_tx).await;
                                                return;
                                            }
                                        }
                                    }
                                }
                                ModelAMode::SsePingThenClose {
                                    ping_interval,
                                    close_after,
                                } => {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = sock.flush().await;
                                    req_a_arrived.notify_one();
                                    let deadline = tokio::time::Instant::now() + close_after;
                                    let mut ping = tokio::time::interval(ping_interval);
                                    ping.tick().await;
                                    let mut drain = [0u8; 64];
                                    loop {
                                        tokio::select! {
                                            res = sock.read(&mut drain) => {
                                                match res {
                                                    Ok(0) | Err(_) => {
                                                        let _ = eof_tx.send(true);
                                                        return;
                                                    }
                                                    Ok(_) => {}
                                                }
                                            }
                                            _ = ping.tick() => {
                                                if write_sse_chunk(&mut sock, b":\n\n").await.is_err() {
                                                    let _ = eof_tx.send(true);
                                                    return;
                                                }
                                            }
                                            () = tokio::time::sleep_until(deadline) => {
                                                // Drop without terminating chunk to simulate upstream dying mid-stream.
                                                let _ = sock.shutdown().await;
                                                drop(sock);
                                                return;
                                            }
                                        }
                                    }
                                }
                                ModelAMode::SlowHeadersThenComplete { delay } => {
                                    req_a_arrived.notify_one();
                                    tokio::time::sleep(delay).await;
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                                        .await;
                                    let _ = write_sse_chunk(
                                        &mut sock,
                                        b"data: {\"choices\":[{\"delta\":{\"content\":\"slow-ok\"}}]}\n\n",
                                    )
                                    .await;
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
        send_rst_chunk,
        release_a,
        a_eof_rx,
        a_hits,
        b_hits,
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

/// Issue #4438 M1: assert that every ticket appearing in `gate.done` has count == 1, and return
/// the unique `gate.done` event for `ticket`.
fn assert_unique_gate_done(logs: &Logs, ticket: &str) -> Value {
    let matches: Vec<Value> = logs
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "gate.done" && e["ticket"] == ticket)
        .cloned()
        .collect();
    assert_eq!(
        matches.len(),
        1,
        "expected exactly one gate.done for ticket={ticket}, got {}: {matches:?}",
        matches.len()
    );
    assert_all_tickets_unique(logs);
    matches[0].clone()
}

fn assert_all_tickets_unique(logs: &Logs) {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for ev in logs.lock().unwrap().iter() {
        if ev["event"] == "gate.done" {
            if let Some(t) = ev["ticket"].as_str() {
                *seen.entry(t.to_owned()).or_insert(0) += 1;
            }
        }
    }
    for (ticket, count) in seen {
        assert_eq!(
            count, 1,
            "ticket {ticket} emitted gate.done {count} times (must be 1)"
        );
    }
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

async fn queue_waiting(gate: &GateHandle) -> u64 {
    let resp = client()
        .get(gate.url("/internal/queue"))
        .header("x-noevia-gate-admin", support::ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let val: Value = support::json_of(resp).await;
    val["waiting"].as_u64().unwrap()
}

#[allow(clippy::too_many_arguments)]
async fn open_raw_chat_ext(
    addr: SocketAddr,
    model: &str,
    client_hdr: &str,
    ticket: &str,
    conn_hdr: &str,
    extra_json: Option<(&str, Value)>,
    trailing: &[u8],
    chunked: bool,
) -> TcpStream {
    let mut obj = serde_json::json!({
        "model": model,
        "stream": true,
        "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
    });
    if let Some((k, v)) = extra_json {
        obj.as_object_mut().unwrap().insert(k.to_owned(), v);
    }
    let body = obj.to_string();
    let mut req = if chunked {
        format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nX-Noevia-Client: {client_hdr}\r\nX-Noevia-Ticket: {ticket}\r\nX-Extra-Secret: {HEADER_SENTINEL}\r\nConnection: {conn_hdr}\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        )
        .into_bytes()
    } else {
        format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Noevia-Client: {client_hdr}\r\nX-Noevia-Ticket: {ticket}\r\nX-Extra-Secret: {HEADER_SENTINEL}\r\nConnection: {conn_hdr}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    };
    req.extend_from_slice(trailing);
    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.set_nodelay(true).unwrap();
    sock.write_all(&req).await.unwrap();
    sock.flush().await.unwrap();
    sock
}

async fn open_raw_chat(addr: SocketAddr, model: &str, client_hdr: &str, ticket: &str) -> TcpStream {
    open_raw_chat_ext(addr, model, client_hdr, ticket, "close", None, b"", false).await
}

async fn read_http_headers(sock: &mut TcpStream) -> String {
    let mut head_buf = Vec::new();
    let mut tmp = [0u8; 512];
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0, "unexpected early EOF before headers");
            head_buf.extend_from_slice(&tmp[..n]);
            if head_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
    })
    .await
    .expect("client must receive HTTP headers within 2 s");
    String::from_utf8_lossy(&head_buf).into_owned()
}

fn spawn_request_b(gate: &GateHandle, ticket: &str) -> tokio::task::JoinHandle<(u16, String)> {
    let g_b = gate.url("/v1/chat/completions");
    let ticket = ticket.to_owned();
    tokio::spawn(async move {
        let resp = client()
            .post(g_b)
            .header("content-type", "application/json")
            .header("x-noevia-client", "client-b")
            .header("x-noevia-ticket", ticket)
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
    })
}

async fn close_with_shutdown(mut sock: TcpStream) {
    let _ = sock.shutdown().await;
    drop(sock);
}

// ---------- Existing Fix A tests (hardened for #4438 M1 + M2) ----------

#[tokio::test]
async fn pre_header_client_tcp_close_cancels_upstream_and_grants_queued_request() {
    let (mut upstream, gate, logs) = setup(ModelAMode::SilentPreHeader, |_| {}).await;

    let sock_a = open_raw_chat(gate.addr, MODEL_A, "client-a", "t-pre-a").await;
    tokio::time::timeout(Duration::from_secs(2), upstream.req_a_arrived.notified())
        .await
        .expect("request A must reach mock upstream");

    let b_task = spawn_request_b(&gate, "t-pre-b");
    let _queued = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-pre-b").await;

    let cancel_started = tokio::time::Instant::now();
    drop(sock_a);

    assert!(
        wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await,
        "mock upstream must observe EOF on client A socket within 2 s"
    );

    let cg = wait_for_event(&logs, "gate.client_gone", |e| e["client"] == "client-a").await;
    assert_eq!(cg["phase"], "await_headers");
    assert!(cg["elapsed_ms"].is_u64());
    assert_eq!(cg["client_source"], "header");
    assert_eq!(events(&logs, "gate.client_gone").len(), 1);

    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-pre-a").await;
    let done_a = assert_unique_gate_done(&logs, "t-pre-a");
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
    assert!(cancel_started.elapsed() < Duration::from_secs(2));

    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-pre-b").await;
    let done_b = assert_unique_gate_done(&logs, "t-pre-b");
    assert_done_invariants(&done_b, &["ticket"]);
    assert_eq!(done_b["finish"], "completed");
    assert_eq!(done_b["client_gone"], false);

    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &[]);
}

#[tokio::test]
async fn post_sse_header_client_tcp_close_cancels_upstream_and_grants_queued_request() {
    let (mut upstream, gate, logs) = setup(ModelAMode::SilentPostSseHeader, |_| {}).await;

    let mut sock_a = open_raw_chat(gate.addr, MODEL_A, "client-a", "t-sse-a").await;
    let head = read_http_headers(&mut sock_a).await;
    assert!(
        head.starts_with("HTTP/1.1 200 OK"),
        "unexpected head: {head}"
    );

    let b_task = spawn_request_b(&gate, "t-sse-b");
    let _queued = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-sse-b").await;

    drop(sock_a);

    assert!(
        wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await,
        "mock upstream must observe EOF on client A socket within 2 s"
    );

    let cg = wait_for_event(&logs, "gate.client_gone", |e| e["client"] == "client-a").await;
    assert_eq!(cg["phase"], "streaming");
    assert!(cg["elapsed_ms"].is_u64());
    assert_eq!(cg["client_source"], "header");
    assert_eq!(events(&logs, "gate.client_gone").len(), 1);

    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-sse-a").await;
    let done_a = assert_unique_gate_done(&logs, "t-sse-a");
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

    assert_all_tickets_unique(&logs);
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
    assert!(matches!(resp.status().as_u16(), 502 | 503));
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-neg-pre").await;
    let done = assert_unique_gate_done(&logs, "t-neg-pre");
    assert_done_invariants(&done, &["ticket"]);
    assert_eq!(done["finish"], "upstream_ended");
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["client_source"], "header");
    assert!(events(&logs, "gate.client_gone").is_empty());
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
    let _ = resp.text().await;

    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-neg-mid").await;
    let done = assert_unique_gate_done(&logs, "t-neg-mid");
    assert_done_invariants(&done, &["ticket"]);
    assert_eq!(done["finish"], "upstream_ended");
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["client_source"], "header");
    assert!(events(&logs, "gate.client_gone").is_empty());
    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &[]);
}

#[tokio::test]
async fn completed_and_client_source_cases_match_contract() {
    let (_upstream, gate, logs) = setup(ModelAMode::Complete, |_| {}).await;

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
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-hdr").await;
    let d1 = assert_unique_gate_done(&logs, "t-hdr");
    assert_done_invariants(&d1, &["ticket"]);
    assert_eq!(d1["finish"], "completed");
    assert_eq!(d1["client_gone"], false);
    assert_eq!(d1["client"], "web-ui");
    assert_eq!(d1["client_source"], "header");

    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "relay")
        .header("x-noevia-ticket", "t-relay-hdr")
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
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-relay-hdr").await;
    let d2 = assert_unique_gate_done(&logs, "t-relay-hdr");
    assert_done_invariants(&d2, &["ticket"]);
    assert_eq!(d2["client"], "relay");
    assert_eq!(d2["client_source"], "header");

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
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-missing").await;
    let d3 = assert_unique_gate_done(&logs, "t-missing");
    assert_done_invariants(&d3, &["ticket"]);
    assert_eq!(d3["client"], "relay");
    assert_eq!(d3["client_source"], "default");

    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "first-dup")
        .header("x-noevia-client", "second-dup")
        .header("x-noevia-ticket", "t-dup")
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
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-dup").await;
    let d4 = assert_unique_gate_done(&logs, "t-dup");
    assert_done_invariants(&d4, &["ticket"]);
    assert_eq!(d4["client"], "relay");
    assert_eq!(d4["client_source"], "default");

    let bad_client = "BAD_CLIENT_SENTINEL";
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
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-bad").await;
    let d5 = assert_unique_gate_done(&logs, "t-bad");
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

    let user_resp = tokio::time::timeout(
        Duration::from_secs(2),
        client()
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
            .send(),
    )
    .await
    .expect("user request must not stall")
    .unwrap();
    assert_eq!(user_resp.status().as_u16(), 200);
    let user_text = user_resp.text().await.unwrap();
    assert!(user_text.contains("b-ok"));

    let (bg_code, bg_text) = tokio::time::timeout(Duration::from_secs(2), bg_task)
        .await
        .expect("preempted background stream must end promptly")
        .unwrap();
    assert_eq!(bg_code, 200);
    assert!(bg_text.contains("data: [DONE]"));

    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-bg").await;
    let done_bg = assert_unique_gate_done(&logs, "t-bg");
    assert_done_invariants(&done_bg, &["ticket", "yielded_for_user"]);
    assert_eq!(done_bg["finish"], "preempted");
    assert_eq!(done_bg["client_gone"], false);
    assert_eq!(done_bg["yielded_for_user"], true);
    assert_eq!(done_bg["client_source"], "header");
    assert!(events(&logs, "gate.client_gone").is_empty());

    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-user").await;
    let done_user = assert_unique_gate_done(&logs, "t-user");
    assert_done_invariants(&done_user, &["ticket"]);
    assert_eq!(done_user["finish"], "completed");
    assert_eq!(done_user["client_gone"], false);

    assert_scheduler_idle(&gate).await;
    assert_no_leaks(&logs, &[]);
}

// ---------- Repro C variants: flag ON fixes, flag OFF still reproduces ----------

#[allow(clippy::too_many_arguments)]
async fn run_repro_variant(
    tag: &str,
    mode: ModelAMode,
    eof_watch_ms: u64,
    conn_hdr: &str,
    extra_json: Option<(&str, Value)>,
    trailing: &[u8],
    chunked: bool,
    wait_headers: bool,
    send_after_headers: Option<&[u8]>,
    use_shutdown: bool,
    trigger_rst_chunk: bool,
    expect_cancel: bool,
    expected_phase: &str,
) {
    let (mut upstream, gate, logs) = setup(mode, |cfg| {
        cfg.eof_watch_ms = eof_watch_ms;
    })
    .await;

    let ticket_a = format!("t-{tag}-a");
    let ticket_b = format!("t-{tag}-b");
    let mut sock_a = open_raw_chat_ext(
        gate.addr, MODEL_A, "client-a", &ticket_a, conn_hdr, extra_json, trailing, chunked,
    )
    .await;

    if wait_headers {
        let head = read_http_headers(&mut sock_a).await;
        assert!(
            head.starts_with("HTTP/1.1 200 OK"),
            "{tag}: bad head: {head}"
        );
    } else {
        tokio::time::timeout(Duration::from_secs(2), upstream.req_a_arrived.notified())
            .await
            .expect("request A must reach mock upstream");
    }

    if let Some(after) = send_after_headers {
        sock_a.write_all(after).await.unwrap();
        sock_a.flush().await.unwrap();
        // Give hyper a moment to pull the trailing bytes into its read_buf and re-enter pending.
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let b_task = if expect_cancel {
        let t = spawn_request_b(&gate, &ticket_b);
        let _q = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == ticket_b).await;
        Some(t)
    } else {
        None
    };

    if trigger_rst_chunk {
        upstream.send_rst_chunk.notify_one();
        // Wait for the unread chunk to land in client SO_RCVBUF so drop() emits TCP RST.
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    let t0 = tokio::time::Instant::now();
    if use_shutdown {
        close_with_shutdown(sock_a).await;
    } else {
        drop(sock_a);
    }

    if matches!(mode, ModelAMode::Remap400ThenSilentSse) {
        assert_eq!(
            upstream.a_hits.load(Ordering::SeqCst),
            2,
            "{tag}: expected 400 + internal reasoning_effort_remap retry (2 upstream hits)"
        );
    }

    if expect_cancel {
        assert!(
            wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await,
            "{tag} (eof_watch_ms={eof_watch_ms}): mock upstream did not observe EOF within 2 s"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "{tag}: cancel took {:?}",
            t0.elapsed()
        );
        let cg = wait_for_event(&logs, "gate.client_gone", |e| e["client"] == "client-a").await;
        assert_eq!(cg["phase"], expected_phase, "{tag}: wrong phase: {cg}");
        assert_eq!(
            events(&logs, "gate.client_gone").len(),
            1,
            "{tag}: duplicate client_gone"
        );

        let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == ticket_a).await;
        let done_a = assert_unique_gate_done(&logs, &ticket_a);
        assert_done_invariants(&done_a, &["ticket"]);
        assert_eq!(done_a["finish"], "client_gone", "{tag}: {done_a}");
        assert_eq!(done_a["client_gone"], true, "{tag}: {done_a}");

        if let Some(bt) = b_task {
            let (st_b, body_b) = tokio::time::timeout(Duration::from_secs(2), bt)
                .await
                .expect("request B must finish within 2 s")
                .unwrap();
            assert_eq!(st_b, 200, "{tag}");
            assert!(body_b.contains("b-ok"), "{tag}: {body_b}");
            let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == ticket_b).await;
            let done_b = assert_unique_gate_done(&logs, &ticket_b);
            assert_eq!(done_b["finish"], "completed");
        }
        assert_scheduler_idle(&gate).await;
    } else {
        assert!(
            !wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_millis(350)).await,
            "{tag} (eof_watch_ms=0): expected old blind spot to hold upstream open"
        );
        assert!(
            events(&logs, "gate.client_gone").is_empty(),
            "{tag} (eof_watch_ms=0): expected no gate.client_gone while blind"
        );
        assert!(
            logs.lock()
                .unwrap()
                .iter()
                .all(|e| !(e["event"] == "gate.done" && e["ticket"] == ticket_a)),
            "{tag} (eof_watch_ms=0): expected no gate.done while blind"
        );
    }
    assert_no_leaks(&logs, &[]);
}

#[tokio::test]
async fn repro_v9a_trailing_byte_no_headers_on_and_off() {
    run_repro_variant(
        "v9a-on",
        ModelAMode::SilentPreHeader,
        EOF_WATCH_TEST_MS,
        "close",
        None,
        b" ",
        false,
        false,
        None,
        true,
        false,
        true,
        "await_headers",
    )
    .await;
    run_repro_variant(
        "v9a-off",
        ModelAMode::SilentPreHeader,
        0,
        "close",
        None,
        b" ",
        false,
        false,
        None,
        true,
        false,
        false,
        "await_headers",
    )
    .await;
}

#[tokio::test]
async fn repro_v9b_trailing_byte_sse_silent_on_and_off() {
    run_repro_variant(
        "v9b-on",
        ModelAMode::SilentPostSseHeader,
        EOF_WATCH_TEST_MS,
        "close",
        None,
        b" ",
        false,
        true,
        None,
        true,
        false,
        true,
        "streaming",
    )
    .await;
    run_repro_variant(
        "v9b-off",
        ModelAMode::SilentPostSseHeader,
        0,
        "close",
        None,
        b" ",
        false,
        true,
        None,
        true,
        false,
        false,
        "streaming",
    )
    .await;
}

#[tokio::test]
async fn repro_v9d_pipelined_second_req_sse_silent_on_and_off() {
    let pipelined = b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    run_repro_variant(
        "v9d-on",
        ModelAMode::SilentPostSseHeader,
        EOF_WATCH_TEST_MS,
        "keep-alive",
        None,
        pipelined,
        false,
        true,
        None,
        true,
        false,
        true,
        "streaming",
    )
    .await;
    run_repro_variant(
        "v9d-off",
        ModelAMode::SilentPostSseHeader,
        0,
        "keep-alive",
        None,
        pipelined,
        false,
        true,
        None,
        true,
        false,
        false,
        "streaming",
    )
    .await;
}

#[tokio::test]
async fn repro_v9e_trailing_byte_queued_waiter_on_and_off() {
    for (eof_watch_ms, expect_fixed) in [(EOF_WATCH_TEST_MS, true), (0, false)] {
        let (upstream, gate, logs) = setup(ModelAMode::SilentPostSseHeader, |cfg| {
            cfg.eof_watch_ms = eof_watch_ms;
        })
        .await;

        let mut holder = open_raw_chat(gate.addr, MODEL_A, "holder", "t-v9e-h").await;
        let head = read_http_headers(&mut holder).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"));

        let waiter = open_raw_chat_ext(
            gate.addr, MODEL_B, "waiter", "t-v9e-w", "close", None, b" ", false,
        )
        .await;
        let _q = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-v9e-w").await;
        assert_eq!(queue_waiting(&gate).await, 1);

        close_with_shutdown(waiter).await;

        if expect_fixed {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while queue_waiting(&gate).await != 0 {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "queued zombie waiter did not clear within 2 s"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // Now send request B behind the cancelled waiter; releasing holder must serve B
            // without the cancelled waiter ever hitting upstream.
            let b_task = spawn_request_b(&gate, "t-v9e-b2");
            let _q2 = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-v9e-b2").await;
            upstream.release_a.notify_one();
            drop(holder);
            let (st_b, body_b) = tokio::time::timeout(Duration::from_secs(2), b_task)
                .await
                .expect("request B2 must complete")
                .unwrap();
            assert_eq!(st_b, 200);
            assert!(body_b.contains("b-ok"));
            assert_eq!(
                upstream.b_hits.load(Ordering::SeqCst),
                1,
                "cancelled waiter must never reach upstream"
            );
            let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-v9e-b2").await;
            assert_all_tickets_unique(&logs);
            assert_scheduler_idle(&gate).await;
        } else {
            tokio::time::sleep(Duration::from_millis(350)).await;
            assert_eq!(
                queue_waiting(&gate).await,
                1,
                "expected old V9e zombie waiter to remain stuck with eof_watch_ms=0"
            );
            upstream.release_a.notify_one();
            drop(holder);
        }
    }
}

#[tokio::test]
async fn repro_v9f_trailing_byte_rst_sse_silent_on_and_off() {
    run_repro_variant(
        "v9f-on",
        ModelAMode::SseChunkOnSignalThenHold,
        EOF_WATCH_TEST_MS,
        "close",
        None,
        b" ",
        false,
        true,
        None,
        false,
        true,
        true,
        "streaming",
    )
    .await;
    run_repro_variant(
        "v9f-off",
        ModelAMode::SseChunkOnSignalThenHold,
        0,
        "close",
        None,
        b" ",
        false,
        true,
        None,
        false,
        true,
        false,
        "streaming",
    )
    .await;
}

#[tokio::test]
async fn repro_v10b_chunked_trailing_crlf_on_and_off() {
    run_repro_variant(
        "v10b-on",
        ModelAMode::SilentPostSseHeader,
        EOF_WATCH_TEST_MS,
        "close",
        None,
        b"\r\n",
        true,
        true,
        None,
        true,
        false,
        true,
        "streaming",
    )
    .await;
    run_repro_variant(
        "v10b-off",
        ModelAMode::SilentPostSseHeader,
        0,
        "close",
        None,
        b"\r\n",
        true,
        true,
        None,
        true,
        false,
        false,
        "streaming",
    )
    .await;
}

#[tokio::test]
async fn repro_v11_trailing_crlf_after_headers_on_and_off() {
    run_repro_variant(
        "v11-on",
        ModelAMode::SilentPostSseHeader,
        EOF_WATCH_TEST_MS,
        "close",
        None,
        b"",
        false,
        true,
        Some(b"\r\n"),
        true,
        false,
        true,
        "streaming",
    )
    .await;
    run_repro_variant(
        "v11-off",
        ModelAMode::SilentPostSseHeader,
        0,
        "close",
        None,
        b"",
        false,
        true,
        Some(b"\r\n"),
        true,
        false,
        false,
        "streaming",
    )
    .await;
}

#[tokio::test]
async fn repro_v12_trailing_crlf_remap_400_sse_silent_on_and_off() {
    run_repro_variant(
        "v12-on",
        ModelAMode::Remap400ThenSilentSse,
        EOF_WATCH_TEST_MS,
        "close",
        Some(("reasoning_effort", serde_json::json!("medium"))),
        b"\r\n",
        false,
        true,
        None,
        true,
        false,
        true,
        "streaming",
    )
    .await;
    run_repro_variant(
        "v12-off",
        ModelAMode::Remap400ThenSilentSse,
        0,
        "close",
        Some(("reasoning_effort", serde_json::json!("medium"))),
        b"\r\n",
        false,
        true,
        None,
        true,
        false,
        false,
        "streaming",
    )
    .await;
}

#[tokio::test]
async fn repro_v13_trailing_byte_close_only_on_and_off() {
    run_repro_variant(
        "v13-on",
        ModelAMode::SilentPostSseHeader,
        EOF_WATCH_TEST_MS,
        "close",
        None,
        b" ",
        false,
        true,
        None,
        false,
        false,
        true,
        "streaming",
    )
    .await;
    run_repro_variant(
        "v13-off",
        ModelAMode::SilentPostSseHeader,
        0,
        "close",
        None,
        b" ",
        false,
        true,
        None,
        false,
        false,
        false,
        "streaming",
    )
    .await;
}

#[tokio::test]
async fn repro_v15_trailing_byte_sse_pings_late_close_on_and_off() {
    // ON: gate detects client close on the first poll (~50 ms), logs client_gone:true.
    let (mut upstream_on, gate_on, logs_on) = setup(
        ModelAMode::SsePingThenClose {
            ping_interval: Duration::from_millis(1200),
            close_after: Duration::from_millis(1800),
        },
        |cfg| cfg.eof_watch_ms = EOF_WATCH_TEST_MS,
    )
    .await;
    let mut sock_on = open_raw_chat_ext(
        gate_on.addr,
        MODEL_A,
        "v15-on",
        "t-v15-on",
        "close",
        None,
        b" ",
        false,
    )
    .await;
    assert!(read_http_headers(&mut sock_on)
        .await
        .starts_with("HTTP/1.1 200 OK"));
    let t0 = tokio::time::Instant::now();
    close_with_shutdown(sock_on).await;
    assert!(wait_for_upstream_eof(&mut upstream_on.a_eof_rx, Duration::from_secs(1)).await);
    let _ = wait_for_event(&logs_on, "gate.done", |e| e["ticket"] == "t-v15-on").await;
    assert!(
        t0.elapsed() < Duration::from_millis(700),
        "V15 ON should cancel at first poll, not at upstream end: {:?}",
        t0.elapsed()
    );
    let done_on = assert_unique_gate_done(&logs_on, "t-v15-on");
    assert_done_invariants(&done_on, &["ticket"]);
    assert_eq!(done_on["finish"], "client_gone");
    assert_eq!(done_on["client_gone"], true);
    assert_eq!(events(&logs_on, "gate.client_gone").len(), 1);
    assert_scheduler_idle(&gate_on).await;

    // OFF: gate stays blind until mock closes at 1.8 s and logs client_gone:false (upstream_ended).
    let (_upstream_off, gate_off, logs_off) = setup(
        ModelAMode::SsePingThenClose {
            ping_interval: Duration::from_millis(1200),
            close_after: Duration::from_millis(1500),
        },
        |cfg| cfg.eof_watch_ms = 0,
    )
    .await;
    let mut sock_off = open_raw_chat_ext(
        gate_off.addr,
        MODEL_A,
        "v15-off",
        "t-v15-off",
        "close",
        None,
        b" ",
        false,
    )
    .await;
    assert!(read_http_headers(&mut sock_off)
        .await
        .starts_with("HTTP/1.1 200 OK"));
    let t1 = tokio::time::Instant::now();
    close_with_shutdown(sock_off).await;
    let _ = wait_for_event(&logs_off, "gate.done", |e| e["ticket"] == "t-v15-off").await;
    assert!(
        t1.elapsed() >= Duration::from_millis(1000),
        "V15 OFF should stay blind until upstream close: {:?}",
        t1.elapsed()
    );
    let done_off = assert_unique_gate_done(&logs_off, "t-v15-off");
    assert_done_invariants(&done_off, &["ticket"]);
    assert_eq!(done_off["finish"], "upstream_ended");
    assert_eq!(done_off["client_gone"], false);
    assert!(events(&logs_off, "gate.client_gone").is_empty());
}

// ---------- Clean controls with flag ON ----------

#[tokio::test]
async fn clean_controls_unaffected_with_eof_watch_on() {
    // V1d: clean remap 400 -> sse_silent -> abort.
    run_repro_variant(
        "v1d-on",
        ModelAMode::Remap400ThenSilentSse,
        EOF_WATCH_TEST_MS,
        "close",
        Some(("reasoning_effort", serde_json::json!("medium"))),
        b"",
        false,
        true,
        None,
        true,
        false,
        true,
        "streaming",
    )
    .await;

    // V2: clean no_headers -> abort.
    run_repro_variant(
        "v2-on",
        ModelAMode::SilentPreHeader,
        EOF_WATCH_TEST_MS,
        "close",
        None,
        b"",
        false,
        false,
        None,
        true,
        false,
        true,
        "await_headers",
    )
    .await;

    // V3: clean sse_silent -> abort.
    run_repro_variant(
        "v3-on",
        ModelAMode::SilentPostSseHeader,
        EOF_WATCH_TEST_MS,
        "close",
        None,
        b"",
        false,
        true,
        None,
        true,
        false,
        true,
        "streaming",
    )
    .await;

    // V7b: clean queued waiter abort.
    let (upstream, gate, logs) = setup(ModelAMode::SilentPostSseHeader, |cfg| {
        cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
    })
    .await;
    let mut holder = open_raw_chat(gate.addr, MODEL_A, "holder", "t-v7b-h").await;
    assert!(read_http_headers(&mut holder)
        .await
        .starts_with("HTTP/1.1 200 OK"));
    let waiter = open_raw_chat(gate.addr, MODEL_B, "waiter", "t-v7b-w").await;
    let _q = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-v7b-w").await;
    close_with_shutdown(waiter).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while queue_waiting(&gate).await != 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    upstream.release_a.notify_one();
    drop(holder);
    assert_eq!(upstream.b_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn healthy_idle_keep_alive_slow_client_and_non_model_routes_unaffected() {
    // V8 + healthy long-lived idle keep-alive reuse + non-model endpoint keep-alive.
    let (_upstream, gate, logs) = setup(ModelAMode::Complete, |cfg| {
        cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
    })
    .await;
    let mut sock = TcpStream::connect(gate.addr).await.unwrap();
    sock.set_nodelay(true).unwrap();

    // Non-model route stays alive across idle period (> 6 * poll interval).
    let health_req = format!(
        "GET /gate/v1/health HTTP/1.1\r\nHost: {}\r\nConnection: keep-alive\r\n\r\n",
        gate.addr
    );
    sock.write_all(health_req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200 OK"));
    tokio::time::sleep(Duration::from_millis(350)).await;

    // First model request on same keep-alive connection.
    let body = serde_json::json!({
        "model": MODEL_A,
        "stream": true,
        "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
    })
    .to_string();
    let req1 = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Noevia-Client: ka-client\r\nX-Noevia-Ticket: t-ka-1\r\nConnection: keep-alive\r\n\r\n{body}",
        gate.addr,
        body.len()
    );
    sock.write_all(req1.as_bytes()).await.unwrap();
    let mut got1 = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !got1.windows(12).any(|w| w == b"data: [DONE]") {
        assert!(tokio::time::Instant::now() < deadline, "req1 incomplete");
        let n = sock.read(&mut buf).await.unwrap();
        assert!(n > 0, "unexpected close during req1");
        got1.extend_from_slice(&buf[..n]);
    }
    // Wait idle across multiple poll intervals (>> 50 ms) and reuse same keep-alive socket.
    tokio::time::sleep(Duration::from_millis(350)).await;
    let req2 = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Noevia-Client: ka-client\r\nX-Noevia-Ticket: t-ka-2\r\nConnection: close\r\n\r\n{body}",
        gate.addr,
        body.len()
    );
    sock.write_all(req2.as_bytes()).await.unwrap();
    let mut got2 = Vec::new();
    sock.read_to_end(&mut got2).await.unwrap();
    let s2 = String::from_utf8_lossy(&got2);
    assert!(s2.starts_with("HTTP/1.1 200 OK"), "req2 failed: {s2}");
    assert!(s2.contains("data: [DONE]"), "req2 incomplete: {s2}");
    assert!(events(&logs, "gate.client_gone").is_empty());
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-ka-1").await;
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-ka-2").await;
    assert_eq!(
        assert_unique_gate_done(&logs, "t-ka-1")["finish"],
        "completed"
    );
    assert_eq!(
        assert_unique_gate_done(&logs, "t-ka-2")["finish"],
        "completed"
    );
    assert_scheduler_idle(&gate).await;

    // Slow-but-alive client waiting 7 poll intervals for headers must NOT be cancelled.
    let (_u_slow, gate_slow, logs_slow) = setup(
        ModelAMode::SlowHeadersThenComplete {
            delay: Duration::from_millis(350),
        },
        |cfg| cfg.eof_watch_ms = EOF_WATCH_TEST_MS,
    )
    .await;
    let r = client()
        .post(gate_slow.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "slow-alive")
        .header("x-noevia-ticket", "t-slow")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let txt = r.text().await.unwrap();
    assert!(txt.contains("slow-ok"));
    assert!(events(&logs_slow, "gate.client_gone").is_empty());
    let _ = wait_for_event(&logs_slow, "gate.done", |e| e["ticket"] == "t-slow").await;
    assert_eq!(
        assert_unique_gate_done(&logs_slow, "t-slow")["finish"],
        "completed"
    );
}

#[tokio::test]
async fn ipv6_loopback_eof_watch_cancels_trailing_byte() {
    let Ok(listener) = TcpListener::bind("[::1]:0").await else {
        return; // IPv6 loopback unavailable on this host.
    };
    let listen_addr = listener.local_addr().unwrap();

    let mut upstream = start_mock_upstream(ModelAMode::SilentPostSseHeader).await;
    let logs: Logs = Arc::default();
    let sink_logs = Arc::clone(&logs);
    let mut cfg = test_config(format!("http://{}", upstream.addr));
    cfg.listen = listen_addr;
    cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
    cfg.log_sink = Some(Arc::new(move |val| {
        sink_logs.lock().unwrap().push(val.clone());
    }));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let gate_task = tokio::spawn(async move {
        let _ = noevia_inference_gate::run(listener, cfg, async move {
            let _ = stopped.await;
        })
        .await;
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if client()
            .get(format!("http://[::1]:{}/v1/models", listen_addr.port()))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut sock_a = open_raw_chat_ext(
        listen_addr,
        MODEL_A,
        "v6-client",
        "t-v6-a",
        "close",
        None,
        b" ",
        false,
    )
    .await;
    assert!(read_http_headers(&mut sock_a)
        .await
        .starts_with("HTTP/1.1 200 OK"));
    close_with_shutdown(sock_a).await;
    assert!(wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await);
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-v6-a").await;
    let done = assert_unique_gate_done(&logs, "t-v6-a");
    assert_eq!(done["finish"], "client_gone");
    assert_eq!(done["client_gone"], true);
    let _ = stop.send(());
    let _ = tokio::time::timeout(Duration::from_secs(2), gate_task).await;
}

// ---------- Differential test: flag OFF == default ----------

fn normalize_events(logs: &Logs) -> Vec<Value> {
    logs.lock()
        .unwrap()
        .iter()
        .cloned()
        .map(|mut v| {
            if let Some(obj) = v.as_object_mut() {
                obj.remove("total_ms");
                obj.remove("elapsed_ms");
            }
            v
        })
        .collect()
}

async fn run_differential_sequence(explicit_zero: bool) -> Vec<Value> {
    let (mut upstream, gate, logs) = setup(ModelAMode::Complete, |cfg| {
        if explicit_zero {
            cfg.eof_watch_ms = 0;
        }
    })
    .await;
    // 1. Completed request.
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "diff-c")
        .header("x-noevia-ticket", "t-diff-ok")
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
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-diff-ok").await;
    assert_unique_gate_done(&logs, "t-diff-ok");
    drop(gate);
    let _ = &mut upstream.a_eof_rx;

    // 2. Client gone pre-header (clean framing).
    let (mut upstream2, gate2, logs2) = setup(ModelAMode::SilentPreHeader, |cfg| {
        if explicit_zero {
            cfg.eof_watch_ms = 0;
        }
    })
    .await;
    let sock = open_raw_chat(gate2.addr, MODEL_A, "diff-cg", "t-diff-cg").await;
    tokio::time::timeout(Duration::from_secs(2), upstream2.req_a_arrived.notified())
        .await
        .unwrap();
    drop(sock);
    assert!(wait_for_upstream_eof(&mut upstream2.a_eof_rx, Duration::from_secs(2)).await);
    let _ = wait_for_event(&logs2, "gate.done", |e| e["ticket"] == "t-diff-cg").await;
    assert_unique_gate_done(&logs2, "t-diff-cg");

    let mut out = normalize_events(&logs);
    out.extend(normalize_events(&logs2));
    out
}

#[tokio::test]
async fn flag_off_matches_default_per_request_logs_identically() {
    let default_logs = run_differential_sequence(false).await;
    let zero_logs = run_differential_sequence(true).await;
    assert_eq!(default_logs, zero_logs);
}

// ---------- 1000-waiter stress test ----------

#[cfg(unix)]
fn open_fd_count() -> Option<usize> {
    std::fs::read_dir("/proc/self/fd").ok().map(|it| it.count())
}

#[tokio::test]
async fn thousand_queued_waiters_stress_fd_and_cleanup() {
    const TOTAL: usize = 1000;
    const ABORT_BATCH: usize = 200;

    let (upstream, gate, logs) = setup(ModelAMode::SilentPostSseHeader, |cfg| {
        cfg.eof_watch_ms = 500;
        cfg.max_connections = 2048;
        cfg.admission.max_waiters = 2048;
        cfg.admission.max_wait_ms = 30_000;
        cfg.max_buffered_bytes = 64 * 1024 * 1024;
    })
    .await;

    #[cfg(unix)]
    let fd_before = open_fd_count();

    let mut holder = open_raw_chat(gate.addr, MODEL_A, "stress-h", "t-stress-h").await;
    assert!(read_http_headers(&mut holder)
        .await
        .starts_with("HTTP/1.1 200 OK"));

    let mut waiters: Vec<TcpStream> = Vec::with_capacity(TOTAL);
    for i in 0..TOTAL {
        let sock = open_raw_chat_ext(
            gate.addr,
            MODEL_B,
            "stress-w",
            &format!("t-sw-{i}"),
            "close",
            None,
            b" ",
            false,
        )
        .await;
        waiters.push(sock);
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while queue_waiting(&gate).await < TOTAL as u64 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "only {} of {TOTAL} waiters queued",
            queue_waiting(&gate).await
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    #[cfg(unix)]
    let fd_peak = open_fd_count();

    // Abort first 200 waiters (each with a trailing byte); EOF watcher must clear them promptly.
    for sock in waiters.drain(..ABORT_BATCH) {
        close_with_shutdown(sock).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let target = (TOTAL - ABORT_BATCH) as u64;
    while queue_waiting(&gate).await != target {
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected waiting={target}, got {}",
            queue_waiting(&gate).await
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Abort remaining 800 waiters and release holder.
    for sock in waiters.drain(..) {
        close_with_shutdown(sock).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while queue_waiting(&gate).await != 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected waiting=0, got {}",
            queue_waiting(&gate).await
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    upstream.release_a.notify_one();
    drop(holder);
    assert_scheduler_idle(&gate).await;
    assert_eq!(upstream.b_hits.load(Ordering::SeqCst), 0);

    #[cfg(unix)]
    {
        // Allow OS socket teardown / spawned task return.
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let (Some(before), Some(peak), Some(after)) = (fd_before, fd_peak, open_fd_count()) {
            eprintln!("1000-waiter stress fd counts: before={before} peak={peak} after={after}");
            assert!(
                after <= before + 32,
                "fd leak suspected: before={before} peak={peak} after={after}"
            );
        }
    }
    assert_all_tickets_unique(&logs);
}

// ---------- Follow-up hardening tests (M2 large pipelined + L4 affinity, non-stream, relay) ----------

async fn read_http_response_all(sock: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let n = sock.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
    })
    .await
    .expect("client must read complete response within 3 s");
    String::from_utf8_lossy(&buf).into_owned()
}

fn make_large_pipelined_req(addr: SocketAddr, ticket: &str, pad_len: usize) -> Vec<u8> {
    let pad = "x".repeat(pad_len);
    let body = serde_json::json!({
        "model": MODEL_A,
        "stream": true,
        "messages": [{"role": "user", "content": pad}],
    })
    .to_string();
    format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Noevia-Client: pipe-2\r\nX-Noevia-Ticket: {ticket}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

#[cfg(unix)]
#[tokio::test]
async fn m2_pipelined_large_req2_fin_cancels_req1_without_dispatching_req2() {
    for pad_len in [24 * 1024usize, 64 * 1024usize] {
        let mut upstream = start_mock_upstream(ModelAMode::SilentPostSseHeader).await;
        let logs: Logs = Arc::default();
        let sink_logs = Arc::clone(&logs);
        let mut cfg = test_config(format!("http://{}", upstream.addr));
        cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
        cfg.log_sink = Some(Arc::new(move |val| {
            sink_logs.lock().unwrap().push(val.clone());
        }));
        let gate = start_gate(cfg).await;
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
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let ticket1 = format!("t-m2-fin-{pad_len}");
        let ticket2 = format!("t-m2-pipe2-{pad_len}");
        let pipe2 = make_large_pipelined_req(gate.addr, &ticket2, pad_len);
        let mut sock = open_raw_chat_ext(
            gate.addr,
            MODEL_A,
            "m2-client",
            &ticket1,
            "keep-alive",
            None,
            &pipe2,
            false,
        )
        .await;
        assert!(read_http_headers(&mut sock)
            .await
            .starts_with("HTTP/1.1 200 OK"));
        close_with_shutdown(sock).await;

        assert!(
            wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await,
            "pad_len={pad_len}: upstream did not observe EOF"
        );
        let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == ticket1).await;
        let done = assert_unique_gate_done(&logs, &ticket1);
        assert_eq!(done["finish"], "client_gone");
        assert_eq!(done["client_gone"], true);
        assert_eq!(upstream.a_hits.load(Ordering::SeqCst), 1);
        assert_scheduler_idle(&gate).await;
        assert_all_tickets_unique(&logs);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn m2_pipelined_large_req2_healthy_open_completes_both_requests() {
    let (_upstream, gate, logs) = setup(ModelAMode::Complete, |cfg| {
        cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
    })
    .await;

    let pipe2 = make_large_pipelined_req(gate.addr, "t-m2-ok-2", 24 * 1024);
    let mut sock = open_raw_chat_ext(
        gate.addr,
        MODEL_A,
        "m2-healthy",
        "t-m2-ok-1",
        "keep-alive",
        None,
        &pipe2,
        false,
    )
    .await;
    let resp = read_http_response_all(&mut sock).await;
    assert_eq!(
        resp.matches("HTTP/1.1 200 OK").count(),
        2,
        "expected both pipelined responses 200 OK, got:\n{resp}"
    );
    assert_eq!(resp.matches("data: [DONE]").count(), 2);
    assert!(events(&logs, "gate.client_gone").is_empty());
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-m2-ok-1").await;
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-m2-ok-2").await;
    assert_eq!(
        assert_unique_gate_done(&logs, "t-m2-ok-1")["finish"],
        "completed"
    );
    assert_eq!(
        assert_unique_gate_done(&logs, "t-m2-ok-2")["finish"],
        "completed"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn m2_pipelined_large_req2_rst_cancels_req1() {
    let mut upstream = start_mock_upstream(ModelAMode::SseChunkOnSignalThenHold).await;
    let logs: Logs = Arc::default();
    let sink_logs = Arc::clone(&logs);
    let mut cfg = test_config(format!("http://{}", upstream.addr));
    cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
    cfg.log_sink = Some(Arc::new(move |val| {
        sink_logs.lock().unwrap().push(val.clone());
    }));
    let gate = start_gate(cfg).await;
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
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let pipe2 = make_large_pipelined_req(gate.addr, "t-m2-rst-2", 24 * 1024);
    let mut sock = open_raw_chat_ext(
        gate.addr,
        MODEL_A,
        "m2-rst",
        "t-m2-rst-1",
        "keep-alive",
        None,
        &pipe2,
        false,
    )
    .await;
    assert!(read_http_headers(&mut sock)
        .await
        .starts_with("HTTP/1.1 200 OK"));
    // Push an unread chunk into client recv buffer so dropping triggers a real TCP RST.
    upstream.send_rst_chunk.notify_one();
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(sock);

    assert!(wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await);
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-m2-rst-1").await;
    let done = assert_unique_gate_done(&logs, "t-m2-rst-1");
    assert_eq!(done["finish"], "client_gone");
    assert_eq!(done["client_gone"], true);
    assert_scheduler_idle(&gate).await;
}

#[tokio::test]
async fn m2_shut_wr_half_close_matches_flag_off_and_on_parity() {
    for watch_ms in [0u64, EOF_WATCH_TEST_MS] {
        let mut upstream = start_mock_upstream(ModelAMode::SilentPostSseHeader).await;
        let logs: Logs = Arc::default();
        let sink_logs = Arc::clone(&logs);
        let mut cfg = test_config(format!("http://{}", upstream.addr));
        cfg.eof_watch_ms = watch_ms;
        cfg.log_sink = Some(Arc::new(move |val| {
            sink_logs.lock().unwrap().push(val.clone());
        }));
        let gate = start_gate(cfg).await;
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
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let ticket = format!("t-shutwr-{watch_ms}");
        // Clean request (no trailing byte), half-close write half only (keep read half open).
        let mut sock = open_raw_chat(gate.addr, MODEL_A, "shutwr-client", &ticket).await;
        assert!(read_http_headers(&mut sock)
            .await
            .starts_with("HTTP/1.1 200 OK"));
        let _ = sock.shutdown().await;
        assert!(
            wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await,
            "watch_ms={watch_ms}: clean SHUT_WR parity mismatch"
        );
        let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == ticket).await;
        let done = assert_unique_gate_done(&logs, &ticket);
        assert_eq!(done["finish"], "client_gone");
        assert_eq!(done["client_gone"], true);
        drop(sock);
    }
}

#[tokio::test]
async fn l4_non_streaming_trailing_byte_cancels_and_large_body_completes() {
    // Part 1: non-streaming pre-header trailing-byte cancel.
    let mut upstream = start_mock_upstream(ModelAMode::SilentPreHeader).await;
    let logs: Logs = Arc::default();
    let sink_logs = Arc::clone(&logs);
    let mut cfg = test_config(format!("http://{}", upstream.addr));
    cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
    cfg.log_sink = Some(Arc::new(move |val| {
        sink_logs.lock().unwrap().push(val.clone());
    }));
    let gate = start_gate(cfg).await;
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
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let body = serde_json::json!({
        "model": MODEL_A,
        "stream": false,
        "messages": [{"role": "user", "content": PROMPT_SENTINEL}],
    })
    .to_string();
    let mut req = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Noevia-Client: nonstream-cancel\r\nX-Noevia-Ticket: t-ns-cancel\r\nConnection: close\r\n\r\n{body}",
        gate.addr,
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(b" ");
    let mut sock = TcpStream::connect(gate.addr).await.unwrap();
    sock.set_nodelay(true).unwrap();
    sock.write_all(&req).await.unwrap();
    sock.flush().await.unwrap();
    upstream.req_a_arrived.notified().await;
    close_with_shutdown(sock).await;

    assert!(wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await);
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-ns-cancel").await;
    let cg = wait_for_event(&logs, "gate.client_gone", |e| {
        e["client"] == "nonstream-cancel"
    })
    .await;
    assert_eq!(cg["phase"], "await_headers");
    let done = assert_unique_gate_done(&logs, "t-ns-cancel");
    assert_eq!(done["finish"], "client_gone");
    assert_eq!(done["client_gone"], true);
    assert_scheduler_idle(&gate).await;

    // Part 2: large slow 256 KiB non-streaming JSON response completes intact.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = listener.local_addr().unwrap();
    let big_text = "A".repeat(256 * 1024);
    let big_text_srv = big_text.clone();
    let up_task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let big = big_text_srv.clone();
            tokio::spawn(async move {
                while let Some((method, path, _)) = read_http_request(&mut s).await {
                    let bare = path.split('?').next().unwrap_or(&path);
                    match (method.as_str(), bare) {
                        ("GET", "/health") => {
                            write_json(&mut s, 200, "OK", &serde_json::json!({"status": "ok"}))
                                .await;
                        }
                        ("GET", "/models") => {
                            write_json(
                                &mut s,
                                200,
                                "OK",
                                &serde_json::json!({"data": [{"id": MODEL_A, "status": {"value": "loaded"}}]}),
                            )
                            .await;
                        }
                        ("GET", "/v1/models") => {
                            write_json(
                                &mut s,
                                200,
                                "OK",
                                &serde_json::json!({"object": "list", "data": [{"id": MODEL_A, "object": "model"}]}),
                            )
                            .await;
                        }
                        ("POST", "/v1/chat/completions") => {
                            let payload = serde_json::json!({
                                "id": "cmpl-big",
                                "object": "chat.completion",
                                "choices": [{"message": {"role": "assistant", "content": big}}],
                            });
                            let bytes = serde_json::to_vec(&payload).unwrap();
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = s.write_all(head.as_bytes()).await;
                            // Drip in 4 chunks across several watcher intervals.
                            let step = bytes.len() / 4 + 1;
                            for chunk in bytes.chunks(step) {
                                let _ = s.write_all(chunk).await;
                                let _ = s.flush().await;
                                tokio::time::sleep(Duration::from_millis(70)).await;
                            }
                            return;
                        }
                        _ => {
                            write_json(&mut s, 404, "Not Found", &serde_json::json!({})).await;
                        }
                    }
                }
            });
        }
    });

    let logs2: Logs = Arc::default();
    let sink2 = Arc::clone(&logs2);
    let mut cfg2 = test_config(format!("http://{up_addr}"));
    cfg2.eof_watch_ms = EOF_WATCH_TEST_MS;
    cfg2.log_sink = Some(Arc::new(move |val| {
        sink2.lock().unwrap().push(val.clone());
    }));
    let gate2 = start_gate(cfg2).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if client()
            .get(gate2.url("/v1/models"))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let r = client()
        .post(gate2.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "nonstream-big")
        .header("x-noevia-ticket", "t-ns-big")
        .body(
            serde_json::json!({
                "model": MODEL_A,
                "stream": false,
                "messages": [{"role": "user", "content": "hi"}],
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let json: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    assert_eq!(
        json["choices"][0]["message"]["content"].as_str(),
        Some(big_text.as_str())
    );
    let _ = wait_for_event(&logs2, "gate.done", |e| e["ticket"] == "t-ns-big").await;
    assert_eq!(
        assert_unique_gate_done(&logs2, "t-ns-big")["finish"],
        "completed"
    );
    assert!(events(&logs2, "gate.client_gone").is_empty());
    up_task.abort();
}

#[tokio::test]
async fn l4_proxy_relay_cancels_trailing_byte_and_preserves_keep_alive() {
    let mut upstream = start_mock_upstream(ModelAMode::SilentPostSseHeader).await;
    let logs: Logs = Arc::default();
    let sink_logs = Arc::clone(&logs);
    let mut cfg = test_config(format!("http://{}", upstream.addr));
    cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
    cfg.log_sink = Some(Arc::new(move |val| {
        sink_logs.lock().unwrap().push(val.clone());
    }));
    let gate = start_gate(cfg).await;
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
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Bidirectional TCP relay modeling docker-proxy CloseWrite FIN forwarding.
    let relay_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_addr = relay_listener.local_addr().unwrap();
    let gate_addr = gate.addr;
    let relay_task = tokio::spawn(async move {
        loop {
            let Ok((mut downstream, _)) = relay_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let Ok(mut upstream_sock) = TcpStream::connect(gate_addr).await else {
                    return;
                };
                let _ = downstream.set_nodelay(true);
                let _ = upstream_sock.set_nodelay(true);
                let (mut dr, mut dw) = downstream.split();
                let (mut ur, mut uw) = upstream_sock.split();
                let c2s = async {
                    let _ = tokio::io::copy(&mut dr, &mut uw).await;
                    let _ = uw.shutdown().await;
                };
                let s2c = async {
                    let _ = tokio::io::copy(&mut ur, &mut dw).await;
                    let _ = dw.shutdown().await;
                };
                tokio::join!(c2s, s2c);
            });
        }
    });

    // Case 1: trailing-byte silent SSE through relay cancels promptly.
    let mut sock = open_raw_chat_ext(
        relay_addr,
        MODEL_A,
        "relay-cancel",
        "t-relay-cancel",
        "close",
        None,
        b" ",
        false,
    )
    .await;
    assert!(read_http_headers(&mut sock)
        .await
        .starts_with("HTTP/1.1 200 OK"));
    close_with_shutdown(sock).await;
    assert!(wait_for_upstream_eof(&mut upstream.a_eof_rx, Duration::from_secs(2)).await);
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-relay-cancel").await;
    let done = assert_unique_gate_done(&logs, "t-relay-cancel");
    assert_eq!(done["finish"], "client_gone");
    assert_eq!(done["client_gone"], true);

    // Case 2: healthy idle keep-alive reuse across relay succeeds with zero false cancels.
    let mut ka = TcpStream::connect(relay_addr).await.unwrap();
    ka.set_nodelay(true).unwrap();
    let get_req = format!(
        "GET /gate/v1/health HTTP/1.1\r\nHost: {relay_addr}\r\nConnection: keep-alive\r\n\r\n"
    );
    ka.write_all(get_req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n1 = tokio::time::timeout(Duration::from_secs(2), ka.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let r1 = String::from_utf8_lossy(&buf[..n1]);
    assert!(r1.starts_with("HTTP/1.1 200 OK"), "first health={r1}");
    assert!(r1.contains("\"ok\":true"), "first health body={r1}");
    tokio::time::sleep(Duration::from_millis(160)).await;
    ka.write_all(get_req.as_bytes()).await.unwrap();
    let n2 = tokio::time::timeout(Duration::from_secs(2), ka.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let r2 = String::from_utf8_lossy(&buf[..n2]);
    assert!(r2.starts_with("HTTP/1.1 200 OK"), "reused health={r2}");
    assert!(r2.contains("\"ok\":true"), "reused health body={r2}");
    drop(ka);

    relay_task.abort();
}

#[tokio::test]
async fn l4_dual_slot_affinity_cancels_one_lane_without_disturbing_other() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = listener.local_addr().unwrap();
    let (user_eof_tx, mut user_eof_rx) = watch::channel(false);
    let (hermes_eof_tx, mut hermes_eof_rx) = watch::channel(false);
    let user_release = Arc::new(Notify::new());
    let hermes_release = Arc::new(Notify::new());
    type SlotLog = Arc<Mutex<Vec<(String, Option<i64>)>>>;
    let seen_slots: SlotLog = Arc::default();
    let user_release_srv = Arc::clone(&user_release);
    let hermes_release_srv = Arc::clone(&hermes_release);
    let seen_slots_srv = Arc::clone(&seen_slots);
    let user_hit = Arc::new(AtomicUsize::new(0));
    let hermes_hit = Arc::new(AtomicUsize::new(0));
    let props_hits = Arc::new(AtomicUsize::new(0));
    let user_hit_srv = Arc::clone(&user_hit);
    let hermes_hit_srv = Arc::clone(&hermes_hit);
    let props_hits_srv = Arc::clone(&props_hits);

    let up_task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let user_eof_tx = user_eof_tx.clone();
            let hermes_eof_tx = hermes_eof_tx.clone();
            let user_release = Arc::clone(&user_release_srv);
            let hermes_release = Arc::clone(&hermes_release_srv);
            let seen_slots = Arc::clone(&seen_slots_srv);
            let user_hit = Arc::clone(&user_hit_srv);
            let hermes_hit = Arc::clone(&hermes_hit_srv);
            let props_hits = Arc::clone(&props_hits_srv);
            tokio::spawn(async move {
                while let Some((method, path, body)) = read_http_request(&mut s).await {
                    let bare = path.split('?').next().unwrap_or(&path);
                    match (method.as_str(), bare) {
                        ("GET", "/health") => {
                            write_json(&mut s, 200, "OK", &serde_json::json!({"status": "ok"}))
                                .await;
                        }
                        ("GET", "/models") => {
                            write_json(
                                &mut s,
                                200,
                                "OK",
                                &serde_json::json!({"data": [{"id": MODEL_A, "status": {"value": "loaded"}}]}),
                            )
                            .await;
                        }
                        ("GET", "/props") => {
                            props_hits.fetch_add(1, Ordering::SeqCst);
                            write_json(&mut s, 200, "OK", &serde_json::json!({"total_slots": 2}))
                                .await;
                        }
                        ("GET", "/v1/models") => {
                            write_json(
                                &mut s,
                                200,
                                "OK",
                                &serde_json::json!({"object": "list", "data": [{"id": MODEL_A, "object": "model"}]}),
                            )
                            .await;
                        }
                        ("POST", "/v1/chat/completions") => {
                            let val: Value = serde_json::from_str(&body).unwrap_or_default();
                            let id_slot = val.get("id_slot").and_then(Value::as_i64);
                            let content = val["messages"][0]["content"]
                                .as_str()
                                .unwrap_or("")
                                .to_owned();
                            seen_slots.lock().unwrap().push((content.clone(), id_slot));
                            let _ = s
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                                .await;
                            let _ = write_sse_chunk(
                                &mut s,
                                b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                            )
                            .await;
                            if content == "user-1" || content == "user-3" {
                                user_hit.fetch_add(1, Ordering::SeqCst);
                                tokio::select! {
                                    () = drain_until_eof(&mut s, &user_eof_tx) => {}
                                    () = user_release.notified() => {
                                        let _ = write_sse_chunk(&mut s, b"data: [DONE]\n\n").await;
                                        let _ = s.write_all(b"0\r\n\r\n").await;
                                        let _ = s.flush().await;
                                    }
                                }
                            } else if content == "hermes-1" || content == "hermes-2" {
                                hermes_hit.fetch_add(1, Ordering::SeqCst);
                                tokio::select! {
                                    () = drain_until_eof(&mut s, &hermes_eof_tx) => {}
                                    () = hermes_release.notified() => {
                                        let _ = write_sse_chunk(&mut s, b"data: [DONE]\n\n").await;
                                        let _ = s.write_all(b"0\r\n\r\n").await;
                                        let _ = s.flush().await;
                                    }
                                }
                            } else {
                                let _ = write_sse_chunk(&mut s, b"data: [DONE]\n\n").await;
                                let _ = s.write_all(b"0\r\n\r\n").await;
                                let _ = s.flush().await;
                            }
                            return;
                        }
                        _ => {
                            write_json(&mut s, 404, "Not Found", &serde_json::json!({})).await;
                        }
                    }
                }
            });
        }
    });

    let logs: Logs = Arc::default();
    let sink_logs = Arc::clone(&logs);
    let mut cfg = test_config(format!("http://{up_addr}"));
    cfg.user_token = Some(USER_SECRET.into());
    cfg.hermes_agent_token = Some("synthetic-hermes-token-01".into());
    cfg.policy.slots = 2;
    cfg.lane_slot_affinity = true;
    cfg.policy.reserve_user_slot = true;
    cfg.log_cache_stats = true;
    cfg.admission.owner_hold_ms = 0;
    cfg.eof_watch_ms = EOF_WATCH_TEST_MS;
    cfg.log_sink = Some(Arc::new(move |val| {
        sink_logs.lock().unwrap().push(val.clone());
    }));
    let gate = start_gate(cfg).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if client()
            .get(gate.url("/v1/models"))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
            && props_hits.load(Ordering::SeqCst) >= 1
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Let the gate finish storing total_slots=2 from the /props response.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let send_raw = |class_hdr: &'static str,
                    token: &'static str,
                    ticket: &'static str,
                    marker: &'static str,
                    trailing: &'static [u8]| {
        let addr = gate.addr;
        async move {
            let body = serde_json::json!({
                "model": MODEL_A,
                "stream": true,
                "messages": [{"role": "user", "content": marker}],
            })
            .to_string();
            let mut req = format!(
                "POST /v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Noevia-Class: {class_hdr}\r\nX-Noevia-Class-Token: {token}\r\nX-Noevia-Client: {marker}\r\nX-Noevia-Ticket: {ticket}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes();
            req.extend_from_slice(trailing);
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.set_nodelay(true).unwrap();
            s.write_all(&req).await.unwrap();
            s.flush().await.unwrap();
            let head = read_http_headers(&mut s).await;
            assert!(head.starts_with("HTTP/1.1 200 OK"));
            (s, head)
        }
    };

    // Scenario A: with reserve_user_slot=true on 2 slots, hermes-agent (cap=1, slot 1) runs
    // first and user (cap=2, slot 0) is admitted concurrently. User cancels with trailing byte
    // while hermes-agent completes cleanly on slot 1.
    let (mut s_hermes, h1_head) = send_raw(
        "agent",
        "synthetic-hermes-token-01",
        "t-aff-h1",
        "hermes-1",
        b"",
    )
    .await;
    let (s_user, _) = send_raw("user", USER_SECRET, "t-aff-u1", "user-1", b" ").await;
    close_with_shutdown(s_user).await;
    assert!(wait_for_upstream_eof(&mut user_eof_rx, Duration::from_secs(2)).await);
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-aff-u1").await;
    let done_u1 = assert_unique_gate_done(&logs, "t-aff-u1");
    assert_eq!(done_u1["finish"], "client_gone");
    assert_eq!(done_u1["slot_requested"], 0);

    hermes_release.notify_one();
    let h1_body = format!("{h1_head}{}", read_http_response_all(&mut s_hermes).await);
    assert!(h1_body.contains("data: [DONE]"));
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-aff-h1").await;
    let done_h1 = assert_unique_gate_done(&logs, "t-aff-h1");
    assert_eq!(done_h1["finish"], "completed");
    assert_eq!(done_h1["slot_requested"], 1);

    // Follow-up user request must cleanly acquire slot 0 again.
    let (mut s_user_next, u2_head) = send_raw("user", USER_SECRET, "t-aff-u2", "user-2", b"").await;
    let u2_body = format!(
        "{u2_head}{}",
        read_http_response_all(&mut s_user_next).await
    );
    assert!(u2_body.contains("data: [DONE]"));
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-aff-u2").await;
    assert_eq!(
        assert_unique_gate_done(&logs, "t-aff-u2")["slot_requested"],
        0
    );

    // Scenario B (mirror): hermes-agent (slot 1) cancels with trailing byte while user (slot 0) completes.
    let (s_hermes_b, _) = send_raw(
        "agent",
        "synthetic-hermes-token-01",
        "t-aff-h2",
        "hermes-2",
        b" ",
    )
    .await;
    let (mut s_user_b, u3_head) = send_raw("user", USER_SECRET, "t-aff-u3", "user-3", b"").await;
    close_with_shutdown(s_hermes_b).await;
    assert!(wait_for_upstream_eof(&mut hermes_eof_rx, Duration::from_secs(2)).await);
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-aff-h2").await;
    let done_h2 = assert_unique_gate_done(&logs, "t-aff-h2");
    assert_eq!(done_h2["finish"], "client_gone");
    assert_eq!(done_h2["slot_requested"], 1);

    user_release.notify_one();
    let u3_body = format!("{u3_head}{}", read_http_response_all(&mut s_user_b).await);
    assert!(u3_body.contains("data: [DONE]"));
    let _ = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-aff-u3").await;
    let done_u3 = assert_unique_gate_done(&logs, "t-aff-u3");
    assert_eq!(done_u3["finish"], "completed");
    assert_eq!(done_u3["slot_requested"], 0);

    let recorded = seen_slots.lock().unwrap().clone();
    assert!(recorded.contains(&("user-1".to_owned(), Some(0))));
    assert!(recorded.contains(&("hermes-1".to_owned(), Some(1))));
    assert!(recorded.contains(&("user-2".to_owned(), Some(0))));
    assert!(recorded.contains(&("hermes-2".to_owned(), Some(1))));
    assert!(recorded.contains(&("user-3".to_owned(), Some(0))));
    assert_all_tickets_unique(&logs);
    up_task.abort();
}
