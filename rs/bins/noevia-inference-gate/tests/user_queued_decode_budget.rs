//! Opt-in user-queued soft decode budget for streaming non-user SSE completions (#3909 Phase 2).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use hyper::server::conn::http1;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::*;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const MODEL: &str = "route-code";
const USER_SECRET: &str = "synthetic-user-secret";
const AGENT_SECRET: &str = "synthetic-agent-secret";
const HERMES_SECRET: &str = "synthetic-hermes-secret";

type SseBoxBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

#[derive(Clone, Debug)]
enum Script {
    /// Emit `chunks` content deltas spaced by `interval`, then `finish_reason: "stop"` + `[DONE]`.
    Content { chunks: u64, interval: Duration },
    /// Emit 1 content chunk, then stall for `stall` before ending.
    ContentThenStall { stall: Duration },
    /// Emit opening `tool_calls` delta, pause `pause`, then close with args + `finish_reason: "tool_calls"` + `[DONE]`.
    ToolCallComplete { pause: Duration },
    /// Emit opening `tool_calls` delta, then stall for `stall`.
    ToolCallStall { stall: Duration },
    /// Emit `chunks` content deltas spaced by `interval` WITH an exact `Content-Length` header.
    ContentWithContentLength { chunks: u64, interval: Duration },
}

struct ScriptDropFlag(Arc<AtomicBool>);

impl Drop for ScriptDropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct ScriptRouter {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
    agent_dropped: Arc<AtomicBool>,
    agent_requests: Arc<AtomicUsize>,
    user_requests: Arc<AtomicUsize>,
}

impl Drop for ScriptRouter {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ScriptRouter {
    async fn start(agent_script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let agent_dropped = Arc::new(AtomicBool::new(false));
        let agent_requests = Arc::new(AtomicUsize::new(0));
        let user_requests = Arc::new(AtomicUsize::new(0));

        let task = {
            let agent_dropped = Arc::clone(&agent_dropped);
            let agent_requests = Arc::clone(&agent_requests);
            let user_requests = Arc::clone(&user_requests);
            tokio::spawn(async move {
                loop {
                    let Ok((sock, _)) = listener.accept().await else {
                        break;
                    };
                    let agent_script = agent_script.clone();
                    let agent_dropped = Arc::clone(&agent_dropped);
                    let agent_requests = Arc::clone(&agent_requests);
                    let user_requests = Arc::clone(&user_requests);
                    tokio::spawn(async move {
                        let svc = hyper::service::service_fn(
                            move |req: Request<hyper::body::Incoming>| {
                                let agent_script = agent_script.clone();
                                let agent_dropped = Arc::clone(&agent_dropped);
                                let agent_requests = Arc::clone(&agent_requests);
                                let user_requests = Arc::clone(&user_requests);
                                async move {
                                    let path = req.uri().path().to_owned();
                                    let body_bytes =
                                        req.into_body().collect().await.unwrap().to_bytes();
                                    let resp = match path.as_str() {
                                        "/models" => {
                                            let body = serde_json::json!({
                                                "data": [{
                                                    "id": MODEL,
                                                    "aliases": [],
                                                    "status": { "value": "loaded", "args": ["--ctx-size", "4096"] }
                                                }]
                                            });
                                            full_resp(200, body.to_string(), "application/json")
                                        }
                                        "/props" => {
                                            let body = serde_json::json!({
                                                "total_slots": 1,
                                                "default_generation_settings": { "n_ctx": 4096 }
                                            });
                                            full_resp(200, body.to_string(), "application/json")
                                        }
                                        "/v1/streams/lookup" => {
                                            full_resp(200, "[]", "application/json")
                                        }
                                        "/v1/chat/completions" => {
                                            let val: serde_json::Value =
                                                serde_json::from_slice(&body_bytes)
                                                    .unwrap_or_default();
                                            let is_user = val
                                                .get("messages")
                                                .and_then(|m| m.as_array())
                                                .and_then(|a| a.first())
                                                .and_then(|m| m.get("content"))
                                                .and_then(|c| c.as_str())
                                                == Some("USER");
                                            if is_user {
                                                user_requests.fetch_add(1, Ordering::SeqCst);
                                                sse_user()
                                            } else {
                                                agent_requests.fetch_add(1, Ordering::SeqCst);
                                                sse_script(agent_script, agent_dropped)
                                            }
                                        }
                                        _ => full_resp(404, "{}", "application/json"),
                                    };
                                    Ok::<_, Infallible>(resp)
                                }
                            },
                        );
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(sock), svc)
                            .await;
                    });
                }
            })
        };

        Self {
            addr,
            task,
            agent_dropped,
            agent_requests,
            user_requests,
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

fn full_resp(status: u16, body: impl Into<Bytes>, ct: &str) -> Response<SseBoxBody> {
    let mut r = Response::new(
        Full::new(body.into())
            .map_err(|never: Infallible| match never {})
            .boxed(),
    );
    *r.status_mut() = hyper::StatusCode::from_u16(status).unwrap();
    r.headers_mut().insert("content-type", ct.parse().unwrap());
    r
}

fn sse_response(rx: mpsc::Receiver<Result<Frame<Bytes>, std::io::Error>>) -> Response<SseBoxBody> {
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut r = Response::new(StreamBody::new(stream).boxed());
    *r.status_mut() = hyper::StatusCode::OK;
    r.headers_mut()
        .insert("content-type", "text/event-stream".parse().unwrap());
    r.headers_mut()
        .insert("cache-control", "no-cache".parse().unwrap());
    r
}

fn sse_user() -> Response<SseBoxBody> {
    let (tx, rx) = mpsc::channel(8);
    tokio::spawn(async move {
        let _ = tx
            .send(Ok(Frame::data(Bytes::from(
                "data: {\"id\":\"u1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"user-ok\"}}]}\n\n",
            ))))
            .await;
        let _ = tx
            .send(Ok(Frame::data(Bytes::from(
                "data: {\"id\":\"u1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
            ))))
            .await;
    });
    sse_response(rx)
}

fn sse_script(script: Script, dropped: Arc<AtomicBool>) -> Response<SseBoxBody> {
    let content_length = match &script {
        Script::ContentWithContentLength { chunks, .. } => {
            let mut total = 0usize;
            for i in 0..*chunks {
                let msg = format!(
                    r#"data: {{"id":"a1","choices":[{{"index":0,"delta":{{"content":"c{i}"}}}}]}}"#,
                );
                total += msg.len() + 2;
            }
            total += concat!(
                r#"data: {"id":"a1","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
                "\n\n",
                "data: [DONE]\n\n"
            )
            .len();
            Some(total)
        }
        _ => None,
    };
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        let _flag = ScriptDropFlag(dropped);
        match script {
            Script::Content { chunks, interval }
            | Script::ContentWithContentLength { chunks, interval } => {
                for i in 0..chunks {
                    let msg = format!(
                        "data: {{\"id\":\"a1\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"c{i}\"}}}}]}}\n\n"
                    );
                    if tx.send(Ok(Frame::data(Bytes::from(msg)))).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(interval).await;
                }
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from(
                        "data: {\"id\":\"a1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    ))))
                    .await;
            }
            Script::ContentThenStall { stall } => {
                if tx
                    .send(Ok(Frame::data(Bytes::from(
                        "data: {\"id\":\"a1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"start\"}}]}\n\n",
                    ))))
                    .await
                    .is_err()
                {
                    return;
                }
                tokio::select! {
                    () = tokio::time::sleep(stall) => {
                        let _ = tx
                            .send(Ok(Frame::data(Bytes::from(
                                "data: {\"id\":\"a1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                            ))))
                            .await;
                    }
                    () = tx.closed() => {}
                }
            }
            Script::ToolCallComplete { pause } => {
                if tx
                    .send(Ok(Frame::data(Bytes::from(
                        "data: {\"id\":\"a1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"search\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n",
                    ))))
                    .await
                    .is_err()
                {
                    return;
                }
                tokio::select! {
                    () = tokio::time::sleep(pause) => {}
                    () = tx.closed() => return,
                }
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from(
                        "data: {\"id\":\"a1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"hi\\\"}\"}}]}}]}\n\n",
                    ))))
                    .await;
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from(
                        "data: {\"id\":\"a1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                    ))))
                    .await;
            }
            Script::ToolCallStall { stall } => {
                if tx
                    .send(Ok(Frame::data(Bytes::from(
                        "data: {\"id\":\"a1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"search\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n",
                    ))))
                    .await
                    .is_err()
                {
                    return;
                }
                tokio::select! {
                    () = tokio::time::sleep(stall) => {
                        let _ = tx
                            .send(Ok(Frame::data(Bytes::from(
                                "data: {\"id\":\"a1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                            ))))
                            .await;
                    }
                    () = tx.closed() => {}
                }
            }
        }
    });
    let mut resp = sse_response(rx);
    if let Some(cl) = content_length {
        resp.headers_mut()
            .insert("content-length", cl.to_string().parse().unwrap());
    }
    resp
}

fn req_body(label: &str) -> String {
    serde_json::json!({
        "model": MODEL,
        "stream": true,
        "messages": [{ "role": "user", "content": label }],
    })
    .to_string()
}

fn count_content_chunks(sse: &str) -> usize {
    sse.matches("\"delta\":{\"content\":\"c").count()
}

fn setup_logs() -> (
    Arc<Mutex<Vec<serde_json::Value>>>,
    noevia_inference_gate::LogSink,
) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let sink_logs = Arc::clone(&logs);
    let sink = Arc::new(move |ev: &serde_json::Value| {
        sink_logs.lock().unwrap().push(ev.clone());
    });
    (logs, sink)
}

async fn setup_gate(
    upstream: String,
    budget_secs: u64,
    budget_tokens: u64,
    tool_grace_secs: u64,
) -> (GateHandle, Arc<Mutex<Vec<serde_json::Value>>>) {
    let (logs, sink) = setup_logs();
    let mut cfg = test_config(upstream);
    cfg.policy.slots = 1;
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.admin_token = Some(ADMIN.into());
    cfg.user_queued_decode_budget_secs = budget_secs;
    cfg.user_queued_decode_budget_tokens = budget_tokens;
    cfg.user_queued_tool_grace_secs = tool_grace_secs;
    cfg.log_sink = Some(sink);
    let gate = start_gate(cfg).await;
    (gate, logs)
}

async fn wait_for_done(
    logs: &Arc<Mutex<Vec<serde_json::Value>>>,
    class: &str,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(ev) = logs
            .lock()
            .unwrap()
            .iter()
            .find(|e| e["event"] == "gate.done" && e["class"] == class)
            .cloned()
        {
            return ev;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for gate.done for {class}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_off_does_not_interrupt_agent_stream_when_user_queues() {
    let router = ScriptRouter::start(Script::Content {
        chunks: 12,
        interval: Duration::from_millis(80),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 0, 2, 0).await;
    let gate = Arc::new(gate);

    let agent_gate = Arc::clone(&gate);
    let agent = tokio::spawn(async move {
        let resp = client()
            .post(agent_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .body(req_body("AGENT"))
            .send()
            .await
            .unwrap();
        resp.text().await.unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let user_start = Instant::now();
    let user_resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap();
    let user_text = user_resp.text().await.unwrap();
    let user_wait = user_start.elapsed();

    let agent_text = agent.await.unwrap();
    assert_eq!(count_content_chunks(&agent_text), 12);
    assert!(agent_text.contains("\"finish_reason\":\"stop\""));
    assert!(!agent_text.contains("\"finish_reason\":\"length\""));
    assert!(user_text.contains("user-ok"));
    assert_eq!(router.agent_requests.load(Ordering::SeqCst), 1);
    assert!(
        user_wait >= Duration::from_millis(650),
        "default OFF must wait for agent stream to finish, waited {user_wait:?}"
    );
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client_gone"], false);
    assert!(done.get("yielded_for_user").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enabled_budget_with_no_user_waiting_runs_agent_to_completion() {
    let router = ScriptRouter::start(Script::Content {
        chunks: 12,
        interval: Duration::from_millis(120),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 1, 2, 0).await;

    let agent_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(req_body("AGENT"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    assert_eq!(count_content_chunks(&agent_text), 12);
    assert!(agent_text.contains("\"finish_reason\":\"stop\""));
    assert!(!agent_text.contains("\"finish_reason\":\"length\""));
    assert!(agent_text.ends_with("data: [DONE]\n\n"));
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client_gone"], false);
    assert!(done.get("yielded_for_user").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enabled_budget_yields_on_token_limit_and_admits_user_promptly() {
    let router = ScriptRouter::start(Script::Content {
        chunks: 50,
        interval: Duration::from_millis(100),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 30, 3, 1).await;
    let gate = Arc::new(gate);

    let agent_gate = Arc::clone(&gate);
    let agent = tokio::spawn(async move {
        client()
            .post(agent_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .body(req_body("AGENT"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let user_start = Instant::now();
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let user_wait = user_start.elapsed();

    let agent_text = agent.await.unwrap();
    let emitted = count_content_chunks(&agent_text);
    assert!(emitted < 15, "agent should yield early, emitted {emitted}");
    assert!(
        agent_text.contains("\"finish_reason\":\"length\""),
        "{agent_text}"
    );
    assert!(agent_text.ends_with("data: [DONE]\n\n"), "{agent_text}");
    assert!(user_text.contains("user-ok"));
    assert!(
        user_wait < Duration::from_millis(1500),
        "user should be admitted promptly after yield, waited {user_wait:?}"
    );
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["yielded_for_user"], true);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !router.agent_dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("upstream agent stream should be dropped immediately");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enabled_budget_yields_on_time_limit_when_stalled_and_skips_session_hold() {
    let router = ScriptRouter::start(Script::ContentThenStall {
        stall: Duration::from_secs(10),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 1, 128, 1).await;
    let gate = Arc::new(gate);

    let agent_gate = Arc::clone(&gate);
    let agent = tokio::spawn(async move {
        client()
            .post(agent_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .header("x-conversation-id", "conv-agent-yield")
            .body(req_body("AGENT"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let user_start = Instant::now();
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let user_wait = user_start.elapsed();

    let agent_text = agent.await.unwrap();
    assert!(
        agent_text.contains("\"finish_reason\":\"length\""),
        "{agent_text}"
    );
    assert!(agent_text.ends_with("data: [DONE]\n\n"), "{agent_text}");
    assert!(user_text.contains("user-ok"));
    assert!(
        user_wait >= Duration::from_millis(900) && user_wait < Duration::from_secs(3),
        "user should wait ~1s budget then enter without session hold, waited {user_wait:?}"
    );
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["yielded_for_user"], true);
    assert_eq!(router.user_requests.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tool_call_grace_allows_open_tool_call_to_finish_cleanly() {
    let router = ScriptRouter::start(Script::ToolCallComplete {
        pause: Duration::from_millis(1300),
    })
    .await;
    let (gate, _logs) = setup_gate(router.url(), 1, 1, 3).await;
    let gate = Arc::new(gate);

    let agent_gate = Arc::clone(&gate);
    let agent = tokio::spawn(async move {
        client()
            .post(agent_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .body(req_body("AGENT"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(120)).await;
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let agent_text = agent.await.unwrap();
    assert!(agent_text.contains("\"name\":\"search\""), "{agent_text}");
    assert!(agent_text.contains("\\\"hi\\\"}"), "{agent_text}");
    assert!(
        agent_text.contains("\"finish_reason\":\"tool_calls\""),
        "{agent_text}"
    );
    assert!(
        !agent_text.contains("\"finish_reason\":\"length\""),
        "tool call finished within grace so must not emit length: {agent_text}"
    );
    assert!(agent_text.ends_with("data: [DONE]\n\n"), "{agent_text}");
    assert!(user_text.contains("user-ok"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tool_call_grace_expiry_yields_cleanly() {
    let router = ScriptRouter::start(Script::ToolCallStall {
        stall: Duration::from_secs(10),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 1, 1, 1).await;
    let gate = Arc::new(gate);

    let agent_gate = Arc::clone(&gate);
    let agent = tokio::spawn(async move {
        client()
            .post(agent_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .body(req_body("AGENT"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(120)).await;
    let user_start = Instant::now();
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let user_wait = user_start.elapsed();

    let agent_text = agent.await.unwrap();
    assert!(
        agent_text.contains("\"finish_reason\":\"length\""),
        "{agent_text}"
    );
    assert!(agent_text.ends_with("data: [DONE]\n\n"), "{agent_text}");
    assert!(user_text.contains("user-ok"));
    assert!(
        user_wait >= Duration::from_millis(1800) && user_wait < Duration::from_secs(4),
        "should wait budget (1s) + tool grace (1s) then yield, waited {user_wait:?}"
    );
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["yielded_for_user"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_user_waiter_resets_budget_and_lets_agent_finish() {
    let router = ScriptRouter::start(Script::Content {
        chunks: 16,
        interval: Duration::from_millis(100),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 1, 128, 1).await;
    let gate = Arc::new(gate);

    let agent_gate = Arc::clone(&gate);
    let agent = tokio::spawn(async move {
        client()
            .post(agent_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .body(req_body("AGENT"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let user_gate = Arc::clone(&gate);
    let user_req = tokio::spawn(async move {
        let _ = client()
            .post(user_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .body(req_body("USER"))
            .send()
            .await;
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    user_req.abort();
    let _ = user_req.await;

    let agent_text = agent.await.unwrap();
    assert_eq!(count_content_chunks(&agent_text), 16);
    assert!(agent_text.contains("\"finish_reason\":\"stop\""));
    assert!(!agent_text.contains("\"finish_reason\":\"length\""));
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client_gone"], false);
    assert!(done.get("yielded_for_user").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn user_leased_stream_without_class_header_is_never_preempted() {
    let router = ScriptRouter::start(Script::Content {
        chunks: 16,
        interval: Duration::from_millis(80),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 1, 1, 0).await;
    let gate = Arc::new(gate);

    let lease_resp = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("x-noevia-ticket", "t-user-lease-no-class")
        .body(
            serde_json::json!({ "model": MODEL, "holder": "owner", "max_wait_ms": 5000 })
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(lease_resp.status().as_u16(), 200);
    let lease_sse = lease_resp.text().await.unwrap();
    let lease_token = lease_sse
        .lines()
        .find_map(|l| l.strip_prefix("data: "))
        .and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok())
        .and_then(|v| v["lease"].as_str().map(str::to_owned))
        .unwrap();

    // Send on the Priority::User lease WITHOUT repeating x-noevia-class or x-noevia-class-token.
    let leased_gate = Arc::clone(&gate);
    let leased = tokio::spawn(async move {
        client()
            .post(leased_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-lease", &lease_token)
            .header("x-noevia-ticket", "t-user-lease-no-class")
            .body(req_body("AGENT"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    // A second user request queues behind the active user-leased stream; the budget must NOT fire.
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let leased_text = leased.await.unwrap();
    assert_eq!(count_content_chunks(&leased_text), 16, "{leased_text}");
    assert!(leased_text.contains("\"finish_reason\":\"stop\""));
    assert!(!leased_text.contains("\"finish_reason\":\"length\""));
    assert!(user_text.contains("user-ok"));
    let deadline = Instant::now() + Duration::from_secs(5);
    let done = loop {
        if let Some(ev) = logs
            .lock()
            .unwrap()
            .iter()
            .find(|e| e["event"] == "gate.done" && e["ticket"] == "t-user-lease-no-class")
            .cloned()
        {
            break ev;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for leased gate.done"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(done["class"], "user");
    assert_eq!(done["client_gone"], false);
    assert!(done.get("yielded_for_user").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn content_length_sse_response_is_chunked_and_preempts_cleanly() {
    let router = ScriptRouter::start(Script::ContentWithContentLength {
        chunks: 20,
        interval: Duration::from_millis(100),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 30, 2, 0).await;
    let gate = Arc::new(gate);

    let agent_gate = Arc::clone(&gate);
    let agent = tokio::spawn(async move {
        let resp = client()
            .post(agent_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .body(req_body("AGENT"))
            .send()
            .await
            .unwrap();
        assert!(
            resp.headers().get("content-length").is_none(),
            "decode-budgeted SSE response must not carry Content-Length: {:?}",
            resp.headers().get("content-length")
        );
        resp.text().await.unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let user_start = Instant::now();
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let user_wait = user_start.elapsed();

    let agent_text = agent.await.unwrap();
    let emitted = count_content_chunks(&agent_text);
    assert!(emitted < 12, "agent should yield early, emitted {emitted}");
    assert!(
        agent_text.contains("\"finish_reason\":\"length\""),
        "{agent_text}"
    );
    assert!(agent_text.ends_with("data: [DONE]\n\n"), "{agent_text}");
    assert!(user_text.contains("user-ok"));
    assert!(
        user_wait < Duration::from_millis(1500),
        "user should be admitted promptly after yield, waited {user_wait:?}"
    );
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["yielded_for_user"], true);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !router.agent_dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("upstream agent stream should be dropped immediately");
}

/// D10: `Lane::HermesAgent` (Novie) is NEVER soft-preempted when
/// `INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_SECS > 0` and a user request queues.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hermes_agent_stream_is_never_preempted_when_user_queues() {
    let router = ScriptRouter::start(Script::Content {
        chunks: 16,
        interval: Duration::from_millis(80),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 1, 2, 0).await;
    let gate = Arc::new(gate);

    let hermes_gate = Arc::clone(&gate);
    let hermes = tokio::spawn(async move {
        client()
            .post(hermes_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", HERMES_SECRET)
            .header("x-noevia-client", "novie-hermes")
            .body(req_body("HERMES"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let user_start = Instant::now();
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let user_wait = user_start.elapsed();

    let hermes_text = hermes.await.unwrap();
    assert_eq!(count_content_chunks(&hermes_text), 16, "{hermes_text}");
    assert!(hermes_text.contains("\"finish_reason\":\"stop\""));
    assert!(!hermes_text.contains("\"finish_reason\":\"length\""));
    assert!(user_text.contains("user-ok"));
    assert!(
        user_wait >= Duration::from_millis(900),
        "user must wait for HermesAgent reply to finish without preemption, waited {user_wait:?}"
    );
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client"], "novie-hermes");
    assert_eq!(done["client_gone"], false);
    assert!(done.get("yielded_for_user").is_none());
}

/// D10: A `Lane::HermesAgent`-leased stream without repeated class/token headers is also never
/// soft-preempted when a user queues.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hermes_agent_leased_stream_without_token_header_is_never_preempted() {
    let router = ScriptRouter::start(Script::Content {
        chunks: 14,
        interval: Duration::from_millis(80),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 1, 1, 0).await;
    let gate = Arc::new(gate);

    let lease_resp = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", HERMES_SECRET)
        .header("x-noevia-ticket", "t-hermes-lease")
        .body(
            serde_json::json!({ "model": MODEL, "holder": "novie", "max_wait_ms": 5000 })
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(lease_resp.status().as_u16(), 200);
    let lease_sse = lease_resp.text().await.unwrap();
    let lease_token = lease_sse
        .lines()
        .find_map(|l| l.strip_prefix("data: "))
        .and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok())
        .and_then(|v| v["lease"].as_str().map(str::to_owned))
        .unwrap();

    let leased_gate = Arc::clone(&gate);
    let leased = tokio::spawn(async move {
        client()
            .post(leased_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-lease", &lease_token)
            .header("x-noevia-ticket", "t-hermes-lease")
            .body(req_body("HERMES"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let leased_text = leased.await.unwrap();
    assert_eq!(count_content_chunks(&leased_text), 14, "{leased_text}");
    assert!(leased_text.contains("\"finish_reason\":\"stop\""));
    assert!(!leased_text.contains("\"finish_reason\":\"length\""));
    assert!(user_text.contains("user-ok"));
    let done = wait_for_done(&logs, "agent").await;
    assert_eq!(done["client_gone"], false);
    assert!(done.get("yielded_for_user").is_none());
}

/// D10: `Background` lane IS soft-preempted when `INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_SECS > 0`
/// and a user request queues.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn background_stream_is_soft_preempted_when_user_queues() {
    let router = ScriptRouter::start(Script::Content {
        chunks: 50,
        interval: Duration::from_millis(100),
    })
    .await;
    let (gate, logs) = setup_gate(router.url(), 30, 3, 1).await;
    let gate = Arc::new(gate);

    let bg_gate = Arc::clone(&gate);
    let bg = tokio::spawn(async move {
        client()
            .post(bg_gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "background")
            .header("x-noevia-client", "bg-worker")
            .body(req_body("BACKGROUND"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let user_start = Instant::now();
    let user_text = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(req_body("USER"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let user_wait = user_start.elapsed();

    let bg_text = bg.await.unwrap();
    let emitted = count_content_chunks(&bg_text);
    assert!(
        emitted < 15,
        "background should yield early, emitted {emitted}"
    );
    assert!(
        bg_text.contains("\"finish_reason\":\"length\""),
        "{bg_text}"
    );
    assert!(bg_text.ends_with("data: [DONE]\n\n"), "{bg_text}");
    assert!(user_text.contains("user-ok"));
    assert!(
        user_wait < Duration::from_millis(1500),
        "user should be admitted promptly after background yield, waited {user_wait:?}"
    );
    let done = wait_for_done(&logs, "background").await;
    assert_eq!(done["client"], "bg-worker");
    assert_eq!(done["client_gone"], false);
    assert_eq!(done["yielded_for_user"], true);
}
