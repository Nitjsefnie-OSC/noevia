//! Regression / oracle tests for sbstndalton/noevia#3307:
//! Under Node-free boot (`NOEVIA_FRONT_ONLY=1`, as started by `web-supervisor.sh` with
//! `NOEVIA_RUST_SUPERVISOR=1`), `NOEVIA_PROJECT_STORE_TOKEN` is intentionally omitted because
//! there is no Node process to share a loopback secret with. `POST /api/chat` must allow native
//! paths (`chat_admission`, `chat_edge`, `code_routes::cowork`, `chat_prepare_native`) to serve
//! without requiring `NOEVIA_PROJECT_STORE_TOKEN`, while failing closed with 502 (and zero calls
//! to Node) whenever a request defers to the legacy relay.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use noevia_server::config::Config;
use noevia_server::serve::{serve, Limits};
use server_store::rusqlite::Connection;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[path = "support/native_catalogue.rs"]
mod native_catalogue;

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const CODE: &str = "synthetic-nodeoff-chat-code";
const ORIGIN: &str = "http://127.0.0.1:18021";
const START: &str = "0123456789abcdef0123456789abcdef";
const CARD_ASK: &str = "QA synthetic: ask me with a card";
const CARD: &str = r#"{"v":1,"nodes":[{"type":"choices","id":"drink","mode":"single","options":[{"id":"a","label":"Tea"},{"id":"b","label":"Coffee"}]}]}"#;
const UNAVAILABLE_BODY: &str = r#"{"error":"The server is not answering. Please retry."}"#;

type UpBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

fn json_res(status: u16, body: String) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body)).map_err(|e| match e {}).boxed())
        .unwrap()
}

/// Sentinel upstream standing in for absent Node: records every request that ever tries to reach
/// `NOEVIA_LEGACY_UPSTREAM` so tests can assert zero Node traffic.
struct SentinelNode {
    addr: SocketAddr,
    hits: Mutex<Vec<String>>,
}

async fn sentinel_node() -> Arc<SentinelNode> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let node = Arc::new(SentinelNode {
        addr: listener.local_addr().unwrap(),
        hits: Mutex::new(Vec::new()),
    });
    let n = Arc::clone(&node);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let n = Arc::clone(&n);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let n = Arc::clone(&n);
                    async move {
                        let line = format!("{} {}", req.method(), req.uri().path());
                        n.hits.lock().unwrap().push(line);
                        Ok::<_, std::io::Error>(json_res(
                            503,
                            r#"{"error":"node absent","code":"QA_NODE_OFF"}"#.to_owned(),
                        ))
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
    node
}

/// Synthetic local llama.cpp engine answering `/v1/models`, `/props`, `/gate/*` (404), and
/// `/v1/chat/completions`.
struct MockEngine {
    addr: SocketAddr,
    chat_requests: Mutex<Vec<serde_json::Value>>,
    /// While set to [`MODELS`] or [`ANSWER`], that waits, and the turn that asked for it with it; `held` counts those.
    hold: tokio::sync::watch::Sender<Option<&'static str>>,
    held: std::sync::atomic::AtomicUsize,
}

/// The engine's model list, asked for while a turn is prepared.
const MODELS: &str = "models";
/// A streamed reply, its request already in `chat_requests`.
const ANSWER: &str = "answer";

impl MockEngine {
    async fn wait(&self, what: &'static str) {
        let mut hold = self.hold.subscribe();
        if *hold.borrow() == Some(what) {
            self.held.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = hold.wait_for(|h| *h != Some(what)).await;
        }
    }
}

async fn mock_engine() -> Arc<MockEngine> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eng = Arc::new(MockEngine {
        addr: listener.local_addr().unwrap(),
        chat_requests: Mutex::new(Vec::new()),
        hold: tokio::sync::watch::Sender::new(None),
        held: std::sync::atomic::AtomicUsize::new(0),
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
                        if path.starts_with("/gate/") {
                            return Ok::<_, std::io::Error>(json_res(
                                404,
                                r#"{"error":"no gate here"}"#.to_owned(),
                            ));
                        }
                        if path == "/models" || path == "/v1/models" {
                            e.wait(MODELS).await;
                            let body = serde_json::json!({
                                "object": "list",
                                "data": [
                                    { "id": "good", "status": { "value": "loaded", "args": [] } }
                                ]
                            })
                            .to_string();
                            return Ok(json_res(200, body));
                        }
                        if path == "/props" {
                            return Ok(json_res(
                                200,
                                r#"{"n_ctx":16384,"default_generation_settings":{"n_ctx":16384},"total_slots":2,"build_info":"qa-stub"}"#.to_owned(),
                            ));
                        }
                        if method == "POST" && path == "/v1/chat/completions" {
                            let v: serde_json::Value =
                                serde_json::from_slice(&raw).unwrap_or_default();
                            e.chat_requests.lock().unwrap().push(v.clone());
                            let model = v
                                .get("model")
                                .and_then(|x| x.as_str())
                                .unwrap_or("good")
                                .to_owned();
                            let stream = v.get("stream").and_then(|x| x.as_bool()).unwrap_or(false);
                            if !stream {
                                return Ok(json_res(
                                    200,
                                    serde_json::json!({
                                        "id": "qa-title",
                                        "object": "chat.completion",
                                        "created": 0,
                                        "model": model,
                                        "choices": [{ "index": 0, "message": { "role": "assistant", "content": "QA Title" }, "finish_reason": "stop" }],
                                        "usage": { "prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8 }
                                    })
                                    .to_string(),
                                ));
                            }
                            e.wait(ANSWER).await;
                            // A model that shows a card when asked for one and offered the tool.
                            let last = v["messages"].as_array().and_then(|m| m.last());
                            let asked = last.is_some_and(|m| {
                                m["role"] == "user" && m["content"].to_string().contains(CARD_ASK)
                            });
                            if asked && v["tools"].to_string().contains("render_ui") {
                                let chunk = serde_json::json!({"id": "qa-1", "object": "chat.completion.chunk", "created": 0, "model": model, "choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "render_ui", "arguments": CARD}}]}, "finish_reason": "tool_calls"}]});
                                return Ok(Response::builder()
                                    .status(200)
                                    .header("content-type", "text/event-stream")
                                    .body(
                                        Full::new(Bytes::from(format!(
                                            "data: {chunk}\n\ndata: [DONE]\n\n"
                                        )))
                                        .map_err(|err| match err {})
                                        .boxed(),
                                    )
                                    .unwrap());
                            }
                            let sse = format!(
                                "data: {{\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"Hello Node-free.\"}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}}}\n\ndata: [DONE]\n\n"
                            );
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "text/event-stream")
                                .body(
                                    Full::new(Bytes::from(sse))
                                        .map_err(|err| match err {})
                                        .boxed(),
                                )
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

/// Base Node-free environment: matches `web-supervisor.sh` under `NOEVIA_RUST_SUPERVISOR=1` —
/// `NOEVIA_FRONT_ONLY=1` and NO `NOEVIA_PROJECT_STORE_TOKEN` or `NOEVIA_PROJECT_STORE_PORT`.
fn nodeoff_env(
    data: &Path,
    node_addr: SocketAddr,
    engine_addr: SocketAddr,
    prepare_on: bool,
) -> HashMap<&'static str, String> {
    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_FRONT_ONLY", "1".into());
    env.insert("NOEVIA_LEGACY_UPSTREAM", format!("http://{node_addr}"));
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", ORIGIN.into());
    env.insert("NOEVIA_START_ID", START.into());
    env.insert("MODEL_MANAGER_KIND", "llamacpp".into());
    env.insert("INFERENCE_BASE_URL", format!("http://{engine_addr}"));
    env.insert("NOEVIA_CHAT_EXECUTOR", "native".into());
    env.insert(
        "NOEVIA_RUST_CHAT_PREPARE",
        if prepare_on { "1" } else { "0" }.into(),
    );
    env.insert("NOEVIA_RUST_ADMISSION_LATCH", "rust".into());
    env.insert("NOEVIA_RUST_AUTO_ROLES_NATIVE", "1".into());
    env.insert("NOEVIA_RUST_LOAD_REFUSAL", "rust".into());
    env.insert("NOEVIA_RUST_INFERENCE_BUDGET", "1".into());
    env.insert("NOEVIA_RUST_TURN_FENCE", "1".into());
    let ini_path = data.join("models.ini");
    std::fs::write(
        &ini_path,
        "[good]\nmodel = /nonexistent/good.gguf\nctx-size = 16384\n",
    )
    .unwrap();
    env.insert("LLAMACPP_PRESETS_PATH", ini_path.display().to_string());
    env
}

/// Process-wide native admission latch installed WITHOUT `NOEVIA_PROJECT_STORE_TOKEN`.
fn ensure_nodeoff_latch() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("nodeoff-shared-latch".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let node = sentinel_node().await;
                    let engine = mock_engine().await;
                    let dir = tempfile::tempdir().unwrap();
                    let data = dir.path().to_path_buf();
                    let env = nodeoff_env(&data, node.addr, engine.addr, true);
                    assert!(
                        !env.contains_key("NOEVIA_PROJECT_STORE_TOKEN"),
                        "shared latch env must omit NOEVIA_PROJECT_STORE_TOKEN"
                    );
                    let app = noevia_server::App::new(
                        Config::from_lookup(|k| env.get(k).cloned()).unwrap(),
                    );
                    let _ = noevia_server::model_maint::admission_latch::install(
                        &app.config.maint,
                        app.config.autotune.as_ref(),
                        false,
                    );
                    tx.send(()).unwrap();
                    let _keep = (node, engine, app, dir);
                    std::future::pending::<()>().await;
                });
            })
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(30))
            .expect("nodeoff shared latch did not start");
    });
}

struct TestFront {
    app: Arc<noevia_server::App>,
    _dir: tempfile::TempDir,
    data: std::path::PathBuf,
    user_dir: std::path::PathBuf,
    addr: SocketAddr,
    jar: String,
    csrf: String,
    node: Arc<SentinelNode>,
    engine: Arc<MockEngine>,
}

async fn spawn_front(prepare_on: bool, overrides: &[(&'static str, Option<&str>)]) -> TestFront {
    ensure_nodeoff_latch();
    let node = sentinel_node().await;
    let engine = mock_engine().await;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let c = Connection::open(server_store::db_path(&data)).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    c.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(CODE)],
    )
    .unwrap();
    let mut env = nodeoff_env(&data, node.addr, engine.addr, prepare_on);
    for &(k, v) in overrides {
        match v {
            Some(val) => {
                env.insert(k, val.to_owned());
            }
            None => {
                env.remove(k);
            }
        }
    }
    // The build host's own processes are not this front's container: any `node` process on the host (a CI
    // runner, an n8n container) would read as Node being present and keep the revoke pending for ever. The
    // sampler reads an empty process table, so only the dead address speaks (as chat_fence_inprocess.rs does).
    let procs = data.join("empty-proc");
    std::fs::create_dir_all(&procs).unwrap();
    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let authority = config.node_presence.authority().to_owned();
    let config = config.with_node_presence(Arc::new(
        noevia_server::node_presence::NodePresence::with_settle(
            &authority,
            noevia_server::node_presence::SETTLE,
            &procs,
        ),
    ));
    let app = noevia_server::App::new(config);
    // As main.rs does at boot: a no-op unless NOEVIA_RUST_NODE_PRESENCE_EAGER=1 and a reader is on.
    app.start_node_presence();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    let setup = format!(
        r#"{{"setupCode":"{CODE}","username":"owner","password":"synthetic nodeoff password","diaryEnabled":false}}"#
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST /api/setup/complete HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{setup}",
        setup.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("HTTP/1.1 201"), "{text}");
    let cookies: Vec<String> = text
        .lines()
        .filter_map(|l| {
            l.strip_prefix("set-cookie: ")
                .map(|v| v.split(';').next().unwrap().to_string())
        })
        .collect();
    let csrf = cookies[1].split_once('=').unwrap().1.to_string();
    let jar = cookies.join("; ");
    let user: String = c
        .query_row("SELECT id FROM users", [], |r| r.get(0))
        .unwrap();
    let user_dir = server_projects::store::user_dir(&data, &user).unwrap();
    assert!(
        !user_dir.exists(),
        "brand-new Node-free account starts with no user_dir on disk"
    );
    node.hits.lock().unwrap().clear();
    TestFront {
        app,
        _dir: dir,
        data,
        user_dir,
        addr,
        jar,
        csrf,
        node,
        engine,
    }
}

async fn send_json(
    addr: SocketAddr,
    method: &str,
    path: &str,
    jar: Option<&str>,
    csrf: Option<&str>,
    body: &str,
) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut hdrs = format!(
        "{method} {path} HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n",
        body.len()
    );
    if let Some(j) = jar {
        hdrs.push_str(&format!("cookie: {j}\r\n"));
    }
    if let Some(c) = csrf {
        hdrs.push_str(&format!("x-csrf-token: {c}\r\n"));
    }
    hdrs.push_str("\r\n");
    s.write_all(hdrs.as_bytes()).await.unwrap();
    s.write_all(body.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let raw = String::from_utf8(out).unwrap();
    let (head, rest) = raw.split_once("\r\n\r\n").unwrap();
    let status = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    (status, head.to_owned(), rest.to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn nodeoff_chat_serves_manual_auto_and_missing_project_without_project_store_token() {
    // Run B switches: full native chat stack, NOEVIA_FRONT_ONLY=1, NO NOEVIA_PROJECT_STORE_TOKEN.
    let f = spawn_front(
        true,
        &[
            ("NOEVIA_RUST_CHAT_FENCE", Some("1")),
            ("NOEVIA_RUST_CHAT_SAVES", Some("1")),
            ("NOEVIA_RUST_CHAT_BRIDGES", Some("1")),
            ("NOEVIA_RUST_USAGE_WRITES", Some("1")),
            ("NOEVIA_RUST_MAINT_AUTHORITY", Some("1")),
            ("NOEVIA_RUST_ADMISSION_AUTHORITY", Some("1")),
        ],
    )
    .await;

    // 1. Unauthenticated POST /api/chat -> 401.
    let (status, _, _) = send_json(
        f.addr,
        "POST",
        "/api/chat",
        None,
        None,
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9601","message":"anon","history":[]}"#,
    )
    .await;
    assert_eq!(status, 401);

    // 2. Manual default turn -> 200 SSE stream, zero Node hits.
    let (status, head, body) = send_json(
        f.addr,
        "POST",
        "/api/chat",
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9602","message":"QA synthetic: manual default turn","history":[]}"#,
    )
    .await;
    assert_eq!(status, 200, "manual-default failed: {head}\n{body}");
    assert!(
        f.user_dir.is_dir(),
        "first Node-free POST /api/chat must materialize user_dir"
    );
    assert!(
        head.to_ascii_lowercase()
            .contains("content-type: text/event-stream"),
        "expected SSE content-type, got: {head}"
    );
    assert!(
        body.contains("Hello Node-free."),
        "expected streamed delta, got: {body}"
    );
    assert!(
        body.contains(r#""type":"done""#),
        "expected done frame: {body}"
    );

    // 3. Configure auto-roles natively, then run an Automatic turn -> 200 SSE stream.
    let (status, _, rbody) = send_json(
        f.addr,
        "PUT",
        "/api/auto-roles",
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"fast":"good","smart":"good","code":"good"}"#,
    )
    .await;
    assert_eq!(status, 200, "auto-roles put failed: {rbody}");

    let (status, head, body) = send_json(
        f.addr,
        "POST",
        "/api/chat",
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9603","message":"QA synthetic: hi, how are you today?","history":[]}"#,
    )
    .await;
    assert_eq!(status, 200, "auto-fast failed: {head}\n{body}");
    assert!(
        body.contains(r#""type":"done""#),
        "expected done frame: {body}"
    );

    // 4. Missing project -> 404 JSON (not 502).
    let (status, _, body) = send_json(
        f.addr,
        "POST",
        "/api/chat",
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"no-such-qa-proj","chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9606","message":"missing project","history":[]}"#,
    )
    .await;
    assert_eq!(
        status, 404,
        "missing project expected 404, got {status}: {body}"
    );

    assert!(
        !f.engine.chat_requests.lock().unwrap().is_empty(),
        "expected mock engine to receive native chat completions"
    );
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "Node-free chat must never touch Node: {:?}",
        f.node.hits.lock().unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nodeoff_run_a_pb22_switches_serve_readonly_chat_without_token() {
    // Run A switch profile (NOEVIA_RUST_CHAT_FENCE / CHAT_SAVES / CHAT_BRIDGES OFF),
    // NOEVIA_FRONT_ONLY=1, NO NOEVIA_PROJECT_STORE_TOKEN.
    let f = spawn_front(true, &[]).await;

    let (status, head, body) = send_json(
        f.addr,
        "POST",
        "/api/chat",
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9610","message":"QA synthetic: PB22 Run A turn","history":[]}"#,
    )
    .await;
    assert_eq!(status, 200, "Run A manual turn failed: {head}\n{body}");
    assert!(
        f.user_dir.is_dir(),
        "Run A first Node-free POST /api/chat must materialize user_dir"
    );
    assert!(
        body.contains(r#""type":"done""#),
        "expected done frame: {body}"
    );

    let (status, _, body) = send_json(
        f.addr,
        "POST",
        "/api/chat",
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"no-such-qa-proj","chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9611","message":"missing","history":[]}"#,
    )
    .await;
    assert_eq!(
        status, 404,
        "Run A missing project failed: {status}: {body}"
    );
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "Node-free Run A chat must never touch Node: {:?}",
        f.node.hits.lock().unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nodeoff_and_tokenless_deferred_chat_fail_closed_502_without_contacting_node() {
    // 1. NOEVIA_FRONT_ONLY=1 without token and prepare OFF -> defers -> 502, zero Node hits.
    let f = spawn_front(false, &[]).await;
    let (status, head, body) = send_json(
        f.addr,
        "POST",
        "/api/chat",
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9620","message":"deferred","history":[]}"#,
    )
    .await;
    assert_eq!(
        status, 502,
        "expected 502 on deferred Node-free turn: {head}\n{body}"
    );
    assert!(
        head.to_ascii_lowercase().contains("x-noevia-api: 1"),
        "missing x-noevia-api header: {head}"
    );
    assert_eq!(body, UNAVAILABLE_BODY);
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "Node-free deferred turn must not contact Node: {:?}",
        f.node.hits.lock().unwrap()
    );

    // 2. Defense in depth: NOEVIA_FRONT_ONLY=1 even if a token env var is present -> still 502, zero Node hits.
    let f_leaked = spawn_front(
        false,
        &[(
            "NOEVIA_PROJECT_STORE_TOKEN",
            Some("synthetic-unused-token-0123456789abcdef"),
        )],
    )
    .await;
    let (status, _, body) = send_json(
        f_leaked.addr,
        "POST",
        "/api/chat",
        Some(&f_leaked.jar),
        Some(&f_leaked.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9621","message":"deferred-leaked","history":[]}"#,
    )
    .await;
    assert_eq!(status, 502);
    assert_eq!(body, UNAVAILABLE_BODY);
    assert!(
        f_leaked.node.hits.lock().unwrap().is_empty(),
        "NOEVIA_FRONT_ONLY=1 must never relay to Node even if token is set: {:?}",
        f_leaked.node.hits.lock().unwrap()
    );

    // 3. Paired mode (NOEVIA_FRONT_ONLY unset) with NOEVIA_PROJECT_STORE_TOKEN omitted -> 502, zero Node hits.
    let f_paired_no_tok = spawn_front(false, &[("NOEVIA_FRONT_ONLY", None)]).await;
    let (status, _, body) = send_json(
        f_paired_no_tok.addr,
        "POST",
        "/api/chat",
        Some(&f_paired_no_tok.jar),
        Some(&f_paired_no_tok.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9622","message":"paired-no-token","history":[]}"#,
    )
    .await;
    assert_eq!(status, 502);
    assert_eq!(body, UNAVAILABLE_BODY);
    assert!(
        f_paired_no_tok.node.hits.lock().unwrap().is_empty(),
        "paired relay without token must fail closed without contacting Node: {:?}",
        f_paired_no_tok.node.hits.lock().unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tokenless_502_and_front_only_defer_do_not_consume_chat_allowance() {
    // 1. Paired mode without NOEVIA_PROJECT_STORE_TOKEN and LLM_RATE_LIMIT=1:
    // repeated 502 turns must never exhaust the 1-request allowance and turn into 429 (#3310).
    let f_paired = spawn_front(
        false,
        &[("NOEVIA_FRONT_ONLY", None), ("LLM_RATE_LIMIT", Some("1"))],
    )
    .await;
    for i in 0..3 {
        let (status, _, body) = send_json(
            f_paired.addr,
            "POST",
            "/api/chat",
            Some(&f_paired.jar),
            Some(&f_paired.csrf),
            &format!(
                r#"{{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a963{i}","message":"tokenless-{i}","history":[]}}"#
            ),
        )
        .await;
        assert_eq!(
            status, 502,
            "attempt {i} without store token must 502 (never 429): {body}"
        );
        assert_eq!(body, UNAVAILABLE_BODY);
    }

    // 2. NOEVIA_FRONT_ONLY=1 with native chat prepare ON and LLM_RATE_LIMIT=1:
    // a deferred turn that 502s must refund its allowance so a subsequent real native turn succeeds,
    // while a second real native turn is then rate-limited with 429 (#3310).
    let f_native = spawn_front(
        true,
        &[
            ("LLM_RATE_LIMIT", Some("1")),
            ("NOEVIA_RUST_CHAT_FENCE", Some("1")),
            ("NOEVIA_RUST_CHAT_SAVES", Some("1")),
            ("NOEVIA_RUST_CHAT_BRIDGES", Some("1")),
            ("NOEVIA_RUST_USAGE_WRITES", Some("1")),
            ("NOEVIA_RUST_MAINT_AUTHORITY", Some("1")),
            ("NOEVIA_RUST_ADMISSION_AUTHORITY", Some("1")),
        ],
    )
    .await;
    let (status, _, body) = send_json(
        f_native.addr,
        "POST",
        "/api/chat",
        Some(&f_native.jar),
        Some(&f_native.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9640","skillId":"qa-skill","message":"defer","history":[]}"#,
    )
    .await;
    assert_eq!(status, 502, "deferred front-only turn must 502: {body}");
    assert_eq!(body, UNAVAILABLE_BODY);

    let (status, head, body) = send_json(
        f_native.addr,
        "POST",
        "/api/chat",
        Some(&f_native.jar),
        Some(&f_native.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9641","message":"real-turn-1","history":[]}"#,
    )
    .await;
    assert_eq!(
        status, 200,
        "real native turn after refunded 502 must succeed (not 429): {head}
{body}"
    );

    let (status, _, body) = send_json(
        f_native.addr,
        "POST",
        "/api/chat",
        Some(&f_native.jar),
        Some(&f_native.csrf),
        r#"{"chatId":"6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9642","message":"real-turn-2","history":[]}"#,
    )
    .await;
    assert_eq!(
        status, 429,
        "second real turn must hit LLM_RATE_LIMIT=1: {body}"
    );
}

/// sbstndalton/noevia#3330: a Node that is really stopped (nothing listens on `NOEVIA_LEGACY_UPSTREAM`), the
/// PB23 Run B revoke switches on (`NOEVIA_RUST_APPROVAL_REVOKE=1` + `NOEVIA_RUST_NODE_PRESENCE_EAGER=1`). A
/// project's chat turn streams natively, and the first `DELETE /api/projects/<pid>/chats/<cid>` after the
/// settle time succeeds at once (no 503 "Approval revocation pending").
#[tokio::test(flavor = "multi_thread")]
async fn nodeoff_project_chat_turn_and_first_chat_delete_succeed_with_node_stopped() {
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        drop(l);
        format!("http://{a}")
    };
    let f = spawn_front(
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", Some(dead.as_str())),
            ("NOEVIA_RUST_CHAT_FENCE", Some("1")),
            ("NOEVIA_RUST_CHAT_SAVES", Some("1")),
            ("NOEVIA_RUST_CHAT_BRIDGES", Some("1")),
            ("NOEVIA_RUST_USAGE_WRITES", Some("1")),
            ("NOEVIA_RUST_MAINT_AUTHORITY", Some("1")),
            ("NOEVIA_RUST_ADMISSION_AUTHORITY", Some("1")),
            ("NOEVIA_RUST_APPROVAL_REVOKE", Some("1")),
            ("NOEVIA_RUST_NODE_PRESENCE_EAGER", Some("1")),
        ],
    )
    .await;
    // The toolbox catalogue project creates read: since noevia-rs#944 (#690 retired) the front composes it
    // itself (chat facts + MCP discovery); core's project-catalogue.json is no longer read.
    native_catalogue::install(&f.app, &f.data, &["core"], &[], &["core"]);

    let (status, _, body) = send_json(
        f.addr,
        "POST",
        "/api/projects",
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"name":"QA nodeoff soak"}"#,
    )
    .await;
    assert_eq!(status, 200, "project create failed: {body}");
    let project: serde_json::Value = serde_json::from_str(&body).unwrap();
    let pid = project["id"]
        .as_str()
        .or_else(|| project["project"]["id"].as_str())
        .unwrap_or_else(|| panic!("no project id in {body}"))
        .to_owned();

    let chat = "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9650";
    // As soak-driver.cjs and the web app do: the chat is listed in the project before its turn.
    let (status, _, body) = send_json(
        f.addr,
        "POST",
        &format!("/api/projects/{pid}/chats"),
        Some(&f.jar),
        Some(&f.csrf),
        &format!(r#"{{"chats":[{{"id":"{chat}","title":"QA soak plain","updatedAt":1}}]}}"#),
    )
    .await;
    assert_eq!(status, 200, "chat list save failed: {body}");
    let turn = format!(
        r#"{{"projectId":"{pid}","chatId":"{chat}","message":"QA synthetic: project turn with Node stopped","history":[]}}"#
    );
    let (status, head, body) = send_json(
        f.addr,
        "POST",
        "/api/chat",
        Some(&f.jar),
        Some(&f.csrf),
        &turn,
    )
    .await;
    assert_eq!(status, 200, "project chat turn failed: {head}\n{body}");
    assert!(
        body.contains(r#""type":"done""#),
        "expected done frame: {body}"
    );

    // Past the settle time of the eagerly started sampler (boot + SETTLE): the first delete is proven.
    tokio::time::sleep(
        noevia_server::node_presence::SETTLE + std::time::Duration::from_millis(500),
    )
    .await;
    let (status, head, body) = send_json(
        f.addr,
        "DELETE",
        &format!("/api/projects/{pid}/chats/{chat}"),
        Some(&f.jar),
        Some(&f.csrf),
        "",
    )
    .await;
    assert_eq!(
        status, 200,
        "first chat delete with Node stopped must not be pending: {head}\n{body}"
    );
    assert!(f.node.hits.lock().unwrap().is_empty());
}

const CARD_SWITCHES: [(&str, Option<&str>); 6] = [
    ("NOEVIA_RUST_CHAT_FENCE", Some("1")),
    ("NOEVIA_RUST_CHAT_SAVES", Some("1")),
    ("NOEVIA_RUST_CHAT_BRIDGES", Some("1")),
    ("NOEVIA_RUST_USAGE_WRITES", Some("1")),
    ("NOEVIA_RUST_MAINT_AUTHORITY", Some("1")),
    ("NOEVIA_RUST_ADMISSION_AUTHORITY", Some("1")),
];

/// The events of a stream.
fn events(body: &str) -> Vec<serde_json::Value> {
    body.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

async fn post(f: &TestFront, path: &str, body: &serde_json::Value) -> (u16, String) {
    let (status, _, text) = send_json(
        f.addr,
        "POST",
        path,
        Some(&f.jar),
        Some(&f.csrf),
        &body.to_string(),
    )
    .await;
    (status, text)
}

/// What the engine was sent last: the last user text, and whether `render_ui` was offered.
fn last_request(f: &TestFront) -> (String, bool) {
    let sent = f.engine.chat_requests.lock().unwrap();
    let turn = sent
        .iter()
        .rev()
        .find(|v| v["stream"] == serde_json::json!(true))
        .expect("no streamed request");
    let user = turn["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .unwrap();
    (
        user["content"].to_string(),
        turn["tools"].to_string().contains("render_ui"),
    )
}

/// `generativeUi` on: the card is shown, saved with its spec, answered once, and the model reads the stored labels.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_is_shown_saved_and_answered_once() {
    let mut switches = CARD_SWITCHES.to_vec();
    switches.push(("NOEVIA_FEATURE_GENERATIVE_UI", Some("true")));
    let f = spawn_front(true, &switches).await;
    let chat = "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9701";
    let (status, body) = post(
        &f,
        "/api/chat",
        &serde_json::json!({"chatId": chat, "message": CARD_ASK, "history": []}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let seen = events(&body);
    let cards: Vec<_> = seen.iter().filter(|e| e["type"] == "ui").collect();
    assert_eq!(cards.len(), 1, "{body}");
    assert_eq!(cards[0]["fallback"], "1. Tea\n2. Coffee");
    assert!(!seen.iter().any(|e| e["name"] == "render_ui"), "{body}");
    let ui_id = cards[0]["uiId"].as_str().unwrap().to_owned();

    let mut history = vec![
        serde_json::json!({"role": "user", "content": CARD_ASK}),
        serde_json::json!({"role": "assistant", "content": "Hello Node-free.", "ui": {
            "v": 1, "uiId": ui_id, "spec": cards[0]["spec"], "fallback": "forged"}}),
    ];
    let path = format!("/api/chats/{chat}/history");
    let (status, body) = post(&f, &path, &serde_json::json!({"history": history})).await;
    assert_eq!(status, 200, "{body}");

    let answer = |selected: &str| {
        serde_json::json!({"chatId": chat, "message": "the client's own line", "history": [],
            "uiAnswer": {"uiId": ui_id, "nodeId": "drink", "event": "choice", "value": {"selected": [selected]}}})
    };
    let (status, body) = post(&f, "/api/chat", &answer("CANARY-7f3a")).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body.contains("uiAnswerInvalid") && !body.contains("CANARY"),
        "{body}"
    );

    let (status, body) = post(&f, "/api/chat", &answer("b")).await;
    assert_eq!(status, 200, "{body}");
    let (said, offered) = last_request(&f);
    assert!(offered);
    assert!(said.contains("Coffee") && said.contains(&ui_id), "{said}");
    assert!(!said.contains("own line"), "{said}");
    // Before the client has saved anything, the card is already taken.
    let (one, two) = (answer("a"), answer("b"));
    let (one, two) = tokio::join!(post(&f, "/api/chat", &one), post(&f, "/api/chat", &two));
    for (status, body) in [one, two] {
        assert_eq!(status, 409, "{body}");
        assert!(body.contains("uiAnswerUsed"), "{body}");
    }

    history.push(answer("b"));
    history[2] = serde_json::json!({"role": "user", "content": "Coffee", "uiAnswer": history[2]["uiAnswer"]});
    let (status, body) = post(&f, &path, &serde_json::json!({"history": history})).await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = post(&f, "/api/chat", &answer("a")).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("uiAnswerUsed"), "{body}");
}

/// Sends a card answer without reading a byte of what comes back. `named`: as the web app sends it, a turn the server goes
/// on with; otherwise leaving ends the turn.
async fn send_answer(f: &TestFront, body: &serde_json::Value, named: Option<&str>) -> TcpStream {
    let body = body.to_string();
    let detach = named.map_or_else(String::new, |turn| {
        format!("x-noevia-detach: 1\r\nx-noevia-turn: {turn}\r\n")
    });
    let mut s = TcpStream::connect(f.addr).await.unwrap();
    let head = format!(
        "POST /api/chat HTTP/1.1\r\nhost: front.test\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncookie: {}\r\nx-csrf-token: {}\r\n{detach}content-length: {}\r\n\r\n",
        f.jar, f.csrf, body.len()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(body.as_bytes()).await.unwrap();
    s
}

/// When the client of [`a_card_never_stays_claimed_when_the_client_leaves_right_after_answering`] leaves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Leaves {
    /// The server has the turn and prepares it: the card is taken, the model not asked.
    Preparing,
    /// The model is asked, and has not answered.
    Asked,
    /// So many milliseconds after sending, wherever the server is by then: perhaps it has not read the request.
    After(u64),
}

/// noevia#4458, noevia#4459: the client is gone right after it sent its answer, at any moment. A turn the server goes on
/// with keeps the answer and the reply. A turn that ended with its client either never asked the model, and the card can be
/// answered again, or did, and then the answer is in the chat. No card stays closed with nothing to show for it.
///
/// noevia#4609: a client that leaves by the clock may be gone before a busy server has read its request, and then there is
/// no turn to keep. So which of these it must be is asked only of clients that left at a known point: the engine keeps the
/// turn there until the server has closed their connection.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_never_stays_claimed_when_the_client_leaves_right_after_answering() {
    use std::sync::atomic::Ordering::SeqCst;
    use Leaves::{After, Asked, Preparing};
    let mut switches = CARD_SWITCHES.to_vec();
    switches.push(("NOEVIA_FEATURE_GENERATIVE_UI", Some("true")));
    let f = spawn_front(true, &switches).await;
    let user = f.user_dir.file_name().unwrap().to_str().unwrap().to_owned();
    let spec: serde_json::Value = serde_json::from_str(CARD).unwrap();
    let saved = |chat: &str| -> Vec<serde_json::Value> {
        let now = server_projects::transcript::read(&f.data, &user, chat).unwrap();
        serde_json::from_str(&js_json::wtf16::stringify(&now.history).unwrap()).unwrap()
    };
    // Whether the turn is one the server goes on with, when its client leaves, and whether the answer must then be kept
    // (`None`: that depends on how far the server was). Few: the account may ask 30 times a minute, and a refused answer
    // counts.
    let clients = [
        (true, Preparing, Some(true)),
        (true, Asked, Some(true)),
        (false, Preparing, Some(false)),
        (false, Asked, Some(true)),
        (true, After(0), None),
        (true, After(4), None),
        (true, After(8), None),
        (false, After(0), None),
        (false, After(2), None),
        (false, After(4), None),
        (false, After(6), None),
        (false, After(8), None),
    ];
    let (mut kept, mut again) = (0, 0);
    let mut asked_with = Vec::new();
    for (step, (named, leaves, must_keep)) in clients.into_iter().enumerate() {
        let chat = format!("6f0c1a52-3d0e-4c57-9a55-0b1f6f2a98{step:02}");
        // Ends in a letter, so that no card's id is the start of another's.
        let ui_id = format!("ui_gone{step}x");
        let history = serde_json::json!({"history": [
            {"role": "user", "content": CARD_ASK},
            {"role": "assistant", "content": "Pick one.", "ui": {"v": 1, "uiId": ui_id, "spec": spec, "fallback": "x"}}]});
        let (status, body) = post(&f, &format!("/api/chats/{chat}/history"), &history).await;
        assert_eq!(status, 200, "{body}");
        let answer = serde_json::json!({"chatId": chat, "message": "Coffee", "history": [],
            "uiAnswer": {"uiId": ui_id, "nodeId": "drink", "event": "choice", "value": {"selected": ["b"]}}});
        let turn = format!("qa-gone-{step}");
        let who = format!("named {named}, leaves {leaves:?}");
        let limit = std::time::Duration::from_secs(20);
        let deadline = std::time::Instant::now() + limit;
        let in_time = |what: &str| {
            assert!(
                std::time::Instant::now() < deadline,
                "{who}: {what}, and the chat holds {:?}",
                saved(&chat)
            );
        };

        let held = f.engine.held.load(SeqCst);
        f.engine.hold.send_replace(match leaves {
            Preparing => Some(MODELS),
            Asked => Some(ANSWER),
            After(_) => None,
        });
        let mut s = send_answer(&f, &answer, named.then_some(turn.as_str())).await;
        if let After(ms) = leaves {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            drop(s);
        } else {
            let ask = serde_json::json!({"chatId": chat, "turn": turn});
            loop {
                let mut there = f.engine.held.load(SeqCst) > held;
                if leaves == Asked {
                    let sent = f.engine.chat_requests.lock().unwrap();
                    there = there && sent.iter().any(|v| v.to_string().contains(&ui_id));
                } else if there && named {
                    // The server's own word that it has this turn, whoever else asked for the model list.
                    let (_, body) = post(&f, "/api/chat/running", &ask).await;
                    there = body.contains(r#""running":true"#);
                }
                if there {
                    break;
                }
                in_time("the server never got that far");
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            // The client goes, and the server closes its side: it has seen that.
            s.shutdown().await.unwrap();
            let mut rest = Vec::new();
            let closed = tokio::time::timeout(limit, s.read_to_end(&mut rest)).await;
            assert!(closed.is_ok(), "{who}: the server did not see that");
            f.engine.hold.send_replace(None);
        }

        // Seldom, and ever more so: each try counts as asking the model.
        let mut pause = std::time::Duration::from_millis(400);
        loop {
            tokio::time::sleep(pause).await;
            pause *= 2;
            let now = saved(&chat);
            if now.len() > 2 {
                assert_eq!(now[2]["uiAnswer"]["uiId"], ui_id.as_str());
                assert_eq!(now[2]["content"], "Coffee");
                // A turn the server goes on with has its reply in a moment; one that ended with its client may have none.
                if named && !(now.len() == 4 && now[3]["content"] == "Hello Node-free.") {
                    in_time("half a turn");
                    continue;
                }
                assert_ne!(must_keep, Some(false), "{who}: kept, but never asked");
                kept += 1;
                break;
            }
            // Nothing saved: there was no turn, or it ended with its client, and the card is open. Or it is still at it.
            let (status, body) = post(&f, "/api/chat", &answer).await;
            if status == 200 {
                assert_ne!(must_keep, Some(true), "{who}: the turn was lost");
                again += 1;
                break;
            }
            assert_eq!(status, 409, "{who}: {body}");
            in_time("the card stays claimed");
        }
        if must_keep == Some(true) {
            asked_with.push(ui_id);
        }
    }
    println!("saved {kept}, open again {again}");
    // noevia#4458: every claim the model was asked with is on disk, by its ids only.
    let claims = std::fs::read_to_string(f.user_dir.join("card-answers.json")).unwrap();
    assert!(
        asked_with.iter().all(|id| claims.contains(id)) && !claims.contains("Coffee"),
        "{claims}"
    );
}

/// Off (the default): the tool is not offered, and an answer is only the person's line.
#[tokio::test(flavor = "multi_thread")]
async fn with_the_card_switch_off_nothing_is_offered_or_checked() {
    let f = spawn_front(true, &CARD_SWITCHES).await;
    let (status, body) = post(
        &f,
        "/api/chat",
        &serde_json::json!({"chatId": "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9702", "message": CARD_ASK, "history": [],
            "uiAnswer": {"uiId": "ui_none", "nodeId": "drink", "event": "choice", "value": {"selected": ["a"]}}}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(!events(&body).iter().any(|e| e["type"] == "ui"), "{body}");
    let (said, offered) = last_request(&f);
    assert!(!offered && said.contains(CARD_ASK), "{said}");
    // A card another client still sends is saved as its text.
    let spec: serde_json::Value = serde_json::from_str(CARD).unwrap();
    let path = "/api/chats/6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9702/history";
    let (status, body) = post(&f, path, &serde_json::json!({"history": [
        {"role": "user", "content": "q"},
        {"role": "assistant", "content": "r", "ui": {"v": 1, "uiId": "ui_x", "spec": spec, "fallback": "1. Tea"}}]})).await;
    assert_eq!(status, 200, "{body}");
    let user = f.user_dir.file_name().unwrap().to_str().unwrap();
    let kept =
        server_projects::transcript::read(&f.data, user, "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9702")
            .unwrap();
    let kept = js_json::wtf16::stringify(&kept.history).unwrap();
    assert!(kept.contains("1. Tea") && !kept.contains("spec"), "{kept}");
}
