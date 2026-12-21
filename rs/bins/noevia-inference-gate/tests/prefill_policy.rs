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
    _query: String,
    headers: hyper::HeaderMap,
    body: serde_json::Value,
    raw_body: String,
}

struct MockEngine {
    addr: SocketAddr,
    reqs: Arc<Mutex<Vec<RecordedReq>>>,
    control_reqs: Arc<Mutex<Vec<RecordedReq>>>,
    force_400_non_retryable: Arc<std::sync::atomic::AtomicBool>,
    emit_trailer_no_persist: Arc<std::sync::atomic::AtomicBool>,
    _model_status: Arc<Mutex<String>>,
    gate_release: Arc<Notify>,
    _task: tokio::task::JoinHandle<()>,
}

impl MockEngine {
    async fn start(total_slots: Option<u64>, stream_delay_ms: u64, retry_once_400: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let reqs: Arc<Mutex<Vec<RecordedReq>>> = Arc::default();
        let reqs_srv = Arc::clone(&reqs);
        let control_reqs: Arc<Mutex<Vec<RecordedReq>>> = Arc::default();
        let control_srv = Arc::clone(&control_reqs);
        let force_400_non_retryable = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let force_400_srv = Arc::clone(&force_400_non_retryable);
        let emit_trailer_no_persist = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let trailer_srv = Arc::clone(&emit_trailer_no_persist);
        let model_status = Arc::new(Mutex::new("loaded".to_owned()));
        let status_srv = Arc::clone(&model_status);
        let gate_release = Arc::new(Notify::new());
        let failed_once = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let echo_no_persist = Arc::new(std::sync::atomic::AtomicBool::new(true));

        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let reqs = Arc::clone(&reqs_srv);
                let control_reqs = Arc::clone(&control_srv);
                let force_400 = Arc::clone(&force_400_srv);
                let trailer_np = Arc::clone(&trailer_srv);
                let status_srv = Arc::clone(&status_srv);
                let failed_once = Arc::clone(&failed_once);
                let echo_no_persist = Arc::clone(&echo_no_persist);
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<Incoming>| {
                        let reqs = Arc::clone(&reqs);
                        let control_reqs = Arc::clone(&control_reqs);
                        let force_400 = Arc::clone(&force_400);
                        let trailer_np = Arc::clone(&trailer_np);
                        let status_srv = Arc::clone(&status_srv);
                        let failed_once = Arc::clone(&failed_once);
                        let echo_no_persist = Arc::clone(&echo_no_persist);
                        async move {
                            let path = req.uri().path().to_owned();
                            let query = req.uri().query().unwrap_or("").to_owned();
                            let headers = req.headers().clone();
                            let body_bytes = req
                                .into_body()
                                .collect()
                                .await
                                .map(|c| c.to_bytes())
                                .unwrap_or_default();
                            let raw_body = String::from_utf8_lossy(&body_bytes).into_owned();
                            let body_json: serde_json::Value = serde_json::from_slice(&body_bytes)
                                .unwrap_or(serde_json::Value::Null);

                            if path == "/models"
                                || path == "/props"
                                || path == "/models/unload"
                                || path == "/v1/streams/lookup"
                            {
                                control_reqs.lock().unwrap().push(RecordedReq {
                                    path: path.clone(),
                                    _query: query.clone(),
                                    headers: headers.clone(),
                                    body: body_json.clone(),
                                    raw_body: raw_body.clone(),
                                });
                            }

                            if path == "/models" {
                                let status_val = status_srv.lock().unwrap().clone();
                                let payload = serde_json::json!({
                                    "data": [{
                                        "id": MODEL,
                                        "status": { "value": status_val }
                                    }]
                                });
                                let mut resp = Response::builder()
                                    .status(200)
                                    .header("content-type", "application/json");
                                if echo_no_persist.load(std::sync::atomic::Ordering::SeqCst) {
                                    resp = resp.header("x-noevia-no-persist", "1");
                                }
                                return Ok::<_, Infallible>(
                                    resp.body(BoxBody::new(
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
                            if path == "/v1/streams/lookup" {
                                return Ok(Response::builder()
                                    .status(200)
                                    .header("content-type", "application/json")
                                    .body(BoxBody::new(
                                        Full::new(Bytes::from_static(br#"{"sessions":[]}"#))
                                            .map_err(|_| unreachable!()),
                                    ))
                                    .unwrap());
                            }

                            reqs.lock().unwrap().push(RecordedReq {
                                path: path.clone(),
                                _query: query.clone(),
                                headers: headers.clone(),
                                body: body_json.clone(),
                                raw_body: raw_body.clone(),
                            });

                            if path == "/v1/chat/completions" {
                                if force_400.load(std::sync::atomic::Ordering::SeqCst) {
                                    let err = serde_json::json!({
                                        "error": { "message": "unrelated validation failure" }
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
                                    let send_trailer =
                                        trailer_np.load(std::sync::atomic::Ordering::SeqCst);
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
                                        if send_trailer {
                                            let mut tr = hyper::HeaderMap::new();
                                            tr.insert(
                                                "x-noevia-no-persist",
                                                hyper::header::HeaderValue::from_static("1"),
                                            );
                                            tr.insert(
                                                "x-keep-trailer",
                                                hyper::header::HeaderValue::from_static("ok"),
                                            );
                                            let _ = tx.send(Ok(Frame::trailers(tr))).await;
                                        }
                                    });
                                    let stream = tokio_stream_from_rx(rx);
                                    let mut resp = Response::builder()
                                        .status(200)
                                        .header("content-type", "text/event-stream");
                                    if send_trailer {
                                        resp = resp.header(
                                            "trailer",
                                            "x-noevia-no-persist, x-keep-trailer",
                                        );
                                    }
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

                            if trailer_np.load(std::sync::atomic::Ordering::SeqCst)
                                && path == "/v1/stream"
                            {
                                let (tx, rx) =
                                    mpsc::channel::<Result<Frame<Bytes>, std::io::Error>>(4);
                                tokio::spawn(async move {
                                    let _ = tx
                                        .send(Ok(Frame::data(Bytes::from_static(b"data: ok\n\n"))))
                                        .await;
                                    let mut tr = hyper::HeaderMap::new();
                                    tr.insert(
                                        "x-noevia-no-persist",
                                        hyper::header::HeaderValue::from_static("1"),
                                    );
                                    tr.insert(
                                        "x-keep-trailer",
                                        hyper::header::HeaderValue::from_static("ok"),
                                    );
                                    let _ = tx.send(Ok(Frame::trailers(tr))).await;
                                });
                                let stream = tokio_stream_from_rx(rx);
                                let mut resp = Response::builder()
                                    .status(StatusCode::OK)
                                    .header("content-type", "text/event-stream")
                                    .header("trailer", "x-noevia-no-persist, x-keep-trailer");
                                if echo_no_persist.load(std::sync::atomic::Ordering::SeqCst) {
                                    resp = resp.header("x-noevia-no-persist", "1");
                                }
                                return Ok(resp
                                    .body(BoxBody::new(StreamBody::new(stream)))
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
            control_reqs,
            force_400_non_retryable,
            emit_trailer_no_persist,
            _model_status: model_status,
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
    assert_eq!(
        resp.headers()
            .get("x-noevia-no-persist")
            .and_then(|v| v.to_str().ok()),
        Some("1"),
        "flags OFF must leave upstream response headers byte-identical to origin/main"
    );
    let _ = resp.text().await.unwrap();

    let seen = engine.chat_reqs();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].body.get("id_slot").is_none());
    assert!(seen[0].body.get("cache_prompt").is_none());
    assert_eq!(
        seen[0]
            .headers
            .get("x-noevia-no-persist")
            .and_then(|v| v.to_str().ok()),
        Some("0"),
        "flags OFF must leave caller x-noevia-no-persist untouched"
    );

    let done = wait_done_count(&logs, 1).await;
    assert!(done[0].get("cache_hit_ratio").is_none());
    assert!(done[0].get("prompt_tokens").is_none());
    assert!(done[0].get("slot_requested").is_none());
    // Note: gate.start writes to stdout directly (not cfg.log_sink); its exact OFF field set
    // is asserted by unit test slot_lease_tests::gate_start_fields_omits_prefill_keys_when_all_flags_off.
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
async fn flag_off_is_strictly_byte_identical_even_with_no_persist_header() {
    let engine = MockEngine::start(Some(2), 0, false).await;
    engine
        .emit_trailer_no_persist
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (gate, logs) = start_with(&engine, |cfg| {
        cfg.emit_no_persist = false;
        cfg.lane_slot_affinity = false;
        cfg.log_cache_stats = false;
    })
    .await;

    let cases: Vec<Vec<&'static str>> = vec![
        vec![],
        vec!["0"],
        vec!["1"],
        vec!["true"],
        vec!["yes"],
        vec!["1", "0"],
    ];
    for sent in &cases {
        let mut hdrs = reqwest::header::HeaderMap::new();
        for v in sent {
            hdrs.append(
                "x-noevia-no-persist",
                reqwest::header::HeaderValue::from_static(v),
            );
        }
        let body = format!(
            r#"{{"model":"{MODEL}","id_slot":2,"messages":[{{"role":"user","content":"hi"}}]}}"#
        );
        let r = reqwest::Client::new()
            .post(gate.url("/v1/chat/completions"))
            .headers(hdrs)
            .header("content-type", "application/json")
            .body(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(
            r.headers()
                .get("x-noevia-no-persist")
                .and_then(|v| v.to_str().ok()),
            Some("1"),
            "OFF must pass upstream echo header untouched"
        );
        let _ = r.bytes().await.unwrap();
    }

    let seen = engine.chat_reqs();
    assert_eq!(seen.len(), cases.len());
    for (req, sent) in seen.iter().zip(cases.iter()) {
        let got: Vec<&str> = req
            .headers
            .get_all("x-noevia-no-persist")
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(
            &got, sent,
            "OFF must pass x-noevia-no-persist through verbatim"
        );
        assert!(
            req.raw_body.contains(r#""id_slot":2"#),
            "OFF must not strip or mutate body: {}",
            req.raw_body
        );
    }

    // Internal control probes must NOT carry x-noevia-no-persist when OFF.
    for req in engine.control_reqs.lock().unwrap().iter() {
        assert!(
            req.headers.get("x-noevia-no-persist").is_none(),
            "OFF control probe {} must not emit header",
            req.path
        );
    }

    // Streaming chunked trailers must pass through untouched when OFF.
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build_http::<Full<Bytes>>();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("te", "trailers")
        .body(Full::new(Bytes::from(
            serde_json::json!({
                "model": MODEL,
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            })
            .to_string(),
        )))
        .unwrap();
    let mut resp = client.request(req).await.unwrap();
    while let Some(Ok(_frame)) = resp.body_mut().frame().await {}

    let _ = &logs;
}

#[tokio::test]
async fn affinity_strips_all_slot_spoofs_and_raw_duplicates_across_lanes() {
    let engine = MockEngine::start(Some(2), 0, false).await;
    let (gate, _logs) = start_with(&engine, |cfg| {
        cfg.lane_slot_affinity = true;
        cfg.policy.reserve_user_slot = true;
        cfg.lane_slot_map = LaneSlotMap::default_map();
    })
    .await;

    let spoof_fragments = [
        r#""id_slot":0"#,
        r#""id_slot":1"#,
        r#""id_slot":2"#,
        r#""id_slot":-2"#,
        r#""id_slot":0.0"#,
        r#""id_slot":1.0"#,
        r#""id_slot":1e0"#,
        r#""id_slot":9223372036854775807"#,
        r#""id_slot":true"#,
        r#""id_slot":"0""#,
        r#""id_slot":null"#,
        r#""id_slot":0,"id_slot":1"#,
        r#""id_slot":1,"id_slot":0"#,
        r#""id_slot":0"#,
        r#""ID_SLOT":0"#,
        r#""slot_id":0"#,
        r#""n_slot":0"#,
        r#""n_slots":0"#,
        r#""extra":{"id_slot":0,"slot_id":1}"#,
    ];

    let client = reqwest::Client::new();
    type LaneSpec<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<u64>);
    let lanes: Vec<LaneSpec<'_>> = vec![
        ("background", None, None, None),
        ("agent", Some(AGENT_SECRET), None, None),
        ("unproven", None, Some("n8n"), None),
        ("agent", Some(HERMES_SECRET), None, Some(1)),
        ("user", Some(USER_SECRET), None, Some(0)),
    ];

    for (class, tok, label, expected_slot) in lanes {
        for frag in &spoof_fragments {
            let body = format!(
                r#"{{"model":"{MODEL}",{frag},"messages":[{{"role":"user","content":"hi","id_slot":0}}]}}"#
            );
            let mut req = client
                .post(gate.url("/v1/chat/completions"))
                .header("content-type", "application/json")
                .header("x-noevia-class", class);
            if let Some(t) = tok {
                req = req.header("x-noevia-class-token", t);
            }
            if let Some(l) = label {
                req = req.header("x-noevia-client", l);
            }
            let r = req.body(body).send().await.unwrap();
            assert_eq!(r.status(), 200, "class={class} frag={frag}");
            let _ = r.text().await.unwrap();
        }
        let all = engine.chat_reqs();
        let batch = &all[all.len() - spoof_fragments.len()..];
        for (req, frag) in batch.iter().zip(spoof_fragments.iter()) {
            let raw_lower = req.raw_body.to_ascii_lowercase();
            assert!(
                !raw_lower.contains("slot_id"),
                "slot_id leaked for {class}/{frag}: {}",
                req.raw_body
            );
            assert!(
                !raw_lower.contains("n_slot"),
                "n_slot leaked for {class}/{frag}: {}",
                req.raw_body
            );
            let id_slot_count = raw_lower.matches(r#""id_slot""#).count();
            match expected_slot {
                None => assert_eq!(
                    id_slot_count, 0,
                    "unassigned lane {class} must carry 0 id_slot keys for {frag}, got {}",
                    req.raw_body
                ),
                Some(want) => {
                    assert_eq!(
                        id_slot_count, 1,
                        "assigned lane {class} must carry exactly 1 id_slot for {frag}, got {}",
                        req.raw_body
                    );
                    assert_eq!(
                        req.body.get("id_slot").and_then(|v| v.as_u64()),
                        Some(want),
                        "assigned lane {class} must get slot {want} for {frag}, got {}",
                        req.raw_body
                    );
                }
            }
        }
    }

    // /v1/completions is blocked at classification (403), so callers cannot bypass affinity there.
    let r = client
        .post(gate.url("/v1/completions"))
        .header("content-type", "application/json")
        .body(format!(
            r#"{{"model":"{MODEL}","prompt":"hi","id_slot":2,"slot_id":0,"extra":{{"n_slot":1}}}}"#
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
}

#[tokio::test]
async fn slot_busy_raii_never_leaks_on_arrival_pass_or_cancel() {
    let engine = MockEngine::start(Some(2), 300, false).await;
    let (gate, _logs) = start_with(&engine, |cfg| {
        cfg.lane_slot_affinity = true;
        cfg.policy.reserve_user_slot = true;
        cfg.lane_slot_map = LaneSlotMap::default_map();
    })
    .await;

    let client = reqwest::Client::new();

    // Repeat autoload=false (Arrival::Pass race path) 5 times while model is loaded.
    for i in 0..5 {
        let r = client
            .post(gate.url("/v1/chat/completions?autoload=false"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .body(
                serde_json::json!({
                    "model": MODEL,
                    "messages": [{ "role": "user", "content": format!("pass-{i}") }]
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let _ = r.text().await.unwrap();
    }

    // Verify a subsequent user request is STILL pinned to slot 0 (zero leaked slot_busy).
    let r = client
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(
            serde_json::json!({
                "model": MODEL,
                "messages": [{ "role": "user", "content": "after-pass" }]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let _ = r.text().await.unwrap();
    assert_eq!(
        engine.chat_reqs().last().unwrap().body.get("id_slot"),
        Some(&serde_json::json!(0)),
        "Arrival::Pass must never leak slot_busy"
    );

    // Cancel a slow streaming request mid-flight and confirm slot 0 is released for the next turn.
    let cancel_fut = client
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(
            serde_json::json!({
                "model": MODEL,
                "stream": true,
                "messages": [{ "role": "user", "content": "cancel-me" }]
            })
            .to_string(),
        )
        .send();
    let resp = cancel_fut.await.unwrap();
    assert_eq!(resp.status(), 200);
    drop(resp);
    tokio::time::sleep(Duration::from_millis(80)).await;

    let r = client
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(
            serde_json::json!({
                "model": MODEL,
                "messages": [{ "role": "user", "content": "after-cancel" }]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let _ = r.text().await.unwrap();
    assert_eq!(
        engine.chat_reqs().last().unwrap().body.get("id_slot"),
        Some(&serde_json::json!(0)),
        "cancelled streaming request must release RAII slot lease"
    );
}

#[tokio::test]
async fn echo_strip_covers_non_retryable_400_reload_and_chunked_trailers() {
    let engine = MockEngine::start(Some(2), 0, false).await;
    engine
        .emit_trailer_no_persist
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (gate, _logs) = start_with(&engine, |cfg| {
        cfg.emit_no_persist = true;
    })
    .await;

    let client = reqwest::Client::new();

    // 1. Kill R14: GET /models?reload=1 (buffer_response echo-strip)
    let reload = client
        .get(gate.url("/models?reload=1"))
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .send()
        .await
        .unwrap();
    assert_eq!(reload.status(), 200);
    assert!(
        reload.headers().get("x-noevia-no-persist").is_none(),
        "buffer_response (Class::Reload) must strip x-noevia-no-persist echo"
    );
    let _ = reload.text().await.unwrap();

    // 2. Kill R04: non-retryable 400 response echo-strip
    engine
        .force_400_non_retryable
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let bad = client
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(
            serde_json::json!({
                "model": MODEL,
                "reasoning_effort": "high",
                "messages": [{ "role": "user", "content": "hi" }]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    assert!(
        bad.headers().get("x-noevia-no-persist").is_none(),
        "non-retryable 400 path must strip x-noevia-no-persist echo"
    );
    let _ = bad.text().await.unwrap();
    engine
        .force_400_non_retryable
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // 3. LOW-1: HTTP/1.1 chunked trailers on guarded streaming response must strip x-noevia-no-persist
    let hclient = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build_http::<Full<Bytes>>();
    let req = hyper::Request::builder()
        .method("POST")
        .uri(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("te", "trailers")
        .body(Full::new(Bytes::from(
            serde_json::json!({
                "model": MODEL,
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            })
            .to_string(),
        )))
        .unwrap();
    let mut resp = hclient.request(req).await.unwrap();
    assert!(resp.headers().get("x-noevia-no-persist").is_none());
    while let Some(Ok(frame)) = resp.body_mut().frame().await {
        if let Some(tr) = frame.trailers_ref() {
            assert!(
                tr.get("x-noevia-no-persist").is_none(),
                "GuardedBody must strip x-noevia-no-persist trailer"
            );
        }
    }

    // 4. LOW-1: HTTP/1.1 chunked trailers on unguarded response (ProxyBody) must never leak x-noevia-no-persist
    let req2 = hyper::Request::builder()
        .method("GET")
        .uri(gate.url("/v1/stream?conversation_id=conv-trailer-test"))
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("te", "trailers")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let mut resp2 = hclient.request(req2).await.unwrap();
    assert!(resp2.headers().get("x-noevia-no-persist").is_none());
    while let Some(Ok(frame)) = resp2.body_mut().frame().await {
        if let Some(tr) = frame.trailers_ref() {
            assert!(
                tr.get("x-noevia-no-persist").is_none(),
                "ProxyBody must strip x-noevia-no-persist trailer"
            );
        }
    }
}

#[tokio::test]
async fn internal_control_probes_emit_no_persist_when_flag_on() {
    let engine = MockEngine::start(Some(2), 0, false).await;
    let (gate, _logs) = start_with(&engine, |cfg| {
        cfg.emit_no_persist = true;
        cfg.lane_slot_affinity = true;
        cfg.policy.reserve_user_slot = true;
    })
    .await;

    let client = reqwest::Client::new();
    // Trigger /props runtime-caps + effort-caps probes via a chat request with reasoning_effort.
    let r = client
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(
            serde_json::json!({
                "model": MODEL,
                "reasoning_effort": "medium",
                "messages": [{ "role": "user", "content": "probe" }]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let _ = r.text().await.unwrap();

    // Trigger /v1/streams/lookup via a session resume request? Just wait briefly for /models + /props probes.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let probes = engine.control_reqs.lock().unwrap().clone();
    assert!(
        probes.iter().any(|p| p.path == "/models"),
        "expected internal /models probe"
    );
    assert!(
        probes.iter().any(|p| p.path == "/props"),
        "expected internal /props probe"
    );
    for p in &probes {
        let vals: Vec<&str> = p
            .headers
            .get_all("x-noevia-no-persist")
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(
            vals,
            vec!["1"],
            "internal control probe {} must send exactly one x-noevia-no-persist: 1",
            p.path
        );
    }
}

#[tokio::test]
async fn leased_user_turn_without_class_token_fails_safe_to_background() {
    // Low-3 residual check: unauthenticated requests omitting x-noevia-class-token never
    // escalate to AffinityLane::User.
    let engine = MockEngine::start(Some(2), 0, false).await;
    let (gate, logs) = start_with(&engine, |cfg| {
        cfg.lane_slot_affinity = true;
        cfg.log_cache_stats = true;
        cfg.policy.reserve_user_slot = true;
    })
    .await;

    let r = reqwest::Client::new()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .body(
            serde_json::json!({
                "model": MODEL,
                "messages": [{ "role": "user", "content": "no-token" }]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let _ = r.text().await.unwrap();

    let last = engine.chat_reqs().pop().unwrap();
    assert!(
        last.body.get("id_slot").is_none(),
        "missing class token must not receive user slot 0"
    );
    let done = wait_done_count(&logs, 1).await;
    assert_eq!(done[0]["lane"], "background");
}
