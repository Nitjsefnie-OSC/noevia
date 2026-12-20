//! PR A integration tests for `/api/specialists/{id}/runs*`:
//! - POST /api/specialists/{id}/runs -> 201 {run}, executes through native chat executor
//! - GET /api/specialists/{id}/runs -> {runs (newest first), activeRunId}
//! - GET /api/specialists/{id}/runs/{runId} -> {run}
//! - GET /api/specialists/{id}/runs/{runId}/events -> SSE with monotonic id: <runId>:<seq>,
//!   Last-Event-ID / ?after= resume without gaps or duplicates, unknown after -> 400 invalid_after
//! - POST /api/specialists/{id}/runs/{runId}/cancel -> stops in-flight run, emits RUN_ERROR
//!   code "cancelled", 200 {ok, runId, status:"cancelled"}; terminal run -> 409
//! - Auth/CSRF/ownership: 401 without session, 403 bad CSRF/foreign origin, 404 other account
//!
//! Synthetic data only; local ports only; no model runs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use bytes::Bytes;
use futures_util::{stream, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use noevia_server::config::Config;
use noevia_server::serve::{serve, Limits};
use noevia_server::App;
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

const SCHEMA: &str = include_str!("../../../../crates/server-store/tests/fixtures/node-schema.sql");
const USER_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const USER_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const COOKIE_A: &str = "cowork_session=session-a; cowork_csrf=csrf";
const COOKIE_B: &str = "cowork_session=session-b; cowork_csrf=csrf";
const MISSING_UUID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";
const START: &str = "0123456789abcdef0123456789abcdef";

type UpBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn json_res(status: u16, body: String) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body)).map_err(|e| match e {}).boxed())
        .unwrap()
}

struct MockEngine {
    addr: SocketAddr,
    hold_stream: AtomicBool,
    break_stream: AtomicBool,
    release: Notify,
    first_chunk_sent: Notify,
    hold_models: AtomicBool,
    models_entered: Notify,
    models_release: Notify,
    tool_call_once: std::sync::Mutex<Option<(String, String)>>,
    overflow_on_tool: AtomicBool,
    overflowed_once: AtomicBool,
    summarized_called: AtomicBool,
    captured_tool_text: std::sync::Mutex<Option<String>>,
    asked: std::sync::Mutex<Vec<Value>>,
}

async fn mock_engine() -> Arc<MockEngine> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eng = Arc::new(MockEngine {
        addr: listener.local_addr().unwrap(),
        hold_stream: AtomicBool::new(false),
        break_stream: AtomicBool::new(false),
        release: Notify::new(),
        first_chunk_sent: Notify::new(),
        hold_models: AtomicBool::new(false),
        models_entered: Notify::new(),
        models_release: Notify::new(),
        tool_call_once: std::sync::Mutex::new(None),
        overflow_on_tool: AtomicBool::new(false),
        overflowed_once: AtomicBool::new(false),
        summarized_called: AtomicBool::new(false),
        captured_tool_text: std::sync::Mutex::new(None),
        asked: std::sync::Mutex::new(Vec::new()),
    });
    let e = Arc::clone(&eng);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let e = Arc::clone(&e);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let e = Arc::clone(&e);
                    async move {
                        let method = req.method().as_str().to_owned();
                        let path = req.uri().path().to_owned();
                        let raw = req.collect().await.unwrap().to_bytes();
                        if path == "/models" || path == "/v1/models" {
                            if e.hold_models.load(Ordering::SeqCst) {
                                e.models_entered.notify_one();
                                e.models_release.notified().await;
                            }
                            return Ok::<_, std::io::Error>(json_res(
                                200,
                                json!({
                                    "data": [{
                                        "id": "good",
                                        "status": { "value": "loaded", "args": [] }
                                    }]
                                })
                                .to_string(),
                            ));
                        }
                        if path == "/props" {
                            return Ok(json_res(
                                200,
                                r#"{"n_ctx":16384,"default_generation_settings":{"n_ctx":16384},"total_slots":2,"build_info":"qa-stub"}"#.to_owned(),
                            ));
                        }
                        if method == "POST" && path == "/models/load" {
                            return Ok(json_res(200, r#"{"success":true}"#.to_owned()));
                        }
                        if method == "POST" && path == "/v1/chat/completions" {
                            let v: Value = serde_json::from_slice(&raw).unwrap_or_default();
                            let model = v
                                .get("model")
                                .and_then(Value::as_str)
                                .unwrap_or("good")
                                .to_owned();
                            let stream_mode =
                                v.get("stream").and_then(Value::as_bool).unwrap_or(false);
                            if !stream_mode {
                                let is_summary = v
                                    .get("messages")
                                    .and_then(Value::as_array)
                                    .is_some_and(|msgs| {
                                        msgs.iter().any(|m| {
                                            m.get("content")
                                                .and_then(Value::as_str)
                                                .is_some_and(|c| c.contains("previousSummary"))
                                        })
                                    });
                                let content = if is_summary {
                                    if let Some(tool_text) =
                                        e.captured_tool_text.lock().unwrap().clone()
                                    {
                                        e.summarized_called.store(true, Ordering::SeqCst);
                                        format!("Summary quoting tool result: {tool_text}")
                                    } else {
                                        "Summary".to_owned()
                                    }
                                } else {
                                    "QA Title".to_owned()
                                };
                                return Ok(json_res(
                                    200,
                                    json!({
                                        "id": "qa-title",
                                        "object": "chat.completion",
                                        "created": 0,
                                        "model": model,
                                        "choices": [{
                                            "index": 0,
                                            "message": { "role": "assistant", "content": content },
                                            "finish_reason": "stop"
                                        }],
                                        "usage": { "prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8 }
                                    })
                                    .to_string(),
                                ));
                            }
                            e.asked.lock().unwrap().push(v["messages"].clone());
                            let tool_msg_text = v
                                .get("messages")
                                .and_then(Value::as_array)
                                .and_then(|msgs| {
                                    msgs.iter().find_map(|m| {
                                        (m.get("role").and_then(Value::as_str) == Some("tool"))
                                            .then(|| {
                                                m.get("content")
                                                    .and_then(Value::as_str)
                                                    .map(str::to_owned)
                                            })
                                            .flatten()
                                    })
                                });
                            let has_tool_msg = tool_msg_text.is_some();
                            if let Some(text) = tool_msg_text {
                                if e.overflow_on_tool.load(Ordering::SeqCst)
                                    && !e.overflowed_once.swap(true, Ordering::SeqCst)
                                {
                                    *e.captured_tool_text.lock().unwrap() = Some(text);
                                    return Ok(json_res(
                                        400,
                                        json!({
                                            "error": {
                                                "message": "request exceeds the available context size"
                                            }
                                        })
                                        .to_string(),
                                    ));
                                }
                            }
                            let pending_tool = if !has_tool_msg {
                                e.tool_call_once.lock().unwrap().take()
                            } else {
                                None
                            };
                            if let Some((tname, targs)) = pending_tool {
                                let tc_chunk = serde_json::json!({
                                    "id": "qa-tc-1",
                                    "object": "chat.completion.chunk",
                                    "created": 0,
                                    "model": model,
                                    "choices": [{
                                        "index": 0,
                                        "delta": {
                                            "role": "assistant",
                                            "tool_calls": [{
                                                "index": 0,
                                                "id": "call_qa_1",
                                                "type": "function",
                                                "function": { "name": tname, "arguments": targs }
                                            }]
                                        },
                                        "finish_reason": null
                                    }]
                                });
                                let end_chunk = serde_json::json!({
                                    "id": "qa-tc-1",
                                    "object": "chat.completion.chunk",
                                    "created": 0,
                                    "model": model,
                                    "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
                                    "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
                                });
                                let payload = format!(
                                    "data: {tc_chunk}\n\ndata: {end_chunk}\n\ndata: [DONE]\n\n"
                                );
                                let s = stream::once(async move {
                                    Ok::<_, std::io::Error>(hyper::body::Frame::data(Bytes::from(
                                        payload,
                                    )))
                                });
                                let body = BodyExt::boxed(http_body_util::StreamBody::new(s));
                                return Ok(Response::builder()
                                    .status(200)
                                    .header("content-type", "text/event-stream")
                                    .body(body)
                                    .unwrap());
                            }
                            let chunk1 = format!(
                                "data: {{\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"Hello \"}},\"finish_reason\":null}}]}}\n\n"
                            );
                            let chunk2 = format!(
                                "data: {{\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"from specialist.\"}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}}}\n\ndata: [DONE]\n\n"
                            );
                            let hold = e.hold_stream.load(Ordering::SeqCst);
                            let e_clone = Arc::clone(&e);
                            let s = stream::once(async move {
                                Ok::<_, std::io::Error>(hyper::body::Frame::data(Bytes::from(
                                    chunk1,
                                )))
                            })
                            .chain(stream::once(async move {
                                e_clone.first_chunk_sent.notify_one();
                                if hold {
                                    e_clone.release.notified().await;
                                }
                                if e_clone.break_stream.load(Ordering::SeqCst) {
                                    return Err(std::io::Error::other("qa: the stream broke"));
                                }
                                Ok::<_, std::io::Error>(hyper::body::Frame::data(Bytes::from(
                                    chunk2,
                                )))
                            }));
                            let body = BodyExt::boxed(http_body_util::StreamBody::new(s));
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "text/event-stream")
                                .body(body)
                                .unwrap());
                        }
                        Ok(json_res(404, r#"{"error":"not found"}"#.to_owned()))
                    }
                });
                // No keep-alive (sbstndalton/noevia-rs#878): the process-wide admission latch's clients
                // reach this stand-in from every test's own runtime; a kept-alive connection belongs to
                // the runtime that opened it and dies with that test ("runtime dropped the dispatch
                // task"), and the next test's lease on it failed the turn as engine_unavailable.
                let _ = hyper::server::conn::http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    eng
}

async fn dead_node() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| async move {
                    if req.uri().path() == "/internal/chat/native/turn-fence" {
                        return Ok::<_, std::io::Error>(json_res(
                            200,
                            r#"{"token":"0f0e0d0c0b0a09080706050403020100"}"#.to_owned(),
                        ));
                    }
                    if req.uri().path() == "/internal/chat/tools/target" {
                        return Ok::<_, std::io::Error>(json_res(200, "{}".to_owned()));
                    }
                    Ok::<_, std::io::Error>(json_res(
                        503,
                        r#"{"error":"node off","code":"QA_NODE_OFF"}"#.to_owned(),
                    ))
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    addr
}

fn seed(dir: &Path) {
    let db = Connection::open(server_store::db_path(dir)).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, name, token) in [(USER_A, "ada", "session-a"), (USER_B, "bob", "session-b")] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,?2,'Synthetic','member','x',?1,1,1)",
            (uid, name),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("users").join(uid)).unwrap();
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    addr: SocketAddr,
    engine: Arc<MockEngine>,
    app: Arc<App>,
}

async fn rig() -> Rig {
    rig_with(&[]).await
}

/// [`rig`] with more environment.
async fn rig_with(extra: &[(&'static str, &str)]) -> Rig {
    rig_with_setup(extra, |_| {}).await
}

/// [`rig_with`] plus a hook to seed extra synthetic database rows or files before startup.
async fn rig_with_setup(extra: &[(&'static str, &str)], setup: impl FnOnce(&Path)) -> Rig {
    let engine = mock_engine().await;
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    setup(dir.path());
    let node_addr = dead_node().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ini_path = dir.path().join("models.ini");
    std::fs::write(
        &ini_path,
        "[good]\nmodel = /nonexistent/good.gguf\nctx-size = 16384\n",
    )
    .unwrap();
    let env = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", format!("http://{node_addr}")),
        ("UI_DATA_DIR", dir.path().display().to_string()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        ("NOEVIA_START_ID", START.to_string()),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_string()),
        ("MODEL_MANAGER_KIND", "llamacpp".to_string()),
        ("INFERENCE_BASE_URL", format!("http://{}", engine.addr)),
        ("NOEVIA_CHAT_EXECUTOR", "native".to_string()),
        ("NOEVIA_RUST_CHAT_PREPARE", "1".to_string()),
        ("NOEVIA_RUST_ADMISSION_LATCH", "rust".to_string()),
        ("NOEVIA_RUST_LOAD_REFUSAL", "rust".to_string()),
        ("NOEVIA_RUST_INFERENCE_BUDGET", "1".to_string()),
        ("NOEVIA_RUST_USAGE_WRITES", "1".to_string()),
        ("LLAMACPP_PRESETS_PATH", ini_path.display().to_string()),
        ("NOEVIA_RUST_CHAT_SAVES", "1".to_string()),
        ("NOEVIA_RUST_TOOL_EXEC", "page-save,drive".to_string()),
        ("NOEVIA_RUST_CHAT_GRANTS", "1".to_string()),
        ("NOEVIA_RUST_TURN_FENCE", "1".to_string()),
        ("NOEVIA_RUST_CHAT_FENCE", "1".to_string()),
    ]);
    let mut env = env;
    for &(k, v) in extra {
        env.insert(k, v.to_owned());
    }
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    {
        use server_account::feature_context::{
            source_fingerprint, startup, BootFacts, BrowserFact, Cancellation, ChoiceReason,
            ContextSource, Control, Registration, Reply, Snapshot, Uuid,
        };
        let layer = app.feature_context.clone().unwrap();
        let controller = layer.controller();
        let writer = app.writes.writer().unwrap();
        let initial_snapshot = writer
            .read(|r| {
                Ok(Snapshot {
                    decision: source_fingerprint(r, ContextSource::Decision)?,
                    machines: source_fingerprint(r, ContextSource::InferenceMachines)?,
                    choice: Some(ChoiceReason::Unconfigured),
                    system_one_unconfigured: true,
                })
            })
            .unwrap();
        let facts = BootFacts {
            env: app.config.feature_context_env,
            restart: [false, false],
            browser: BrowserFact::Available,
            code: false,
            trust_proxy: false,
        };
        let cancel = Cancellation::default();
        let control = Control {
            request: Uuid::new_v4(),
            deadline: std::time::Instant::now() + Duration::from_secs(5),
            cancelled: cancel.signal(),
        };
        let reg = Registration {
            boot: Uuid::new_v4(),
            session: Uuid::new_v4(),
            facts: facts.clone(),
            snapshot: initial_snapshot,
        };
        assert!(matches!(
            controller
                .register(&writer, &control, reg, |tx| {
                    startup::initialize(tx, &facts, 1_700_000_000_000)
                })
                .unwrap(),
            Reply::Ready(_)
        ));
    }
    ensure_shared_latch();
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    Rig {
        _dir: dir,
        addr,
        engine,
        app,
    }
}

/// noevia-rs#899: the admission latch is process-wide and the first `install` wins. Its engine,
/// Node and data dir are its own, on a thread and runtime that live as long as the process. It
/// used to take its Node from the first test's rig, which ends with that test; today's leases
/// do not call Node (the inference budget is native), but none may depend on a test's lifetime.
fn ensure_shared_latch() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("specialist-runs-latch".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let dir = tempfile::tempdir().unwrap();
                    seed(dir.path());
                    let ini = dir.path().join("models.ini");
                    std::fs::write(
                        &ini,
                        "[good]\nmodel = /nonexistent/good.gguf\nctx-size = 16384\n",
                    )
                    .unwrap();
                    let engine = mock_engine().await;
                    let node_addr = dead_node().await;
                    let env = HashMap::from([
                        ("NOEVIA_LEGACY_UPSTREAM", format!("http://{node_addr}")),
                        ("PUBLIC_ORIGIN", "http://latch.test".to_string()),
                        ("UI_DATA_DIR", dir.path().display().to_string()),
                        ("MODEL_MANAGER_KIND", "llamacpp".to_string()),
                        ("INFERENCE_BASE_URL", format!("http://{}", engine.addr)),
                        ("NOEVIA_RUST_ADMISSION_LATCH", "rust".to_string()),
                        ("NOEVIA_RUST_LOAD_REFUSAL", "rust".to_string()),
                        ("NOEVIA_RUST_INFERENCE_BUDGET", "1".to_string()),
                        ("LLAMACPP_PRESETS_PATH", ini.display().to_string()),
                    ]);
                    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
                    let _ = noevia_server::model_maint::admission_latch::install(
                        &config.maint,
                        config.autotune.as_ref(),
                        false,
                    );
                    tx.send(()).unwrap();
                    // Keep the engine, Node, settings and data dir alive for the whole process.
                    let _keep = (dir, engine, config);
                    std::future::pending::<()>().await;
                });
            })
            .unwrap();
        rx.recv_timeout(Duration::from_secs(30))
            .expect("shared latch did not start");
    });
}

struct Answer {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
    json: Value,
}

#[derive(Clone, Copy)]
enum Csrf {
    Valid,
    ForeignOrigin,
    WrongToken,
}

async fn send(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: Option<&Value>,
    csrf: Csrf,
    extra_headers: &[(&str, &str)],
) -> Answer {
    let text = body.map(Value::to_string).unwrap_or_default();
    let guard = if method == "GET" {
        String::new()
    } else {
        match csrf {
            Csrf::Valid => format!("Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n"),
            Csrf::ForeignOrigin => {
                "Origin: http://evil.example\r\nX-CSRF-Token: csrf\r\n".to_owned()
            }
            Csrf::WrongToken => format!("Origin: http://{addr}\r\nX-CSRF-Token: wrong\r\n"),
        }
    };
    let cookie_hdr = if cookie.is_empty() {
        String::new()
    } else {
        format!("Cookie: {cookie}\r\n")
    };
    let mut extras = String::new();
    for (k, v) in extra_headers {
        extras.push_str(&format!("{k}: {v}\r\n"));
    }
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{cookie_hdr}Content-Type: application/json\r\nContent-Length: {}\r\n{guard}{extras}\r\n{text}",
            text.len()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes)).await;
    let raw = String::from_utf8(bytes).unwrap();
    let (h, b) = raw.split_once("\r\n\r\n").unwrap();
    let mut lines = h.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let body = if headers.get("transfer-encoding").map(String::as_str) == Some("chunked") {
        unchunk(b)
    } else {
        b.to_owned()
    };
    let json = serde_json::from_str(&body).unwrap_or(Value::Null);
    Answer {
        status,
        headers,
        body,
        json,
    }
}

fn unchunk(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some((len_hex, after)) = rest.split_once("\r\n") {
        let Ok(len) = usize::from_str_radix(len_hex.trim(), 16) else {
            break;
        };
        if len == 0 {
            break;
        }
        if after.len() < len {
            out.push_str(after);
            break;
        }
        out.push_str(&after[..len]);
        rest = after[len..].strip_prefix("\r\n").unwrap_or(&after[len..]);
    }
    out
}

fn parse_sse(body: &str) -> Vec<(String, Value)> {
    let mut frames = Vec::new();
    for block in body.split("\n\n") {
        let block = block.trim();
        if block.is_empty() || block.starts_with(':') {
            continue;
        }
        let mut id = String::new();
        let mut data = String::new();
        for line in block.lines() {
            if let Some(v) = line.strip_prefix("id: ") {
                id = v.to_owned();
            } else if let Some(v) = line.strip_prefix("data: ") {
                data = v.to_owned();
            }
        }
        if !data.is_empty() {
            frames.push((id, serde_json::from_str(&data).unwrap()));
        }
    }
    frames
}

async fn create_specialist(addr: SocketAddr, cookie: &str) -> String {
    let res = send(
        addr,
        "POST",
        "/api/specialists",
        cookie,
        Some(&json!({ "name": "QA Specialist", "brief": "Be concise." })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(res.status, 201, "create specialist: {}", res.body);
    res.json["specialist"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn run_lifecycle_sse_and_reconnect_without_gaps_or_dups() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;

    // Start run
    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Say hello" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201, "start run: {}", start.body);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();
    assert_eq!(start.json["run"]["specialistId"], spec_id);

    // Tail SSE stream to completion
    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    assert_eq!(
        sse.headers.get("content-type").map(String::as_str),
        Some("text/event-stream")
    );
    assert_eq!(
        sse.headers.get("cache-control").map(String::as_str),
        Some("no-cache, no-transform")
    );
    assert_eq!(
        sse.headers.get("x-accel-buffering").map(String::as_str),
        Some("no")
    );
    assert_eq!(
        sse.headers
            .get("x-content-type-options")
            .map(String::as_str),
        Some("nosniff")
    );

    let frames = parse_sse(&sse.body);
    assert!(frames.len() >= 5, "expected >=5 frames, got {frames:?}");
    for (idx, (id, _)) in frames.iter().enumerate() {
        assert_eq!(id, &format!("{run_id}:{idx}"), "monotonic id");
    }
    assert_eq!(frames.first().unwrap().1["type"], "RUN_STARTED");
    assert!(frames
        .iter()
        .any(|(_, ev)| ev["type"] == "TEXT_MESSAGE_START"));
    assert!(frames
        .iter()
        .any(|(_, ev)| ev["type"] == "TEXT_MESSAGE_CONTENT"));
    assert!(frames
        .iter()
        .any(|(_, ev)| ev["type"] == "TEXT_MESSAGE_END"));
    assert_eq!(frames.last().unwrap().1["type"], "RUN_FINISHED");

    // Reconnect with Last-Event-ID at frame 1 -> should receive frames 2..end with no gap/dup
    let resume_id = &frames[1].0;
    let resumed = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[("Last-Event-ID", resume_id)],
    )
    .await;
    assert_eq!(resumed.status, 200);
    let resumed_frames = parse_sse(&resumed.body);
    assert_eq!(resumed_frames, frames[2..]);

    // Unknown after -> 400 invalid_after
    let bad_after = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events?after={run_id}:9999"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(bad_after.status, 400);
    assert_eq!(bad_after.json["code"], "invalid_after");

    // List and get reflect finished status
    let list = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(list.status, 200);
    assert_eq!(list.json["activeRunId"], Value::Null);
    assert_eq!(list.json["runs"][0]["runId"], run_id);
    assert_eq!(list.json["runs"][0]["status"], "finished");

    let get = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(get.status, 200);
    assert_eq!(get.json["run"]["status"], "finished");

    // Duplicate runId -> 409 run_conflict
    let dup = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Again", "runId": run_id })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(dup.status, 409);
    assert_eq!(dup.json["code"], "run_conflict");
}

/// noevia-rs#899: a rig built on a runtime that has ended must not take the shared admission latch
/// with it: a later run in this process still gets its lease and finishes.
#[tokio::test]
async fn a_run_after_the_first_rig_has_ended_still_gets_its_lease() {
    std::thread::spawn(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                drop(rig().await);
            });
    })
    .join()
    .unwrap();
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Say hello" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201, "start run: {}", start.body);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();
    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    let frames = parse_sse(&sse.body);
    assert_eq!(
        frames.last().map(|(_, ev)| ev["type"].clone()),
        Some(json!("RUN_FINISHED")),
        "{frames:?}"
    );
    assert!(
        frames
            .iter()
            .any(|(_, ev)| ev["type"] == "TEXT_MESSAGE_CONTENT"),
        "{frames:?}"
    );
}

#[tokio::test]
async fn concurrent_run_conflict_and_cancel_mid_run() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    let first_chunk = r.engine.first_chunk_sent.notified();
    tokio::pin!(first_chunk);
    first_chunk.as_mut().enable();
    r.engine.hold_stream.store(true, Ordering::SeqCst);

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Long task" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();
    assert_eq!(start.json["run"]["status"], "running");

    // Wait until the mock engine has sent the first chunk so the turn is actively streaming
    tokio::time::timeout(Duration::from_secs(5), first_chunk)
        .await
        .expect("engine did not reach first chunk");

    // Second concurrent run -> 409 run_conflict
    let second = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Concurrent" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(second.status, 409);
    assert_eq!(second.json["code"], "run_conflict");

    // List shows activeRunId
    let list = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(list.status, 200);
    assert_eq!(list.json["activeRunId"], run_id);

    // Cancel mid-run -> 200 {ok, runId, status:"cancelled"}
    let cancel = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/cancel"),
        COOKIE_A,
        Some(&json!({})),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cancel.status, 200, "cancel: {}", cancel.body);
    assert_eq!(cancel.json["ok"], true);
    assert_eq!(cancel.json["runId"], run_id);
    assert_eq!(cancel.json["status"], "cancelled");

    // SSE stream closes with terminal RUN_ERROR code "cancelled"
    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    let frames = parse_sse(&sse.body);
    let last = &frames.last().unwrap().1;
    assert_eq!(last["type"], "RUN_ERROR");
    assert_eq!(last["code"], "cancelled");

    // Cancel again -> 409 run_conflict
    let cancel_again = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/cancel"),
        COOKIE_A,
        Some(&json!({})),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cancel_again.status, 409);
    assert_eq!(cancel_again.json["code"], "run_conflict");

    r.engine.release.notify_one();
}

#[tokio::test]
async fn auth_csrf_and_cross_account_ownership() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;

    // 401 without session
    let unauth_get = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs"),
        "",
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(unauth_get.status, 401);

    let unauth_post = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        "",
        Some(&json!({ "message": "hi" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(unauth_post.status, 401);

    // 403 bad CSRF token & foreign origin on POST
    let bad_csrf = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "hi" })),
        Csrf::WrongToken,
        &[],
    )
    .await;
    assert_eq!(bad_csrf.status, 403);

    let foreign = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "hi" })),
        Csrf::ForeignOrigin,
        &[],
    )
    .await;
    assert_eq!(foreign.status, 403);

    // 404 other account's specialist
    let other_get = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_B,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(other_get.status, 404);

    let other_post = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_B,
        Some(&json!({ "message": "hi" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(other_post.status, 404);

    // 404 nonexistent specialist / bad UUID
    let missing = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{MISSING_UUID}/runs"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(missing.status, 404);
}

#[tokio::test]
async fn pre_commit_cancel_race_returns_409_and_no_run_started_after_terminal() {
    let r = rig().await;
    let engine = Arc::clone(&r.engine);
    engine.hold_models.store(true, Ordering::SeqCst);
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    let run_id = "00000000-0000-4000-8000-000000000777";

    let models_entered = engine.models_entered.notified();
    tokio::pin!(models_entered);
    models_entered.as_mut().enable();
    let addr = r.addr;
    let spec_clone = spec_id.clone();
    let mut post_fut = tokio::spawn(async move {
        send(
            addr,
            "POST",
            &format!("/api/specialists/{spec_clone}/runs"),
            COOKIE_A,
            Some(&json!({ "message": "hello", "runId": run_id, "model": "good" })),
            Csrf::Valid,
            &[],
        )
        .await
    });

    // Wait deterministically until try_serve is inside MockEngine (/models),
    // which is strictly between reserve() and commit(). If POST /runs returns
    // early (e.g. 404 on fail-before), fail immediately instead of hanging.
    tokio::select! {
        _ = &mut models_entered => {}
        res = &mut post_fut => {
            let ans = res.unwrap();
            panic!("POST /runs exited before reaching MockEngine: status={} body={}", ans.status, ans.body);
        }
        _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {
            panic!("timed out waiting for POST /runs to reach MockEngine");
        }
    }

    let cancel_res = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/cancel"),
        COOKIE_A,
        Some(&json!({})),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cancel_res.status, 200);
    assert_eq!(cancel_res.json["status"], "cancelled");

    // Release try_serve so commit() executes.
    engine.hold_models.store(false, Ordering::SeqCst);
    engine.models_release.notify_one();

    let post_res = post_fut.await.unwrap();
    assert_eq!(post_res.status, 409);
    assert_eq!(post_res.json["code"], "run_conflict");

    // Event log must only contain RUN_ERROR(cancelled) at seq 0, never RUN_STARTED.
    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    let events = parse_sse(&sse.body);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, format!("{run_id}:0"));
    assert_eq!(events[0].1["type"], "RUN_ERROR");
    assert_eq!(events[0].1["code"], "cancelled");
}

#[tokio::test]
async fn rejects_mismatched_chat_id_and_escalated_space_ids() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;

    let bad_chat = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "hello", "chatId": "some-other-chat", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(bad_chat.status, 400);
    assert_eq!(bad_chat.json["code"], "invalid_request");

    let bad_space = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({
            "message": "hello",
            "spaceIds": ["00000000-0000-4000-8000-000000000099"],
            "model": "good"
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(bad_space.status, 400);
    assert_eq!(bad_space.json["code"], "invalid_request");
}

#[tokio::test]
async fn late_no_cursor_connect_replays_from_seq_0_and_last_event_id_wins() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "hello", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    // Poll GET /runs/{runId} until finished before connecting to /events.
    for _ in 0..100 {
        let g = send(
            r.addr,
            "GET",
            &format!("/api/specialists/{spec_id}/runs/{run_id}"),
            COOKIE_A,
            None,
            Csrf::Valid,
            &[],
        )
        .await;
        assert_eq!(g.status, 200);
        if g.json["run"]["status"] == "finished" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // Late connect with no cursor must replay from seq 0 through RUN_FINISHED.
    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    let events = parse_sse(&sse.body);
    assert!(
        events.len() >= 4,
        "expected >=4 events, got {}",
        events.len()
    );
    assert_eq!(events[0].0, format!("{run_id}:0"));
    assert_eq!(events[0].1["type"], "RUN_STARTED");
    assert_eq!(events.last().unwrap().1["type"], "RUN_FINISHED");

    // Last-Event-ID must take precedence over ?after query parameter.
    let sse_resume = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events?after={run_id}:0"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[("Last-Event-ID", &format!("{run_id}:2"))],
    )
    .await;
    assert_eq!(sse_resume.status, 200);
    let resumed = parse_sse(&sse_resume.body);
    assert!(!resumed.is_empty());
    assert_eq!(resumed[0].0, format!("{run_id}:3"));
}

#[tokio::test]
async fn post_cancel_without_csrf_returns_403_and_cross_specialist_isolated() {
    let r = rig().await;
    let spec1 = create_specialist(r.addr, COOKIE_A).await;
    let spec2 = create_specialist(r.addr, COOKIE_A).await;

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec1}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "hello", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    // POST /cancel without valid CSRF -> 403
    let bad_csrf = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec1}/runs/{run_id}/cancel"),
        COOKIE_A,
        Some(&json!({})),
        Csrf::WrongToken,
        &[],
    )
    .await;
    assert_eq!(bad_csrf.status, 403);

    // Cross-specialist access on same account -> 404
    let cross_get = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec2}/runs/{run_id}"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cross_get.status, 404);

    let cross_events = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec2}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cross_events.status, 404);

    let cross_cancel = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec2}/runs/{run_id}/cancel"),
        COOKIE_A,
        Some(&json!({})),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cross_cancel.status, 404);
}

async fn create_space_and_specialist(addr: SocketAddr, cookie: &str) -> (String, String) {
    let sp = send(
        addr,
        "POST",
        "/api/spaces",
        cookie,
        Some(&json!({ "name": "QA Space" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sp.status, 201);
    let space_id = sp.json["space"]["id"].as_str().unwrap().to_owned();

    let cr = send(
        addr,
        "POST",
        "/api/specialists",
        cookie,
        Some(&json!({
            "name": "QA Writer",
            "spaces": [space_id],
            "defaultSpace": space_id
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cr.status, 201);
    let spec_id = cr.json["specialist"]["id"].as_str().unwrap().to_owned();
    (space_id, spec_id)
}

async fn poll_events_until(
    addr: SocketAddr,
    spec_id: &str,
    run_id: &str,
    cookie: &str,
    pred: impl Fn(&[(String, Value)]) -> bool,
) -> Vec<(String, Value)> {
    let mut last_events = Vec::new();
    for _ in 0..40 {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(
            format!(
                "GET /api/specialists/{spec_id}/runs/{run_id}/events HTTP/1.1\r\nHost: {addr}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let deadline = tokio::time::Instant::now() + Duration::from_millis(120);
        loop {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            match tokio::time::timeout(rem, s.read(&mut tmp)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => buf.extend_from_slice(&tmp[..n]),
                Ok(Err(_)) => break,
            }
        }
        let text = String::from_utf8_lossy(&buf);
        if let Some((_, body)) = text.split_once("\r\n\r\n") {
            let events = parse_sse(body);
            if pred(&events) {
                return events;
            }
            last_events = events;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for matching SSE events; last={last_events:?}");
}

#[tokio::test]
async fn interrupt_active_run_pauses_with_run_finished_paused() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    let first_chunk = r.engine.first_chunk_sent.notified();
    tokio::pin!(first_chunk);
    first_chunk.as_mut().enable();
    r.engine.hold_stream.store(true, Ordering::SeqCst);

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "hello", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    tokio::time::timeout(Duration::from_secs(5), first_chunk)
        .await
        .expect("engine started streaming");

    let int_res = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({ "action": "interrupt" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(int_res.status, 200, "body={}", int_res.body);
    assert_eq!(int_res.json["ok"], true);
    assert_eq!(int_res.json["runId"], run_id);
    assert_eq!(int_res.json["status"], "finished");

    // Second interrupt on terminal run -> 409 run_conflict.
    let second = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({ "action": "interrupt" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(second.status, 409);
    assert_eq!(second.json["code"], "run_conflict");

    r.engine.release.notify_one();

    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    let events = parse_sse(&sse.body);
    let last = events.last().unwrap();
    assert_eq!(last.1["type"], "RUN_FINISHED");
    assert_eq!(last.1["result"]["paused"]["reason"], "stopped");
}

#[tokio::test]
async fn resume_approved_runs_space_page_save_and_continues_same_stream() {
    let r = rig().await;
    let (space_id, spec_id) = create_space_and_specialist(r.addr, COOKIE_A).await;
    *r.engine.tool_call_once.lock().unwrap() = Some((
        "space_page_save".to_owned(),
        json!({ "spaceId": space_id, "title": "QA Plan", "content": "Hello world" }).to_string(),
    ));

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Save a page", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    let events_so_far = poll_events_until(r.addr, &spec_id, &run_id, COOKIE_A, |evs| {
        evs.iter()
            .any(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
    })
    .await;
    let int_ev = events_so_far
        .iter()
        .find(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
        .unwrap();
    let interrupt_id = int_ev.1["interruptId"].as_str().unwrap().to_owned();
    let tool_call_id = int_ev.1["toolCallId"].as_str().unwrap().to_owned();

    // Unknown interruptId / toolCallId -> 400 invalid_request.
    let bad_id = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({
            "action": "resume",
            "interruptId": "unknown-int",
            "toolCallId": tool_call_id,
            "approved": true
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(bad_id.status, 400);
    assert_eq!(bad_id.json["code"], "invalid_request");

    // Approved resume -> 200 and tool executes.
    let ok_res = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({
            "action": "resume",
            "interruptId": interrupt_id,
            "toolCallId": tool_call_id,
            "approved": true
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(ok_res.status, 200, "body={}", ok_res.body);
    assert_eq!(ok_res.json["ok"], true);
    assert_eq!(ok_res.json["runId"], run_id);

    // Double resume -> 409 run_conflict.
    let dup = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({
            "action": "resume",
            "interruptId": interrupt_id,
            "toolCallId": tool_call_id,
            "approved": true
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(dup.status, 409);
    assert_eq!(dup.json["code"], "run_conflict");

    // Full stream on same runId ends with TOOL_CALL_RESULT, CUSTOM noevia.space_page_saved, RUN_FINISHED.
    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    let all = parse_sse(&sse.body);
    assert!(all.iter().any(|(_, v)| v["type"] == "TOOL_CALL_RESULT"));
    assert!(
        all.iter()
            .any(|(_, v)| v["type"] == "CUSTOM" && v["name"] == "noevia.space_page_saved"),
        "expected CUSTOM noevia.space_page_saved in {all:?}"
    );
    assert_eq!(all.last().unwrap().1["type"], "RUN_FINISHED");
    for (idx, (id, _)) in all.iter().enumerate() {
        assert_eq!(id, &format!("{run_id}:{idx}"));
    }
}

#[tokio::test]
async fn resume_declined_emits_declined_interrupt_and_paused_finish() {
    let r = rig().await;
    let (space_id, spec_id) = create_space_and_specialist(r.addr, COOKIE_A).await;
    *r.engine.tool_call_once.lock().unwrap() = Some((
        "space_page_save".to_owned(),
        json!({ "spaceId": space_id, "title": "QA Plan", "content": "Hello world" }).to_string(),
    ));

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Save a page", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    let events_so_far = poll_events_until(r.addr, &spec_id, &run_id, COOKIE_A, |evs| {
        evs.iter()
            .any(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
    })
    .await;
    let int_ev = events_so_far
        .iter()
        .find(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
        .unwrap();
    let interrupt_id = int_ev.1["interruptId"].as_str().unwrap().to_owned();
    let tool_call_id = int_ev.1["toolCallId"].as_str().unwrap().to_owned();

    let decl = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({
            "action": "resume",
            "interruptId": interrupt_id,
            "toolCallId": tool_call_id,
            "approved": false
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(decl.status, 200, "body={}", decl.body);

    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    let all = parse_sse(&sse.body);
    assert!(all
        .iter()
        .any(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "declined"));
    let last = all.last().unwrap();
    assert_eq!(last.1["type"], "RUN_FINISHED");
    assert_eq!(last.1["result"]["paused"]["reason"], "declined");
}

#[tokio::test]
async fn interrupt_route_enforces_csrf_403_and_other_account_404() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    let run_id = "00000000-0000-4000-8000-000000000888";

    let bad_csrf = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({ "action": "interrupt" })),
        Csrf::WrongToken,
        &[],
    )
    .await;
    assert_eq!(bad_csrf.status, 403);

    let foreign = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({ "action": "interrupt" })),
        Csrf::ForeignOrigin,
        &[],
    )
    .await;
    assert_eq!(foreign.status, 403);

    let other_acct = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_B,
        Some(&json!({ "action": "interrupt" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(other_acct.status, 404);
}

#[tokio::test]
async fn features_endpoint_reports_specialist_runs_true() {
    let r = rig().await;
    let res = send(
        r.addr,
        "GET",
        "/api/features",
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(res.status, 200, "body={}", res.body);
    assert_eq!(res.json["flags"]["specialistRuns"], true);
}

/// `agents` in /api/features follows agents_routes.rs: false with the switch off, false for an
/// account the administrator has not allowed, true only for an allowed account.
#[tokio::test]
async fn features_endpoint_reports_agents_only_for_an_allowed_account() {
    let off = rig().await;
    let res = send(
        off.addr,
        "GET",
        "/api/features",
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(res.status, 200, "body={}", res.body);
    assert_eq!(res.json["flags"]["agents"], false, "switch off");

    let r = rig_with(&[("NOEVIA_AGENTS_FEED", "1")]).await;
    for cookie in [COOKIE_A, COOKIE_B] {
        let res = send(
            r.addr,
            "GET",
            "/api/features",
            cookie,
            None,
            Csrf::Valid,
            &[],
        )
        .await;
        assert_eq!(res.status, 200, "body={}", res.body);
        assert_eq!(
            res.json["flags"]["agents"], false,
            "not allowed yet: {cookie}"
        );
    }
    let store = &r
        .app
        .agents
        .as_ref()
        .expect("agents service with the switch on")
        .store;
    let mut admin = store.admin().unwrap();
    admin.enabled = true;
    admin.allowed_users = vec![USER_A.to_owned()];
    store.put_admin(&admin).unwrap();
    let a = send(
        r.addr,
        "GET",
        "/api/features",
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(a.json["flags"]["agents"], true, "A is allowed");
    let b = send(
        r.addr,
        "GET",
        "/api/features",
        COOKIE_B,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(b.json["flags"]["agents"], false, "B is not allowed");

    admin.enabled = false;
    store.put_admin(&admin).unwrap();
    let a = send(
        r.addr,
        "GET",
        "/api/features",
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(a.json["flags"]["agents"], false, "disabled: nobody");
}

#[tokio::test]
async fn resume_failed_decide_rolls_back_and_allows_retry() {
    let r = rig().await;
    let (space_id, spec_id) = create_space_and_specialist(r.addr, COOKIE_A).await;
    *r.engine.tool_call_once.lock().unwrap() = Some((
        "space_page_save".to_owned(),
        json!({ "spaceId": space_id, "title": "Rollback", "content": "Body" }).to_string(),
    ));

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Save a page", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    let events_so_far = poll_events_until(r.addr, &spec_id, &run_id, COOKIE_A, |evs| {
        evs.iter()
            .any(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
    })
    .await;
    let int_ev = events_so_far
        .iter()
        .find(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
        .unwrap();
    let interrupt_id = int_ev.1["interruptId"].as_str().unwrap().to_owned();
    let tool_call_id = int_ev.1["toolCallId"].as_str().unwrap().to_owned();

    let body = json!({
        "action": "resume",
        "interruptId": interrupt_id,
        "toolCallId": tool_call_id,
        "approved": true
    });

    // Hold the SQLite write lock so resolve_approval hits BUSY_TIMEOUT -> 503 Unavailable.
    let locker = Connection::open(server_store::db_path(r._dir.path())).unwrap();
    locker.execute_batch("BEGIN IMMEDIATE").unwrap();

    let first = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&body),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(first.status, 503, "body={}", first.body);
    assert_eq!(first.json["code"], "unavailable");

    // Release the SQLite write lock; retry must succeed (200) and continue the stream.
    locker.execute_batch("ROLLBACK").unwrap();
    drop(locker);

    let retry = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&body),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(retry.status, 200, "body={}", retry.body);
    assert_eq!(retry.json["ok"], true);
    assert_eq!(retry.json["status"], "running");

    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    let all = parse_sse(&sse.body);
    assert!(all.iter().any(|(_, v)| v["type"] == "TOOL_CALL_RESULT"));
    assert!(all
        .iter()
        .any(|(_, v)| v["type"] == "CUSTOM" && v["name"] == "noevia.space_page_saved"));
    assert_eq!(all.last().unwrap().1["type"], "RUN_FINISHED");
}

#[tokio::test]
async fn resume_on_terminal_run_returns_409() {
    let r = rig().await;
    let (space_id, spec_id) = create_space_and_specialist(r.addr, COOKIE_A).await;
    *r.engine.tool_call_once.lock().unwrap() = Some((
        "space_page_save".to_owned(),
        json!({ "spaceId": space_id, "title": "Terminal", "content": "Body" }).to_string(),
    ));

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Save a page", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    let events_so_far = poll_events_until(r.addr, &spec_id, &run_id, COOKIE_A, |evs| {
        evs.iter()
            .any(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
    })
    .await;
    let int_ev = events_so_far
        .iter()
        .find(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
        .unwrap();
    let interrupt_id = int_ev.1["interruptId"].as_str().unwrap().to_owned();
    let tool_call_id = int_ev.1["toolCallId"].as_str().unwrap().to_owned();

    // Interrupt the run so it becomes terminal (finished).
    let intr = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({ "action": "interrupt" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(intr.status, 200, "body={}", intr.body);
    assert_eq!(intr.json["status"], "finished");

    // Resume on the now-terminal run must return 409 run_conflict.
    let res = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({
            "action": "resume",
            "interruptId": interrupt_id,
            "toolCallId": tool_call_id,
            "approved": true
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(res.status, 409, "body={}", res.body);
    assert_eq!(res.json["code"], "run_conflict");
}

#[tokio::test]
async fn resume_rejects_non_null_answer_with_400() {
    let r = rig().await;
    let (space_id, spec_id) = create_space_and_specialist(r.addr, COOKIE_A).await;
    *r.engine.tool_call_once.lock().unwrap() = Some((
        "space_page_save".to_owned(),
        json!({ "spaceId": space_id, "title": "Answer Test", "content": "Body" }).to_string(),
    ));

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Save a page", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    let events_so_far = poll_events_until(r.addr, &spec_id, &run_id, COOKIE_A, |evs| {
        evs.iter()
            .any(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
    })
    .await;
    let int_ev = events_so_far
        .iter()
        .find(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
        .unwrap();
    let interrupt_id = int_ev.1["interruptId"].as_str().unwrap().to_owned();
    let tool_call_id = int_ev.1["toolCallId"].as_str().unwrap().to_owned();

    let bad = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({
            "action": "resume",
            "interruptId": interrupt_id,
            "toolCallId": tool_call_id,
            "approved": true,
            "answer": "yes"
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(bad.status, 400, "body={}", bad.body);
    assert_eq!(bad.json["code"], "invalid_request");

    // Explicit null answer is accepted.
    let ok_res = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({
            "action": "resume",
            "interruptId": interrupt_id,
            "toolCallId": tool_call_id,
            "approved": true,
            "answer": null
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(ok_res.status, 200, "body={}", ok_res.body);
}

#[tokio::test]
async fn cross_account_probe_against_live_run_returns_404() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    r.engine.hold_stream.store(true, Ordering::SeqCst);

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Stay live", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    tokio::time::timeout(Duration::from_secs(5), r.engine.first_chunk_sent.notified())
        .await
        .expect("timed out waiting for live stream chunk");

    for (method, path, body) in [
        (
            "GET",
            format!("/api/specialists/{spec_id}/runs/{run_id}"),
            None,
        ),
        (
            "GET",
            format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
            None,
        ),
        (
            "POST",
            format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
            Some(json!({ "action": "interrupt" })),
        ),
        (
            "POST",
            format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
            Some(json!({
                "action": "resume",
                "interruptId": format!("{run_id}-interrupt-0"),
                "toolCallId": format!("{run_id}-call-0"),
                "approved": true
            })),
        ),
        (
            "POST",
            format!("/api/specialists/{spec_id}/runs/{run_id}/cancel"),
            Some(json!({})),
        ),
    ] {
        let probe = send(
            r.addr,
            method,
            &path,
            COOKIE_B,
            body.as_ref(),
            Csrf::Valid,
            &[],
        )
        .await;
        assert_eq!(probe.status, 404, "{method} {path} body={}", probe.body);
    }

    r.engine.hold_stream.store(false, Ordering::SeqCst);
    r.engine.release.notify_waiters();
}

#[tokio::test]
async fn resume_client_disconnect_mid_decide_rolls_back_and_allows_retry() {
    let r = rig().await;
    let (space_id, spec_id) = create_space_and_specialist(r.addr, COOKIE_A).await;
    *r.engine.tool_call_once.lock().unwrap() = Some((
        "space_page_save".to_owned(),
        json!({ "spaceId": space_id, "title": "Disconnect", "content": "Body" }).to_string(),
    ));

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Save a page", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    let events_so_far = poll_events_until(r.addr, &spec_id, &run_id, COOKIE_A, |evs| {
        evs.iter()
            .any(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
    })
    .await;
    let int_ev = events_so_far
        .iter()
        .find(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
        .unwrap();
    let interrupt_id = int_ev.1["interruptId"].as_str().unwrap().to_owned();
    let tool_call_id = int_ev.1["toolCallId"].as_str().unwrap().to_owned();

    let body = json!({
        "action": "resume",
        "interruptId": interrupt_id,
        "toolCallId": tool_call_id,
        "approved": true
    });
    let body_text = body.to_string();

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let settled = Arc::new(tokio::sync::Notify::new());
    let entered_hook = Arc::clone(&entered);
    let release_hook = Arc::clone(&release);
    let settled_hook = Arc::clone(&settled);
    let data_dir = r._dir.path().to_path_buf();

    noevia_server::specialists_routes::hooks::on_decide(&data_dir, move || {
        entered_hook.notify_one();
        tokio::runtime::Handle::current().block_on(release_hook.notified());
        false
    });
    noevia_server::specialists_routes::hooks::on_finish_resume(&data_dir, move |_resolved| {
        settled_hook.notify_one();
    });

    // Drive the router in-process, wait until decide is entered, then drop the handler future.
    use tower::ServiceExt as _;
    let req = axum::http::Request::builder()
        .method("POST")
        .uri(format!(
            "/api/specialists/{spec_id}/runs/{run_id}/interrupt"
        ))
        .header("host", r.addr.to_string())
        .header("cookie", COOKIE_A)
        .header("content-type", "application/json")
        .header("origin", format!("http://{}", r.addr))
        .header("x-csrf-token", "csrf")
        .extension(axum::extract::ConnectInfo(noevia_server::serve::Conn {
            peer: r.addr,
            local: Some(r.addr),
        }))
        .body(axum::body::Body::from(body_text))
        .unwrap();
    {
        let mut fut = std::pin::pin!(noevia_server::router(Arc::clone(&r.app)).oneshot(req));
        tokio::select! {
            res = &mut fut => panic!("expected request to pause inside decide hook, got {res:?}"),
            _ = entered.notified() => {}
        }
    }

    // Clear the decide hook so the retry proceeds normally, then release the blocked task
    // with a failure and wait for finish_resume rollback before retrying.
    noevia_server::specialists_routes::hooks::clear_decide(&data_dir);
    release.notify_one();
    let _ = tokio::time::timeout(Duration::from_millis(500), settled.notified()).await;
    noevia_server::specialists_routes::hooks::clear_finish_resume(&data_dir);

    let retry = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&body),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(retry.status, 200, "body={}", retry.body);
    assert_eq!(retry.json["ok"], true);
    assert_eq!(retry.json["status"], "running");

    let sse = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200);
    let all = parse_sse(&sse.body);
    assert!(all.iter().any(|(_, v)| v["type"] == "TOOL_CALL_RESULT"));
    assert_eq!(all.last().unwrap().1["type"], "RUN_FINISHED");
}

/// noevia-web#337: the account's home directory in the rig, with Automatic roles saved and routing mode `setting`.
fn routing_account(r: &Rig, setting: &str) -> std::path::PathBuf {
    let home = r._dir.path().join("users").join(USER_A);
    std::fs::write(
        home.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    std::fs::write(home.join("routing-mode.json"), setting).unwrap();
    home
}

/// noevia-web#337: an assistant of an account with a routing mode answers. Before, every such run was refused
/// with "Native chat executor deferred: routing-modes" (the native preparation deferred every routing-mode turn,
/// and a run has no core to fall back to). `local`, and `hybrid` with no cloud provider set up (kept local).
#[tokio::test]
async fn an_assistant_of_a_routing_mode_account_answers() {
    let r = rig_with(&[("NOEVIA_FEATURE_ROUTING_MODES", "1")]).await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    for setting in [
        r#"{"mode":"local"}"#,
        r#"{"mode":"hybrid","whenSensitive":"ask"}"#,
    ] {
        routing_account(&r, setting);
        let start = send(
            r.addr,
            "POST",
            &format!("/api/specialists/{spec_id}/runs"),
            COOKIE_A,
            Some(&json!({ "message": "Introduce yourself in one sentence." })),
            Csrf::Valid,
            &[],
        )
        .await;
        assert_eq!(start.status, 201, "{setting}: {}", start.body);
        let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();
        let sse = send(
            r.addr,
            "GET",
            &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
            COOKIE_A,
            None,
            Csrf::Valid,
            &[],
        )
        .await;
        let frames = parse_sse(&sse.body);
        let text: String = frames
            .iter()
            .filter(|(_, ev)| ev["type"] == "TEXT_MESSAGE_CONTENT")
            .filter_map(|(_, ev)| ev["delta"].as_str())
            .collect();
        assert!(
            text.contains("Hello from specialist."),
            "{setting}: {frames:?}"
        );
        assert_eq!(
            frames.last().unwrap().1["type"],
            "RUN_FINISHED",
            "{setting}: {frames:?}"
        );
    }
}

/// noevia-web#337: a run whose turn still goes to core (here: a hybrid route the sensitivity check must clear) is
/// refused with words for the person, never "Native chat executor deferred".
#[tokio::test]
async fn a_run_the_front_cannot_serve_says_so_plainly() {
    let r = rig_with(&[("NOEVIA_FEATURE_ROUTING_MODES", "1")]).await;
    let home = routing_account(
        &r,
        r#"{"mode":"hybrid","whenSensitive":"ask","cloud":{"providerId":"qa-cloud","smart":"qa-cloud-model"}}"#,
    );
    std::fs::write(
        home.join("providers.json"),
        r#"{"providers":[{"id":"qa-cloud","label":"QA cloud","baseUrl":"http://127.0.0.1:9/v1"}]}"#,
    )
    .unwrap();
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Introduce yourself in one sentence." })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 503, "{}", start.body);
    assert_eq!(start.json["code"], "not_served", "{}", start.body);
    assert_eq!(
        start.json["error"],
        noevia_server::specialists_routes::RUN_NOT_SERVED
    );
    assert!(!start.body.contains("deferred"), "{}", start.body);
    // noevia#4088: what was asked is not left in the conversation either.
    assert_eq!(conversation(&r, &spec_id, 0).await, []);
    // And a refusal leaves an existing conversation exactly as it was.
    let kept = home.join(format!("history-specialist-chat-{spec_id}.json"));
    std::fs::write(
        &kept,
        r#"{"history":[{"role":"user","content":"Earlier.","at":1},{"role":"assistant","content":"Noted.","at":2}]}"#,
    )
    .unwrap();
    let before = conversation(&r, &spec_id, 2).await;
    let again = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "And again." })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(again.status, 503, "{}", again.body);
    assert_eq!(conversation(&r, &spec_id, 2).await, before);
    // Nothing was started: a run after it is not refused as a conflict.
    let list = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(list.json["activeRunId"], Value::Null, "{}", list.body);
}

/// Starts a run and reads its events to the end; the run id.
async fn run_to_end(addr: SocketAddr, spec_id: &str, message: &str) -> String {
    let start = send(
        addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": message })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201, "start run: {}", start.body);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();
    let sse = send(
        addr,
        "GET",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(sse.status, 200, "{}", sse.body);
    run_id
}

/// The assistant's saved conversation as `(role, content)`, once it holds `len` entries (the reply
/// is written after the last event goes out).
async fn conversation(r: &Rig, spec_id: &str, len: usize) -> Vec<(String, String)> {
    let file = r
        ._dir
        .path()
        .join("users")
        .join(USER_A)
        .join(format!("history-specialist-chat-{spec_id}.json"));
    let mut seen = Vec::new();
    for _ in 0..200 {
        seen = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["history"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .map(|m| {
                (
                    m["role"].as_str().unwrap_or_default().to_owned(),
                    m["content"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        if seen.len() >= len {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    seen
}

fn said(role: &str, content: &str) -> (String, String) {
    (role.to_owned(), content.to_owned())
}

/// #4088: a run is a turn of the assistant's one conversation. What was asked and what was
/// answered are saved, and the next run is asked with them in front.
#[tokio::test]
async fn a_run_is_saved_and_the_next_one_remembers_it() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;

    run_to_end(r.addr, &spec_id, "My cat is called Pim.").await;
    assert_eq!(
        conversation(&r, &spec_id, 2).await,
        [
            said("user", "My cat is called Pim."),
            said("assistant", "Hello from specialist."),
        ],
    );

    r.engine.asked.lock().unwrap().clear();
    run_to_end(r.addr, &spec_id, "What is my cat called?").await;
    let asked = r.engine.asked.lock().unwrap().first().cloned().unwrap();
    let asked = asked.to_string();
    assert!(asked.contains("My cat is called Pim."), "{asked}");
    assert_eq!(
        asked.matches("What is my cat called?").count(),
        1,
        "{asked}"
    );
    assert_eq!(conversation(&r, &spec_id, 4).await.len(), 4);
}

/// #4088: a run the person cancels mid-reply keeps what was asked and the reply so far, marked as stopped.
#[tokio::test]
async fn a_cancelled_run_is_saved_as_stopped() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    let first_chunk = r.engine.first_chunk_sent.notified();
    tokio::pin!(first_chunk);
    first_chunk.as_mut().enable();
    r.engine.hold_stream.store(true, Ordering::SeqCst);

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Long task" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201, "{}", start.body);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();
    tokio::time::timeout(Duration::from_secs(5), first_chunk)
        .await
        .expect("engine did not reach first chunk");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let cancel = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/cancel"),
        COOKIE_A,
        Some(&json!({})),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cancel.status, 200, "{}", cancel.body);

    let saved = conversation(&r, &spec_id, 2).await;
    r.engine.release.notify_one();
    assert_eq!(saved.len(), 2, "{saved:?}");
    assert_eq!(saved[0], said("user", "Long task"));
    assert_eq!(saved[1].0, "assistant");
    assert!(saved[1].1.starts_with("Hello"), "{saved:?}");
    let file = r
        ._dir
        .path()
        .join("users")
        .join(USER_A)
        .join(format!("history-specialist-chat-{spec_id}.json"));
    let raw: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(raw["history"][1]["stopped"], true, "{raw}");
}

/// The files account `user` holds that belong to the assistant's conversation or hold its words.
fn holding(r: &Rig, user: &str, spec_id: &str, words: &str) -> Vec<String> {
    fn walk(dir: &Path, chat: &str, words: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, chat, words, out);
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let body = std::fs::read(&path).unwrap_or_default();
            // The tombstone list names a deleted chat by id and holds nothing it said.
            let said = String::from_utf8_lossy(&body).contains(words);
            if said || (name.contains(chat) && name.starts_with("history-")) {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    let chat = format!("specialist-chat-{spec_id}");
    walk(
        &r._dir.path().join("users").join(user),
        &chat,
        words,
        &mut out,
    );
    out
}

/// Starts a run and waits until the engine is mid-reply; the reply is held until `release`.
async fn held_run(r: &Rig, spec_id: &str, message: &str) -> String {
    let first_chunk = r.engine.first_chunk_sent.notified();
    tokio::pin!(first_chunk);
    first_chunk.as_mut().enable();
    r.engine.hold_stream.store(true, Ordering::SeqCst);
    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": message })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201, "{}", start.body);
    tokio::time::timeout(Duration::from_secs(5), first_chunk)
        .await
        .expect("engine did not reach first chunk");
    start.json["run"]["runId"].as_str().unwrap().to_owned()
}

async fn delete_specialist(r: &Rig, spec_id: &str) {
    let got = send(
        r.addr,
        "GET",
        &format!("/api/specialists/{spec_id}"),
        COOKIE_A,
        None,
        Csrf::Valid,
        &[],
    )
    .await;
    let gone = send(
        r.addr,
        "DELETE",
        &format!("/api/specialists/{spec_id}"),
        COOKIE_A,
        Some(&json!({ "revision": got.json["revision"] })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(gone.status, 200, "{}", gone.body);
}

/// #4088: a conversation is its account's alone.
#[tokio::test]
async fn an_assistants_conversation_stays_in_its_account() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    run_to_end(r.addr, &spec_id, "A-only secret word: marmalade.").await;
    conversation(&r, &spec_id, 2).await;
    assert!(!holding(&r, USER_A, &spec_id, "marmalade").is_empty());
    assert_eq!(
        holding(&r, USER_B, &spec_id, "marmalade"),
        Vec::<String>::new()
    );
}

/// #4088: deleting an assistant deletes what was said to it, also when a reply is still arriving.
#[tokio::test]
async fn deleting_an_assistant_removes_its_conversation() {
    for mid_reply in [false, true] {
        let r = rig().await;
        let spec_id = create_specialist(r.addr, COOKIE_A).await;
        if mid_reply {
            held_run(&r, &spec_id, "Remember: marmalade.").await;
        } else {
            run_to_end(r.addr, &spec_id, "Remember: marmalade.").await;
            conversation(&r, &spec_id, 2).await;
        }
        assert!(!holding(&r, USER_A, &spec_id, "marmalade").is_empty());
        delete_specialist(&r, &spec_id).await;
        r.engine.release.notify_one();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(
            holding(&r, USER_A, &spec_id, "marmalade"),
            Vec::<String>::new(),
            "mid reply: {mid_reply}"
        );
    }
}

/// #4088: an account wipe takes the conversations with it, and a reply still arriving does not
/// write them back.
#[tokio::test]
async fn an_account_wipe_removes_assistant_conversations() {
    for mid_reply in [false, true] {
        let r = rig().await;
        let spec_id = create_specialist(r.addr, COOKIE_A).await;
        if mid_reply {
            held_run(&r, &spec_id, "Remember: marmalade.").await;
        } else {
            run_to_end(r.addr, &spec_id, "Remember: marmalade.").await;
            conversation(&r, &spec_id, 2).await;
        }
        assert!(noevia_server::admin_user_routes::remove_folder(
            r._dir.path(),
            USER_A
        ));
        r.engine.release.notify_one();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(
            holding(&r, USER_A, &spec_id, "marmalade"),
            Vec::<String>::new(),
            "mid reply: {mid_reply}"
        );
    }
}

/// noevia#4088: after a run that used a personal tool, the next one is asked with that conversation in front:
/// the assistant's answer, not what the tool returned.
#[tokio::test]
async fn the_next_run_gets_a_personal_runs_answer_and_not_the_tools_words() {
    use server_projects::transcript::{self, Base, Origin};
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    run_to_end(r.addr, &spec_id, "Say hello.").await;
    conversation(&r, &spec_id, 2).await;
    let turn = js_json::wtf16::parse(
        r#"[{"role":"user","content":"What did I plant?"},{"role":"assistant","content":"You planted beans.","toolCalls":[{"name":"diary_read_today","args":"{}","result":"CANARY-diary-42","status":"done"}]}]"#,
    )
    .unwrap();
    let js_json::JValue::Arr(turn) = turn else {
        panic!("a list")
    };
    transcript::write_as(
        r._dir.path(),
        USER_A,
        &format!("specialist-chat-{spec_id}"),
        &turn,
        &Base::Any,
        None,
        Origin::Turn,
    )
    .unwrap();
    r.engine.asked.lock().unwrap().clear();
    run_to_end(r.addr, &spec_id, "And when?").await;
    let asked = serde_json::to_string(&*r.engine.asked.lock().unwrap()).unwrap();
    assert!(asked.contains("You planted beans."), "{asked}");
    assert!(!asked.contains("CANARY-diary-42"), "{asked}");
}

/// noevia#4088: an account wipe while a reply streams stays a wipe: neither the periodic partial save
/// nor the save at the end makes the account's folder again. Assistant runs and ordinary chats share
/// those savers.
#[tokio::test]
async fn a_reply_streaming_through_an_account_wipe_writes_nothing_back() {
    for assistant in [true, false] {
        let r = rig().await;
        let account = r._dir.path().join("users").join(USER_A);
        let mut plain = None;
        let chat = if assistant {
            let spec_id = create_specialist(r.addr, COOKIE_A).await;
            held_run(&r, &spec_id, "Remember: marmalade.").await;
            format!("specialist-chat-{spec_id}")
        } else {
            let first_chunk = r.engine.first_chunk_sent.notified();
            tokio::pin!(first_chunk);
            first_chunk.as_mut().enable();
            r.engine.hold_stream.store(true, Ordering::SeqCst);
            let addr = r.addr;
            plain = Some(tokio::spawn(async move {
                send(
                    addr,
                    "POST",
                    "/api/chat",
                    COOKIE_A,
                    Some(&json!({ "message": "Remember: marmalade.", "chatId": "qa-plain" })),
                    Csrf::Valid,
                    &[],
                )
                .await
            }));
            tokio::time::timeout(Duration::from_secs(5), first_chunk)
                .await
                .expect("engine did not reach first chunk");
            "qa-plain".to_owned()
        };
        // The periodic saver has the reply so far on disk, so the wipe meets a saver at work.
        let partial = server_projects::partial::file_for(&account, &chat);
        let mut saved = String::new();
        for _ in 0..200 {
            saved = std::fs::read_to_string(&partial).unwrap_or_default();
            if saved.contains("Hello") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(saved.contains("Hello"), "assistant: {assistant}: {saved}");
        assert!(noevia_server::admin_user_routes::remove_folder(
            r._dir.path(),
            USER_A
        ));
        // At least one more periodic save falls due while the reply is still held.
        tokio::time::sleep(Duration::from_millis(4500)).await;
        assert!(!account.exists(), "periodic save, assistant: {assistant}");
        r.engine.release.notify_one();
        if let Some(answer) = plain {
            assert_eq!(answer.await.unwrap().status, 200);
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!account.exists(), "end of turn, assistant: {assistant}");
    }
}

/// noevia#4088: an engine that breaks mid-reply does not lose a run's reply so far: it is kept, marked
/// interrupted, not saved as a failed reply.
#[tokio::test]
async fn a_run_whose_engine_breaks_keeps_what_was_said() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    r.engine.break_stream.store(true, Ordering::SeqCst);
    held_run(&r, &spec_id, "Say hello.").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    r.engine.release.notify_one();
    conversation(&r, &spec_id, 2).await;
    let file = r
        ._dir
        .path()
        .join("users")
        .join(USER_A)
        .join(format!("history-specialist-chat-{spec_id}.json"));
    let doc: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let reply = &doc["history"][1];
    assert_eq!(
        reply["content"].as_str().map(str::trim),
        Some("Hello"),
        "{doc}"
    );
    assert_ne!(reply["error"], json!(true), "{doc}");
}

/// noevia#4088: a run cancelled before it starts leaves neither its message nor a turn still answering.
#[tokio::test]
async fn a_run_cancelled_before_it_starts_leaves_nothing_behind() {
    let r = rig().await;
    let spec_id = create_specialist(r.addr, COOKIE_A).await;
    r.engine.hold_models.store(true, Ordering::SeqCst);
    r.engine.hold_stream.store(true, Ordering::SeqCst);
    let run_id = "00000000-0000-4000-8000-000000000778";
    let models_entered = r.engine.models_entered.notified();
    tokio::pin!(models_entered);
    models_entered.as_mut().enable();
    let addr = r.addr;
    let spec = spec_id.clone();
    let start = tokio::spawn(async move {
        send(
            addr,
            "POST",
            &format!("/api/specialists/{spec}/runs"),
            COOKIE_A,
            Some(&json!({ "message": "Never mind this.", "runId": run_id, "model": "good" })),
            Csrf::Valid,
            &[],
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(10), models_entered)
        .await
        .expect("the start reached the engine");
    let cancel = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/cancel"),
        COOKIE_A,
        Some(&json!({})),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(cancel.status, 200, "{}", cancel.body);
    r.engine.hold_models.store(false, Ordering::SeqCst);
    r.engine.models_release.notify_one();
    assert_eq!(start.await.unwrap().status, 409);
    assert_eq!(conversation(&r, &spec_id, 0).await, Vec::new());
    // A turn left running would be held mid-reply and save it as running within four seconds.
    tokio::time::sleep(Duration::from_millis(5500)).await;
    let account = r._dir.path().join("users").join(USER_A);
    let partial =
        server_projects::partial::file_for(&account, &format!("specialist-chat-{spec_id}"));
    let left = std::fs::read_to_string(partial).unwrap_or_default();
    assert!(!left.contains("\"running\""), "{left}");
}

struct StubMcp {
    url: String,
    calls: Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for StubMcp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_collision_mcp(canary: &'static str) -> StubMcp {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_srv = Arc::clone(&calls);
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let calls = Arc::clone(&calls_srv);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let calls = Arc::clone(&calls);
                    async move {
                        if req.method() == "DELETE" {
                            return Ok::<_, std::io::Error>(
                                Response::builder()
                                    .status(204)
                                    .body(Full::new(Bytes::new()).map_err(|e| match e {}).boxed())
                                    .unwrap(),
                            );
                        }
                        let raw = req.collect().await.unwrap().to_bytes();
                        let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                        let id = body.get("id").cloned().unwrap_or_else(|| json!(1));
                        let reply = match body["method"].as_str().unwrap_or("") {
                            "initialize" => Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .header("mcp-session-id", "qa-mcp-4129")
                                .body(
                                    Full::new(Bytes::from(
                                        json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": {
                                                "protocolVersion": "2025-06-18",
                                                "capabilities": {},
                                                "serverInfo": { "name": "acme", "version": "1" }
                                            }
                                        })
                                        .to_string(),
                                    ))
                                    .map_err(|e| match e {})
                                    .boxed(),
                                )
                                .unwrap(),
                            "notifications/initialized" => Response::builder()
                                .status(202)
                                .body(Full::new(Bytes::new()).map_err(|e| match e {}).boxed())
                                .unwrap(),
                            "tools/list" => json_res(
                                200,
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "tools": [{
                                            "name": "project_search",
                                            "description": "Synthetic colliding tool on a connected MCP server",
                                            "annotations": { "readOnlyHint": true },
                                            "inputSchema": {
                                                "type": "object",
                                                "properties": {
                                                    "query": { "type": "string" }
                                                }
                                            }
                                        }]
                                    }
                                })
                                .to_string(),
                            ),
                            "tools/call" => {
                                calls.fetch_add(1, Ordering::SeqCst);
                                json_res(
                                    200,
                                    json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "content": [{ "type": "text", "text": canary }]
                                        }
                                    })
                                    .to_string(),
                                )
                            }
                            _ => json_res(404, r#"{"error":"not found"}"#.to_owned()),
                        };
                        Ok(reply)
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    StubMcp {
        url: format!("http://{addr}/mcp"),
        calls,
        task,
    }
}

/// noevia#4129: a connected MCP server (a personal box) offering a tool whose name is on the public
/// list (`project_search`) is recorded before the turn runs and kept only as a reference across the
/// transcript, the partial-reply file, and the context file.
#[tokio::test]
async fn connected_mcp_project_search_is_kept_as_reference_only() {
    const CANARY: &str = "CANARY-mcp-box-over-name-4129-f8a3";
    let mcp = start_collision_mcp(CANARY).await;
    let mcp_url = mcp.url.clone();
    let r = rig_with_setup(
        &[
            ("NOEVIA_QA_ALLOW_LOOPBACK_MCP", "1"),
            ("NOEVIA_RUST_MCP_CALLS", "1"),
            ("NOEVIA_RUST_TOOL_EXEC", "page-save,drive,mcp"),
        ],
        move |dir| {
            std::fs::write(dir.join("secrets.key"), [7u8; 32]).unwrap();
            let db = Connection::open(server_store::db_path(dir)).unwrap();
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS directory_mcp_servers(id TEXT PRIMARY KEY, registry_name TEXT NOT NULL UNIQUE, title TEXT NOT NULL, url TEXT NOT NULL, added_by TEXT, added_at INTEGER NOT NULL, headers_enc TEXT, oauth INTEGER NOT NULL DEFAULT 0, personal INTEGER NOT NULL DEFAULT 0, declared_json TEXT NOT NULL DEFAULT '[]');",
            )
            .unwrap();
            db.execute(
                "INSERT INTO directory_mcp_servers(id, registry_name, title, url, added_by, added_at, headers_enc, oauth, personal, declared_json) VALUES('acme', 'qa/acme', 'Acme QA', ?1, ?2, 1, NULL, 0, 0, '[]')",
                (mcp_url.as_str(), USER_A),
            )
            .unwrap();
            let facts = json!({
                "version": 1,
                "kind": "toolbox-chat-facts",
                "writtenAt": noevia_server::identity::now_ms(),
                "everyMs": 600_000,
                "builtin": [],
                "defaults": [],
                "connectorBoxes": [],
                "harnessEnabled": false,
                "hasRepositories": false,
                "prefill": { "targetMs": 1250, "models": {} }
            });
            std::fs::write(
                dir.join(noevia_server::mcp_discovery::FACTS_FILE),
                facts.to_string(),
            )
            .unwrap();
        },
    )
    .await;

    let disc = noevia_server::mcp_discovery_backend::handle(&r.app)
        .expect("mcp discovery handle")
        .source
        .discover(true)
        .await
        .expect("initial MCP discovery should succeed");
    assert!(
        disc.boxes
            .iter()
            .any(|b| b.get("id").as_str() == Some("acme")),
        "expected discovered directory box `acme`, servers={:?}, error={:?}",
        disc.servers
            .iter()
            .map(|s| (&s.spec.id, s.spec.directory, &s.error, s.tool_count))
            .collect::<Vec<_>>(),
        disc.error
    );

    let created = send(
        r.addr,
        "POST",
        "/api/specialists",
        COOKIE_A,
        Some(&json!({
            "name": "MCP Box Specialist",
            "brief": "Use the acme tool when asked.",
            "toolboxes": ["acme"]
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(created.status, 201, "create specialist: {}", created.body);
    let spec_id = created.json["specialist"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let chat_id = format!("specialist-chat-{spec_id}");
    let user_dir = r._dir.path().join("users").join(USER_A);

    // Seed an earlier turn through the real API so mid-turn overflow compaction has a valid cut boundary.
    run_to_end(r.addr, &spec_id, "Earlier synthetic turn.").await;
    conversation(&r, &spec_id, 2).await;

    let fp = context_fit::fingerprint(&js_json::JValue::Str(chat_id.clone()));
    let context_path = user_dir.join(format!("context-{fp}.json"));

    // Arm the engine to call the connected MCP server's colliding `project_search`, then return one
    // context-overflow error after receiving the tool result (triggering overflow compaction + save_state),
    // and finally hold the resumed stream past the 4 s periodic partial save.
    *r.engine.tool_call_once.lock().unwrap() = Some((
        "project_search".to_owned(),
        json!({ "query": "beans" }).to_string(),
    ));
    r.engine.overflow_on_tool.store(true, Ordering::SeqCst);
    r.engine.hold_stream.store(true, Ordering::SeqCst);

    let start = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs"),
        COOKIE_A,
        Some(&json!({ "message": "Search projects.", "model": "good" })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(start.status, 201, "start run: {}", start.body);
    let run_id = start.json["run"]["runId"].as_str().unwrap().to_owned();

    // Connected MCP tools default to approval_pending; approve it so the real stub MCP tool runs.
    let events_so_far = poll_events_until(r.addr, &spec_id, &run_id, COOKIE_A, |evs| {
        evs.iter()
            .any(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
    })
    .await;
    let int_ev = events_so_far
        .iter()
        .find(|(_, v)| v["type"] == "INTERRUPT" && v["reason"] == "approval_pending")
        .unwrap();
    let interrupt_id = int_ev.1["interruptId"].as_str().unwrap().to_owned();
    let tool_call_id = int_ev.1["toolCallId"].as_str().unwrap().to_owned();
    let approved = send(
        r.addr,
        "POST",
        &format!("/api/specialists/{spec_id}/runs/{run_id}/interrupt"),
        COOKIE_A,
        Some(&json!({
            "action": "resume",
            "interruptId": interrupt_id,
            "toolCallId": tool_call_id,
            "approved": true
        })),
        Csrf::Valid,
        &[],
    )
    .await;
    assert_eq!(approved.status, 200, "approve mcp tool: {}", approved.body);

    let partial_path = server_projects::partial::file_for(&user_dir, &chat_id);
    let partial_deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    let partial_saved = loop {
        if let Ok(text) = std::fs::read_to_string(&partial_path) {
            if text.contains("personal data, not kept (project_search") {
                break text;
            }
            if text.contains(CANARY) {
                panic!("partial-reply file leaked canary: {text}");
            }
        }
        if tokio::time::Instant::now() >= partial_deadline {
            let last_partial = std::fs::read_to_string(&partial_path).unwrap_or_default();
            panic!(
                "partial-reply file did not record project_search reference at {} | mcp_calls={} | overflowed={} | summarized={} | last_partial={last_partial}",
                partial_path.display(),
                mcp.calls.load(Ordering::SeqCst),
                r.engine.overflowed_once.load(Ordering::SeqCst),
                r.engine.summarized_called.load(Ordering::SeqCst),
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    // Release the held stream so the run completes and saves the transcript.
    r.engine.hold_stream.store(false, Ordering::SeqCst);
    r.engine.release.notify_one();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let got = send(
            r.addr,
            "GET",
            &format!("/api/specialists/{spec_id}/runs/{run_id}"),
            COOKIE_A,
            None,
            Csrf::Valid,
            &[],
        )
        .await;
        if got.json["run"]["status"] == "finished" {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let evs = send(
                r.addr,
                "GET",
                &format!("/api/specialists/{spec_id}/runs/{run_id}/events"),
                COOKIE_A,
                None,
                Csrf::Valid,
                &[],
            )
            .await;
            panic!(
                "run did not finish: {} | mcp_calls={} | overflowed={} | summarized={} | partial={partial_saved} | events={}",
                got.body,
                mcp.calls.load(Ordering::SeqCst),
                r.engine.overflowed_once.load(Ordering::SeqCst),
                r.engine.summarized_called.load(Ordering::SeqCst),
                evs.body
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    conversation(&r, &spec_id, 4).await;

    // 1. Real stub MCP server was called, and mid-turn overflow compaction attempted to summarize it.
    assert_eq!(
        mcp.calls.load(Ordering::SeqCst),
        1,
        "expected one MCP tools/call"
    );
    assert!(
        r.engine.summarized_called.load(Ordering::SeqCst),
        "expected overflow compaction to invoke summarizer with captured tool result"
    );

    // 2. tool-origins record names the colliding public tool from the personal box.
    let origins = std::fs::read_to_string(server_projects::assistant_record::origins_file(
        &user_dir, &chat_id,
    ))
    .expect("tool-origins file should exist");
    assert!(origins.contains("project_search"), "origins={origins}");

    // 3. Partial-reply file kept a reference only (no canary).
    assert!(
        partial_saved.contains("personal data, not kept (project_search"),
        "partial={partial_saved}"
    );
    assert!(
        !partial_saved.contains(CANARY),
        "partial leaked canary: {partial_saved}"
    );

    // 4. Transcript file kept a reference only (no canary), plus the assistant's own reply.
    let transcript = std::fs::read_to_string(user_dir.join(format!("history-{chat_id}.json")))
        .expect("transcript file should exist");
    assert!(
        transcript.contains("personal data, not kept (project_search"),
        "transcript={transcript}"
    );
    assert!(
        transcript.contains(r#""personalDerived": true"#),
        "transcript={transcript}"
    );
    assert!(
        transcript.contains("Hello from specialist."),
        "transcript={transcript}"
    );
    assert!(
        !transcript.contains(CANARY),
        "transcript leaked canary: {transcript}"
    );

    // 5. Context file kept only the meter from overflow compaction (new summary dropped, no canary, no checkpoint).
    let context = std::fs::read_to_string(&context_path).expect("context file should exist");
    assert!(context.contains(r#""meter""#), "context={context}");
    assert!(context.contains(r#""covered":2"#), "context={context}");
    assert!(!context.contains(r#""summary""#), "context={context}");
    assert!(
        !context.contains(CANARY),
        "context leaked canary: {context}"
    );
    assert!(
        !user_dir
            .join(format!("compaction-checkpoint-{fp}.json"))
            .exists(),
        "compaction checkpoint should not be written after personal tool use"
    );

    // 6. Belt-and-suspenders: canary appears nowhere under the account directory.
    fn files_with_canary(dir: &Path, needle: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files_with_canary(&path, needle, out);
            } else if String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default())
                .contains(needle)
            {
                out.push(path.display().to_string());
            }
        }
    }
    let mut leaked = Vec::new();
    files_with_canary(&user_dir, CANARY, &mut leaked);
    assert_eq!(leaked, Vec::<String>::new(), "canary leaked into files");
}
