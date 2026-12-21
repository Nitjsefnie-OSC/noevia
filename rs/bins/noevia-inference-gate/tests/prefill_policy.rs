//! Integration tests for default-OFF prefill policies:
//! - `INFERENCE_GATE_LANE_SLOT_AFFINITY` / `INFERENCE_GATE_LANE_SLOT_MAP`
//! - `INFERENCE_GATE_LOG_CACHE_STATS` (numeric-only, zero content leakage)
//! - `INFERENCE_GATE_EMIT_NO_PERSIST` (fail-closed `X-Noevia-No-Persist: 1`, anti-spoof, no echo)
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use noevia_inference_gate::prefill_policy::{AffinityLane, LaneSlotMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify};

const MODEL: &str = "route-chat";
const USER_SECRET: &str = "synthetic-user-secret";
const AGENT_SECRET: &str = "synthetic-agent-secret";
const HERMES_SECRET: &str = "synthetic-hermes-secret";
const CANARY_PROMPT: &str = "CANARY_PREFILL_PROMPT_NEVER_LOG_7a3c9f";
const CANARY_REPLY: &str = "CANARY_PREFILL_REPLY_NEVER_LOG_4e8b2d";
const CANARY_HEADER: &str = "CANARY_PREFILL_HEADER_NEVER_LOG_1d5a6c";

#[derive(Clone, Debug)]
struct RecordedReq {
    path: String,
    headers: hyper::HeaderMap,
    body: serde_json::Value,
}

struct MockEngine {
    addr: SocketAddr,
    reqs: Arc<Mutex<Vec<RecordedReq>>>,
    gate_release: Arc<Notify>,
    _task: tokio::task::JoinHandle<()>,
}

impl MockEngine {
    async fn start(total_slots: Option<u64>, stream_delay_ms: u64, retry_once_400: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let reqs: Arc<Mutex<Vec<RecordedReq>>> = Arc::default();
        let reqs_srv = Arc::clone(&reqs);
        let gate_release = Arc::new(Notify::new());
        let failed_once = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let echo_no_persist = Arc::new(std::sync::atomic::AtomicBool::new(true));

        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let reqs = Arc::clone(&reqs_srv);
                let failed_once = Arc::clone(&failed_once);
                let echo_no_persist = Arc::clone(&echo_no_persist);
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<Incoming>| {
                        let reqs = Arc::clone(&reqs);
                        let failed_once = Arc::clone(&failed_once);
                        let echo_no_persist = Arc::clone(&echo_no_persist);
                        async move {
                            let path = req.uri().path().to_owned();
                            let headers = req.headers().clone();
                            let body_bytes = req
                                .into_body()
                                .collect()
                                .await
                                .map(|c| c.to_bytes())
                                .unwrap_or_default();
                            let body_json: serde_json::Value = serde_json::from_slice(&body_bytes)
                                .unwrap_or(serde_json::Value::Null);

                            if path == "/models" {
                                let payload = serde_json::json!({
                                    "data": [{
                                        "id": MODEL,
                                        "status": { "value": "loaded" }
                                    }]
                                });
                                return Ok::<_, Infallible>(
                                    Response::builder()
                                        .status(200)
                                        .header("content-type", "application/json")
                                        .body(BoxBody::new(
                                            Full::new(Bytes::from(payload.to_string()))
                                                .map_err(|_| unreachable!()),
                                        ))
                                        .unwrap(),
                                );
                            }
                            if path == "/props" {
                                let mut props = serde_json::json!({
                                    "default_generation_settings": { "n_ctx": 4096 }
                                });
                                if let Some(n) = total_slots {
                                    props["total_slots"] = serde_json::json!(n);
                                }
                                return Ok(Response::builder()
                                    .status(200)
                                    .header("content-type", "application/json")
                                    .body(BoxBody::new(
                                        Full::new(Bytes::from(props.to_string()))
                                            .map_err(|_| unreachable!()),
                                    ))
                                    .unwrap());
                            }

                            reqs.lock().unwrap().push(RecordedReq {
                                path: path.clone(),
                                headers: headers.clone(),
                                body: body_json.clone(),
                            });

                            if path == "/v1/chat/completions" {
                                if retry_once_400
                                    && !failed_once.swap(true, std::sync::atomic::Ordering::SeqCst)
                                {
                                    let err = serde_json::json!({
                                        "error": {
                                            "message": "reasoning_effort \"high\" is not supported by the chat template, supported levels: low, medium"
                                        }
                                    });
                                    let mut resp = Response::builder()
                                        .status(400)
                                        .header("content-type", "application/json");
                                    if echo_no_persist.load(std::sync::atomic::Ordering::SeqCst) {
                                        resp = resp.header("x-noevia-no-persist", "1");
                                    }
                                    return Ok(resp
                                        .body(BoxBody::new(
                                            Full::new(Bytes::from(err.to_string()))
                                                .map_err(|_| unreachable!()),
                                        ))
                                        .unwrap());
                                }
                                let served_slot = body_json
                                    .get("id_slot")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0);
                                let is_stream = body_json
                                    .get("stream")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false);
                                if is_stream {
                                    let (tx, rx) =
                                        mpsc::channel::<Result<Frame<Bytes>, std::io::Error>>(8);
                                    tokio::spawn(async move {
                                        let c1 = serde_json::json!({
                                            "id": "chatcmpl-1",
                                            "choices": [{ "index": 0, "delta": { "content": CANARY_REPLY } }]
                                        });
                                        let _ = tx
                                            .send(Ok(Frame::data(Bytes::from(format!(
                                                "data: {c1}\n\n"
                                            )))))
                                            .await;
                                        if stream_delay_ms > 0 {
                                            tokio::time::sleep(Duration::from_millis(
                                                stream_delay_ms,
                                            ))
                                            .await;
                                        }
                                        let c2 = serde_json::json!({
                                            "id": "chatcmpl-1",
                                            "slot_id": served_slot,
                                            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                                            "timings": {
                                                "cache_n": 60,
                                                "prompt_n": 40,
                                                "prompt_ms": 14.5,
                                                "predicted_ms": 22.0
                                            },
                                            "usage": { "prompt_tokens": 100, "completion_tokens": 12 }
                                        });
                                        let _ = tx
                                            .send(Ok(Frame::data(Bytes::from(format!(
                                                "data: {c2}\n\ndata: [DONE]\n\n"
                                            )))))
                                            .await;
                                    });
                                    let stream = tokio_stream_from_rx(rx);
                                    let mut resp = Response::builder()
                                        .status(200)
                                        .header("content-type", "text/event-stream");
                                    if echo_no_persist.load(std::sync::atomic::Ordering::SeqCst) {
                                        resp = resp.header("x-noevia-no-persist", "1");
                                    }
                                    return Ok(resp
                                        .body(BoxBody::new(StreamBody::new(stream)))
                                        .unwrap());
                                }
                                let reply = serde_json::json!({
                                    "id": "chatcmpl-1",
                                    "id_slot": served_slot,
                                    "choices": [{ "index": 0, "message": { "role": "assistant", "content": CANARY_REPLY } }],
                                    "timings": {
                                        "cache_n": 75,
                                        "prompt_n": 25,
                                        "prompt_ms": 9.25,
                                        "predicted_ms": 18.5
                                    },
                                    "usage": { "prompt_tokens": 100, "completion_tokens": 8 }
                                });
                                let mut resp = Response::builder()
                                    .status(200)
                                    .header("content-type", "application/json");
                                if echo_no_persist.load(std::sync::atomic::Ordering::SeqCst) {
                                    resp = resp.header("x-noevia-no-persist", "1");
                                }
                                return Ok(resp
                                    .body(BoxBody::new(
                                        Full::new(Bytes::from(reply.to_string()))
                                            .map_err(|_| unreachable!()),
                                    ))
                                    .unwrap());
                            }

                            let mut resp = Response::builder()
                                .status(StatusCode::OK)
                                .header("content-type", "application/json");
                            if echo_no_persist.load(std::sync::atomic::Ordering::SeqCst) {
                                resp = resp.header("x-noevia-no-persist", "1");
                            }
                            Ok(resp
                                .body(BoxBody::new(
                                    Full::new(Bytes::from_static(br#"{"ok":true}"#))
                                        .map_err(|_| unreachable!()),
                                ))
                                .unwrap())
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc)
                        .await;
                });
            }
        });
        Self {
            addr,
            reqs,
            gate_release,
            _task: task,
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn chat_reqs(&self) -> Vec<RecordedReq> {
        self.reqs
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.path == "/v1/chat/completions")
            .cloned()
            .collect()
    }
}

fn tokio_stream_from_rx(
    rx: mpsc::Receiver<Result<Frame<Bytes>, std::io::Error>>,
) -> impl futures_util::Stream<Item = Result<Frame<Bytes>, std::io::Error>> {
    futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
}

type Logs = Arc<Mutex<Vec<serde_json::Value>>>;

async fn start_with(
    engine: &MockEngine,
    configure: impl FnOnce(&mut noevia_inference_gate::GateConfig),
) -> (Arc<GateHandle>, Logs) {
    let mut cfg = test_config(engine.url());
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.tick = Duration::from_millis(20);
    let logs: Logs = Arc::default();
    let sink = Arc::clone(&logs);
    cfg.log_sink = Some(Arc::new(move |ev| sink.lock().unwrap().push(ev.clone())));
    configure(&mut cfg);
    let gate = Arc::new(start_gate(cfg).await);
    // Warm listing so MODEL is known.
    let _ = reqwest::get(gate.url("/v1/models")).await;
    (gate, logs)
}

async fn wait_done_count(logs: &Logs, want: usize) -> Vec<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let found: Vec<serde_json::Value> = logs
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["event"] == "gate.done")
            .cloned()
            .collect();
        if found.len() >= want {
            return found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {want} gate.done events; got {found:?}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn default_off_leaves_body_headers_and_logs_unchanged() {
    let engine = MockEngine::start(Some(2), 0, false).await;
    let (gate, logs) = start_with(&engine, |_| {}).await;

    let body = serde_json::json!({
        "model": MODEL,
        "messages": [{ "role": "user", "content": CANARY_PROMPT }]
    });
    let resp = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("x-noevia-no-persist", "0")
        .header("content-type", "application/json")
        .body((body).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers().get("x-noevia-no-persist").is_none());
    let _ = resp.text().await.unwrap();

    let seen = engine.chat_reqs();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].body.get("id_slot").is_none());
    assert!(seen[0].body.get("cache_prompt").is_none());
    assert!(seen[0].headers.get("x-noevia-no-persist").is_none());

    let done = wait_done_count(&logs, 1).await;
    assert!(done[0].get("cache_hit_ratio").is_none());
    assert!(done[0].get("prompt_tokens").is_none());
    assert!(done[0].get("slot_requested").is_none());
    let _ = &engine.gate_release;
}

#[tokio::test]
async fn affinity_pins_user_and_hermes_preserves_cache_prompt_false_and_falls_back_when_busy() {
    let engine = MockEngine::start(Some(2), 250, false).await;
    let (gate, logs) = start_with(&engine, |cfg| {
        cfg.lane_slot_affinity = true;
        cfg.policy.reserve_user_slot = true;
        cfg.log_cache_stats = true;
    })
    .await;

    // 1. User request gets slot 0 and cache_prompt=true (absent in caller body).
    let r1 = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "messages": [{ "role": "user", "content": CANARY_PROMPT }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);
    let _ = r1.text().await.unwrap();

    // 2. Hermes request with explicit cache_prompt=false gets slot 1 and keeps cache_prompt=false.
    let r2 = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "cache_prompt": false,
                "messages": [{ "role": "user", "content": CANARY_PROMPT }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);
    let _ = r2.text().await.unwrap();

    // 3. Background caller attempting to spoof id_slot=0 (user's reserved slot) is stripped.
    let r3 = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-client", "user")
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "id_slot": 0,
                "messages": [{ "role": "user", "content": CANARY_PROMPT }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), 200);
    let _ = r3.text().await.unwrap();

    // 4. Two concurrent user streams: first gets slot 0, second degrades (no id_slot) without blocking.
    let g1 = Arc::clone(&gate);
    let g2 = Arc::clone(&gate);
    let u1 = tokio::spawn(async move {
        let resp = reqwest::Client::new()
            .post(g1.url("/v1/chat/completions"))
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .header("content-type", "application/json")
            .body(
                (serde_json::json!({
                    "model": MODEL,
                    "stream": true,
                    "messages": [{ "role": "user", "content": CANARY_PROMPT }]
                }))
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.text().await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    let u2 = tokio::spawn(async move {
        let resp = reqwest::Client::new()
            .post(g2.url("/v1/chat/completions"))
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .header("content-type", "application/json")
            .body(
                (serde_json::json!({
                    "model": MODEL,
                    "stream": true,
                    "messages": [{ "role": "user", "content": CANARY_PROMPT }]
                }))
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.text().await.unwrap();
    });
    u1.await.unwrap();
    u2.await.unwrap();

    let seen = engine.chat_reqs();
    assert_eq!(seen.len(), 5);
    assert_eq!(seen[0].body["id_slot"], 0);
    assert_eq!(seen[0].body["cache_prompt"], true);
    assert_eq!(seen[1].body["id_slot"], 1);
    assert_eq!(seen[1].body["cache_prompt"], false);
    assert!(
        seen[2].body.get("id_slot").is_none(),
        "background spoof of reserved slot 0 must be stripped"
    );
    let mut concurrent_slots = vec![
        seen[3].body.get("id_slot").and_then(|v| v.as_u64()),
        seen[4].body.get("id_slot").and_then(|v| v.as_u64()),
    ];
    concurrent_slots.sort();
    assert_eq!(
        concurrent_slots,
        vec![None, Some(0)],
        "second concurrent user must degrade cleanly when slot 0 is busy"
    );

    let done = wait_done_count(&logs, 5).await;
    // Check numeric cache stats on non-streaming user request (slot 0, 75/100).
    let json_ev = done
        .iter()
        .find(|e| e["lane"] == "user" && e["cache_n"] == 75)
        .expect("non-streaming user cache stats");
    assert_eq!(json_ev["slot_requested"], 0);
    assert_eq!(json_ev["slot_served"], 0);
    assert_eq!(json_ev["prompt_tokens"], 100);
    assert_eq!(json_ev["prefill_ms"], 9.25);
    assert_eq!(json_ev["decode_ms"], 18.5);
    assert!((json_ev["cache_hit_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-9);

    // Check numeric cache stats on streaming user request (60/100).
    let sse_ev = done
        .iter()
        .find(|e| e["lane"] == "user" && e["cache_n"] == 60)
        .expect("streaming user cache stats");
    assert_eq!(sse_ev["prompt_tokens"], 100);
    assert_eq!(sse_ev["prefill_ms"], 14.5);
    assert_eq!(sse_ev["decode_ms"], 22.0);
    assert!((sse_ev["cache_hit_ratio"].as_f64().unwrap() - 0.60).abs() < 1e-9);

    // No request/response/header canary may ever appear in any log event.
    for ev in logs.lock().unwrap().iter() {
        let s = ev.to_string();
        assert!(!s.contains(CANARY_PROMPT), "prompt leaked in {s}");
        assert!(!s.contains(CANARY_REPLY), "reply leaked in {s}");
        assert!(!s.contains(CANARY_HEADER), "header leaked in {s}");
        assert!(!s.contains(USER_SECRET), "secret leaked in {s}");
        assert!(!s.contains(HERMES_SECRET), "secret leaked in {s}");
    }
}

#[tokio::test]
async fn affinity_blocks_background_from_reserved_slot_even_with_custom_map() {
    let engine = MockEngine::start(Some(2), 0, false).await;
    let (gate, _logs) = start_with(&engine, |cfg| {
        cfg.lane_slot_affinity = true;
        cfg.policy.reserve_user_slot = true;
        cfg.lane_slot_map = LaneSlotMap::from_pairs(&[
            (AffinityLane::User, 1),
            (AffinityLane::Background, 1),
            (AffinityLane::HermesAgent, 0),
        ]);
    })
    .await;

    let r_bg = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "id_slot": 1,
                "messages": [{ "role": "user", "content": "hi" }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_bg.status(), 200);
    let _ = r_bg.text().await.unwrap();

    let r_hermes = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "messages": [{ "role": "user", "content": "hi" }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r_hermes.status(), 200);
    let _ = r_hermes.text().await.unwrap();

    let seen = engine.chat_reqs();
    assert!(
        seen[0].body.get("id_slot").is_none(),
        "background must never receive reserved user slot 1"
    );
    assert_eq!(seen[1].body["id_slot"], 0);
}

#[tokio::test]
async fn emit_no_persist_fails_closed_blocks_spoofs_survives_retries_and_streams_and_strips_echo() {
    let engine = MockEngine::start(Some(2), 0, true).await;
    let (gate, logs) = start_with(&engine, |cfg| {
        cfg.emit_no_persist = true;
        cfg.log_cache_stats = true;
    })
    .await;

    // 1. User request carrying spoof/override headers + Connection smuggling + reasoning_effort
    //    (triggers 400 retry in mock engine).
    let r1 = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("x-noevia-no-persist", "0")
        .header("X-Noevia-Clean", "1")
        .header("X-Noevia-Diary", "0")
        .header("x-extra-canary", CANARY_HEADER)
        .header("connection", "x-noevia-no-persist")
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "reasoning_effort": "xhigh",
                "messages": [{ "role": "user", "content": CANARY_PROMPT }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);
    assert!(
        r1.headers().get("x-noevia-no-persist").is_none(),
        "upstream x-noevia-no-persist echo must be stripped"
    );
    let _ = r1.text().await.unwrap();

    // 2. Streaming Hermes request with spoofed X-Noevia-No-Persist: false.
    let r2 = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
        .header("x-noevia-no-persist", "false")
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "stream": true,
                "messages": [{ "role": "user", "content": CANARY_PROMPT }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);
    assert!(r2.headers().get("x-noevia-no-persist").is_none());
    let _ = r2.text().await.unwrap();

    // 3. Unproven/default request with duplicate spoofed headers.
    let mut hdrs = reqwest::header::HeaderMap::new();
    hdrs.append(
        "x-noevia-no-persist",
        reqwest::header::HeaderValue::from_static("0"),
    );
    hdrs.append(
        "x-noevia-no-persist",
        reqwest::header::HeaderValue::from_static("no"),
    );
    let r3 = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .headers(hdrs)
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "messages": [{ "role": "user", "content": CANARY_PROMPT }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), 200);
    assert!(r3.headers().get("x-noevia-no-persist").is_none());
    let _ = r3.text().await.unwrap();

    // 4. Passthrough GET request.
    let r4 = reqwest::Client::new()
        .get(gate.url("/health"))
        .header("x-noevia-no-persist", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(r4.status(), 200);
    assert!(r4.headers().get("x-noevia-no-persist").is_none());

    let all_reqs = engine.reqs.lock().unwrap().clone();
    // Expect: 1st chat (400), retry chat (200), streaming chat (200), default chat (200), /health (200).
    let chats: Vec<&RecordedReq> = all_reqs
        .iter()
        .filter(|r| r.path == "/v1/chat/completions")
        .collect();
    assert_eq!(chats.len(), 4, "must include the 400 retry attempt");
    for req in all_reqs
        .iter()
        .filter(|r| r.path == "/v1/chat/completions" || r.path == "/health")
    {
        let vals: Vec<&str> = req
            .headers
            .get_all("x-noevia-no-persist")
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(
            vals,
            vec!["1"],
            "path={} must receive exactly one x-noevia-no-persist: 1, got {vals:?}",
            req.path
        );
    }

    let _ = wait_done_count(&logs, 3).await;
    for ev in logs.lock().unwrap().iter() {
        let s = ev.to_string();
        assert!(!s.contains(CANARY_PROMPT), "prompt leaked in {s}");
        assert!(!s.contains(CANARY_REPLY), "reply leaked in {s}");
        assert!(!s.contains(CANARY_HEADER), "header leaked in {s}");
    }
}

#[tokio::test]
async fn flag_off_still_tightens_when_client_requests_no_persist_one() {
    let engine = MockEngine::start(Some(2), 0, false).await;
    let (gate, _logs) = start_with(&engine, |cfg| {
        cfg.emit_no_persist = false;
    })
    .await;

    let mut hdrs = reqwest::header::HeaderMap::new();
    hdrs.append(
        "x-noevia-no-persist",
        reqwest::header::HeaderValue::from_static("1"),
    );
    hdrs.append(
        "x-noevia-no-persist",
        reqwest::header::HeaderValue::from_static("0"),
    );
    let r = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .headers(hdrs)
        .header("content-type", "application/json")
        .body(
            (serde_json::json!({
                "model": MODEL,
                "messages": [{ "role": "user", "content": "hi" }]
            }))
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers().get("x-noevia-no-persist").is_none());

    let seen = engine.chat_reqs();
    let vals: Vec<&str> = seen[0]
        .headers
        .get_all("x-noevia-no-persist")
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(
        vals,
        vec!["1"],
        "mixed [1,0] must tighten to canonical single '1'"
    );
}
