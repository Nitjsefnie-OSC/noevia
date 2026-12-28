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
const GATE_ADMIN: &str = "synthetic-gate-admin-secret";
const GATE_USER: &str = "synthetic-user-lane-secret";
const SLOW_ASK: &str = "QA synthetic: answer piece by piece";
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
    /// What it answers a relayed turn with, when it stands in for a core that is there (NDJSON).
    turn: Mutex<Option<String>>,
}

async fn sentinel_node() -> Arc<SentinelNode> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let node = Arc::new(SentinelNode {
        addr: listener.local_addr().unwrap(),
        hits: Mutex::new(Vec::new()),
        turn: Mutex::new(None),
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
                        let turn = (line == "POST /internal/chat/turn")
                            .then(|| n.turn.lock().unwrap().clone())
                            .flatten();
                        let classify = line == "POST /classify";
                        n.hits.lock().unwrap().push(line);
                        if classify {
                            // The small filter's model: this message needs no tools.
                            let _ = req.collect().await;
                            return Ok(json_res(200, r#"{"category":"chat","category_p":0.95,"flags":{"needs_tools":0.05,"needs_vision":0.0}}"#.to_owned()));
                        }
                        if let Some(lines) = turn {
                            let _ = req.collect().await;
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "application/x-ndjson")
                                .body(
                                    Full::new(Bytes::from(lines))
                                        .map_err(|e| match e {})
                                        .boxed(),
                                )
                                .unwrap());
                        }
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
    /// An answer to [`SLOW_ASK`] takes one of these before each of its pieces.
    pieces: Arc<tokio::sync::Semaphore>,
    /// The made-up gate's feed: whether there is one, who asked for it (ticket, lane secret, any other credential),
    /// and where its lines go in, by ticket.
    feed: std::sync::atomic::AtomicBool,
    feed_asked: Mutex<Vec<(String, String, bool)>>,
    feed_lines: Mutex<HashMap<String, http_body_util::channel::Sender<Bytes, std::io::Error>>>,
    /// The ticket each streamed model request carried, with its messages.
    tickets: Mutex<Vec<(String, String)>>,
    /// Every address asked for, query and all.
    addresses: Mutex<Vec<String>>,
    /// While set to [`MODELS`] or [`ANSWER`], that waits, and the turn that asked for it with it; `held` counts those.
    hold: tokio::sync::watch::Sender<Option<&'static str>>,
    held: std::sync::atomic::AtomicUsize,
}

/// Thinks, says a word, ends: each only when the test allows it, the answer's first byte included.
async fn piece_by_piece(allowed: Arc<tokio::sync::Semaphore>) -> Response<UpBody> {
    let delta = |d: serde_json::Value, why: Option<&str>| {
        let choice = serde_json::json!({"index": 0, "delta": d, "finish_reason": why});
        format!(
            "data: {}\n\n",
            serde_json::json!({"id": "qa-s", "object": "chat.completion.chunk", "created": 0, "model": "good", "choices": [choice]})
        )
    };
    let pieces = [
        delta(
            serde_json::json!({"reasoning_content": "Let me see."}),
            None,
        ),
        delta(serde_json::json!({"content": "Slowly."}), None),
        delta(serde_json::json!({}), Some("stop")) + "data: [DONE]\n\n",
    ];
    let one = || async { allowed.acquire().await.unwrap().forget() };
    one().await;
    let (mut tx, body) = http_body_util::channel::Channel::<Bytes, std::io::Error>::new(1);
    let mut pieces = pieces.into_iter();
    tx.send_data(Bytes::from(pieces.next().unwrap()))
        .await
        .unwrap();
    let allowed = Arc::clone(&allowed);
    tokio::spawn(async move {
        for piece in pieces {
            allowed.acquire().await.unwrap().forget();
            if tx.send_data(Bytes::from(piece)).await.is_err() {
                return;
            }
        }
    });
    Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .body(body.boxed())
        .unwrap()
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
        pieces: Arc::new(tokio::sync::Semaphore::new(0)),
        feed: std::sync::atomic::AtomicBool::new(false),
        feed_asked: Mutex::default(),
        feed_lines: Mutex::default(),
        tickets: Mutex::default(),
        addresses: Mutex::default(),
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
                        let head = |k: &str| {
                            let v = req.headers().get(k).and_then(|v| v.to_str().ok());
                            v.unwrap_or("").to_owned()
                        };
                        e.addresses.lock().unwrap().push(req.uri().to_string());
                        let ticket = head("x-noevia-ticket");
                        let lane = head("x-noevia-class-token");
                        let admin = req
                            .headers()
                            .values()
                            .any(|v| v.as_bytes() == GATE_ADMIN.as_bytes());
                        let raw = req.collect().await.unwrap().to_bytes();
                        if path == "/gate/v1/events"
                            && e.feed.load(std::sync::atomic::Ordering::SeqCst)
                        {
                            let of = ticket.clone();
                            e.feed_asked.lock().unwrap().push((ticket, lane, admin));
                            let (tx, body) =
                                http_body_util::channel::Channel::<Bytes, std::io::Error>::new(8);
                            e.feed_lines.lock().unwrap().insert(of, tx);
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "text/event-stream")
                                .body(body.boxed())
                                .unwrap());
                        }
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
                            if v["messages"].to_string().contains(SLOW_ASK) {
                                let asked = (ticket, v["messages"].to_string());
                                e.tickets.lock().unwrap().push(asked);
                                return Ok(piece_by_piece(Arc::clone(&e.pieces)).await);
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
    // No other test can start to listen there (a port given back to the system could be handed on).
    let dead = test_ports::closed_base();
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

    // The sampler started at boot has to have proven Node's absence; a busy machine takes longer than the
    // settle time for it. Only asked here, never started: without the eager start this never comes true.
    let presence = &f.app.config.node_presence;
    let started = std::time::Instant::now();
    let (mut status, mut head, mut body);
    loop {
        while presence.absence_unproven() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(60),
                "the sampler never proved that Node is gone"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        (status, head, body) = send_json(
            f.addr,
            "DELETE",
            &format!("/api/projects/{pid}/chats/{chat}"),
            Some(&f.jar),
            Some(&f.csrf),
            "",
        )
        .await;
        // Pending is right only if the proof itself lapsed (a sampler that got no processor time starts
        // over, and needs the whole settle time again, so this look cannot miss it).
        if status != 503 || !presence.absence_unproven() {
            break;
        }
    }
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
    send_unread((f.addr, f.jar.clone(), f.csrf.clone()), body, named).await
}

/// Sends a message as [`send_answer`] and drops the connection `after` that.
async fn send_and_leave(
    who: (SocketAddr, String, String),
    body: &serde_json::Value,
    named: Option<&str>,
    after: std::time::Duration,
) {
    let _open = send_unread(who, body, named).await;
    tokio::time::sleep(after).await;
}

async fn send_unread(
    (addr, jar, csrf): (SocketAddr, String, String),
    body: &serde_json::Value,
    named: Option<&str>,
) -> TcpStream {
    let body = body.to_string();
    let detach = named.map_or_else(String::new, |turn| {
        format!("x-noevia-detach: 1\r\nx-noevia-turn: {turn}\r\n")
    });
    let mut s = TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "POST /api/chat HTTP/1.1\r\nhost: front.test\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncookie: {}\r\nx-csrf-token: {}\r\n{detach}content-length: {}\r\n\r\n",
        jar, csrf, body.len()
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

/// One rule for where a card is offered, on a turn prepared here too.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_is_offered_by_one_rule() {
    let mut switches = CARD_SWITCHES.to_vec();
    switches.push(("NOEVIA_FEATURE_GENERATIVE_UI", Some("true")));
    let f = spawn_front(true, &switches).await;
    for (chat, card) in [
        ("qa-chat-1", true),
        ("diary-qa", false),
        ("Diary_qa", false),
    ] {
        let (status, body) = post(
            &f,
            "/api/chat",
            &serde_json::json!({"chatId": chat, "message": CARD_ASK, "history": []}),
        )
        .await;
        assert_eq!(status, 200, "{chat}: {body}");
        assert_eq!(last_request(&f).1, card, "{chat}");
    }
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

/// A turn as core hands it off: no card tool in it, whatever the switch says.
fn handed_off(engine: SocketAddr, turn: &serde_json::Value) -> String {
    let frame = serde_json::json!({"type": "prepared", "v": 1, "startedAt": 1, "model": "good", "effort": "default",
        "provider": {"id": "default", "label": "QA", "localEngine": true, "capabilities": null},
        "upstreamUrl": format!("http://{engine}/v1/chat/completions"), "limitScope": "qa",
        "messages": [{"role": "user", "content": CARD_ASK}], "tools": [], "routes": [], "writes": [], "public": [],
        "automaticOnlyWrites": [], "managerEnabled": false, "modelLease": false,
        "chat": {"id": "qa-chat", "grantScope": "chat", "grantHolder": null, "recentWrites": [],
            "title": {"chatId": "qa-chat", "firstMessage": "QA", "enabled": false}},
        "turn": {"message": CARD_ASK, "spaceId": turn["spaceId"].as_str(), "projectId": turn["projectId"], "streamIdleMs": 0,
            "record": false}});
    // The front finds the frame by how its line begins, so `type` comes first.
    let mut rest = frame.as_object().unwrap().clone();
    rest.remove("type");
    let rest = serde_json::to_string(&rest).unwrap();
    format!(
        "{{\"type\":\"meta\",\"model\":\"good\"}}\n{{\"type\":\"prepared\",{}\n",
        &rest[1..]
    )
}

/// noevia#4719, the live case: a turn that went through core with eight tools, and the small filter says that the message
/// needs none. The eight go, the card stays and is drawn.
#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_checklist_keeps_its_card_when_the_filter_takes_the_tools() {
    let filter = sentinel_node().await;
    let filter_url = format!("http://{}", filter.addr);
    let mut switches = CARD_SWITCHES.to_vec();
    switches.push(("NOEVIA_FEATURE_GENERATIVE_UI", Some("true")));
    switches.push(("NOEVIA_FRONT_ONLY", None));
    switches.push((
        "NOEVIA_PROJECT_STORE_TOKEN",
        Some("synthetic-store-token-0123456789abcdef"),
    ));
    switches.push(("NOEVIA_NPU_TOOL_GATE_V1", Some("1")));
    switches.push(("NOEVIA_NPU_S1_URL", Some(filter_url.as_str())));
    let f = spawn_front(true, &switches).await;
    std::fs::create_dir_all(&f.user_dir).unwrap();
    let projects = serde_json::json!({"projects": [{"id": "p-document", "name": "A", "chats": [],
        "files": [{"id": "f1", "name": "qa.pdf", "content": "QA text", "document": {"state": "ready"}}]}]});
    std::fs::write(f.user_dir.join("projects.json"), projects.to_string()).unwrap();
    let names: Vec<String> = (1..=8).map(|i| format!("qa_tool_{i}")).collect();
    let tools: Vec<_> = names
        .iter()
        .map(|n| serde_json::json!({"type": "function", "function": {"name": n, "parameters": {"type": "object"}}}))
        .collect();
    let routes: Vec<_> = names
        .iter()
        .map(|n| serde_json::json!([n, "qa-box"]))
        .collect();
    let turn = handed_off(
        f.engine.addr,
        &serde_json::json!({"projectId": "p-document"}),
    )
    .replace(
        r#""tools":[]"#,
        &format!(r#""tools":{}"#, serde_json::json!(tools)),
    )
    .replace(
        r#""routes":[]"#,
        &format!(r#""routes":{}"#, serde_json::json!(routes)),
    );
    assert!(turn.contains("qa_tool_8"));
    *f.node.turn.lock().unwrap() = Some(turn);
    let (status, text) = post(
        &f,
        "/api/chat",
        &serde_json::json!({"chatId": "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9802", "projectId": "p-document",
            "message": CARD_ASK, "history": []}),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    let log = std::fs::read_to_string(f.data.join("system-one-decisions.jsonl")).unwrap();
    assert!(log.contains(r#""reason":"files-document""#), "{log}");
    assert_eq!(*filter.hits.lock().unwrap(), ["POST /classify"]);
    let sent = f.engine.chat_requests.lock().unwrap().clone();
    let first = sent
        .iter()
        .find(|v| v["stream"] == serde_json::json!(true))
        .unwrap();
    let offered: Vec<_> = first["tools"]
        .as_array()
        .map(|t| t.iter().map(|t| t["function"]["name"].clone()).collect())
        .unwrap_or_default();
    assert_eq!(
        offered,
        ["render_ui"],
        "the filter took the eight, not the card"
    );
    assert_eq!(
        events(&text).iter().filter(|e| e["type"] == "ui").count(),
        1,
        "{text}"
    );
}

/// noevia#4719: a turn that goes through core gets the card, whatever the reason it did. The Diary, a compaction and
/// other providers do not: `offer_card_to_handed_off`'s own test.
#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_turn_gets_the_card_whatever_the_reason() {
    let document = serde_json::json!({"id": "f1", "name": "qa.pdf", "content": "QA text", "document": {"state": "ready"}});
    let queued = serde_json::json!({"id": "f2", "name": "qa-2.pdf", "content": "", "document": {"state": "queued"}});
    let projects = serde_json::json!({"projects": [
        {"id": "p-document", "name": "A", "files": [document], "chats": []},
        {"id": "p-queued", "name": "B", "files": [queued], "chats": []}]});
    // (the reason in the decision log, what the client sends, whether the switch is on, whether the card is offered)
    let cases = [
        (
            "files-document",
            serde_json::json!({"projectId": "p-document"}),
            true,
            true,
        ),
        (
            "files-waiting",
            serde_json::json!({"projectId": "p-queued"}),
            true,
            true,
        ),
        (
            "skills",
            serde_json::json!({"skillId": "qa-skill"}),
            true,
            true,
        ),
        ("space", serde_json::json!({"spaceId": 7}), true, true),
        (
            "files-document",
            serde_json::json!({"projectId": "p-document"}),
            false,
            false,
        ),
    ];
    for (reason, extra, on, card) in cases {
        let mut switches = CARD_SWITCHES.to_vec();
        switches.push((
            "NOEVIA_FEATURE_GENERATIVE_UI",
            Some(if on { "true" } else { "false" }),
        ));
        switches.push(("NOEVIA_FRONT_ONLY", None));
        switches.push((
            "NOEVIA_PROJECT_STORE_TOKEN",
            Some("synthetic-store-token-0123456789abcdef"),
        ));
        let f = spawn_front(true, &switches).await;
        std::fs::create_dir_all(&f.user_dir).unwrap();
        std::fs::write(f.user_dir.join("projects.json"), projects.to_string()).unwrap();
        *f.node.turn.lock().unwrap() = Some(handed_off(f.engine.addr, &extra));
        let mut body = serde_json::json!({"chatId": "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9801", "message": CARD_ASK, "history": []});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let (status, text) = post(&f, "/api/chat", &body).await;
        assert_eq!(status, 200, "{reason}: {text}");
        let log = std::fs::read_to_string(f.data.join("system-one-decisions.jsonl")).unwrap();
        assert!(
            log.contains(&format!("\"reason\":\"{reason}\"")),
            "{reason}: {log}"
        );
        assert!(
            f.node
                .hits
                .lock()
                .unwrap()
                .iter()
                .any(|h| h == "POST /internal/chat/turn"),
            "{reason}"
        );
        assert_eq!(last_request(&f).1, card, "{reason}, switch {on}: offered");
        let shown = events(&text).iter().filter(|e| e["type"] == "ui").count();
        assert_eq!(shown, usize::from(card), "{reason}, switch {on}: {text}");
    }
}

/// Another account of this server: its cookies and CSRF token.
fn another_account(f: &TestFront) -> (String, String) {
    let c = Connection::open(server_store::db_path(&f.data)).unwrap();
    let id = "bbbbbbbb-2222-4bbb-8bbb-bbbbbbbbbbbb";
    let now = noevia_server::identity::now_ms();
    c.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic QA','admin','x',?1,1,1)", [id]).unwrap();
    c.execute(
        "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
        (
            server_auth::js::digest("qa-other"),
            id,
            server_auth::js::digest("qa-csrf"),
            now,
            now + 86_400_000,
        ),
    )
    .unwrap();
    let jar = "cowork_session=qa-other; cowork_csrf=qa-csrf".to_owned();
    (jar, "qa-csrf".to_owned())
}

/// `POST /api/chat/running` as `who`.
async fn running(f: &TestFront, chat: &str, who: (&str, &str)) -> serde_json::Value {
    let body = serde_json::json!({ "chatId": chat }).to_string();
    let (jar, csrf) = (Some(who.0), Some(who.1));
    let path = "/api/chat/running";
    let (status, _, text) = send_json(f.addr, "POST", path, jar, csrf, &body).await;
    assert_eq!(status, 200, "{text}");
    serde_json::from_str(&text).unwrap()
}

/// Asks until the answer is `want`, for 20 s at most.
async fn until(
    f: &TestFront,
    chat: &str,
    what: &str,
    want: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let mut last = serde_json::Value::Null;
    for _ in 0..400 {
        last = running(f, chat, (&f.jar, &f.csrf)).await;
        if want(&last) {
            return last;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("never {what}: {last}");
}

fn slow_turn(f: &TestFront, chat: &str) -> impl std::future::Future<Output = ()> {
    let body = serde_json::json!({"chatId": chat, "message": SLOW_ASK, "history": []});
    let wait = std::time::Duration::from_millis(1500);
    let name = format!("qa-turn-{chat}");
    let f = (f.addr, f.jar.clone(), f.csrf.clone());
    async move { send_and_leave(f, &body, Some(&name), wait).await }
}

/// `NOEVIA_LIVE_STATUS=1`: a page that comes back to a running answer is told what it is doing, no more than is known, and
/// nobody else is.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_comes_back_is_told_what_its_answer_is_doing() {
    let mut switches = CARD_SWITCHES.to_vec();
    switches.push(("NOEVIA_LIVE_STATUS", Some("1")));
    let f = spawn_front(true, &switches).await;
    let other = another_account(&f);
    let chat = "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9710";
    let me = (f.jar.as_str(), f.csrf.as_str());
    assert_eq!(
        running(&f, chat, me).await,
        serde_json::json!({"running": false})
    );
    slow_turn(&f, chat).await;

    // The model has the request and is silent: no more than that is known.
    let v = until(&f, chat, "at the model", |v| {
        v["engine"]["state"] == "working" && !f.engine.chat_requests.lock().unwrap().is_empty()
    })
    .await;
    let engine = &v["engine"];
    assert_eq!((&v["running"], &engine["v"]), (&true.into(), &1.into()));
    for unknown in ["wait", "read", "write", "slowedBy", "end"] {
        assert!(engine[unknown].is_null(), "{unknown}: {v}");
    }
    let began = engine["since"].as_i64().unwrap();

    f.engine.pieces.add_permits(1);
    let v = until(&f, chat, "thinking", |v| v["engine"]["state"] == "writing").await;
    assert_eq!(
        v["engine"]["write"],
        serde_json::json!({"tokens": null, "tokPerS": null, "thinking": true})
    );
    let writes = v["engine"]["since"].as_i64().unwrap();
    assert!(writes >= began, "{v}");
    assert!(!v.to_string().contains("Let me see"), "{v}");

    f.engine.pieces.add_permits(1);
    let v = until(&f, chat, "past thinking", |v| {
        v["engine"]["write"]["thinking"] == false
    })
    .await;
    assert_eq!(v["engine"]["since"].as_i64(), Some(writes), "{v}");
    assert!(!v.to_string().contains("Slowly"), "{v}");

    // Another account asks for the same chat, and nobody signed in.
    let theirs = running(&f, chat, (&other.0, &other.1)).await;
    assert_eq!(theirs, serde_json::json!({"running": false}));
    let body = serde_json::json!({ "chatId": chat }).to_string();
    let (status, _, text) = send_json(f.addr, "POST", "/api/chat/running", None, None, &body).await;
    assert_eq!(status, 401, "{text}");

    f.engine.pieces.add_permits(1);
    let v = until(&f, chat, "over", |v| v["running"] == false).await;
    assert_eq!(v, serde_json::json!({"running": false}));
}

#[tokio::test(flavor = "multi_thread")]
async fn switched_off_a_running_answer_says_running_and_nothing_more() {
    let f = spawn_front(true, &CARD_SWITCHES).await;
    let chat = "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9711";
    slow_turn(&f, chat).await;
    // Well into the answer: there would be something to say.
    until(&f, chat, "at the model", |v| {
        v["running"] == true && !f.engine.chat_requests.lock().unwrap().is_empty()
    })
    .await;
    f.engine.pieces.add_permits(1);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let v = running(&f, chat, (&f.jar, &f.csrf)).await;
    assert_eq!(v, serde_json::json!({"running": true}));
    f.engine.pieces.add_permits(2);
    until(&f, chat, "over", |v| v["running"] == false).await;
}

/// One line of the made-up gate's feed, shaped as the real one's; `ticket`: whose, else the only one there is.
async fn gate_says(f: &TestFront, ticket: Option<&str>, state: &str, more: serde_json::Value) {
    let mut o = serde_json::json!({"v": 1, "seq": 1, "call": 1, "at": 5, "state": state, "since": 4, "final": false,
        "wait": null, "read": null, "write": null, "slowedBy": null, "end": null, "ticket": "never pass this on"});
    for (k, v) in more.as_object().unwrap() {
        o[k] = v.clone();
    }
    let mut taken = None;
    for _ in 0..500 {
        taken = {
            let mut feeds = f.engine.feed_lines.lock().unwrap();
            let whose = ticket
                .map(str::to_owned)
                .or_else(|| feeds.keys().next().cloned());
            whose.and_then(|t| feeds.remove_entry(&t))
        };
        if taken.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (of, mut tx) = taken.expect("nobody follows that ticket");
    let line = format!(": keep-alive\n\nevent: status\ndata: {o}\n\n");
    tx.send_data(Bytes::from(line)).await.unwrap();
    f.engine.feed_lines.lock().unwrap().entry(of).or_insert(tx);
}

/// Sends a message as `who` and reads the answer's whole stream.
fn open_ask(
    f: &TestFront,
    who: (&str, &str),
    chat: &str,
    message: &str,
) -> tokio::task::JoinHandle<String> {
    let body = serde_json::json!({"chatId": chat, "message": message, "history": []}).to_string();
    let (addr, jar, csrf) = (f.addr, who.0.to_owned(), who.1.to_owned());
    tokio::spawn(async move {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let head = format!("POST /api/chat HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncookie: {jar}\r\nx-csrf-token: {csrf}\r\nx-noevia-detach: 1\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        s.write_all(head.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).into_owned()
    })
}

fn with_the_feed() -> Vec<(&'static str, Option<&'static str>)> {
    let mut switches = CARD_SWITCHES.to_vec();
    switches.push(("NOEVIA_LIVE_STATUS", Some("1")));
    switches.push(("INFERENCE_GATE_USER_TOKEN", Some(GATE_USER)));
    switches.push(("INFERENCE_GATE_ADMIN_TOKEN", Some(GATE_ADMIN)));
    switches
}

/// The gate's numbers go on the chat's own stream and to a page that comes back, with nothing that lets anybody follow
/// the feed; the answer's end is said once.
#[tokio::test(flavor = "multi_thread")]
async fn the_gates_feed_becomes_the_answers_one_line() {
    let f = spawn_front(true, &with_the_feed()).await;
    f.engine
        .feed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let chat = "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9712";
    let ask = open_ask(&f, (&f.jar, &f.csrf), chat, SLOW_ASK);
    // Just arrived: in line behind nothing in particular.
    let nothing = serde_json::json!({"wait": {"position": 0, "behind": null, "leftS": null}});
    gate_says(&f, None, "waiting", nothing).await;
    let v = until(&f, chat, "arrived", |v| {
        v["engine"]["wait"]["position"] == 0
    })
    .await;
    assert!(v["engine"]["wait"]["behind"].is_null(), "{v}");
    gate_says(
        &f,
        None,
        "waiting",
        serde_json::json!({"wait": {"position": 2, "behind": "chat", "leftS": 30}}),
    )
    .await;
    until(&f, chat, "waiting", |v| {
        v["engine"]["wait"]["position"] == 2
    })
    .await;
    gate_says(
        &f,
        None,
        "reading",
        serde_json::json!({"read": {"total": 1000, "kept": 200, "done": 600, "pct": 50, "tokPerS": 90, "leftS": 4, "anew": "partly", "why": "slept"}}),
    )
    .await;
    let v = until(&f, chat, "reading", |v| v["engine"]["read"]["pct"] == 50).await;
    assert_eq!(v["engine"]["read"]["why"], "slept");
    f.engine.pieces.add_permits(3);
    let sse = ask.await.unwrap();
    let all = events(&sse);
    let line: Vec<_> = all.iter().filter(|e| e["type"] == "engine").collect();
    let states: Vec<_> = line.iter().map(|e| e["state"].as_str().unwrap()).collect();
    let at = |s: &str| {
        states
            .iter()
            .position(|x| *x == s)
            .unwrap_or_else(|| panic!("no {s}: {states:?}"))
    };
    assert!(
        at("waiting") < at("reading") && at("reading") < at("writing"),
        "{states:?}"
    );
    assert_eq!(*states.last().unwrap(), "done");
    let finals = line.iter().filter(|e| e["final"] == true).count();
    assert_eq!(finals, 1, "{sse}");
    let last = all
        .iter()
        .position(|e| e["type"] == "engine" && e["final"] == true);
    let done = all.iter().position(|e| e["type"] == "done");
    assert!(last.is_some() && last < done, "{sse}");

    // Followed with the turn's own ticket and the user lane's secret, never the gate's admin token.
    let asked = f.engine.feed_asked.lock().unwrap().clone();
    let ticket = f.engine.tickets.lock().unwrap()[0].0.clone();
    assert!(!ticket.is_empty());
    assert!(
        asked.contains(&(ticket.clone(), GATE_USER.into(), false)),
        "{asked:?}"
    );
    assert!(asked.iter().all(|(_, _, admin)| !admin));
    for secret in [ticket.as_str(), GATE_USER, "never pass this on"] {
        assert!(!sse.contains(secret), "{secret} went to the page");
    }
}

/// Two accounts write at the same time. The gate can't tell them apart (one credential for all), so it is this server that
/// must: each gets the feed of its own chat, on its own stream and when it comes back, and nothing of the other's.
#[tokio::test(flavor = "multi_thread")]
async fn two_accounts_at_once_each_get_only_the_feed_of_their_own_chat() {
    let f = spawn_front(true, &with_the_feed()).await;
    f.engine
        .feed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let other = another_account(&f);
    let (me, them) = (
        (f.jar.as_str(), f.csrf.as_str()),
        (other.0.as_str(), other.1.as_str()),
    );
    let (mine, theirs) = (
        "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9720",
        "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9721",
    );
    let both = [(me, mine, "garden", 11), (them, theirs, "harbour", 77)];
    let asks =
        both.map(|(who, chat, word, _)| open_ask(&f, who, chat, &format!("{SLOW_ASK}: {word}")));
    let mut tickets = Vec::new();
    for (_, _, word, pct) in both {
        let ticket = loop {
            let seen = f.engine.tickets.lock().unwrap().clone();
            if let Some((t, _)) = seen.iter().find(|(_, asked)| asked.contains(word)) {
                break t.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        let read = serde_json::json!({"read": {"total": 1000, "pct": pct}});
        gate_says(&f, Some(&ticket), "reading", read).await;
        tickets.push(ticket);
    }
    assert_ne!(tickets[0], tickets[1]);
    let not_theirs = serde_json::json!({"running": false});
    for ((who, chat, _, pct), (someone, ..)) in both.into_iter().zip([both[1], both[0]]) {
        let mut last = serde_json::Value::Null;
        for _ in 0..200 {
            last = running(&f, chat, who).await;
            if last["engine"]["read"]["pct"] == pct {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(last["engine"]["read"]["pct"], pct, "{last}");
        assert_eq!(running(&f, chat, someone).await, not_theirs);
    }
    f.engine.pieces.add_permits(6);
    for (ask, (_, _, _, pct)) in asks.into_iter().zip(both) {
        let sse = ask.await.unwrap();
        let read: Vec<_> = events(&sse)
            .into_iter()
            .filter(|e| e["type"] == "engine" && !e["read"].is_null())
            .map(|e| e["read"]["pct"].clone())
            .collect();
        assert!(
            !read.is_empty() && read.iter().all(|p| *p == pct),
            "{pct}: {read:?}"
        );
        assert!(
            tickets.iter().all(|t| !sse.contains(t)),
            "a ticket went to a page"
        );
    }
    let addresses = f.engine.addresses.lock().unwrap().clone();
    assert!(
        tickets
            .iter()
            .all(|t| !addresses.iter().any(|a| a.contains(t))),
        "a ticket in an address"
    );
}

/// A gate without the feed: the answer comes as ever, the line from what the turn itself knows.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_gates_feed_the_answer_is_as_before() {
    let f = spawn_front(true, &with_the_feed()).await;
    f.engine.pieces.add_permits(3);
    let chat = "6f0c1a52-3d0e-4c57-9a55-0b1f6f2a9713";
    let body = serde_json::json!({"chatId": chat, "message": SLOW_ASK, "history": []});
    let (status, sse) = post(&f, "/api/chat", &body).await;
    assert_eq!(status, 200, "{sse}");
    let all = events(&sse);
    assert!(
        all.iter()
            .any(|e| e["type"] == "delta" && e["text"] == "Slowly."),
        "{sse}"
    );
    for e in all.iter().filter(|e| e["type"] == "engine") {
        assert!(
            e["read"].is_null() && e["write"]["tokens"].is_null(),
            "made up: {e}"
        );
    }
    assert!(
        all.iter()
            .any(|e| e["type"] == "engine" && e["state"] == "done"),
        "{sse}"
    );
    assert!(f.engine.feed_asked.lock().unwrap().is_empty());

    // Switched off: not a word of it, and the gate is not asked.
    let f = spawn_front(true, &CARD_SWITCHES).await;
    f.engine
        .feed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.engine.pieces.add_permits(3);
    let (status, sse) = post(&f, "/api/chat", &body).await;
    assert_eq!(status, 200, "{sse}");
    assert!(!events(&sse).iter().any(|e| e["type"] == "engine"), "{sse}");
    assert!(f.engine.feed_asked.lock().unwrap().is_empty());
}
