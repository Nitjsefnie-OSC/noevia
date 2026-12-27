//! Port worker 6 (`NOEVIA_RUST_CHAT_PREPARE=1`): end-to-end native chat turn preparation &
//! Node-free execution tests, engine health/load tests, and live Core parity oracle.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod gguf_fixture;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use noevia_server::chat_prepare_native;
use noevia_server::config::Config;
use noevia_server::serve::{serve, Limits};
use server_store::rusqlite::Connection;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const CODE: &str = "synthetic-port6-code";
const ORIGIN: &str = "http://127.0.0.1:18021";
const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";
const START: &str = "0123456789abcdef0123456789abcdef";

type UpBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

fn json_res(status: u16, body: String) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body)).map_err(|e| match e {}).boxed())
        .unwrap()
}

/// Stand-in Node upstream that records every request and refuses with 503 `QA_NODE_OFF` (proving
/// native turns never touch Node, and uncovered / OFF turns fail closed to Node).
struct DeadNode {
    addr: SocketAddr,
    hits: Mutex<Vec<String>>,
    /// port-6g: core's `turn-fence` op is answered (not counted in `hits`): each body asked, and
    /// whether it answers [`FENCE_TOKEN`] (else 404, an older core without the op).
    fences: Mutex<Vec<serde_json::Value>>,
    fence_ok: AtomicBool,
    /// Every relayed turn: its path, the `x-noevia-chat-choice` header it carried, and its body.
    relays: Mutex<Vec<Relayed>>,
}

/// One request the stand-in core was sent on a turn path.
#[derive(Clone, Debug)]
struct Relayed {
    path: String,
    choice_header: Option<String>,
    /// The `x-noevia-chat-service` header: set by the front on a service token's turn only.
    service_header: Option<String>,
    body: serde_json::Value,
}

/// The token the stand-in core's `turn-fence` op answers.
const FENCE_TOKEN: &str = "0f0e0d0c0b0a09080706050403020100";

async fn dead_node() -> Arc<DeadNode> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let node = Arc::new(DeadNode {
        addr: listener.local_addr().unwrap(),
        hits: Mutex::new(Vec::new()),
        fences: Mutex::new(Vec::new()),
        fence_ok: AtomicBool::new(true),
        relays: Mutex::new(Vec::new()),
    });
    let n = Arc::clone(&node);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let n = Arc::clone(&n);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let n = Arc::clone(&n);
                    async move {
                        if req.uri().path() == "/internal/chat/native/turn-fence" {
                            let bytes = req.into_body().collect().await.unwrap().to_bytes();
                            n.fences
                                .lock()
                                .unwrap()
                                .push(serde_json::from_slice(&bytes).unwrap());
                            return Ok::<_, std::io::Error>(if n.fence_ok.load(Ordering::SeqCst) {
                                json_res(200, format!(r#"{{"token":"{FENCE_TOKEN}"}}"#))
                            } else {
                                json_res(404, r#"{"error":"Not found"}"#.to_owned())
                            });
                        }
                        let line = format!("{} {}", req.method(), req.uri().path());
                        let path = req.uri().path().to_owned();
                        let choice_header = req
                            .headers()
                            .get("x-noevia-chat-choice")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let service_header = req
                            .headers()
                            .get("x-noevia-chat-service")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let raw = req.into_body().collect().await.unwrap().to_bytes();
                        n.relays.lock().unwrap().push(Relayed {
                            path,
                            choice_header,
                            service_header,
                            body: serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null),
                        });
                        n.hits.lock().unwrap().push(line);
                        Ok::<_, std::io::Error>(json_res(
                            503,
                            r#"{"error":"node off","code":"QA_NODE_OFF"}"#.to_owned(),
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

/// Mock local llama.cpp engine answering `/models`, `/props`, `/models/load`, `/gate/*` (404),
/// and `/v1/chat/completions` (streaming SSE chunks + recording request payloads).
struct MockEngine {
    addr: SocketAddr,
    loaded: AtomicBool,
    sleeping: AtomicBool,
    /// Number of upcoming `/models` polls that report `status.value == "loading"` for `served`.
    loading_polls: std::sync::atomic::AtomicUsize,
    already_running_on_load: AtomicBool,
    /// Optional per-model `status.args` returned by `/models` (e.g. `-m` paths for long-profile pairing).
    model_args: Mutex<HashMap<String, Vec<String>>>,
    /// Recorded raw query strings received by `/props`.
    props_queries: Mutex<Vec<String>>,
    /// Optional per-model `chat_template` strings returned by `/props?model=<id>`.
    chat_templates: Mutex<HashMap<String, String>>,
    /// The one chat model `/models` lists (the model decider's table must know a name to pick it).
    served: Mutex<String>,
    /// More chat models `/models` lists (unloaded until asked to load), for the per-chat model tests.
    extra: Mutex<Vec<String>>,
    /// Preset-sourced models `/models` lists (unloaded): the model manager's scan decides whether their file exists.
    presets: Mutex<Vec<String>>,
    /// Which of those presets the router reports as failed to load.
    failed: Mutex<Vec<String>>,
    /// `/models` answers an error: the engine list cannot be read.
    list_down: AtomicBool,
    chat_requests: Mutex<Vec<serde_json::Value>>,
    load_requests: Mutex<Vec<String>>,
    /// Looped Depth: the `loop_adapter` object `/props` advertises (none: the engine has no such feature).
    loop_adapter: Mutex<Option<serde_json::Value>>,
    /// noevia-rs#1034: while set to a path, a request for it waits; `held` counts those that did.
    hold: tokio::sync::watch::Sender<Option<&'static str>>,
    held: std::sync::atomic::AtomicUsize,
    /// Optional custom SSE body for streaming `/v1/chat/completions` replies (e.g. looping/CSV fake model).
    stream_override: Mutex<Option<String>>,
    /// noevia#4497: a streaming reply sends its first words and then nothing more.
    stream_stays_open: AtomicBool,
}

async fn mock_engine(loaded: bool) -> Arc<MockEngine> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eng = Arc::new(MockEngine {
        addr: listener.local_addr().unwrap(),
        loaded: AtomicBool::new(loaded),
        sleeping: AtomicBool::new(false),
        loading_polls: std::sync::atomic::AtomicUsize::new(0),
        already_running_on_load: AtomicBool::new(false),
        model_args: Mutex::new(HashMap::new()),
        props_queries: Mutex::new(Vec::new()),
        chat_templates: Mutex::new(HashMap::new()),
        served: Mutex::new("good".to_owned()),
        extra: Mutex::new(Vec::new()),
        presets: Mutex::new(Vec::new()),
        failed: Mutex::new(Vec::new()),
        list_down: AtomicBool::new(false),
        chat_requests: Mutex::new(Vec::new()),
        load_requests: Mutex::new(Vec::new()),
        loop_adapter: Mutex::new(None),
        hold: tokio::sync::watch::Sender::new(None),
        held: std::sync::atomic::AtomicUsize::new(0),
        stream_override: Mutex::new(None),
        stream_stays_open: AtomicBool::new(false),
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
                        let query = req.uri().query().unwrap_or("").to_owned();
                        let raw = req.collect().await.unwrap().to_bytes();
                        let mut hold = e.hold.subscribe();
                        if *hold.borrow() == Some(path.as_str()) {
                            e.held.fetch_add(1, Ordering::SeqCst);
                            let _ = hold.wait_for(|h| *h != Some(path.as_str())).await;
                        }
                        if path.starts_with("/gate/") {
                            return Ok::<_, std::io::Error>(json_res(
                                404,
                                r#"{"error":"no gate here"}"#.to_owned(),
                            ));
                        }
                        if path == "/models" || path == "/v1/models" {
                            if e.list_down.load(Ordering::SeqCst) {
                                return Ok(json_res(500, r#"{"error":"down"}"#.to_owned()));
                            }
                            let loading_now = loop {
                                let n = e.loading_polls.load(Ordering::SeqCst);
                                if n == 0 {
                                    break false;
                                }
                                if e.loading_polls
                                    .compare_exchange(n, n - 1, Ordering::SeqCst, Ordering::SeqCst)
                                    .is_ok()
                                {
                                    break true;
                                }
                            };
                            let state = if e.sleeping.load(Ordering::SeqCst) {
                                "sleeping"
                            } else if loading_now {
                                "loading"
                            } else if e.loaded.load(Ordering::SeqCst) {
                                "loaded"
                            } else {
                                "unloaded"
                            };
                            let model_args = e.model_args.lock().unwrap().clone();
                            let args_for =
                                |id: &str| model_args.get(id).cloned().unwrap_or_default();
                            let served = e.served.lock().unwrap().clone();
                            let mut data = Vec::new();
                            if !served.is_empty() {
                                data.push(serde_json::json!({ "id": served, "status": { "value": state, "args": args_for(&served) } }));
                            }
                            let asked = e.load_requests.lock().unwrap().clone();
                            for name in e.extra.lock().unwrap().iter() {
                                let value = if asked.contains(name) {
                                    "loaded"
                                } else {
                                    "unloaded"
                                };
                                data.push(serde_json::json!({ "id": name, "status": { "value": value, "args": args_for(name) } }));
                            }
                            let failed = e.failed.lock().unwrap().clone();
                            for name in e.presets.lock().unwrap().iter() {
                                let status = if failed.contains(name) {
                                    serde_json::json!({ "value": "unloaded", "failed": true, "args": [] })
                                } else {
                                    serde_json::json!({ "value": "unloaded", "args": [] })
                                };
                                data.push(serde_json::json!({ "id": name, "source": "preset", "status": status }));
                            }
                            data.push(serde_json::json!({ "id": "nomic-embed-text", "status": { "value": "unloaded", "args": ["--embeddings"] } }));
                            let body =
                                serde_json::json!({ "object": "list", "data": data }).to_string();
                            return Ok(json_res(200, body));
                        }
                        if path == "/props" {
                            e.props_queries.lock().unwrap().push(query.clone());
                            let mut props: serde_json::Value = serde_json::from_str(
                                r#"{"n_ctx":16384,"default_generation_settings":{"n_ctx":16384},"total_slots":2,"build_info":"qa-stub"}"#,
                            )
                            .unwrap();
                            let req_model =
                                query.split('&').find_map(|kv| kv.strip_prefix("model="));
                            if let Some(m) = req_model {
                                if let Some(tpl) = e.chat_templates.lock().unwrap().get(m) {
                                    props["chat_template"] = serde_json::Value::String(tpl.clone());
                                }
                            }
                            if let Some(a) = e.loop_adapter.lock().unwrap().clone() {
                                props["loop_adapter"] = a;
                            }
                            return Ok(json_res(200, props.to_string()));
                        }
                        if method == "POST" && path == "/models/load" {
                            let v: serde_json::Value =
                                serde_json::from_slice(&raw).unwrap_or_default();
                            let m = v
                                .get("model")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_owned();
                            e.load_requests.lock().unwrap().push(m);
                            e.loaded.store(true, Ordering::SeqCst);
                            if e.already_running_on_load.load(Ordering::SeqCst) {
                                return Ok(json_res(
                                    400,
                                    r#"{"error":"model already running"}"#.to_owned(),
                                ));
                            }
                            return Ok(json_res(200, r#"{"success":true}"#.to_owned()));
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
                                        "choices": [{ "index": 0, "message": { "role": "assistant", "content": "QA Synthetic Title" }, "finish_reason": "stop" }],
                                        "usage": { "prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8 }
                                    })
                                    .to_string(),
                                ));
                            }
                            if e.stream_stays_open.load(Ordering::SeqCst) {
                                let first = format!("data: {{\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{HELLO}\"}},\"finish_reason\":null}}]}}\n\n");
                                let (mut tx, body) = http_body_util::channel::Channel::<
                                    Bytes,
                                    std::io::Error,
                                >::new(1);
                                tx.send_data(Bytes::from(first)).await.unwrap();
                                tokio::spawn(async move {
                                    let _open = tx;
                                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                                });
                                return Ok(Response::builder()
                                    .status(200)
                                    .header("content-type", "text/event-stream")
                                    .body(body.boxed())
                                    .unwrap());
                            }
                            let sse = e
                                .stream_override
                                .lock()
                                .unwrap()
                                .clone()
                                .unwrap_or_else(|| format!(
                                    "data: {{\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"Hello from native prepare.\"}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}}}\n\ndata: [DONE]\n\n"
                                ));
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

struct TestFront {
    _dir: tempfile::TempDir,
    user: String,
    user_dir: PathBuf,
    addr: SocketAddr,
    jar: String,
    csrf: String,
    node: Arc<DeadNode>,
    engine: Arc<MockEngine>,
    app: Arc<noevia_server::App>,
}

/// The front's synthetic environment. Shared by every test front and by the one process-wide latch front.
fn base_env(
    data: &Path,
    node_addr: SocketAddr,
    engine_addr: SocketAddr,
    prepare_on: bool,
) -> HashMap<&'static str, String> {
    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_LEGACY_UPSTREAM", format!("http://{node_addr}"));
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", ORIGIN.into());
    env.insert("NOEVIA_START_ID", START.into());
    env.insert("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into());
    env.insert("MODEL_MANAGER_KIND", "llamacpp".into());
    env.insert("INFERENCE_BASE_URL", format!("http://{engine_addr}"));
    env.insert("NOEVIA_CHAT_EXECUTOR", "native".into());
    env.insert(
        "NOEVIA_RUST_CHAT_PREPARE",
        if prepare_on { "1" } else { "0" }.into(),
    );
    env.insert("NOEVIA_RUST_ADMISSION_LATCH", "rust".into());
    let ini_path = data.join("models.ini");
    std::fs::write(
        &ini_path,
        "[good]\nmodel = /nonexistent/good.gguf\nctx-size = 16384\n",
    )
    .unwrap();
    env.insert("LLAMACPP_PRESETS_PATH", ini_path.display().to_string());
    env.insert("NOEVIA_RUST_LOAD_REFUSAL", "rust".into());
    env.insert("NOEVIA_RUST_INFERENCE_BUDGET", "1".into());
    env.insert("NOEVIA_RUST_CHAT_SAVES", "1".into());
    env.insert("NOEVIA_RUST_USAGE_WRITES", "1".into());
    env
}

/// #691: the admission latch is process-wide and the first `install` wins. If that first install were bound to
/// a test's own front, its engine, node and runtime would die with that test and every later test in the same
/// process would see an unavailable engine (flaky only in parallel runs). So the one latch is installed from a
/// dedicated front with its own engine, node and runtime, on a thread that lives as long as the process.
fn ensure_shared_latch() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("shared-latch".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let node = dead_node().await;
                    let engine = mock_engine(true).await;
                    let dir = tempfile::tempdir().unwrap();
                    let data = dir.path().to_path_buf();
                    let env = base_env(&data, node.addr, engine.addr, true);
                    let app = noevia_server::App::new(
                        Config::from_lookup(|k| env.get(k).cloned()).unwrap(),
                    );
                    let _ = noevia_server::model_maint::admission_latch::install(
                        &app.config.maint,
                        app.config.autotune.as_ref(),
                        false,
                    );
                    tx.send(()).unwrap();
                    // Keep the node, engine, app and data dir alive for the whole process.
                    let _keep = (node, engine, app, dir);
                    std::future::pending::<()>().await;
                });
            })
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(30))
            .expect("shared latch front did not start");
    });
}

async fn spawn_front(
    prepare_on: bool,
    engine_loaded: bool,
    install_latch: bool,
    extra_env: &[(&str, &str)],
) -> TestFront {
    let node = dead_node().await;
    let engine = mock_engine(engine_loaded).await;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let c = Connection::open(server_store::db_path(&data)).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    c.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(CODE)],
    )
    .unwrap();
    let mut env = base_env(&data, node.addr, engine.addr, prepare_on);
    for &(k, v) in extra_env {
        env.insert(k, v.to_owned());
    }
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    // The latch is process-wide (see ensure_shared_latch). Every front needs it, whether or not it asked to
    // install it: a test that never installed one used to pass only when a sibling test of the same process
    // had (cargo test shares one process; one test per process, as cargo-nextest runs them, got a 502).
    let _ = install_latch;
    ensure_shared_latch();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    let setup = format!(
        r#"{{"setupCode":"{CODE}","username":"owner","password":"synthetic port6 password","diaryEnabled":false}}"#
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("POST /api/setup/complete HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{setup}", setup.len());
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
    std::fs::create_dir_all(&user_dir).unwrap();
    node.hits.lock().unwrap().clear();
    TestFront {
        _dir: dir,
        user,
        user_dir,
        addr,
        jar,
        csrf,
        node,
        engine,
        app,
    }
}

fn all_system_text(reqs: &[serde_json::Value]) -> String {
    reqs.iter()
        .find(|r| r.get("stream").and_then(|s| s.as_bool()) == Some(true))
        .and_then(|r| r.get("messages").and_then(|m| m.as_array()))
        .map(|msgs| {
            msgs.iter()
                .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
                .filter_map(|m| m.get("content").and_then(|c| c.as_str()))
                .collect::<Vec<_>>()
                .join("\n\n")
        })
        .unwrap_or_default()
}

fn last_user_text(reqs: &[serde_json::Value]) -> String {
    reqs.iter()
        .find(|r| r.get("stream").and_then(|s| s.as_bool()) == Some(true))
        .and_then(|r| r.get("messages").and_then(|m| m.as_array()))
        .and_then(|msgs| {
            msgs.iter()
                .rev()
                .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
                .and_then(|m| m.get("content").and_then(|c| c.as_str()))
        })
        .unwrap_or_default()
        .to_owned()
}

async fn post_chat(
    addr: SocketAddr,
    jar: Option<&str>,
    csrf: Option<&str>,
    body: &str,
) -> (u16, String) {
    post_chat_with(addr, jar, csrf, &[], body).await
}

/// [`post_chat`] with extra request headers.
async fn post_chat_with(
    addr: SocketAddr,
    jar: Option<&str>,
    csrf: Option<&str>,
    extra: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut hdrs = format!(
        "POST /api/chat HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n",
        body.len()
    );
    if let Some(j) = jar {
        hdrs.push_str(&format!("cookie: {j}\r\n"));
    }
    if let Some(c) = csrf {
        hdrs.push_str(&format!("x-csrf-token: {c}\r\n"));
    }
    for (k, v) in extra {
        hdrs.push_str(&format!("{k}: {v}\r\n"));
    }
    hdrs.push_str("\r\n");
    s.write_all(hdrs.as_bytes()).await.unwrap();
    s.write_all(body.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status: u16 = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_part = text
        .split_once("\r\n\r\n")
        .map_or("", |(_, b)| b)
        .to_owned();
    (status, body_part)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_prepare_serves_covered_turns_with_zero_node_hits_and_defers_uncovered() {
    let f = spawn_front(
        true,
        true,
        true,
        &[
            ("NOEVIA_FEATURE_CHAT_FRAMING", "1"),
            ("COWORK_DECISION_URL", "http://127.0.0.1:18040"),
        ],
    )
    .await;

    // 1. Auth & CSRF refusals answered natively with 0 Node hits.
    let (st, _) = post_chat(f.addr, None, None, r#"{"message":"hi","history":[]}"#).await;
    assert_eq!(st, 401);
    let (st, _) = post_chat(
        f.addr,
        Some(&f.jar),
        None,
        r#"{"message":"hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 403);
    assert!(f.node.hits.lock().unwrap().is_empty());

    // 2. Manual-default free-chat turn on fresh boot (no auto-roles.json, last_loaded initially None):
    //    adopts `good` from engine `/models` and streams SSE with 0 Node hits.
    assert_eq!(f.app.config.maint.last_loaded(), None);
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-manual-1","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""type":"meta","model":"good""#), "{sse}");
    assert!(sse.contains(r#""type":"tools_scope""#), "{sse}");
    assert!(sse.contains("Hello from native prepare."), "{sse}");
    assert!(sse.contains(r#""type":"done","model":"good""#), "{sse}");
    assert_eq!(f.app.config.maint.last_loaded().as_deref(), Some("good"));
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "manual-default must not touch Node: {:?}",
        *f.node.hits.lock().unwrap()
    );

    // 3. Automatic turns (fast + code with CODE_ROUTE_NOTE).
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good","code":"good"}"#,
    )
    .unwrap();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-auto-smart","message":"QA synthetic: explain step by step why the sky is blue","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""route":"smart""#), "{sse}");
    assert!(
        sse.contains(r#""routingDecision":{"offered":[{"id":"fast""#)
            && sse.contains(r#""effectiveRole":"smart","backend":"legacy""#)
            && sse.contains(r#""status":"fallback","fallbackReason":"disabled""#),
        "auto turns state Core's disabled-fallback routingDecision: {sse}"
    );
    assert!(f.node.hits.lock().unwrap().is_empty());

    // port-22: a turn the rules leave to the Fast model's classifier is native now: one classifier
    // request at the engine (its non-verdict reply fails open to Fast), no Node.
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-auto-ask","message":"QA synthetic: hello there","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""route":"fast""#), "{sse}");
    assert!(f.node.hits.lock().unwrap().is_empty());
    let classifier = f
        .engine
        .chat_requests
        .lock()
        .unwrap()
        .iter()
        .filter(|v| {
            [
                chat_prepare::router::SYSTEM_PROMPT,
                chat_prepare::router::SYSTEM_PROMPT_CODE,
            ]
            .contains(&v["messages"][0]["content"].as_str().unwrap_or(""))
        })
        .count();
    assert_eq!(classifier, 1, "one classifier request");

    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-auto-code","message":"Fix this bug:\n```rust\nfn main() { panic!(); }\n```","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""route":"code""#), "{sse}");
    let reqs = f.engine.chat_requests.lock().unwrap().clone();
    let sys_text = all_system_text(&reqs);
    assert!(
        sys_text.contains(chat_prepare::shadow::CODE_ROUTE_NOTE),
        "code route must include CODE_ROUTE_NOTE: {sys_text}"
    );
    // noevia-rs#994: the runtime identity block names this turn's served model, answered locally.
    assert!(
        sys_text.contains(
            "This conversation is answered by the model `good`, running locally on the owner's own computer"
        ),
        "the identity block names the served model: {sys_text}"
    );
    assert!(f.node.hits.lock().unwrap().is_empty());

    // auto-roles.json stays saved, so free-chat turns below are Automatic: their messages match a
    // Smart rule (a classifier-ask turn defers to Core).

    // 4. Confirmed chatFrame free-chat turn (`NOEVIA_FEATURE_CHAT_FRAMING=1`).
    std::fs::write(
        f.user_dir.join(server_projects::chats::FREE_CHATS_FILE),
        r#"[{"id":"qa-framed-1","title":"QA framed","frame":{"kind":"search","tags":["qa-tag"],"links":[],"confirmed":true,"source":"user"}}]"#,
    )
    .unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-framed-1","message":"QA synthetic: framed turn, step by step","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    let sys_text = all_system_text(&f.engine.chat_requests.lock().unwrap());
    assert!(
        sys_text.contains("Chat frame (set by the user)"),
        "confirmed chatFrame must appear in system message: {sys_text}"
    );
    assert!(f.node.hits.lock().unwrap().is_empty());

    // 5. Project turn with readable knowledge file (`files` native `filesContext` + `sources` event).
    std::fs::write(
        f.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[
          {"id":"qa-proj-1","name":"QA Proj","routing":"manual","model":"good","files":[{"name":"notes.md","content":"Synthetic project note alpha."}]},
          {"id":"qa-proj-bad-model","name":"QA Bad","routing":"manual","model":"nomic-embed-text","files":[]},
          {"id":"qa-proj-assets","name":"QA Img","routing":"manual","model":"good","files":[],"assets":[{"id":"a1.png","name":"a1.png"}]},
          {"id":"cowork-chat-context-qa-ctx-1","name":"Chat context","files":[{"name":"attach.txt","content":"Synthetic attachment beta."}]}
        ]}"#,
    )
    .unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-1","chatId":"qa-pchat-1","message":"What is in notes.md?","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""type":"sources""#), "{sse}");
    let reqs = f.engine.chat_requests.lock().unwrap().clone();
    let sys_text = all_system_text(&reqs);
    assert!(
        sys_text.contains("Synthetic project note alpha."),
        "sys={sys_text:?} reqs={reqs:?} sse={sse}"
    );
    assert!(f.node.hits.lock().unwrap().is_empty());

    // 6. Free-chat attachments context project (`spaceId: "free"`).
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"spaceId":"free","chatId":"qa-ctx-1","message":"Summarize attach.txt step by step","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    let user_msg = last_user_text(&f.engine.chat_requests.lock().unwrap());
    assert!(
        user_msg.contains("Synthetic attachment beta."),
        "{user_msg}"
    );
    assert!(f.node.hits.lock().unwrap().is_empty());

    // 7. Pre-stream refusals (404 missing project, 409 non-chat project model, 409 stale auto role).
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"no-such-project","chatId":"qa-404","message":"hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 404, "{body}");
    assert!(body.contains("no such project"), "{body}");

    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-bad-model","chatId":"qa-409","message":"hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 409, "{body}");
    assert!(body.contains("nomic-embed-text"), "{body}");

    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"gone-model","smart":"good"}"#,
    )
    .unwrap();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-stale","message":"hi","history":[]}"#,
    )
    .await;
    // #3505: a role whose model is gone answers with a served chat model instead of the 409, the
    // saved roles stay as they are, and the route says it fell back.
    assert_eq!(st, 200, "{body}");
    assert!(body.contains("\"fallbacks\""), "{body}");
    assert!(body.contains("gone-model"), "{body}");
    assert_eq!(
        std::fs::read_to_string(f.user_dir.join("auto-roles.json")).unwrap(),
        r#"{"fast":"gone-model","smart":"good"}"#
    );
    assert!(f.node.hits.lock().unwrap().is_empty());

    // 8. Fail-closed deferral of uncovered turns (assets, compactOnly, skillId -> hits DeadNode 503).
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    for payload in [
        r#"{"projectId":"qa-proj-assets","chatId":"qa-img","message":"look","history":[]}"#,
        // A compaction of a real chat is native since port-18; with no chat id core refuses it (400), so it defers.
        r#"{"message":"x","compactOnly":true,"history":[]}"#,
        r#"{"chatId":"qa-skill","message":"x","skillId":"s1","history":[]}"#,
    ] {
        f.node.hits.lock().unwrap().clear();
        let (st, body) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), payload).await;
        assert_eq!(st, 503, "{payload} -> {body}");
        assert!(
            f.node
                .hits
                .lock()
                .unwrap()
                .iter()
                .any(|h| h == "POST /internal/chat/turn"),
            "uncovered turn must defer to Node: {payload}"
        );
    }

    // 9. Project turn with existing skill-history.json ledger must fail closed and defer to Core.
    std::fs::write(f.user_dir.join("skill-history.json"), "{}").unwrap();
    f.node.hits.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-1","chatId":"qa-pchat-ledger","message":"hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 503, "{body}");
    assert!(
        f.node
            .hits
            .lock()
            .unwrap()
            .iter()
            .any(|h| h == "POST /internal/chat/turn"),
        "project turn with skill-history.json must defer to Node"
    );

    // 10. port-6d: tool gate, routing modes and System One on (a second front on this latch).
    tool_gate_routing_modes_and_system_one_native_where_core_makes_no_call().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervision_and_tool_gate_are_native() {
    // noevia-rs#681: step supervision alone is served natively (the frame says `supervise: true` and the
    // executor asks core's supervise op after a tool round); the tool gate still defers to Node.
    let f = spawn_front(
        true,
        true,
        false,
        &[
            ("NOEVIA_FEATURE_STEP_SUPERVISION", "1"),
            ("COWORK_DECISION_URL", "http://127.0.0.1:18040"),
        ],
    )
    .await;
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-sup-1","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(
        !f.node
            .hits
            .lock()
            .unwrap()
            .iter()
            .any(|h| h == "POST /internal/chat/turn"),
        "a supervised turn is native"
    );
    let f = spawn_front(
        true,
        true,
        false,
        &[
            ("NOEVIA_FEATURE_STEP_SUPERVISION", "1"),
            ("NOEVIA_FEATURE_TOOL_GATE", "1"),
            ("COWORK_DECISION_URL", "http://127.0.0.1:18040"),
        ],
    )
    .await;
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-gate-1","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    // port-6e: the gate with tools is native too (its decision call falls back: nothing listens).
    assert_eq!(st, 200, "{body}");
    assert!(
        !f.node
            .hits
            .lock()
            .unwrap()
            .iter()
            .any(|h| h == "POST /internal/chat/turn"),
        "a gated turn is native"
    );
}

/// #3505 with the model decider ON (it is, unless NOEVIA_RUST_MODEL_DECIDER=0): the decider's table has
/// measured both saved models; the engine serves only the Fast one. Smart's model is gone, the turn's Smart
/// role is the served model, and the decider's pick (on this hard ask it would have chosen Smart) never puts
/// the gone model back: the request the engine gets, and the route the client reads, name the served one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_model_decider_never_puts_a_gone_model_back() {
    const SERVED: &str = "gemma-4-E4B-it-qat-UD-Q4_K_XL";
    const GONE: &str = "Qwen3.8-27B-V3.1-UD-Q4_K_XL";
    let roles = format!(r#"{{"fast":"{SERVED}","smart":"{GONE}"}}"#);
    let f = spawn_front(true, true, false, &[]).await;
    *f.engine.served.lock().unwrap() = SERVED.to_owned();
    std::fs::write(f.user_dir.join("auto-roles.json"), &roles).unwrap();
    for (n, message) in [
        "Prove that zebracanary sums are even and derive the general rule step by step.",
        "Hi, how are you?",
    ]
    .into_iter()
    .enumerate()
    {
        f.engine.chat_requests.lock().unwrap().clear();
        let payload = serde_json::json!({"chatId": format!("qa-3505-d{n}"), "message": message, "history": []});
        let (st, body) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &payload.to_string()).await;
        // The status assertion names what the front did, so a failure says why: the chat requests the
        // engine got (a gone model asked for), any model loads it was asked for, and whether the turn
        // was handed to Node. The test's Node records every request it gets and answers 503, so a turn
        // deferred to core shows up in `to_node`. A 502 with none of these is the native executor
        // failing inside the native path (for example loading a model the engine does not have).
        let reqs = f.engine.chat_requests.lock().unwrap().clone();
        let asked: Vec<&str> = reqs.iter().filter_map(|r| r["model"].as_str()).collect();
        let loads = f.engine.load_requests.lock().unwrap().clone();
        let to_node = f.node.hits.lock().unwrap().clone();
        assert_eq!(
            st, 200,
            "turn {n}: engine chat requests for {asked:?}, engine load requests {loads:?}, handed to Node {to_node:?}, body {body}"
        );
        assert!(body.contains("model_gone"), "{body}");
        let streamed = reqs
            .iter()
            .find(|r| r.get("stream").and_then(|s| s.as_bool()) == Some(true))
            .expect("a streamed request");
        assert_eq!(streamed["model"], SERVED, "turn {n}: {streamed}");
        assert!(!body.contains(&format!(r#""model":"{GONE}""#)), "{body}");
    }
    assert_eq!(
        std::fs::read_to_string(f.user_dir.join("auto-roles.json")).unwrap(),
        roles
    );
}

/// #3505: no served chat model at all (only an embedding): the 409 stands, with the fixed code and
/// the gone roles in the body so a client reads no sentence. A Vision role whose model is gone, with
/// no vision model served, is left unset: the Fast model answers and no note names Vision.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_409_body_and_vision_with_no_vision_model() {
    let f = spawn_front(true, true, false, &[]).await;
    // Only an embedding is served: no chat model can stand in.
    f.engine.served.lock().unwrap().clear();
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"gone-a","smart":"gone-b"}"#,
    )
    .unwrap();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-3505-409","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 409, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["code"], "auto_roles_stale", "{body}");
    assert!(v["error"].as_str().unwrap().contains("gone-a"), "{body}");
    assert_eq!(
        v["missing"],
        serde_json::json!([
            {"role": "fast", "model": "gone-a"},
            {"role": "smart", "model": "gone-b"}
        ]),
        "{body}"
    );

    let f = spawn_front(true, true, false, &[]).await;
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good","vision":"gone-eyes"}"#,
    )
    .unwrap();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-3505-vis","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(!body.contains("model_gone"), "{body}");
    assert!(!body.contains("gone-eyes"), "{body}");
}

/// #3505: every saved role names a model that is no longer installed (the production case after
/// the llama-1 switch): the Automatic chat still answers, on the one served chat model, and the
/// roles file is left alone. With the switch OFF the turn is Node's, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_auto_roles_fall_back_to_a_served_model() {
    const ROLES: &str = r#"{"fast":"gone-a","smart":"gone-b","vision":"gone-c"}"#;
    let f = spawn_front(true, true, false, &[]).await;
    std::fs::write(f.user_dir.join("auto-roles.json"), ROLES).unwrap();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-3505","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(body.contains("model_gone"), "{body}");
    let reqs = f.engine.chat_requests.lock().unwrap().clone();
    let streamed = reqs
        .iter()
        .find(|r| r.get("stream").and_then(|s| s.as_bool()) == Some(true))
        .expect("a streamed request");
    assert_eq!(streamed["model"], "good", "{streamed}");
    assert_eq!(
        std::fs::read_to_string(f.user_dir.join("auto-roles.json")).unwrap(),
        ROLES
    );
    assert!(f.node.hits.lock().unwrap().is_empty());

    // Switch OFF: Node answers the turn (the test's Node is dead), nothing is decided here.
    let off = spawn_front(false, true, false, &[]).await;
    std::fs::write(off.user_dir.join("auto-roles.json"), ROLES).unwrap();
    let (st, body) = post_chat(
        off.addr,
        Some(&off.jar),
        Some(&off.csrf),
        r#"{"chatId":"qa-3505-off","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 503, "{body}");
    assert!(off
        .node
        .hits
        .lock()
        .unwrap()
        .iter()
        .any(|h| h == "POST /internal/chat/turn"));
}

/// #3505 follow-up: the Code engine's target model is `code || smart || last loaded` of the roles,
/// and a gone Code or Smart model no longer reaches the Code pipeline: the served chat model stands
/// in (the engine facts, like the chat turn), and the roles file is left alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_code_engine_never_gets_a_gone_code_or_smart_model() {
    let core = || async {
        Some(js_json::JValue::obj([
            ("paused", js_json::JValue::Bool(false)),
            (
                "engine",
                js_json::JValue::obj([("model", js_json::JValue::Null)]),
            ),
        ]))
    };
    let record = js_json::JValue::obj([
        ("id", js_json::JValue::from("p1")),
        ("name", js_json::JValue::from("QA")),
    ]);
    let f = spawn_front(true, true, false, &[]).await;
    let file = f.user_dir.join("auto-roles.json");
    for (roles, want) in [
        // Both gone: the one served chat model answers for Code.
        (r#"{"code":"gone-a","smart":"gone-b"}"#, "good"),
        // Code gone, Smart still served: Code borrows the nearest served role.
        (r#"{"code":"gone-a","smart":"good"}"#, "good"),
        // Only Smart set, and gone.
        (r#"{"smart":"gone-b"}"#, "good"),
        // Code served: its saved model stands.
        (r#"{"code":"good","smart":"gone-b"}"#, "good"),
    ] {
        std::fs::write(&file, roles).unwrap();
        let res = noevia_server::code_facts::native(&f.app, &f.user, &record, core)
            .await
            .unwrap();
        assert_eq!(
            res.get("engine").get("model").as_str(),
            Some(want),
            "{roles} -> {res:?}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), roles);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switch_off_relays_to_node_as_before() {
    let f = spawn_front(false, true, false, &[]).await;
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-off-1","message":"QA synthetic: off","history":[]}"#,
    )
    .await;
    assert_eq!(st, 503, "{body}");
    assert!(
        f.node
            .hits
            .lock()
            .unwrap()
            .iter()
            .any(|h| h == "POST /internal/chat/turn"),
        "switch OFF must relay to Node"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_health_and_load_work_directly_against_llamacpp_router() {
    let f = spawn_front(true, false, false, &[]).await;
    // Unloaded initially: health returns empty all_models_loaded.
    let h0 = chat_prepare_native::engine_health(&f.app).await.unwrap();
    assert_eq!(
        h0.get("all_models_loaded"),
        &js_json::JValue::Arr(Vec::new())
    );
    // Load `good` -> router transitions to loaded and adopts last_loaded.
    assert!(chat_prepare_native::engine_load(&f.app, "good", Some("lease-1")).await);
    assert_eq!(f.app.config.maint.last_loaded().as_deref(), Some("good"));
    let h1 = chat_prepare_native::engine_health(&f.app).await.unwrap();
    let js_json::JValue::Arr(rows) = h1.get("all_models_loaded") else {
        panic!("expected array");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("model_name").as_str(), Some("good"));
    assert_eq!(rows[0].get("loaded"), &js_json::JValue::Bool(true));
    assert_eq!(rows[0].get("backend_alive"), &js_json::JValue::Bool(true));
    assert_eq!(
        rows[0].get("recipe_options").get("ctx_size").as_num(),
        Some(16384.0)
    );

    // Already-running 400 counts as ok.
    f.engine
        .already_running_on_load
        .store(true, Ordering::SeqCst);
    assert!(chat_prepare_native::engine_load(&f.app, "good", None).await);

    // Sleeping model skips POST /models/load and reports sleeping=true in health.
    f.engine.load_requests.lock().unwrap().clear();
    f.engine.sleeping.store(true, Ordering::SeqCst);
    assert!(chat_prepare_native::engine_load(&f.app, "good", None).await);
    assert!(f.engine.load_requests.lock().unwrap().is_empty());
    let h2 = chat_prepare_native::engine_health(&f.app).await.unwrap();
    let js_json::JValue::Arr(rows2) = h2.get("all_models_loaded") else {
        panic!("expected array");
    };
    assert_eq!(rows2[0].get("sleeping"), &js_json::JValue::Bool(true));
}

/// Live parity oracle against real `noevia-core`: compares `createChatHandler` (`server/chat.cjs`
/// with `nativeHandoff`) against Rust `chat_prepare::shadow::compare_with` + `chat_prepare_native`
/// across free-chat Auto (fast/smart/code), Manual-default, confirmed chatFrame, project with
/// readable knowledge file, free-chat attachments context project, and pre-stream 404/409/400
/// refusals. MUST FAIL (never skip!) when `NOEVIA_CORE_CHECKOUT` is unset or missing core files.
#[test]
#[ignore = "live: needs node and NOEVIA_CORE_CHECKOUT (run with --ignored; fails if checkout missing)"]
fn live_core_chat_prepare_parity_oracle() {
    let core = std::env::var_os("NOEVIA_CORE_CHECKOUT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .expect("NOEVIA_CORE_CHECKOUT must point to a noevia-core checkout (oracle must not skip)");
    // port-6g: this oracle runs against the core named in chat-prepare-native-oracle-core.ref (one with the
    // native turn-fence op, noevia-core#423), not the chat-prepare crate's older recording pin; the checkout
    // must be that commit when it is a git checkout, and must carry the op either way.
    let pin = include_str!("chat-prepare-native-oracle-core.ref").trim();
    assert!(
        pin.len() == 40 && pin.bytes().all(|b| b.is_ascii_hexdigit()),
        "bad pin"
    );
    if core.join(".git").exists() {
        let head = std::process::Command::new("git")
            .arg("-C")
            .arg(&core)
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("git rev-parse");
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            pin,
            "NOEVIA_CORE_CHECKOUT must be at the oracle pin"
        );
    }
    let fence_src = std::fs::read_to_string(core.join("server/turn-fence.cjs")).unwrap_or_default();
    let native_src =
        std::fs::read_to_string(core.join("server/rust-chat-native.cjs")).unwrap_or_default();
    assert!(
        fence_src.contains("function startTurn(") && native_src.contains("'turn-fence'"),
        "NOEVIA_CORE_CHECKOUT lacks the native turn-fence op"
    );
    for rel in [
        "server/chat.cjs",
        "server/rust-chat-native.cjs",
        "server/rag.cjs",
        "server/llamacpp-manager.cjs",
    ] {
        let p = core.join(rel);
        assert!(
            p.is_file(),
            "NOEVIA_CORE_CHECKOUT={} is missing required file {}",
            core.display(),
            p.display()
        );
    }

    let script = r#"
      'use strict';
      const path = require('node:path');
      for (const k of ['log', 'info', 'warn', 'error', 'debug']) {
        console[k] = (...a) => { process.stderr.write(a.map(String).join(' ') + '\n'); };
      }
      const fs = require('node:fs');
      const os = require('node:os');
      const { EventEmitter } = require('node:events');
      const root = process.argv[1];
      const serverRequire = (f) => require(path.join(root, 'server', f));
      const { createChatHandler } = serverRequire('chat.cjs');
      const toolboxesLib = serverRequire('toolboxes.cjs');
      const { missingRoles, staleRolesError } = serverRequire('auto-roles-check.cjs');
      const diaryExtras = serverRequire('diary-extras.cjs');
      const ragLib = serverRequire('rag.cjs');
      const nativeLib = serverRequire('rust-chat-native.cjs');

      process.env.MODEL_MANAGER_KIND = 'llamacpp';
      process.env.INFERENCE_BASE_URL = 'http://qa-engine.invalid';
      process.env.TZ = 'UTC';

      const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'port6-oracle-'));
      const tb = toolboxesLib.createToolboxes({
        mcpBoxes: () => [],
        offered: () => true,
        prefill: { budgetFor: () => null, rateFor: () => null },
      });
      const coreBox = tb.allToolboxes()[0];

      async function runCase(c) {
        const wsDir = path.join(dir, c.name);
        fs.mkdirSync(wsDir, { recursive: true });
        if (c.instructions) fs.writeFileSync(path.join(wsDir, 'account-instructions.json'), c.instructions);
        if (c.memory) fs.writeFileSync(path.join(wsDir, 'account-memory.json'), c.memory);
        const freeChats = c.freeChats || [];
        fs.writeFileSync(path.join(wsDir, 'free-chats.json'), JSON.stringify(freeChats));
        const projects = c.projects || [];
        fs.writeFileSync(path.join(wsDir, 'projects.json'), JSON.stringify({ projects }));
        if (c.roles) fs.writeFileSync(path.join(wsDir, 'auto-roles.json'), JSON.stringify(c.roles));

        const logs = [];
        const saves = [];
        const handoffSecret = 'qa-oracle-handoff-secret-0123456789abcdef';
        const handler = createChatHandler({
          fs, path, crypto: require('node:crypto'), fetch: async () => { throw new Error('unexpected fetch'); },
          HISTORY_CAP: 1000, DEFAULT_PROVIDER_ID: 'default', DIARY_BASE: 'http://qa-diary.invalid', TOOL_RESULT_CAP: 8000,
          reasoningEffort: serverRequire('reasoning-effort.cjs'),
          diaryExtras,
          createToolExchange: serverRequire('tool-exchange.cjs').createToolExchange,
          rag: {
            filesContext: (pid, files, query, uid, onSources, opts) =>
              ragLib.filesContext(pid, files, query, uid, onSources, opts),
          },
          prefill: { recordSample() {}, budgetFor: () => null },
          reduceToolResult: (t) => ({ text: String(t) }),
          authService: { diaryEnabled: () => false, db: { prepare: () => ({ get: () => undefined }) } },
          toolPolicy: { mode: () => 'allow' },
          modelManager: { enabled: true, baseUrl: 'http://qa-engine.invalid', props: async () => ({}), acquireLease: async () => null },
          requestScope: { getStore: () => ({ authn: { user: { id: 'qa-user', role: 'admin' } }, workspace: { userId: 'qa-user', dir: wsDir } }) },
          currentWorkspace: () => ({ userId: 'qa-user', dir: wsDir, assetDir: () => wsDir }),
          json: (res, status, payload) => { res.status = status; res.jsonBody = payload; res.writableEnded = true; },
          getProject: (id) => projects.find((p) => p.id === id) || null,
          getProvider: () => ({ id: 'default', label: 'Local inference', baseUrl: 'http://qa-engine.invalid', apiKey: '', shared: true, capabilities: { jsonSchemaParam: true } }),
          providerHeaders: () => ({}),
          // port-10: the chat-list entry core makes for an id-less project turn, recorded.
          saveChats: (pid, chats) => { saves.push([pid, JSON.parse(JSON.stringify(chats))]); return []; },
          endpointApproved: () => true,
          diaryHeaders: () => ({}),
          autoRoles: () => c.roles || null,
          lastLoadedModel: () => c.lastLoaded || null,
          // port-6d: the real System One router (enabled, a backend that must not be asked) and the real
          // tool gate (enabled, a decision service that must not be asked), their text-free logs kept.
          classifyFastOrSmart: c.systemOne ? (msg) => serverRequire('system-one-router.cjs').createSystemOneRouter({
            enabled: () => true, roles: () => c.roles || null, getBackend: () => ({ id: 'decision-service', wording: 'standard',
              decide: async () => { throw new Error('decision service must not be asked'); } }),
            fallback: async (m) => serverRequire('auto-router.cjs').createAutoRouter({}).heuristicWantsSmart(m) ? 'smart' : 'fast',
            log: (entry) => logs.push(['route', entry]) }).classifyWithDetails(msg) : async (msg) => {
            const ar = serverRequire('auto-router.cjs').createAutoRouter({});
            if (c.roles && c.roles.code && ar.heuristicWantsCode(msg)) return { role: 'code', routingDecision: null };
            if (ar.heuristicWantsSmart(msg)) return { role: 'smart', routingDecision: null };
            return { role: 'fast', routingDecision: null };
          },
          servedCatalogue: async () => c.catalogue || [{ name: 'good', loaded: true, labels: [] }],
          modelsInstalled: async () => c.catalogue || [{ name: 'good', loaded: true, labels: [] }],
          missingRoles, staleRolesError,
          visionProbe: { supportsImages: async () => false },
          visionDescriptions: new Map(),
          skillsIndexFor: () => [],
          chatSkillRouter: { select: async () => ({ loaded: [] }) },
          chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
          chatFramingEnabled: () => c.chatFraming === true,
          freeChats: () => freeChats,
          DEFAULT_TOOLBOXES: ['core'], CONNECTOR_BOXES: new Set(['gdrive']),
          connectedBoxes: () => [],
          allToolboxes: () => [coreBox],
          resolveTools: tb.resolveTools,
          isWriteTool: () => false,
          executeToolCall: async () => 'unused',
          oauthServerIds: () => new Set(), accountReady: () => false,
          chatWideApproved: () => false, awaitApproval: async () => 'deny',
          recordUsage() {}, recordToolUse() {},
          sourceJobs: { settle: async () => ({ notReady: [], aborted: false }) },
          chatTitles: { save() {}, autoNamed: () => true },
          grantContext: async () => ({ holder: { kind: 'absent' } }),
          routingModes: c.routingModes ? { enabled: () => true, settings: () => ({ mode: null, whenSensitive: 'ask', cloud: { providerId: '' } }),
            sensitivity: async () => { throw new Error('sensitivity must not be asked'); }, log: (e) => logs.push(['routing', e]) } : { enabled: () => false },
          toolGate: c.toolGate ? serverRequire('tool-gate.cjs').createToolGate({ enabled: () => true, isWriteTool: () => false,
            decide: async () => { throw new Error('decision service must not be asked'); }, log: (entry) => logs.push(['tool-gate', entry]) }) : null,
          brainContext: { enabled: () => false, chats: () => [], read: () => null, maxChars: () => 2000 },
          nativeHandoff: { requested: () => true, capabilities: () => new Set(['skills', 'once', 'turn-fence']), supervising: () => false },
        });

        const res = new EventEmitter();
        res.status = 200; res.chunks = []; res.headersSent = false; res.writableEnded = false;
        res.writeHead = (s) => { res.status = s; res.headersSent = true; };
        res.write = (chunk) => { res.chunks.push(String(chunk)); };
        res.end = () => { res.writableEnded = true; };
        const req = { headers: { 'x-noevia-chat-handoff': handoffSecret, 'x-noevia-chat-handoff-caps': 'skills,once,turn-fence' } };
        await handler.handleChat(req, res, c.body, { user: { id: 'qa-user', role: 'admin' } });
        const lines = res.chunks.join('').split('\n').map((l) => l.replace(/^data:\s*/, '').trim()).filter((l) => l.startsWith('{')).map((l) => JSON.parse(l));
        const prepared = lines.find((e) => e.type === 'prepared') || null;
        const meta = lines.find((e) => e.type === 'meta') || null;
        // port-6g: the token core handed off is its registry's newest for the chat (turn-fence.cjs), the one the
        // native op answers for a turn the front prepares itself.
        const fence = prepared?.chat?.turnFence ?? null;
        const fenceLatest = fence === null || typeof c.body.chatId !== 'string' ? null
          : serverRequire('turn-fence.cjs').latest('qa-user', serverRequire('chat-lists.cjs').safeChatId(c.body.chatId), fence);
        return { name: c.name, wsDir, status: res.status, jsonBody: res.jsonBody || null, prepared, logs, meta, fence, fenceLatest, saves };
      }

      const cases = [
        { name: 'auto_fast', roles: { fast: 'good', smart: 'good', code: 'good' }, lastLoaded: 'good', body: { chatId: 'c1', message: 'hi there', history: [] } },
        { name: 'auto_code', roles: { fast: 'good', smart: 'good', code: 'good' }, lastLoaded: 'good', body: { chatId: 'c2', message: 'Fix this bug:\n```rust\nfn main() { panic!(); }\n```', history: [] } },
        { name: 'manual_default', roles: null, lastLoaded: 'good', body: { chatId: 'c3', message: 'hello manual', history: [] } },
        { name: 'framed_free', chatFraming: true, freeChats: [{ id: 'c4', title: 'QA', frame: { kind: 'search', tags: ['t1'], links: [], confirmed: true, source: 'user' } }], roles: { fast: 'good', smart: 'good' }, lastLoaded: 'good', body: { chatId: 'c4', message: 'find something', history: [] } },
        { name: 'project_files', roles: null, lastLoaded: 'good', projects: [{ id: 'p1', name: 'P1', routing: 'manual', model: 'good', files: [{ name: 'notes.md', content: 'QA alpha text.' }] }], body: { projectId: 'p1', chatId: 'pc1', message: 'Check notes.md please', history: [] } },
        { name: 'context_project', roles: { fast: 'good', smart: 'good' }, lastLoaded: 'good', projects: [{ id: 'cowork-chat-context-c6', name: 'Ctx', files: [{ name: 'a.txt', content: 'QA ctx text.' }] }], body: { spaceId: 'free', chatId: 'c6', message: 'Read a.txt', history: [] } },
        { name: 'gated_no_tools', toolGate: true, routingModes: true, systemOne: true, roles: null, lastLoaded: 'good', projects: [{ id: 'p8', name: 'P8', routing: 'manual', model: 'good', toolsMode: 'manual', toolboxes: [], files: [] }], body: { projectId: 'p8', chatId: 'pc8', message: 'hello gated', history: [] } },
        { name: 'system_one_precheck', toolGate: true, routingModes: true, systemOne: true, roles: { fast: 'good', smart: 'good' }, lastLoaded: 'good', projects: [{ id: 'p9', name: 'P9', routing: 'auto', toolsMode: 'manual', toolboxes: [], files: [] }], body: { projectId: 'p9', chatId: 'pc9', message: 'tell me a joke', history: [] } },
        { name: 'new_project_chat', roles: null, lastLoaded: 'good', projects: [{ id: 'p10', name: 'P10', routing: 'manual', model: 'good', toolsMode: 'manual', toolboxes: [], files: [] }], body: { projectId: 'p10', message: 'hello new chat', history: [] } },
        { name: 'refuse_missing_project', roles: null, lastLoaded: 'good', projects: [], body: { projectId: 'missing', chatId: 'pm', message: 'hi', history: [] } },
        { name: 'refuse_no_model', roles: null, lastLoaded: null, body: { chatId: 'c7', message: 'hi', history: [] } },
        // port-18: the Compact action (compactOnly), its refusal without a chat id.
        { name: 'compact_manual', roles: null, lastLoaded: 'good', body: {"chatId":"c11","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first ask"},{"role":"assistant","content":"QA synthetic: first answer"}]} },
        { name: 'compact_auto', roles: { fast: 'good', smart: 'good', code: 'good' }, lastLoaded: 'good', body: {"chatId":"c12","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first ask"},{"role":"assistant","content":"QA synthetic: first answer"}]} },
        { name: 'compact_framed', chatFraming: true, freeChats: [{ id: 'c13', title: 'QA', frame: { kind: 'search', tags: ['t1'], links: [], confirmed: true, source: 'user' } }], roles: { fast: 'good', smart: 'good' }, lastLoaded: 'good', body: {"chatId":"c13","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first ask"},{"role":"assistant","content":"QA synthetic: first answer"}]} },
        { name: 'compact_project_gated', toolGate: true, routingModes: true, projects: [{ id: 'p14', name: 'P14', routing: 'manual', model: 'good', toolsMode: 'manual', toolboxes: [], files: [] }], roles: null, lastLoaded: 'good', body: {"projectId":"p14","chatId":"pc14","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first ask"},{"role":"assistant","content":"QA synthetic: first answer"}]} },
        { name: 'refuse_compact_no_chat', roles: null, lastLoaded: 'good', body: { compactOnly: true, message: '', history: [] } },
      ];

      (async () => {
        const out = [];
        for (const c of cases) out.push(await runCase(c));
        process.stdout.write(JSON.stringify({ dir, coreBox, out }));
        process.exit(0);
      })().catch((err) => { console.error(err); process.exit(1); });
    "#;

    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(&core)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("node must run chat prepare parity oracle");
    assert!(
        output.status.success(),
        "node oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed = js_json::wtf16::parse(&String::from_utf8(output.stdout).unwrap()).unwrap();
    let tmp_dir = parsed.get("dir").as_str().unwrap().to_owned();
    let core_box = parsed.get("coreBox");
    let tb = chat_prepare::toolboxes::Toolbox {
        id: core_box.get("id").as_str().unwrap().to_owned(),
        label: core_box.get("label").as_str().unwrap_or("Core").to_owned(),
        source: "builtin".to_owned(),
        in_app: true,
        server: None,
        tools: match core_box.get("tools") {
            js_json::JValue::Arr(a) => a.clone(),
            _ => Vec::new(),
        },
        reads: match core_box.get("reads") {
            js_json::JValue::Arr(a) => a
                .iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        },
    };
    let tools = noevia_server::chat_prepare_shadow::Tools {
        boxes: vec![tb],
        writes: Default::default(),
        in_app: Default::default(),
    };
    let js_json::JValue::Arr(results) = parsed.get("out") else {
        panic!("expected out array");
    };
    let mut matched = 0usize;
    for r in results {
        let name = r.get("name").as_str().unwrap();
        let status = r.get("status").as_num().unwrap() as u16;
        if name == "refuse_missing_project" {
            assert_eq!(status, 404, "{name}");
            assert_eq!(
                r.get("jsonBody").get("error").as_str(),
                Some("no such project")
            );
            continue;
        }
        if name == "refuse_compact_no_chat" {
            assert_eq!(status, 400, "{name}");
            assert_eq!(
                r.get("jsonBody").get("error").as_str(),
                Some("Choose an ordinary chat to compact")
            );
            continue;
        }
        if name == "refuse_no_model" {
            assert_eq!(status, 400, "{name}");
            assert_eq!(
                r.get("jsonBody").get("error").as_str(),
                Some("no model selected and none loaded — pick one in the model popup")
            );
            continue;
        }
        let ws_dir = Path::new(r.get("wsDir").as_str().unwrap());
        let frame = r.get("prepared");
        assert!(frame.is_object(), "{name}: expected prepared frame");
        if name == "new_project_chat" {
            port10_new_chat_checks(r);
        } else {
            assert_eq!(r.get("saves"), &js_json::JValue::Arr(Vec::new()), "{name}");
        }
        // port-6g: core hands off its newest-turn token (32 hex) and it is still the chat's newest.
        let fence = frame.get("chat").get("turnFence").as_str().unwrap_or("");
        // port-10: an id-less turn's fence is keyed on no chat; core hands none off (as the native op).
        assert!(
            (name == "new_project_chat" && fence.is_empty())
                || fence.len() == 32
                    && fence
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{name}: chat.turnFence {fence:?}"
        );
        if name != "new_project_chat" {
            assert_eq!(r.get("fenceLatest").as_bool(), Some(true), "{name}");
        }
        port6d_oracle_checks(name, r);
        if name.starts_with("compact_") {
            port18_compact_checks(name, r);
        }
        let body_json = match name {
            "auto_fast" => r#"{"chatId":"c1","message":"hi there","history":[]}"#,
            "auto_code" => {
                r#"{"chatId":"c2","message":"Fix this bug:\n```rust\nfn main() { panic!(); }\n```","history":[]}"#
            }
            "manual_default" => r#"{"chatId":"c3","message":"hello manual","history":[]}"#,
            "framed_free" => r#"{"chatId":"c4","message":"find something","history":[]}"#,
            "project_files" => {
                r#"{"projectId":"p1","chatId":"pc1","message":"Check notes.md please","history":[]}"#
            }
            "context_project" => {
                r#"{"spaceId":"free","chatId":"c6","message":"Read a.txt","history":[]}"#
            }
            "gated_no_tools" => {
                r#"{"projectId":"p8","chatId":"pc8","message":"hello gated","history":[]}"#
            }
            "system_one_precheck" => {
                r#"{"projectId":"p9","chatId":"pc9","message":"tell me a joke","history":[]}"#
            }
            "new_project_chat" => r#"{"projectId":"p10","message":"hello new chat","history":[]}"#,
            "compact_manual" => {
                r#"{"chatId":"c11","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first ask"},{"role":"assistant","content":"QA synthetic: first answer"}]}"#
            }
            "compact_auto" => {
                r#"{"chatId":"c12","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first ask"},{"role":"assistant","content":"QA synthetic: first answer"}]}"#
            }
            "compact_framed" => {
                r#"{"chatId":"c13","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first ask"},{"role":"assistant","content":"QA synthetic: first answer"}]}"#
            }
            "compact_project_gated" => {
                r#"{"projectId":"p14","chatId":"pc14","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first ask"},{"role":"assistant","content":"QA synthetic: first answer"}]}"#
            }
            _ => unreachable!(),
        };
        let rows = (js_json::JValue::Undefined, js_json::JValue::Undefined);
        let facts = noevia_server::chat_prepare_shadow::Facts {
            time_zone: "UTC",
            flags: noevia_server::chat_prepare_shadow::Flags {
                chat_framing: Some(name == "framed_free" || name == "compact_framed"),
            },
            tools: Some(&tools),
            settings: Some(&rows),
            last_loaded: Some("good"),
        };
        let verdict = noevia_server::chat_prepare_shadow::run_extended(
            ws_dir,
            body_json.as_bytes(),
            frame,
            facts,
            None,
            None,
        );
        assert_eq!(
            verdict,
            chat_prepare::shadow::Verdict::Match,
            "oracle mismatch on {name}: {}",
            verdict.line()
        );
        matched += 1;
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert_eq!(
        matched, 13,
        "all 13 live Core turns must match byte-for-byte"
    );
}

/// port-18: what core hands off for the Compact action, beside the shadow's match: the frame says
/// `compactOnly` and no record, the replay ends on the history (no new user turn), a confirmed chat
/// frame gives no block, nothing is retrieved (no `sources`), no decision call is logged (the tool gate
/// does not run), and no chat-list entry is made.
fn port18_compact_checks(name: &str, r: &js_json::JValue) {
    use js_json::JValue;
    let frame = r.get("prepared");
    assert_eq!(
        frame.get("turn").get("compactOnly"),
        &JValue::Bool(true),
        "{name}"
    );
    assert_eq!(
        frame.get("turn").get("record"),
        &JValue::Bool(false),
        "{name}"
    );
    assert_eq!(
        frame.get("turn").get("message").as_str(),
        Some(""),
        "{name}"
    );
    let JValue::Arr(msgs) = frame.get("messages") else {
        panic!("{name}: messages");
    };
    assert_eq!(
        msgs.last().and_then(|m| m.get("role").as_str()),
        Some("assistant"),
        "{name}: the replay ends on the history"
    );
    let system = msgs
        .first()
        .and_then(|m| m.get("content").as_str())
        .unwrap_or("");
    assert!(!system.contains("t1"), "{name}: no frame block");
    assert!(frame.get("gate").is_nullish(), "{name}: no gate");
    assert_eq!(
        r.get("logs"),
        &JValue::Arr(Vec::new()),
        "{name}: no decision logs"
    );
    assert_eq!(
        r.get("saves"),
        &JValue::Arr(Vec::new()),
        "{name}: no chat-list entry"
    );
}

fn decision_lines(f: &TestFront) -> String {
    std::fs::read_to_string(f._dir.path().join("system-one-decisions.jsonl")).unwrap_or_default()
}

fn node_turned(f: &TestFront) -> bool {
    f.node
        .hits
        .lock()
        .unwrap()
        .iter()
        .any(|h| h == "POST /internal/chat/turn")
}

/// port-6d, run by the main native test once its front is up: the admission latch is process-wide and the first
/// install wins, so this second front relies on the one that test installs.
async fn tool_gate_routing_modes_and_system_one_native_where_core_makes_no_call() {
    // port-6d: with toolGate, routingModes and systemOneRouting all on, a turn is native when core
    // would make no decision-service call for it: no tools resolved (the gate's `no-tools`), no routing
    // mode in force, and System One's precheck (or a manual turn). The rest still defers.
    let f = spawn_front(
        true,
        true,
        false,
        &[
            ("NOEVIA_FEATURE_TOOL_GATE", "1"),
            ("NOEVIA_FEATURE_ROUTING_MODES", "1"),
            ("NOEVIA_FEATURE_SYSTEM_ONE_ROUTING", "1"),
            ("COWORK_DECISION_URL", "http://127.0.0.1:18040"),
        ],
    )
    .await;
    std::fs::write(
        f.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[
          {"id":"qa-proj-notools","name":"QA none","routing":"manual","model":"good","toolsMode":"manual","toolboxes":[],"files":[]},
          {"id":"qa-proj-auto","name":"QA auto","routing":"auto","toolsMode":"manual","toolboxes":[],"files":[]},
          {"id":"qa-proj-rm","name":"QA rm","routing":"auto","toolsMode":"manual","toolboxes":[],"files":[],"routingMode":{"mode":"local"}}
        ]}"#,
    )
    .unwrap();

    // Manual turn, no tools: native, and the gate's no-tools decision is logged as core logs it.
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-notools","chatId":"qa-6d-1","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(!node_turned(&f), "no-tools turn is native");
    let log = decision_lines(&f);
    assert!(
        log.contains(r#""kind":"tool-gate""#) && log.contains(r#""reason":"no-tools""#),
        "{log}"
    );

    // port-6e: a free chat offers tools: the gate's Stage 2 asks the decision service natively; nothing
    // listens there, so it falls back to no tool (as core: no-backend-answered, cause network).
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-6d-2","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(!node_turned(&f), "a gated turn with tools is native now");
    let log = decision_lines(&f);
    assert!(
        log.contains(r#""reason":"no-backend-answered""#) && log.contains(r#""cause":"network""#),
        "{log}"
    );

    // Automatic, no mode set, System One precheck (a plainly simple ask): native, Fast, logged.
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    f.node.hits.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-auto","chatId":"qa-6d-3","message":"tell me a joke","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(!node_turned(&f), "precheck turn is native");
    // Automatic Fast with no project effort: thinking off, as core (fastRouteThinkingOff).
    assert!(!body.contains("thinkingCap"), "{body}");
    let log = decision_lines(&f);
    assert!(
        log.contains(r#""kind":"route""#) && log.contains(r#""precheck":true"#),
        "{log}"
    );

    // port-6e: a message System One asks the decision service about is native; the unanswered call
    // falls back to the auto router's rules, logged as core logs it.
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-auto","chatId":"qa-6d-4","message":"QA synthetic: explain step by step why the sky is blue, compare it with sunsets and reason it through in detail","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(!node_turned(&f), "a System One decision is native now");
    let log = decision_lines(&f);
    assert!(
        log.contains(r#""selected":"legacy""#)
            && log.contains(r#""fellBack":"no-backend-answered""#),
        "{log}"
    );
    assert!(body.contains(r#""fallbackCause":"network""#), "{body}");
    f.node.hits.lock().unwrap().clear();

    // port-22: the unanswered decision call falls back to the rules, which Ask: the classifier is asked
    // natively (once, at the engine), its non-verdict reply fails open to Fast, as core.
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-auto","chatId":"qa-22-1","message":"QA synthetic: tell me about kettles","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(!node_turned(&f), "a classifier ask is native now");
    let asked: Vec<_> = f
        .engine
        .chat_requests
        .lock()
        .unwrap()
        .iter()
        .filter(|v| {
            [
                chat_prepare::router::SYSTEM_PROMPT,
                chat_prepare::router::SYSTEM_PROMPT_CODE,
            ]
            .contains(&v["messages"][0]["content"].as_str().unwrap_or(""))
        })
        .cloned()
        .collect();
    assert_eq!(asked.len(), 1, "one classifier request");
    assert_eq!(asked[0]["model"], "good");
    assert_eq!(asked[0]["chat_template_kwargs"]["enable_thinking"], false);
    assert!(body.contains(r#""effectiveRole":"fast""#), "{body}");
    f.node.hits.lock().unwrap().clear();

    // noevia-web#337: a project routing mode, then an account routing mode (`local`), are routed here as core
    // routes them (chat.cjs:1011-1027): the meta event's `routing`, and the codes-only `routing` decision entry.
    for (payload, file) in [
        (
            r#"{"projectId":"qa-proj-rm","chatId":"qa-6d-5","message":"tell me a joke","history":[]}"#,
            false,
        ),
        (
            r#"{"projectId":"qa-proj-auto","chatId":"qa-6d-6","message":"tell me a joke","history":[]}"#,
            true,
        ),
    ] {
        if file {
            std::fs::write(f.user_dir.join("routing-mode.json"), r#"{"mode":"local"}"#).unwrap();
        }
        std::fs::remove_file(f._dir.path().join("system-one-decisions.jsonl")).unwrap();
        f.node.hits.lock().unwrap().clear();
        let (st, body) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), payload).await;
        assert_eq!(st, 200, "{payload} -> {body}");
        assert!(!node_turned(&f), "routing mode local is native: {payload}");
        assert_eq!(
            meta_of(&body)["routing"],
            serde_json::json!({ "route": "local", "reason": "mode" }),
            "{body}"
        );
        let log = decision_lines(&f);
        assert!(
            log.contains(
                r#""kind":"routing","mode":"local","route":"local","reason":"mode","flag":null}"#
            ),
            "{log}"
        );
        // Core writes the routing entry before the route is classified.
        assert!(
            log.find(r#""kind":"routing""#) < log.find(r#""kind":"route""#),
            "{log}"
        );
    }

    // A cloud mode with no cloud provider: core's 409, answered here.
    std::fs::write(f.user_dir.join("routing-mode.json"), r#"{"mode":"cloud"}"#).unwrap();
    f.node.hits.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-auto","chatId":"qa-6d-7","message":"tell me a joke","history":[]}"#,
    )
    .await;
    assert_eq!(st, 409, "{body}");
    assert!(
        body.contains("Cloud routing has no cloud provider and model yet."),
        "{body}"
    );
    assert!(!node_turned(&f));

    // Hybrid with a cloud provider: the sensitivity check is core's, so the turn still goes there.
    cloud_routing(&f.user_dir, "hybrid");
    f.node.hits.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-proj-auto","chatId":"qa-6d-8","message":"tell me a joke","history":[]}"#,
    )
    .await;
    assert_eq!(st, 503, "{body}");
    assert!(node_turned(&f), "a hybrid route to check is core's");
}

/// The account's routing setting `mode` with a cloud provider it can route to (a synthetic row): a turn that
/// would go to the cloud, or must first be checked, is core's.
fn cloud_routing(user_dir: &Path, mode: &str) {
    std::fs::write(
        user_dir.join("routing-mode.json"),
        format!(
            r#"{{"mode":"{mode}","whenSensitive":"ask","cloud":{{"providerId":"qa-cloud","smart":"qa-cloud-model"}}}}"#
        ),
    )
    .unwrap();
    std::fs::write(
        user_dir.join("providers.json"),
        r#"{"providers":[{"id":"qa-cloud","label":"QA cloud","baseUrl":"http://127.0.0.1:9/v1"}]}"#,
    )
    .unwrap();
}

/// port-6d: what core did on the gated turns, against what the native prepare writes for them: the
/// handoff (no `gate`), no decision-service call (the stubs throw), the gate log `no-tools` and System
/// One's precheck log, byte for byte as chat_prepare_native builds them, and the precheck's
/// routingDecision as chat_prepare::system_one builds it.
fn port6d_oracle_checks(name: &str, r: &js_json::JValue) {
    use js_json::JValue;
    let logs = match r.get("logs") {
        JValue::Arr(a) => a.clone(),
        _ => Vec::new(),
    };
    let at = |l: &JValue, i: usize| match l {
        JValue::Arr(a) => a.get(i).cloned().unwrap_or(JValue::Null),
        _ => JValue::Null,
    };
    let kinds: Vec<String> = logs
        .iter()
        .map(|l| at(l, 0).as_str().unwrap_or("").to_owned())
        .collect();
    let entry = |kind: &str| {
        logs.iter()
            .find(|l| at(l, 0).as_str() == Some(kind))
            .map(|l| {
                let mut e = at(l, 1);
                // the gate's elapsed time is measured, not compared
                if let JValue::Obj(items) = &mut e {
                    for (k, v) in items.iter_mut() {
                        if k == "ms" && kind == "tool-gate" {
                            *v = JValue::Num(0.0);
                        }
                    }
                }
                chat_turn::js::stringify(&e)
            })
    };
    match name {
        "gated_no_tools" => {
            assert!(
                r.get("prepared").get("gate").is_nullish(),
                "{name}: no gate"
            );
            assert_eq!(kinds, vec!["tool-gate"], "{name}: core logs only the gate");
            assert_eq!(
                entry("tool-gate").as_deref(),
                Some(
                    r#"{"event":"decision","source":"none","tool":"none","mode":null,"confidence":null,"offered":0,"ms":0,"reason":"no-tools"}"#
                ),
                "{name}"
            );
        }
        "system_one_precheck" => {
            assert!(
                r.get("prepared").get("gate").is_nullish(),
                "{name}: no gate"
            );
            assert_eq!(kinds, vec!["route", "tool-gate"], "{name}: route then gate");
            assert_eq!(
                entry("route").as_deref(),
                Some(
                    r#"{"selected":"fast","options":2,"margin":null,"ms":0,"fellBack":null,"cause":null,"precheck":true}"#
                ),
                "{name}"
            );
            let roles = js_json::wtf16::parse(r#"{"fast":"good","smart":"good"}"#).unwrap();
            let wording = JValue::from("standard");
            let id = JValue::from("decision-service");
            let router = chat_prepare::system_one::Router {
                roles: &roles,
                enabled: true,
                backend: Some(chat_prepare::system_one::Backend {
                    id: &id,
                    wording: &wording,
                }),
                precheck: true,
                deadline_ms: chat_prepare::system_one::DECISION_DEADLINE_DEFAULT_MS,
                service_model: "",
            };
            let chat_prepare::system_one::Start::Simple(c) = router.start("tell me a joke") else {
                panic!("{name}: expected the precheck");
            };
            assert_eq!(
                chat_turn::js::stringify(r.get("meta").get("routingDecision")),
                chat_turn::js::stringify(&c.decision),
                "{name}: routingDecision"
            );
        }
        _ => assert!(kinds.is_empty(), "{name}: no decision logs"),
    }
}

/// port-6g (noevia-rs#566): every natively prepared turn with a chat asks core's registry for its
/// turn fence (op `turn-fence`, once, with only the account, the chat as core keys it and a 32-hex
/// turn id), as chat.cjs starts one for every turn (a newer turn ends an older turn's late
/// approvals). A turn without writes is still served when core cannot answer (an older core). The
/// write-turn branch (defer `turn-fence`) is the unit test port6g_turn_fence_helpers_fail_closed and
/// the sandbox scenario (a Drive-like write toolbox needs a connected account).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_turns_take_core_s_turn_fence() {
    let f = spawn_front(true, true, true, &[]).await;
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-fchat.1","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "{:?}",
        *f.node.hits.lock().unwrap()
    );
    {
        let fences = f.node.fences.lock().unwrap();
        assert_eq!(fences.len(), 1, "{fences:?}");
        let asked = &fences[0];
        assert_eq!(
            asked["chat"], "qa-fchat1",
            "the chat as core keys it (safeChatId)"
        );
        assert!(asked["user"].as_str().is_some_and(|u| !u.is_empty()));
        let turn = asked["turn"].as_str().unwrap();
        assert!(turn.len() == 32 && turn.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_eq!(
            asked.as_object().unwrap().len(),
            3,
            "user, chat and turn only: {asked}"
        );
    }

    // Core cannot answer: a turn without writes is served as before.
    f.node.fence_ok.store(false, Ordering::SeqCst);
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-fchat-2","message":"QA synthetic: hi again","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert_eq!(f.node.fences.lock().unwrap().len(), 2);
    assert!(f.node.hits.lock().unwrap().is_empty());

    // No chat: nothing to fence, nothing asked.
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"message":"QA synthetic: no chat","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert_eq!(f.node.fences.lock().unwrap().len(), 2);
}

/// Chat executor slice 2, step D (`NOEVIA_RUST_CHAT_FENCE=1` beside `NOEVIA_RUST_TURN_FENCE=1`): the native prepare
/// takes the turn's token from this front's own fence owner. Node's `turn-fence` op is never asked (a Node-off
/// front has no one to ask), the turn is still served natively, and the token is the owner's newest for the chat
/// as core keys it. Without TURN_FENCE there is no owner: the switch is inert and Node's op is asked as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_turns_mint_their_fence_in_process_under_chat_fence() {
    let f = spawn_front(
        true,
        true,
        true,
        &[
            ("NOEVIA_RUST_TURN_FENCE", "1"),
            ("NOEVIA_RUST_CHAT_FENCE", "1"),
        ],
    )
    .await;
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-fchat.1","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""type":"done""#), "{sse}");
    // The owner's startup gate may tell Node the fences closed (a loopback push, answered or not); nothing else.
    assert!(
        f.node
            .hits
            .lock()
            .unwrap()
            .iter()
            .all(|h| h == "POST /internal/chat/turn-fence/closed"),
        "{:?}",
        *f.node.hits.lock().unwrap()
    );
    assert!(
        f.node.fences.lock().unwrap().is_empty(),
        "Node's turn-fence op is not asked: {:?}",
        *f.node.fences.lock().unwrap()
    );
    let owner = f.app.turn_fences.as_ref().unwrap();
    assert_eq!(owner.size(), 1, "the turn's token is the owner's");
    // A turn without a chat has nothing to fence.
    let (st, _) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"message":"QA synthetic: no chat","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(owner.size(), 1);

    // CHAT_FENCE without TURN_FENCE: no owner, inert; Node's op answers as before.
    let g = spawn_front(true, true, true, &[("NOEVIA_RUST_CHAT_FENCE", "1")]).await;
    assert!(g.app.turn_fences.is_none());
    let (st, sse) = post_chat(
        g.addr,
        Some(&g.jar),
        Some(&g.csrf),
        r#"{"chatId":"qa-fchat-2","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert_eq!(g.node.fences.lock().unwrap().len(), 1);
}

/// port-18: the Compact action is prepared natively: a free chat's compaction streams core's pre-handoff
/// events, then the executor's forced fit ends it with `done` (no round, so the engine is never asked
/// to answer, no title, no `sources`), with nothing from Node. Core's refusals (no chat id), a
/// `compactOnly` that is truthy but not `true`, and a compaction of a project with knowledge files go
/// to core.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_turn_is_native_and_core_keeps_its_refusals() {
    let f = spawn_front(true, true, true, &[]).await;
    // Warm-up, as a fresh front's first turn adopts the loaded model.
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-warm18","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    let asked_before = f.engine.chat_requests.lock().unwrap().len();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-compact18","compactOnly":true,"message":"","history":[{"role":"user","content":"QA synthetic: first"},{"role":"assistant","content":"QA synthetic: answer"}]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "a compaction must not touch Node: {:?}",
        *f.node.hits.lock().unwrap()
    );
    // The executor's forced fit (chat_turn::native, the one every handed-off compaction runs): two
    // messages hold no older exchange, so it ends with the fit refusal core sends, before any round.
    assert!(
        sse.contains("Not enough older messages to compact"),
        "{sse}"
    );
    for kind in ["meta", "telemetry", "tools_scope"] {
        assert!(
            sse.contains(&format!(r#""type":"{kind}""#)),
            "{kind}: {sse}"
        );
    }
    assert!(!sse.contains(r#""type":"sources""#), "{sse}");
    assert!(!sse.contains(r#""type":"title""#), "{sse}");
    assert!(!sse.contains(r#""type":"delta""#), "{sse}");
    // No summary call, and no round.
    assert_eq!(
        f.engine.chat_requests.lock().unwrap().len(),
        asked_before,
        "a compaction is not answered"
    );

    let projects = r#"{"projects":[{"id":"proj-qa18","name":"QA port18","routing":"manual","model":"good","toolsMode":"manual","toolboxes":[],"files":[{"name":"notes.md","content":"QA synthetic text."}]}]}"#;
    std::fs::write(f.user_dir.join("projects.json"), projects).unwrap();
    for payload in [
        // core: 400 "Choose an ordinary chat to compact"
        r#"{"compactOnly":true,"message":"","history":[]}"#,
        // truthy but not true: core prepares it as a compaction but hands off compactOnly false
        r#"{"chatId":"qa-c18b","compactOnly":1,"message":"","history":[]}"#,
        // knowledge files read for the empty message
        r#"{"projectId":"proj-qa18","chatId":"qa-c18c","compactOnly":true,"message":"","history":[]}"#,
    ] {
        f.node.hits.lock().unwrap().clear();
        let (st, body) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), payload).await;
        assert_eq!(st, 503, "{payload} -> {body}");
        assert!(node_turned(&f), "goes to core: {payload}");
    }
}

/// port-10: a project turn with no chat id is prepared natively: the turn streams with a new chat id
/// of core's shape in its meta event, and the project's chat list holds core's entry for it (one write,
/// nothing from Node). A turn core may refuse after making the chat (here: no model) goes to core with
/// nothing written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_project_chat_is_native_and_writes_cores_entry_once() {
    let f = spawn_front(true, true, true, &[("NOEVIA_RUST_CHAT_SAVES", "1")]).await;
    // Warm-up, as a fresh front's first turn adopts the loaded model.
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-warm","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    let projects = r#"{"projects":[{"id":"proj-qa10","name":"QA port10","routing":"manual","model":"good","toolsMode":"manual","toolboxes":[],"files":[],"chats":[{"id":"qa-old","title":"QA old","updatedAt":5,"preview":""}],"instructionSkills":{}}]}"#;
    std::fs::write(f.user_dir.join("projects.json"), projects).unwrap();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"proj-qa10","message":"QA synthetic: new project chat","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    // What the engine answers is not this test's (a second turn may meet the stub's lease, #691).
    assert!(sse.contains(r#""type":"tools_scope""#), "{sse}");
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "a new project chat must not touch Node: {:?}",
        *f.node.hits.lock().unwrap()
    );
    let meta = sse
        .lines()
        .find(|l| l.contains(r#""type":"meta""#))
        .expect("meta event");
    let meta = js_json::wtf16::parse(meta.trim().trim_start_matches("data:").trim()).unwrap();
    let id = meta.get("chatId").as_str().expect("meta chatId").to_owned();
    let rest = id.strip_prefix("p-").unwrap();
    let (ms, tail) = rest.split_once('-').unwrap();
    assert!(ms.parse::<i64>().is_ok() && tail.len() == 6, "{id}");
    let stored =
        js_json::wtf16::parse(&std::fs::read_to_string(f.user_dir.join("projects.json")).unwrap())
            .unwrap();
    let js_json::JValue::Arr(list) = stored.get("projects") else {
        panic!("projects")
    };
    let js_json::JValue::Arr(chats) = list[0].get("chats").clone() else {
        panic!("chats")
    };
    assert_eq!(chats.len(), 2, "{chats:?}");
    // #3836: a server-created project chat must emit a title event for its new chatId and
    // replace the initial "New task" placeholder in projects.json.
    assert!(
        sse.contains(r#""type":"title""#) && sse.contains(&format!(r#""chatId":"{id}""#)),
        "expected title event for new project chat {id}: {sse}"
    );
    let mut entry_title = String::new();
    let mut entry_keys = Vec::new();
    for _ in 0..50 {
        let cur = js_json::wtf16::parse(
            &std::fs::read_to_string(f.user_dir.join("projects.json")).unwrap(),
        )
        .unwrap();
        let js_json::JValue::Arr(cur_list) = cur.get("projects") else {
            panic!("projects")
        };
        let js_json::JValue::Arr(cur_chats) = cur_list[0].get("chats").clone() else {
            panic!("chats")
        };
        entry_title = cur_chats[0].get("title").as_str().unwrap_or("").to_owned();
        if let js_json::JValue::Obj(fields) = &cur_chats[0] {
            entry_keys = fields.iter().map(|(k, _)| k.clone()).collect();
        }
        if entry_title == "QA Synthetic Title" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let entry = &chats[0];
    assert_eq!(entry.get("id").as_str(), Some(id.as_str()));
    assert_eq!(
        entry_title, "QA Synthetic Title",
        "placeholder must be replaced"
    );
    assert_eq!(entry.get("preview").as_str(), Some(""));
    assert!(entry.get("updatedAt").as_num().is_some());
    assert_eq!(entry_keys, ["id", "title", "updatedAt", "preview"]);
    assert_eq!(chats[1].get("id").as_str(), Some("qa-old"));

    // An empty chat id is none too (chat.cjs `body.chatId || null`), and also gets titled.
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"proj-qa10","chatId":"","message":"QA synthetic: second","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(f.node.hits.lock().unwrap().is_empty());
    assert!(sse.contains(r#""type":"title""#), "{sse}");
    let mut titled_count = 0;
    for _ in 0..50 {
        let stored = std::fs::read_to_string(f.user_dir.join("projects.json")).unwrap();
        titled_count = stored.matches("\"QA Synthetic Title\"").count();
        if titled_count == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(titled_count, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_project_chat_refusal_goes_to_core_with_nothing_written() {
    let f = spawn_front(true, false, true, &[]).await;
    let projects = r#"{"projects":[{"id":"proj-qa10","name":"QA port10","routing":"manual","toolsMode":"manual","toolboxes":[],"files":[],"chats":[],"instructionSkills":{}}]}"#;
    std::fs::write(f.user_dir.join("projects.json"), projects).unwrap();
    let (st, _) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"proj-qa10","message":"QA synthetic: no model","history":[]}"#,
    )
    .await;
    assert_ne!(st, 200);
    assert!(
        !f.node.hits.lock().unwrap().is_empty(),
        "the refusal must be core's"
    );
    assert_eq!(
        std::fs::read_to_string(f.user_dir.join("projects.json")).unwrap(),
        projects,
        "nothing written by the front"
    );
}

/// port-10: what core does for a project turn with no chat id, which the native preparation mirrors:
/// one `saveChats(projectId, [{ id, title: 'New task', updatedAt, preview: '' }])` with an id of the
/// shape `server_projects::chats::new_project_chat_id` makes, that id as the frame's chat id, context
/// id, key, title.chatId (#3836) and in the meta event, while `record` reads `body.chatId` (none).
fn port10_new_chat_checks(r: &js_json::JValue) {
    use js_json::JValue;
    let JValue::Arr(saves) = r.get("saves") else {
        panic!("saves")
    };
    assert_eq!(saves.len(), 1, "one chat-list save");
    let JValue::Arr(call) = &saves[0] else {
        panic!("call")
    };
    assert_eq!(call[0].as_str(), Some("p10"));
    let JValue::Arr(metas) = &call[1] else {
        panic!("metas")
    };
    assert_eq!(metas.len(), 1);
    let JValue::Obj(fields) = &metas[0] else {
        panic!("meta")
    };
    let keys: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["id", "title", "updatedAt", "preview"], "core's meta");
    assert_eq!(metas[0].get("title").as_str(), Some("New task"));
    assert_eq!(metas[0].get("preview").as_str(), Some(""));
    assert!(metas[0].get("updatedAt").as_num().is_some());
    let id = metas[0].get("id").as_str().unwrap();
    let (ms, tail) = id.strip_prefix("p-").unwrap().split_once('-').unwrap();
    assert!(ms.parse::<i64>().is_ok(), "{id}");
    // Math.random().toString(36).slice(2, 8): up to six base-36 digits (ours: always six).
    assert!(
        (1..=6).contains(&tail.len())
            && tail
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()),
        "{id}"
    );
    let frame = r.get("prepared");
    let chat = frame.get("chat");
    for key in ["id", "contextId", "key"] {
        assert_eq!(chat.get(key).as_str(), Some(id), "chat.{key}");
    }
    assert_eq!(chat.get("title").get("chatId").as_str(), Some(id));
    assert_eq!(chat.get("title").get("listId").as_str(), Some("p10"));
    assert_eq!(chat.get("grantScope").as_str(), Some("project:p10"));
    assert_eq!(frame.get("turn").get("record"), &JValue::Bool(false));
    assert_eq!(frame.get("turn").get("projectId").as_str(), Some("p10"));
    assert_eq!(r.get("meta").get("chatId").as_str(), Some(id));
}

/// port-11: a project holding image assets. A turn that attaches none of them (`turnImageIds: []`,
/// what the web sends for a text turn) is native and reads no asset file: the engine sees the
/// unattached note. Every turn that would read or name an attached image, or that sends no
/// `turnImageIds` list (or an invalid one), goes to core.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_with_images_is_native_only_when_none_are_attached() {
    let f = spawn_front(true, true, true, &[]).await;
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-warm","message":"QA synthetic: hi","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    // The asset file is a symlink to a file outside the asset folder: the native turn must not read it.
    let assets = f.user_dir.join("project-assets").join("proj-qa11");
    std::fs::create_dir_all(&assets).unwrap();
    let outside = f.user_dir.join("qa-outside-secret.txt");
    std::fs::write(&outside, "QA-SECRET-NEVER-SENT").unwrap();
    std::os::unix::fs::symlink(&outside, assets.join("img-qa1")).unwrap();
    std::fs::write(assets.join("img-qa2"), b"\x89PNG\r\n\x1a\nQA").unwrap();
    let projects = r#"{"projects":[{"id":"proj-qa11","name":"QA port11","routing":"manual","model":"good","toolsMode":"manual","toolboxes":[],"files":[],"chats":[],"instructionSkills":{},"assets":[{"id":"img-qa1","name":"qa one.png","mime":"image/png"},{"id":"img-qa2","name":"qa two.png","mime":"image/png"}]}]}"#;
    std::fs::write(f.user_dir.join("projects.json"), projects).unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"proj-qa11","chatId":"qa-img-none","message":"QA synthetic: text turn","history":[],"turnImageIds":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""type":"tools_scope""#), "{sse}");
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "an unattached-images turn must not touch Node: {:?}",
        *f.node.hits.lock().unwrap()
    );
    assert!(!sse.contains("QA-SECRET"), "{sse}");
    let reqs = f.engine.chat_requests.lock().unwrap().clone();
    if !reqs.is_empty() {
        let sys = all_system_text(&reqs);
        assert!(
            sys.contains(r#"This project has image sources ("qa one.png", "qa two.png") that are not attached to this message."#),
            "{sys}"
        );
        let all = serde_json::to_string(&reqs).unwrap();
        assert!(
            !all.contains("QA-SECRET") && !all.contains("image_url"),
            "{all}"
        );
    }
    for payload in [
        // attaches a symlinked file / a plain file / a missing one
        r#"{"projectId":"proj-qa11","chatId":"qa-img-1","message":"look","history":[],"turnImageIds":["img-qa1"]}"#,
        r#"{"projectId":"proj-qa11","chatId":"qa-img-2","message":"look","history":[],"turnImageIds":["img-qa2"]}"#,
        // no list: every image rides along
        r#"{"projectId":"proj-qa11","chatId":"qa-img-3","message":"look","history":[]}"#,
    ] {
        f.node.hits.lock().unwrap().clear();
        let (st, body) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), payload).await;
        assert_eq!(st, 503, "{payload} -> {body}");
        assert!(
            f.node
                .hits
                .lock()
                .unwrap()
                .iter()
                .any(|h| h == "POST /internal/chat/turn"),
            "must defer to Node: {payload}"
        );
    }
    // Invalid lists: the front's own 400 (core's chat-mode.cjs check), before any preparation.
    for payload in [
        r#"{"projectId":"proj-qa11","chatId":"qa-img-4","message":"look","history":[],"turnImageIds":"img-qa2"}"#,
        r#"{"chatId":"qa-img-5","message":"look","history":[],"turnImageIds":[""]}"#,
    ] {
        let (st, body) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), payload).await;
        assert_eq!(st, 400, "{payload} -> {body}");
    }
}

// ---------------------------------------------------------------------------------------------
// Per-chat model choice (`perChatModel`, NOEVIA_FEATURE_PER_CHAT_MODEL; chat_model.rs). Each test
// runs with the switch ON and OFF: OFF is exactly today's behaviour (the fields are ignored).
// ---------------------------------------------------------------------------------------------

const PER_CHAT_FLAG: (&str, &str) = ("NOEVIA_FEATURE_PER_CHAT_MODEL", "1");
/// A message the Smart rule routes without asking a classifier.
const AUTO_MSG: &str = "QA synthetic: explain step by step why the sky is blue";

/// A native front with `good` (loaded) and `alt` served, Auto set up (Fast and Smart `good`), and
/// two projects: `pa` is manual on `alt`, `pb` is manual on `good`.
async fn per_chat_front(on: bool) -> TestFront {
    per_chat_front_env(on, &[]).await
}

async fn per_chat_front_env(on: bool, more: &[(&str, &str)]) -> TestFront {
    let mut env: Vec<(&str, &str)> = if on { vec![PER_CHAT_FLAG] } else { Vec::new() };
    env.extend_from_slice(more);
    let f = spawn_front(true, true, true, &env).await;
    f.engine.extra.lock().unwrap().push("alt".to_owned());
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    std::fs::write(
        f.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[
          {"id":"pa","name":"A","routing":"manual","model":"alt","files":[]},
          {"id":"pb","name":"B","routing":"manual","model":"good","files":[]}
        ]}"#,
    )
    .unwrap();
    f
}

/// One turn with the given extra top-level fields (a JSON object text, or none).
async fn per_chat_turn(f: &TestFront, project: Option<&str>, fields: &str) -> (u16, String) {
    let mut body: serde_json::Value = serde_json::json!({
        "chatId": "qa-pcm",
        "message": AUTO_MSG,
        "history": [],
    });
    if let Some(p) = project {
        body["projectId"] = serde_json::json!(p);
    }
    if !fields.is_empty() {
        for (k, v) in serde_json::from_str::<serde_json::Value>(fields)
            .unwrap()
            .as_object()
            .unwrap()
        {
            body[k] = v.clone();
        }
    }
    f.engine.chat_requests.lock().unwrap().clear();
    post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &body.to_string()).await
}

/// The turn's `meta` event.
fn meta_of(sse: &str) -> serde_json::Value {
    for line in sse.lines() {
        if let Some(at) = line.find(r#"{"type":"meta""#) {
            if let Some(Ok(v)) = serde_json::Deserializer::from_str(&line[at..])
                .into_iter::<serde_json::Value>()
                .next()
            {
                return v;
            }
        }
    }
    panic!("no meta event: {sse}");
}

/// The model the engine was asked to stream with.
fn streamed_model(f: &TestFront) -> String {
    f.engine
        .chat_requests
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.get("stream").and_then(|s| s.as_bool()) == Some(true))
        .and_then(|r| r["model"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn is_auto(meta: &serde_json::Value) -> bool {
    meta.get("route").is_some()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_chat_model_invalid_fields_are_a_400_with_a_code_and_off_ignores_them() {
    let bad = [
        r#"{"routing":"fast"}"#,
        r#"{"routing":"AUTO"}"#,
        r#"{"routing":1}"#,
        r#"{"routing":"manual"}"#,
        r#"{"routing":"manual","model":null}"#,
        r#"{"routing":"auto","model":"alt"}"#,
        r#"{"model":5}"#,
        r#"{"model":true}"#,
        r#"{"model":["alt"]}"#,
        r#"{"model":""}"#,
    ];
    let on = per_chat_front(true).await;
    for fields in bad {
        let (st, body) = per_chat_turn(&on, None, fields).await;
        assert_eq!(st, 400, "{fields} -> {body}");
        let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap_or_else(|_| {
            let at = body.find('{').unwrap();
            serde_json::Deserializer::from_str(&body[at..])
                .into_iter::<serde_json::Value>()
                .next()
                .unwrap()
                .unwrap()
        });
        assert_eq!(v["code"], "chat_model_invalid", "{fields} -> {body}");
        assert!(v["error"].as_str().is_some_and(|e| !e.is_empty()));
        assert!(
            on.engine.chat_requests.lock().unwrap().is_empty(),
            "{fields}"
        );
        assert!(on.node.hits.lock().unwrap().is_empty(), "{fields}");
    }
    // Valid shapes are not refused (a null clears nothing on a turn).
    for fields in [
        "",
        r#"{"routing":null,"model":null}"#,
        r#"{"routing":"auto"}"#,
        r#"{"routing":"auto","model":null}"#,
    ] {
        let (st, body) = per_chat_turn(&on, None, fields).await;
        assert_eq!(st, 200, "{fields} -> {body}");
    }
    // OFF: the same bodies are served as if the fields were not there.
    let off = per_chat_front(false).await;
    for fields in bad {
        let (st, body) = per_chat_turn(&off, None, fields).await;
        assert_eq!(st, 200, "{fields} -> {body}");
        assert!(is_auto(&meta_of(&body)), "{fields}: a free chat stays Auto");
        assert_eq!(streamed_model(&off), "good");
    }
    assert!(off.node.hits.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_chat_model_outranks_the_project_and_the_account_default() {
    let on = per_chat_front(true).await;
    // A free chat is Auto by default; its own model makes it manual on that model.
    let (st, sse) = per_chat_turn(&on, None, "").await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert!(is_auto(&m), "{sse}");
    assert_eq!(m["model"], "good");
    for fields in [
        r#"{"model":"alt"}"#,
        r#"{"routing":"manual","model":"alt"}"#,
    ] {
        let (st, sse) = per_chat_turn(&on, None, fields).await;
        assert_eq!(st, 200, "{fields} -> {sse}");
        let m = meta_of(&sse);
        assert_eq!(m["model"], "alt", "{sse}");
        assert!(!is_auto(&m), "{sse}");
        assert!(m.get("fallbacks").is_none(), "{sse}");
        assert_eq!(streamed_model(&on), "alt");
    }
    // The load path is the project's: the chat's `alt` is loaded as a project's manual `alt` is.
    let chat_loads = on.engine.load_requests.lock().unwrap().clone();
    assert!(chat_loads.iter().any(|m| m == "alt"), "{chat_loads:?}");
    // Project `pa` (manual on `alt`): no fields follow the project; the chat outranks it.
    let (_, sse) = per_chat_turn(&on, Some("pa"), "").await;
    assert_eq!(meta_of(&sse)["model"], "alt", "{sse}");
    assert!(!is_auto(&meta_of(&sse)));
    let (_, sse) = per_chat_turn(&on, Some("pb"), r#"{"model":"alt"}"#).await;
    assert_eq!(meta_of(&sse)["model"], "alt", "{sse}");
    // Auto chosen in a project whose model is manual is true Auto.
    let (st, sse) = per_chat_turn(&on, Some("pa"), r#"{"routing":"auto"}"#).await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert!(is_auto(&m), "{sse}");
    assert_eq!(m["model"], "good");
    assert_eq!(m["route"], "smart");
    assert!(on.node.hits.lock().unwrap().is_empty());

    // OFF: every field is ignored, the project and the default decide, as today.
    let off = per_chat_front(false).await;
    let (_, sse) = per_chat_turn(&off, None, r#"{"model":"alt"}"#).await;
    let m = meta_of(&sse);
    assert!(is_auto(&m), "{sse}");
    assert_eq!(m["model"], "good");
    let (_, sse) = per_chat_turn(&off, Some("pa"), r#"{"routing":"auto"}"#).await;
    assert_eq!(meta_of(&sse)["model"], "alt", "{sse}");
    assert!(!is_auto(&meta_of(&sse)));
    let (_, sse) = per_chat_turn(&off, Some("pb"), r#"{"model":"alt"}"#).await;
    assert_eq!(meta_of(&sse)["model"], "good", "{sse}");
    assert_eq!(streamed_model(&off), "good");
    assert!(off.node.hits.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_chat_model_that_is_gone_falls_back_to_auto_with_a_note() {
    let on = per_chat_front(true).await;
    let (st, sse) = per_chat_turn(&on, None, r#"{"model":"vanished"}"#).await;
    assert_eq!(st, 200, "a chosen-but-gone model is never a 409: {sse}");
    let m = meta_of(&sse);
    assert!(is_auto(&m), "{sse}");
    assert_eq!(m["model"], "good");
    let note = serde_json::json!({"role":"chat","was":"vanished","now":"good","why":"model_gone"});
    assert_eq!(m["fallbacks"][0], note, "{sse}");
    assert_eq!(m["routingDecision"]["fallbacks"][0], note, "{sse}");
    assert_eq!(streamed_model(&on), "good");
    // In a project, too (its own manual model is not what answers).
    let (st, sse) = per_chat_turn(&on, Some("pa"), r#"{"model":"vanished"}"#).await;
    assert_eq!(st, 200, "{sse}");
    assert_eq!(meta_of(&sse)["fallbacks"][0]["was"], "vanished");
    // A model that is served is no fallback.
    let (_, sse) = per_chat_turn(&on, None, r#"{"model":"alt"}"#).await;
    assert!(meta_of(&sse).get("fallbacks").is_none(), "{sse}");
    // With Auto not set up the manual default answers, and the note still says so.
    std::fs::remove_file(on.user_dir.join("auto-roles.json")).unwrap();
    let (st, sse) = per_chat_turn(&on, None, r#"{"model":"vanished"}"#).await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert_eq!(m["model"], "good", "{sse}");
    assert_eq!(m["fallbacks"][0]["now"], "good", "{sse}");
    assert!(on.node.hits.lock().unwrap().is_empty());

    // OFF: the field is ignored, so there is nothing to fall back from.
    let off = per_chat_front(false).await;
    let (st, sse) = per_chat_turn(&off, None, r#"{"model":"vanished"}"#).await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert!(m.get("fallbacks").is_none(), "{sse}");
    assert_eq!(m["model"], "good");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_chat_model_that_cannot_chat_is_refused_like_a_projects_manual_model() {
    let on = per_chat_front(true).await;
    let (st, body) = per_chat_turn(&on, None, r#"{"model":"nomic-embed-text"}"#).await;
    assert_eq!(st, 409, "{body}");
    assert!(
        body.contains("nomic-embed-text is an embedding, reranking or routing model and cannot answer chat messages — pick a chat model in the model popup."),
        "{body}"
    );
    assert!(on.engine.chat_requests.lock().unwrap().is_empty());
    // The project's own refusal reads the same.
    std::fs::write(
        on.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"pe","name":"E","routing":"manual","model":"nomic-embed-text","files":[]}]}"#,
    )
    .unwrap();
    let (st, project_body) = per_chat_turn(&on, Some("pe"), "").await;
    assert_eq!(st, 409, "{project_body}");
    assert!(project_body.contains("nomic-embed-text is an embedding, reranking or routing model and cannot answer chat messages"));
    // OFF: ignored.
    let off = per_chat_front(false).await;
    let (st, body) = per_chat_turn(&off, None, r#"{"model":"nomic-embed-text"}"#).await;
    assert_eq!(st, 200, "{body}");
}

/// The last turn the stand-in core was sent: its path, the choice header, and its body.
fn last_relay(f: &TestFront) -> Relayed {
    f.node
        .relays
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("the turn reached Node")
}

/// Posts a turn that the native prepare defers to Node and returns what Node was sent. `defer` is the
/// extra top-level fields that make it defer (a JSON object text).
async fn deferred_turn(f: &TestFront, project: Option<&str>, defer: &str, fields: &str) -> Relayed {
    f.node.hits.lock().unwrap().clear();
    f.node.relays.lock().unwrap().clear();
    let mut merged: serde_json::Value = serde_json::from_str(defer).unwrap();
    if !fields.is_empty() {
        for (k, v) in serde_json::from_str::<serde_json::Value>(fields)
            .unwrap()
            .as_object()
            .unwrap()
        {
            merged[k] = v.clone();
        }
    }
    let all = merged.to_string();
    let (st, body) = per_chat_turn(f, project, &all).await;
    // The stand-in core answers 503: the turn was relayed (never refused for its choice).
    assert_eq!(st, 503, "{project:?} {all} -> {body}");
    assert!(!body.contains("chat_model_deferred"), "{body}");
    let r = last_relay(f);
    assert_eq!(r.path, "/internal/chat/turn", "{all}");
    r
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_that_goes_to_node_carries_the_chat_choice() {
    let on = per_chat_front(true).await;
    // A skill-ledger file on the account makes every project turn defer (`skills-ledger`), a pinned
    // skill makes any turn defer (`skills`).
    std::fs::write(on.user_dir.join("skill-history.json"), "{}").unwrap();
    for (project, defer) in [
        (None, r#"{"skillId":"s1"}"#),
        (Some("pb"), r#"{"skillId":"s1"}"#),
        (Some("pa"), r#"{}"#),
        (Some("pb"), r#"{}"#),
    ] {
        // A manual model, a true Auto where the project holds a manual model, and Auto with the
        // `model: null` the web sends beside it: all ride with the turn, the body as read.
        for (fields, routing, model) in [
            (
                r#"{"model":"alt"}"#,
                serde_json::Value::Null,
                serde_json::json!("alt"),
            ),
            (
                r#"{"routing":"manual","model":"alt"}"#,
                serde_json::json!("manual"),
                serde_json::json!("alt"),
            ),
            (
                r#"{"routing":"auto"}"#,
                serde_json::json!("auto"),
                serde_json::Value::Null,
            ),
            (
                r#"{"routing":"auto","model":null}"#,
                serde_json::json!("auto"),
                serde_json::Value::Null,
            ),
            (
                r#"{"model":"vanished"}"#,
                serde_json::Value::Null,
                serde_json::json!("vanished"),
            ),
        ] {
            let r = deferred_turn(&on, project, defer, fields).await;
            assert_eq!(
                r.choice_header.as_deref(),
                Some("1"),
                "{project:?} {defer} {fields}: Node is told to read the choice"
            );
            assert_eq!(r.body["routing"], routing, "{project:?} {defer} {fields}");
            assert_eq!(r.body["model"], model, "{project:?} {defer} {fields}");
        }
        // No choice on the same turn: Node is sent no field, so it reads no choice.
        let r = deferred_turn(&on, project, defer, "").await;
        assert!(r.body.get("model").is_none() && r.body.get("routing").is_none());
    }
    // A client's own copy of the header is never passed on as it was: with the switch on it is the
    // front's `1`, with no choice in the body there is nothing for Node to read.
    on.node.hits.lock().unwrap().clear();
    on.node.relays.lock().unwrap().clear();
    let (st, _) = post_chat_with(
        on.addr,
        Some(&on.jar),
        Some(&on.csrf),
        &[("x-noevia-chat-choice", "yes please")],
        &serde_json::json!({"chatId":"qa-pcm","message":AUTO_MSG,"history":[],"skillId":"s1"})
            .to_string(),
    )
    .await;
    assert_eq!(st, 503);
    assert_eq!(last_relay(&on).choice_header.as_deref(), Some("1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_routing_modes_deferral_carries_the_chat_choice() {
    // The project carries a routing mode of its own, hybrid with the account's cloud provider: an Auto turn there
    // is Node's (`routing-check`, the sensitivity check).
    let env: [(&str, &str); 2] = [PER_CHAT_FLAG, ("NOEVIA_FEATURE_ROUTING_MODES", "1")];
    let on = spawn_front(true, true, true, &env).await;
    on.engine.extra.lock().unwrap().push("alt".to_owned());
    std::fs::write(
        on.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    cloud_routing(&on.user_dir, "local");
    std::fs::write(
        on.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"prm","name":"RM","routing":"auto","files":[],"routingMode":{"mode":"hybrid"}}]}"#,
    )
    .unwrap();
    {
        let fields = r#"{"routing":"auto"}"#;
        let r = deferred_turn(&on, Some("prm"), "{}", fields).await;
        assert_eq!(r.choice_header.as_deref(), Some("1"), "{fields}");
        let sent: serde_json::Value = serde_json::from_str(fields).unwrap();
        for k in ["routing", "model"] {
            assert_eq!(r.body.get(k), sent.get(k), "{fields} {k}");
        }
    }
}

/// The choices a turn can carry, as (fields posted, `routing` Node is sent, `model` Node is sent).
fn choice_cases() -> Vec<(&'static str, serde_json::Value, serde_json::Value)> {
    use serde_json::{json, Value::Null};
    vec![
        (r#"{"model":"alt"}"#, Null, json!("alt")),
        (r#"{"routing":"auto"}"#, json!("auto"), Null),
        (r#"{"routing":"auto","model":null}"#, json!("auto"), Null),
        (r#"{"model":null}"#, Null, Null),
    ]
}

/// What Node is sent for each case in [`choice_cases`] on a turn that `deferral` sends to Node, with
/// the switch ON: the header and the body's own fields.
async fn assert_choice_reaches_node(on: &TestFront, project: Option<&str>, deferral: &str) {
    for (fields, routing, model) in choice_cases() {
        let r = deferred_turn(on, project, "{}", fields).await;
        assert_eq!(
            r.choice_header.as_deref(),
            Some("1"),
            "{deferral} {project:?} {fields}"
        );
        assert_eq!(
            r.body.get("routing").unwrap_or(&serde_json::Value::Null),
            &routing,
            "{deferral} {project:?} {fields}"
        );
        assert_eq!(
            r.body.get("model").unwrap_or(&serde_json::Value::Null),
            &model,
            "{deferral} {project:?} {fields}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_deferral_carries_the_chat_choice() {
    // Deferrals the production turns hit: a project on another provider (`provider`) and an account the
    // native executor does not run (`not-executor-account`). (`provider-key` reads the process
    // environment, so it is the same relay and is not set up here.)
    let on = per_chat_front(true).await;
    std::fs::write(
        on.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[
          {"id":"pr","name":"R","routing":"manual","model":"alt","providerId":"remote","files":[]},
          {"id":"prauto","name":"RA","routing":"auto","providerId":"remote","files":[]}
        ]}"#,
    )
    .unwrap();
    assert_choice_reaches_node(&on, Some("pr"), "provider").await;
    assert_choice_reaches_node(&on, Some("prauto"), "provider").await;

    let other = spawn_front(
        true,
        true,
        true,
        &[
            PER_CHAT_FLAG,
            ("NOEVIA_CHAT_EXECUTOR", "native:someone-else"),
        ],
    )
    .await;
    assert_choice_reaches_node(&other, None, "not-executor-account").await;

    // OFF: the same deferrals send no header (Node reads nothing, today's behaviour), body as read.
    let off = per_chat_front(false).await;
    std::fs::write(
        off.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"pr","name":"R","routing":"manual","model":"alt","providerId":"remote","files":[]}]}"#,
    )
    .unwrap();
    let r = deferred_turn(&off, Some("pr"), "{}", r#"{"model":"alt"}"#).await;
    assert_eq!(r.choice_header, None);
    assert_eq!(r.body["model"], "alt");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_the_switch_off_a_deferred_turn_carries_no_choice_header() {
    // OFF: the fields ride along in the body as they always did, but Node is not told to read them
    // (today's behaviour), and a client's own copy of the header is removed.
    let off = per_chat_front(false).await;
    off.node.hits.lock().unwrap().clear();
    off.node.relays.lock().unwrap().clear();
    let body = serde_json::json!({
        "chatId": "qa-pcm", "message": AUTO_MSG, "history": [], "skillId": "s1", "model": "alt",
    })
    .to_string();
    let (st, _) = post_chat_with(
        off.addr,
        Some(&off.jar),
        Some(&off.csrf),
        &[("x-noevia-chat-choice", "1")],
        &body,
    )
    .await;
    assert_eq!(st, 503);
    let r = last_relay(&off);
    assert_eq!(r.path, "/internal/chat/turn");
    assert_eq!(r.choice_header, None, "the switch is off: no header");
    assert_eq!(r.body["model"], "alt");
    // Native prepare off, switch ON: every turn is Node's, and carries the choice too.
    let no_prepare = spawn_front(false, true, false, &[PER_CHAT_FLAG]).await;
    let (st, body) = per_chat_turn(&no_prepare, None, r#"{"model":"alt"}"#).await;
    assert_eq!(st, 503, "{body}");
    let r = last_relay(&no_prepare);
    assert_eq!(r.choice_header.as_deref(), Some("1"));
    assert_eq!(r.body["model"], "alt");
}

/// noevia#3556: routing modes on, with Auto set up and the account's cloud provider chosen; project `prm`
/// carries `mode` of its own.
async fn gone_pick_front(mode: &str) -> TestFront {
    gone_pick_front_with(mode, "60").await
}

/// [`gone_pick_front`] with room for `calls` chat messages a minute.
async fn gone_pick_front_with(mode: &str, calls: &str) -> TestFront {
    let env: [(&str, &str); 3] = [
        PER_CHAT_FLAG,
        ("NOEVIA_FEATURE_ROUTING_MODES", "1"),
        ("LLM_RATE_LIMIT", calls),
    ];
    let on = spawn_front(true, true, true, &env).await;
    on.engine.extra.lock().unwrap().push("alt".to_owned());
    std::fs::write(
        on.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    cloud_routing(&on.user_dir, "local");
    std::fs::write(
        on.user_dir.join(server_projects::store::PROJECTS_FILE),
        format!(
            r#"{{"projects":[{{"id":"prm","name":"RM","routing":"auto","files":[],"routingMode":{{"mode":"{mode}"}}}}]}}"#
        ),
    )
    .unwrap();
    on
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gone_chat_model_is_answered_here_whatever_the_routing_mode() {
    // An Auto turn under these modes would be Node's (a cloud route, or the sensitivity check before one).
    // A chosen model that is gone falls back to Auto on this box only: served here, nothing sent to Node.
    for mode in ["hybrid", "cloud"] {
        let on = gone_pick_front(mode).await;
        let (st, sse) = per_chat_turn(&on, Some("prm"), r#"{"model":"vanished"}"#).await;
        assert_eq!(st, 200, "{mode}: {sse}");
        let m = meta_of(&sse);
        assert_eq!(m["model"], "good", "{mode}: {sse}");
        assert_eq!(m["fallbacks"][0]["was"], "vanished", "{mode}: {sse}");
        assert!(m.get("routing").is_none(), "{mode}: {sse}");
        assert_eq!(streamed_model(&on), "good");
        assert!(on.node.hits.lock().unwrap().is_empty(), "{mode}");
        // A served model in the same project is answered natively too, the choice honoured.
        let (st, sse) = per_chat_turn(&on, Some("prm"), r#"{"model":"alt"}"#).await;
        assert_eq!(st, 200, "{sse}");
        assert_eq!(meta_of(&sse)["model"], "alt", "{sse}");
        assert!(on.node.hits.lock().unwrap().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gone_chat_model_is_never_relayed_where_core_could_route_it_to_the_cloud() {
    // A pinned skill makes the turn Node's, which would fall back to Auto and apply the mode.
    for mode in ["hybrid", "cloud"] {
        let on = gone_pick_front(mode).await;
        on.node.hits.lock().unwrap().clear();
        let (st, body) =
            per_chat_turn(&on, Some("prm"), r#"{"model":"vanished","skillId":"s1"}"#).await;
        assert_eq!(st, 409, "{mode}: {body}");
        assert!(body.contains("chat_model_unavailable"), "{mode}: {body}");
        assert!(on.node.hits.lock().unwrap().is_empty(), "{mode}");
        // Auto picked on the chat, and a model that is served, still go to Node as before.
        for fields in [
            r#"{"routing":"auto","skillId":"s1"}"#,
            r#"{"model":"alt","skillId":"s1"}"#,
        ] {
            let (st, body) = per_chat_turn(&on, Some("prm"), fields).await;
            assert_eq!(st, 503, "{mode} {fields}: {body}");
        }
    }
    // A mode that keeps the turn on this box: relayed, as before.
    let on = gone_pick_front("local").await;
    let (st, body) =
        per_chat_turn(&on, Some("prm"), r#"{"model":"vanished","skillId":"s1"}"#).await;
    assert_eq!(st, 503, "{body}");
    // The account's own mode counts for a free chat.
    cloud_routing(&on.user_dir, "cloud");
    let (st, body) = per_chat_turn(&on, None, r#"{"model":"vanished","skillId":"s1"}"#).await;
    assert_eq!(st, 409, "{body}");
}

/// A turn Node would take (a pinned skill), with these extra fields: its status and body, and whether Node
/// was reached.
async fn handed_over(f: &TestFront, project: Option<&str>, fields: &str) -> (u16, String, bool) {
    let mut v: serde_json::Value = serde_json::from_str(fields).unwrap();
    v["skillId"] = serde_json::json!("s1");
    f.node.hits.lock().unwrap().clear();
    let (st, body) = per_chat_turn(f, project, &v.to_string()).await;
    let reached = !f.node.hits.lock().unwrap().is_empty();
    (st, body, reached)
}

/// Refused here with the plain "could not be checked" error, and nothing sent to Node or the engine.
fn assert_unverified(at: &str, (st, body, reached): (u16, String, bool)) {
    assert_eq!(st, 409, "{at}: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["code"], "chat_model_unavailable", "{at}: {body}");
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("could not be checked"),
        "{at}: {body}"
    );
    assert!(!reached, "{at}: the turn reached Node");
}

/// Relayed to Node as before (the stand-in core answers 503).
fn assert_relayed(at: &str, (st, body, reached): (u16, String, bool)) {
    assert_eq!(st, 503, "{at}: {body}");
    assert!(reached, "{at}: the turn never reached Node");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_model_that_cannot_be_checked_against_the_list_is_never_relayed() {
    for mode in ["hybrid", "cloud"] {
        let on = gone_pick_front(mode).await;
        on.engine.list_down.store(true, Ordering::SeqCst);
        // Served or not, nobody can tell while the list is unreadable.
        for fields in [r#"{"model":"alt"}"#, r#"{"model":"vanished"}"#] {
            assert_unverified(mode, handed_over(&on, Some("prm"), fields).await);
        }
        // Without the pinned skill: whichever path answers, Node is not reached.
        on.node.hits.lock().unwrap().clear();
        let _ = per_chat_turn(&on, Some("prm"), r#"{"model":"vanished"}"#).await;
        assert!(on.node.hits.lock().unwrap().is_empty(), "{mode}");
        // No pick, Auto picked on the chat, and a Diary space go to Node as before.
        for fields in ["{}", r#"{"routing":"auto"}"#, r#"{"model":null}"#] {
            assert_relayed(fields, handed_over(&on, Some("prm"), fields).await);
        }
        // (The Diary's space is read in any case, as core's `isDiaryScope` does.)
        for space in ["diary-x", "Diary-notes", "DIARY", "diaryX"] {
            assert_relayed(
                space,
                handed_over(
                    &on,
                    None,
                    &format!(r#"{{"model":"alt","spaceId":"{space}"}}"#),
                )
                .await,
            );
        }
        // The list back: a served pick is relayed again, a gone one is still refused.
        on.engine.list_down.store(false, Ordering::SeqCst);
        assert_relayed(
            mode,
            handed_over(&on, Some("prm"), r#"{"model":"alt"}"#).await,
        );
        let (st, body, reached) = handed_over(&on, Some("prm"), r#"{"model":"vanished"}"#).await;
        assert_eq!((st, reached), (409, false), "{body}");
        assert!(body.contains("is not available"), "{body}");
    }
    // A mode that keeps the turn on this box: relayed, list or no list.
    let on = gone_pick_front("local").await;
    on.engine.list_down.store(true, Ordering::SeqCst);
    assert_relayed(
        "local",
        handed_over(&on, Some("prm"), r#"{"model":"alt"}"#).await,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preset_pick_is_never_relayed_before_the_model_folder_is_scanned() {
    let (loader, _hits) = mock_loader(&["good", "alt", "has-file"], 1500).await;
    let url = format!("http://{loader}");
    for mode in ["hybrid", "cloud"] {
        let on = spawn_front(
            true,
            true,
            true,
            &[
                PER_CHAT_FLAG,
                ("NOEVIA_FEATURE_ROUTING_MODES", "1"),
                ("MODEL_LOADER_URL", url.as_str()),
            ],
        )
        .await;
        on.engine.extra.lock().unwrap().push("alt".to_owned());
        {
            let mut presets = on.engine.presets.lock().unwrap();
            presets.push("no-file".to_owned());
            presets.push("has-file".to_owned());
        }
        std::fs::write(
            on.user_dir.join("auto-roles.json"),
            r#"{"fast":"good","smart":"good"}"#,
        )
        .unwrap();
        cloud_routing(&on.user_dir, mode);
        assert!(on.app.model_scan_cache.snapshot().hit.is_none());
        for fields in [r#"{"model":"no-file"}"#, r#"{"model":"has-file"}"#] {
            assert_unverified(mode, handed_over(&on, None, fields).await);
        }
        // A listed model that is not a preset needs no scan.
        assert_relayed(mode, handed_over(&on, None, r#"{"model":"alt"}"#).await);
        for _ in 0..100 {
            if on.app.model_scan_cache.snapshot().hit.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(
            on.app.model_scan_cache.snapshot().hit.is_some(),
            "the cache never filled"
        );
        assert_relayed(
            mode,
            handed_over(&on, None, r#"{"model":"has-file"}"#).await,
        );
        let (st, body, reached) = handed_over(&on, None, r#"{"model":"no-file"}"#).await;
        assert_eq!((st, reached), (409, false), "{body}");
        assert!(body.contains("is not available"), "{body}");
    }
}

/// With the switch off the body names no pick to anyone, and a project cloud model is no chat pick:
/// both are relayed as before, list or no list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hold_leaves_switch_off_turns_and_project_cloud_models_alone() {
    let off = spawn_front(true, true, true, &[("NOEVIA_FEATURE_ROUTING_MODES", "1")]).await;
    cloud_routing(&off.user_dir, "cloud");
    std::fs::write(
        off.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    off.engine.list_down.store(true, Ordering::SeqCst);
    assert_relayed(
        "off",
        handed_over(&off, None, r#"{"model":"vanished"}"#).await,
    );

    let on = gone_pick_front("cloud").await;
    std::fs::write(
        on.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"pc","name":"C","routing":"manual","providerId":"qa-cloud","model":"qa-cloud-model","files":[]}]}"#,
    )
    .unwrap();
    on.engine.list_down.store(true, Ordering::SeqCst);
    assert_relayed("project cloud", handed_over(&on, Some("pc"), "{}").await);
}

/// noevia#4688: a pick refused before the relay takes nothing from the chat allowance; a relayed turn does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_pick_does_not_use_up_a_message_of_the_allowance() {
    let on = gone_pick_front_with("cloud", "2").await;
    for i in 0..4 {
        let (st, body, reached) = handed_over(&on, Some("prm"), r#"{"model":"vanished"}"#).await;
        assert_eq!((st, reached), (409, false), "refusal {i}: {body}");
    }
    for _ in 0..2 {
        assert_relayed("counted", handed_over(&on, Some("prm"), "{}").await);
    }
    let (st, body, reached) = handed_over(&on, Some("prm"), "{}").await;
    assert_eq!((st, reached), (429, false), "{body}");
}

/// Bodies core reads differently from a strict parse, or a `projectId` core treats as none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gone_pick_is_held_however_the_body_is_written() {
    let on = gone_pick_front("cloud").await;
    // These are free chats, so the mode of the account itself applies.
    cloud_routing(&on.user_dir, "cloud");
    // A character, or a number, that the strict parser cannot hold, elsewhere in the body.
    for note in ["\"\u{10FFFD}\"", "1e400"] {
        let raw = format!(
            r#"{{"chatId":"qa-pcm","message":"hello","history":[],"skillId":"s1","model":"vanished","note":{note}}}"#
        );
        on.node.hits.lock().unwrap().clear();
        let (st, body) = post_chat(on.addr, Some(&on.jar), Some(&on.csrf), &raw).await;
        assert_eq!(st, 409, "{note}: {body}");
        assert!(body.contains("chat_model_unavailable"), "{note}: {body}");
        assert!(on.node.hits.lock().unwrap().is_empty(), "{note}");
    }
    // An empty projectId is none to core: the free chat context project, whose mode is cloud, counts.
    cloud_routing(&on.user_dir, "local");
    let context = chat_prepare::retrieval::chat_project_id(&js_json::JValue::from("qa-pcm"))
        .expect("context project id");
    std::fs::write(
        on.user_dir.join(server_projects::store::PROJECTS_FILE),
        format!(
            r#"{{"projects":[{{"id":"{context}","name":"ctx","files":[],"routingMode":{{"mode":"cloud"}}}}]}}"#
        ),
    )
    .unwrap();
    let (st, body, reached) = handed_over(
        &on,
        None,
        r#"{"model":"vanished","spaceId":"free","projectId":""}"#,
    )
    .await;
    assert_eq!((st, reached), (409, false), "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_explicit_chat_auto_with_no_roles_answers_with_the_manual_default() {
    let on = per_chat_front(true).await;
    std::fs::remove_file(on.user_dir.join("auto-roles.json")).unwrap();
    // Free chat and a manual-model project alike: not a 400, and not the project's own model (the chat
    // chose Auto, which is not set up): the manual default answers, as an inherited Auto's turn does.
    for project in [None, Some("pa")] {
        let (st, sse) = per_chat_turn(&on, project, r#"{"routing":"auto"}"#).await;
        assert_eq!(st, 200, "{project:?}: {sse}");
        let m = meta_of(&sse);
        assert_eq!(m["model"], "good", "{project:?}: {sse}");
        assert!(!is_auto(&m), "{sse}");
        assert!(on.node.hits.lock().unwrap().is_empty());
    }
    // The project's own model still answers a turn that carries no choice.
    let (_, sse) = per_chat_turn(&on, Some("pa"), "").await;
    assert_eq!(meta_of(&sse)["model"], "alt", "{sse}");
    // OFF: the field is ignored, the project's model answers.
    let off = per_chat_front(false).await;
    std::fs::remove_file(off.user_dir.join("auto-roles.json")).unwrap();
    let (st, sse) = per_chat_turn(&off, Some("pa"), r#"{"routing":"auto"}"#).await;
    assert_eq!(st, 200, "{sse}");
    assert_eq!(meta_of(&sse)["model"], "alt", "{sse}");
}

/// One request with a session; the JSON of its answer.
async fn http_json(
    f: &TestFront,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (u16, serde_json::Value) {
    let mut s = TcpStream::connect(f.addr).await.unwrap();
    let body = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncookie: {}\r\nx-csrf-token: {}\r\ncontent-length: {}\r\n\r\n{body}",
        f.jar,
        f.csrf,
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status: u16 = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    let payload = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    let json = payload
        .find(['{', '['])
        .and_then(|at| {
            serde_json::Deserializer::from_str(&payload[at..])
                .into_iter::<serde_json::Value>()
                .next()
        })
        .and_then(Result::ok)
        .unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_saved_chat_keeps_its_model_choice_and_a_null_clears_it() {
    for (on, list_path, save_path) in [
        (true, "/api/freechats", "/api/freechats"),
        (true, "/api/projects/pa/chats", "/api/projects/pa/chats"),
        (false, "/api/freechats", "/api/freechats"),
        (false, "/api/projects/pa/chats", "/api/projects/pa/chats"),
    ] {
        let f = per_chat_front(on).await;
        let chat = |c: &str| {
            let list = serde_json::from_str::<serde_json::Value>(&format!(
                r#"{{"chats":[{{"id":"c1","title":"T","updatedAt":5{c}}}]}}"#
            ))
            .unwrap();
            list.to_string()
        };
        let read = |v: &serde_json::Value| v["chats"][0].clone();
        let (st, _) = http_json(
            &f,
            "POST",
            save_path,
            Some(&chat(r#","routing":"manual","model":"alt""#)),
        )
        .await;
        assert_eq!(st, 200, "{save_path}");
        let (_, v) = http_json(&f, "GET", list_path, None).await;
        let saved = read(&v);
        if on {
            assert_eq!(saved["routing"], "manual", "{v}");
            assert_eq!(saved["model"], "alt", "{v}");
        } else {
            assert!(
                saved.get("routing").is_none() && saved.get("model").is_none(),
                "{v}"
            );
        }
        // A later save with no fields keeps what is stored (ON); OFF there is nothing to keep.
        http_json(&f, "POST", save_path, Some(&chat(""))).await;
        let (_, v) = http_json(&f, "GET", list_path, None).await;
        assert_eq!(
            read(&v).get("model").and_then(|m| m.as_str()),
            on.then_some("alt"),
            "{v}"
        );
        // Auto with `model: null` drops the stored model.
        http_json(
            &f,
            "POST",
            save_path,
            Some(&chat(r#","routing":"auto","model":null"#)),
        )
        .await;
        let (_, v) = http_json(&f, "GET", list_path, None).await;
        let saved = read(&v);
        assert!(saved.get("model").is_none(), "{v}");
        assert_eq!(
            saved.get("routing").and_then(|r| r.as_str()),
            on.then_some("auto"),
            "{v}"
        );
        // `{routing: null, model: null}` (the picker's "use the project default") clears both,
        // on a project chat and on a free chat alike.
        http_json(
            &f,
            "POST",
            save_path,
            Some(&chat(r#","routing":"manual","model":"alt""#)),
        )
        .await;
        http_json(
            &f,
            "POST",
            save_path,
            Some(&chat(r#","routing":null,"model":null"#)),
        )
        .await;
        let (_, v) = http_json(&f, "GET", list_path, None).await;
        let saved = read(&v);
        assert!(
            saved.get("routing").is_none() && saved.get("model").is_none(),
            "{v}"
        );
        // `routing: null` clears the choice altogether.
        http_json(&f, "POST", save_path, Some(&chat(r#","routing":null"#))).await;
        let (_, v) = http_json(&f, "GET", list_path, None).await;
        let saved = read(&v);
        assert!(
            saved.get("routing").is_none() && saved.get("model").is_none(),
            "{v}"
        );
    }
}

/// What a project record (projects.json) holds for `id`.
fn stored_project(f: &TestFront, id: &str) -> serde_json::Value {
    let text =
        std::fs::read_to_string(f.user_dir.join(server_projects::store::PROJECTS_FILE)).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    doc["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .cloned()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_on_auto_never_uses_the_model_its_picker_left_behind() {
    for on in [true, false] {
        let f = per_chat_front(on).await;
        // Auto is not set up, so a project on Auto answers with the loaded default; its stale model
        // `alt` (and a stale embedding model) must not be used or judged.
        std::fs::remove_file(f.user_dir.join("auto-roles.json")).unwrap();
        std::fs::write(
            f.user_dir.join(server_projects::store::PROJECTS_FILE),
            r#"{"projects":[
              {"id":"stale","name":"S","routing":"auto","model":"alt","files":[]},
              {"id":"stale-embed","name":"E","routing":"auto","model":"nomic-embed-text","files":[]},
              {"id":"manual","name":"M","routing":"manual","model":"alt","files":[]}
            ]}"#,
        )
        .unwrap();
        for (project, want) in [
            ("stale", "good"),
            ("stale-embed", "good"),
            ("manual", "alt"),
        ] {
            let (st, sse) = per_chat_turn(&f, Some(project), "").await;
            assert_eq!(st, 200, "{on} {project}: {sse}");
            assert_eq!(meta_of(&sse)["model"], want, "{on} {project}: {sse}");
            assert_eq!(streamed_model(&f), want, "{on} {project}: {sse}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_project_config_route_clears_a_null_model_and_keeps_a_missing_one() {
    for on in [true, false] {
        let f = per_chat_front(on).await;
        let model = |f: &TestFront| stored_project(f, "pa").get("model").cloned();
        assert_eq!(model(&f), Some(serde_json::json!("alt")));
        // Missing keeps.
        let (st, _) = http_json(
            &f,
            "POST",
            "/api/projects/pa/config",
            Some(r#"{"routing":"auto"}"#),
        )
        .await;
        assert_eq!(st, 200, "{on}");
        assert_eq!(stored_project(&f, "pa")["routing"], "auto");
        assert_eq!(
            model(&f),
            Some(serde_json::json!("alt")),
            "{on}: missing keeps"
        );
        // Null clears.
        let (st, _) = http_json(
            &f,
            "POST",
            "/api/projects/pa/config",
            Some(r#"{"routing":"auto","model":null}"#),
        )
        .await;
        assert_eq!(st, 200, "{on}");
        assert_eq!(stored_project(&f, "pa")["routing"], "auto");
        assert_eq!(model(&f), None, "{on}: null clears");
    }
}

/// noevia#3551: a model whose projector does not fit its text model (the installed list cached that) is
/// failed for chat routing, so a chat's saved model and an Auto role both fall back with the usual note
/// instead of failing the turn; nothing reads a file per turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_with_a_mismatched_projector_is_replaced_like_a_gone_one() {
    let f = per_chat_front(true).await;
    f.engine.extra.lock().unwrap().push("projfail".to_owned());
    // The model is served but not loaded; the list finds its projector does not fit.
    noevia_server::model_files_fit_testing::seed_mismatch("projfail");
    // The chat's saved model.
    let (st, sse) = per_chat_turn(&f, None, r#"{"model":"projfail"}"#).await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    let note = serde_json::json!({"role":"chat","was":"projfail","now":"good","why":"load_failed"});
    assert_eq!(m["fallbacks"][0], note, "{sse}");
    assert_eq!(streamed_model(&f), "good");
    // An Auto role assigned to it.
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"projfail","smart":"projfail"}"#,
    )
    .unwrap();
    let (st, sse) = per_chat_turn(&f, None, "").await;
    assert_eq!(st, 200, "{sse}");
    // Auto roles keep their own note for a model the catalogue no longer serves.
    assert!(sse.contains(r#""why":"model_gone""#), "{sse}");
    assert_eq!(streamed_model(&f), "good");
    assert!(f.node.hits.lock().unwrap().is_empty());
}

/// noevia#3551 part 2: a chat that picks a model the list never checked, whose projector cannot fit its
/// text model, is refused before any gate lease, with a clear error and code; the resident model is never
/// unloaded for it. The refusal caches the verdict, so the next turn falls back like a listed mismatch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picked_model_whose_projector_cannot_fit_is_refused_before_any_lease() {
    let models = tempfile::tempdir().unwrap();
    std::fs::write(models.path().join("text.gguf"), gguf_fixture::text(2560)).unwrap();
    std::fs::write(
        models.path().join("bad.gguf"),
        gguf_fixture::projector(2048),
    )
    .unwrap();
    let ini = models.path().join("models.ini");
    std::fs::write(
        &ini,
        "[good]\nmodel = /models/text.gguf\n[qa-vision]\nmodel = /models/text.gguf\nmmproj = /models/bad.gguf\n",
    )
    .unwrap();
    let (ini, dir) = (
        ini.display().to_string(),
        models.path().display().to_string(),
    );
    let f = per_chat_front_env(
        true,
        &[
            ("LLAMACPP_PRESET_PATH", ini.as_str()),
            ("LLAMACPP_MODELS_PATH", dir.as_str()),
        ],
    )
    .await;
    f.engine
        .presets
        .lock()
        .unwrap()
        .push("qa-vision".to_owned());
    let (st, sse) = per_chat_turn(&f, None, r#"{"model":"qa-vision"}"#).await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains("model_files_mismatch"), "{sse}");
    assert!(sse.contains("the one already loaded stays loaded"), "{sse}");
    // Nothing was loaded (a load is what evicts the resident model) and nothing was streamed.
    assert!(f.engine.load_requests.lock().unwrap().is_empty(), "{sse}");
    assert_eq!(streamed_model(&f), "", "{sse}");
    // The next turn: the chat's saved model is replaced like a listed mismatch, by the resident model.
    let (st, sse) = per_chat_turn(&f, None, r#"{"model":"qa-vision"}"#).await;
    assert_eq!(st, 200, "{sse}");
    assert_eq!(streamed_model(&f), "good", "{sse}");
    assert!(f.engine.load_requests.lock().unwrap().is_empty(), "{sse}");
    assert!(f.node.hits.lock().unwrap().is_empty());
}

/// noevia#3575: a model whose type the engine cannot run (the operator's list; the installed list or a
/// load decision cached its architecture) is failed for chat routing, so a chat's saved model and an Auto
/// role fall back with the usual note instead of failing the turn (and evicting the working model).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_type_the_engine_cannot_run_is_replaced_like_a_gone_one() {
    let f = per_chat_front_env(
        true,
        &[("INFERENCE_UNSUPPORTED_ARCHITECTURES", "inkling2_loop")],
    )
    .await;
    f.engine.extra.lock().unwrap().push("inkfail".to_owned());
    noevia_server::model_files_fit_testing::seed_architecture("inkfail", "inkling2_loop");
    // The chat's saved model.
    let (st, sse) = per_chat_turn(&f, None, r#"{"model":"inkfail"}"#).await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    let note = serde_json::json!({"role":"chat","was":"inkfail","now":"good","why":"load_failed"});
    assert_eq!(m["fallbacks"][0], note, "{sse}");
    assert_eq!(streamed_model(&f), "good");
    // An Auto role assigned to it.
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"inkfail","smart":"inkfail"}"#,
    )
    .unwrap();
    let (st, sse) = per_chat_turn(&f, None, "").await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""why":"model_gone""#), "{sse}");
    assert_eq!(streamed_model(&f), "good");
    assert!(f.node.hits.lock().unwrap().is_empty());
    // A model of a supported type is not touched by the list.
    f.engine.extra.lock().unwrap().push("fine".to_owned());
    noevia_server::model_files_fit_testing::seed_architecture("fine", "qwen3");
    let (st, sse) = per_chat_turn(&f, None, r#"{"model":"fine"}"#).await;
    assert_eq!(st, 200, "{sse}");
    assert_eq!(streamed_model(&f), "fine");
}

/// A stand-in model manager: `GET /api/v1/models` answers the folder scan with a file for each name given.
async fn mock_loader(
    with_files: &[&str],
    delay_ms: u64,
) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&hits);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let body = serde_json::json!({
        "models": with_files.iter().map(|m| serde_json::json!({ "modelId": m, "sections": [m] })).collect::<Vec<_>>()
    })
    .to_string();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let body = body.clone();
            let counted = Arc::clone(&counted);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |_req: Request<Incoming>| {
                    let body = body.clone();
                    let counted = Arc::clone(&counted);
                    async move {
                        counted.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                        Ok::<_, std::io::Error>(json_res(200, body))
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    (addr, hits)
}

/// The front's scan cache as a populated model manager would leave it.
fn prime_scan_cache(f: &TestFront, files: &[&str]) {
    let body = serde_json::json!({
        "models": files.iter().map(|m| serde_json::json!({ "modelId": m, "sections": [m] })).collect::<Vec<_>>()
    });
    let body = js_json::wtf16::parse(&body.to_string()).expect("scan body");
    let generation = f.app.model_scan_cache.generation();
    assert!(f.app.model_scan_cache.publish(generation, body));
}

/// Gap 1 of the #3553 end-to-end run: a free chat that names a model whose file the scan does not hold
/// (a preset with no GGUF) is a gone model like an unserved one: Auto answers, with the `model_gone` note,
/// and the engine is never asked to load it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_chat_model_with_a_missing_file_falls_back_to_auto_with_a_note() {
    let (loader, _hits) = mock_loader(&["good", "alt", "has-file"], 0).await;
    let url = format!("http://{loader}");
    let on = spawn_front(
        true,
        true,
        true,
        &[
            (PER_CHAT_FLAG.0, PER_CHAT_FLAG.1),
            ("MODEL_LOADER_URL", url.as_str()),
        ],
    )
    .await;
    {
        let mut extra = on.engine.extra.lock().unwrap();
        extra.push("alt".to_owned());
        let mut presets = on.engine.presets.lock().unwrap();
        presets.push("no-file".to_owned());
        presets.push("has-file".to_owned());
    }
    std::fs::write(
        on.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    prime_scan_cache(&on, &["good", "alt", "has-file"]);
    let (st, sse) = per_chat_turn(&on, None, r#"{"model":"no-file"}"#).await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert!(is_auto(&m), "{sse}");
    assert_eq!(m["model"], "good", "{sse}");
    let note = serde_json::json!({"role":"chat","was":"no-file","now":"good","why":"model_gone"});
    assert_eq!(m["fallbacks"][0], note, "{sse}");
    assert_eq!(m["routingDecision"]["fallbacks"][0], note, "{sse}");
    assert_eq!(streamed_model(&on), "good");
    let loads = on.engine.load_requests.lock().unwrap().clone();
    assert!(!loads.iter().any(|m| m == "no-file"), "{loads:?}");
    // A preset the scan does hold, and a served non-preset model, are no fallback.
    for ok in ["has-file", "alt"] {
        let (st, sse) = per_chat_turn(&on, None, &format!(r#"{{"model":"{ok}"}}"#)).await;
        assert_eq!(st, 200, "{sse}");
        let m = meta_of(&sse);
        assert_eq!(m["model"], ok, "{sse}");
        assert!(m.get("fallbacks").is_none(), "{ok}: {sse}");
    }
    assert!(on.node.hits.lock().unwrap().is_empty());
}

/// Gap 3 of the same run: the 409 for a chat model that cannot chat carries the fixed code, as core's
/// does, for a chat's own model and a project's manual model alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_not_a_chat_model_409_carries_its_code() {
    let on = per_chat_front(true).await;
    let (st, body) = per_chat_turn(&on, None, r#"{"model":"nomic-embed-text"}"#).await;
    assert_eq!(st, 409, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["code"], "chat_model_not_chat", "{body}");
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .starts_with("nomic-embed-text is an embedding"),
        "{body}"
    );
    std::fs::write(
        on.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"pe","name":"E","routing":"manual","model":"nomic-embed-text","files":[]}]}"#,
    )
    .unwrap();
    let (st, body) = per_chat_turn(&on, Some("pe"), "").await;
    assert_eq!(st, 409, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["code"], "chat_model_not_chat", "{body}");
    let (ok_st, ok_sse) = per_chat_turn(&on, None, r#"{"model":"good"}"#).await;
    assert_eq!(ok_st, 200, "{ok_sse}");
    assert_eq!(meta_of(&ok_sse)["model"], "good", "{ok_sse}");
}

/// Per-turn latency: the scan is never on the hot path. With a slow model manager (2 s per scan), a plain
/// Auto turn and a turn naming a served model never ask it at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_turns_never_touch_the_model_scan() {
    let (loader, hits) = mock_loader(&["good", "alt", "has-file"], 2000).await;
    let url = format!("http://{loader}");
    let on = spawn_front(
        true,
        true,
        true,
        &[PER_CHAT_FLAG, ("MODEL_LOADER_URL", url.as_str())],
    )
    .await;
    on.engine.extra.lock().unwrap().push("alt".to_owned());
    on.engine
        .presets
        .lock()
        .unwrap()
        .push("has-file".to_owned());
    std::fs::write(
        on.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    let t = std::time::Instant::now();
    let (st, sse) = per_chat_turn(&on, None, "").await;
    let auto_ms = t.elapsed().as_millis();
    assert_eq!(st, 200, "{sse}");
    let t = std::time::Instant::now();
    let (st, sse) = per_chat_turn(&on, None, r#"{"model":"alt"}"#).await;
    let manual_ms = t.elapsed().as_millis();
    assert_eq!(st, 200, "{sse}");
    eprintln!("TIMING auto_turn_ms={auto_ms} manual_served_turn_ms={manual_ms} (model manager scan takes 2000 ms)");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "a plain turn asked the model manager for a scan"
    );
    assert!(
        auto_ms < 1500 && manual_ms < 1500,
        "auto {auto_ms} ms, manual {manual_ms} ms"
    );
}

/// A cold scan cache never holds a turn up either: the turn that names an unloaded preset goes on as
/// today (nothing is reported missing without a scan) while the cache fills in the background; the
/// next turn then sees the missing file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cold_scan_cache_fills_in_the_background_and_is_never_waited_on() {
    let (loader, hits) = mock_loader(&["good"], 2000).await;
    let url = format!("http://{loader}");
    let on = spawn_front(
        true,
        true,
        true,
        &[PER_CHAT_FLAG, ("MODEL_LOADER_URL", url.as_str())],
    )
    .await;
    on.engine.presets.lock().unwrap().push("no-file".to_owned());
    std::fs::write(
        on.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    let t = std::time::Instant::now();
    let (st, sse) = per_chat_turn(&on, None, r#"{"model":"no-file"}"#).await;
    let cold_ms = t.elapsed().as_millis();
    assert_eq!(st, 200, "{sse}");
    eprintln!("TIMING cold_cache_named_preset_turn_ms={cold_ms} (scan takes 2000 ms)");
    assert!(cold_ms < 1500, "the turn waited {cold_ms} ms on the scan");
    // Without a scan nothing is missing: today's behaviour.
    assert!(meta_of(&sse).get("fallbacks").is_none(), "{sse}");
    for _ in 0..100 {
        if on.app.model_scan_cache.snapshot().hit.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        on.app.model_scan_cache.snapshot().hit.is_some(),
        "the cache never filled"
    );
    assert!(hits.load(Ordering::SeqCst) >= 1);
    let (st, sse) = per_chat_turn(&on, None, r#"{"model":"no-file"}"#).await;
    assert_eq!(st, 200, "{sse}");
    assert_eq!(meta_of(&sse)["fallbacks"][0]["why"], "model_gone", "{sse}");
}

/// Core parity (noevia#3553): a listed model whose file is there but whose load failed falls back with
/// `why: "load_failed"`; a missing file or an unlisted model with `model_gone`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_load_says_load_failed_and_a_missing_file_or_unlisted_model_says_model_gone() {
    let (loader, _hits) = mock_loader(&["good", "broken"], 0).await;
    let url = format!("http://{loader}");
    let on = spawn_front(
        true,
        true,
        true,
        &[PER_CHAT_FLAG, ("MODEL_LOADER_URL", url.as_str())],
    )
    .await;
    {
        let mut presets = on.engine.presets.lock().unwrap();
        presets.push("broken".to_owned());
        presets.push("broken-no-file".to_owned());
        let mut failed = on.engine.failed.lock().unwrap();
        failed.push("broken".to_owned());
        failed.push("broken-no-file".to_owned());
    }
    std::fs::write(
        on.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    prime_scan_cache(&on, &["good", "broken"]);
    for (model, why) in [
        ("broken", "load_failed"),
        ("broken-no-file", "model_gone"),
        ("vanished", "model_gone"),
    ] {
        let (st, sse) = per_chat_turn(&on, None, &format!(r#"{{"model":"{model}"}}"#)).await;
        assert_eq!(st, 200, "{model}: {sse}");
        let m = meta_of(&sse);
        let note = serde_json::json!({"role":"chat","was":model,"now":"good","why":why});
        assert_eq!(m["fallbacks"][0], note, "{model}: {sse}");
        assert_eq!(m["routingDecision"]["fallbacks"][0], note, "{model}: {sse}");
        assert_eq!(streamed_model(&on), "good");
    }
}

/// The one streamed request the engine got for the turn just made.
fn streamed_request(f: &TestFront) -> serde_json::Value {
    let mut request = f
        .engine
        .chat_requests
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.get("stream").and_then(|s| s.as_bool()) == Some(true))
        .cloned()
        .expect("the engine streamed the turn");
    // #3867: the latest user message starts with the turn-times line, which states the time to the second, so two
    // otherwise equal turns can differ by it. It is required and taken off.
    let content = request["messages"]
        .as_array_mut()
        .and_then(|m| m.iter_mut().rev().find(|m| m["role"] == "user"))
        .map(|m| &mut m["content"])
        .expect("a user message");
    let rest = match content.as_str().and_then(|c| c.split_once("\n\n")) {
        Some((times, rest)) if times.starts_with("Turn times (") => rest.to_owned(),
        _ => panic!("no turn-times line: {content}"),
    };
    *content = rest.into();
    request
}

/// `request` without Looped Depth's two keys.
fn without_loop(mut request: serde_json::Value) -> serde_json::Value {
    if let Some(o) = request.as_object_mut() {
        o.remove("loop_depth");
        o.remove("loop_cd_omega");
    }
    request
}

/// Looped Depth, through the real front: with the engine advertising `loop_adapter`, a turn asking for a depth above 1
/// reaches the engine as `loop_depth` (and `loop_cd_omega` when given); depth 1, `looped: false` and no ask send nothing;
/// the request is otherwise the one the same turn makes without the ask; a wrong type or range is a 400 with its code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loop_depth_reaches_an_engine_that_advertises_it_and_nothing_else_changes() {
    let f = per_chat_front(false).await;
    // The engine's own `/props` shape (llama-strata-sycl): loaded, off by default, up to depth 3.
    *f.engine.loop_adapter.lock().unwrap() = Some(serde_json::json!({
        "loaded": true, "enabled": false, "depth": 1, "max_depth": 3,
        "cd_omega": 0.0, "default_cd_omega": 0.0, "has_dflash_bridges": false
    }));
    let (st, body) = per_chat_turn(&f, None, "").await;
    assert_eq!(st, 200, "{body}");
    let plain = streamed_request(&f);
    assert!(plain.get("loop_depth").is_none() && plain.get("loop_cd_omega").is_none());

    for (fields, depth, omega) in [
        (r#"{"loop_depth":2}"#, 2, None),
        (r#"{"loop_depth":3,"loop_cd_omega":0.05}"#, 3, Some(0.05)),
        (r#"{"loop_depth":2,"loop_cd_omega":0}"#, 2, Some(0.0)),
        (r#"{"looped":true}"#, 3, None),
        (r#"{"looped":true,"loop_cd_omega":0.25}"#, 3, Some(0.25)),
        // loop_depth outranks looped; a depth above the advertised maximum is clamped to it.
        (r#"{"loop_depth":2,"looped":true}"#, 2, None),
        (r#"{"loop_depth":8}"#, 3, None),
    ] {
        let (st, body) = per_chat_turn(&f, None, fields).await;
        assert_eq!(st, 200, "{fields} -> {body}");
        let sent = streamed_request(&f);
        assert_eq!(sent["loop_depth"], depth, "{fields}");
        match omega {
            Some(o) => assert_eq!(sent["loop_cd_omega"], o, "{fields}"),
            None => assert!(sent.get("loop_cd_omega").is_none(), "{fields}"),
        }
        assert_eq!(
            without_loop(sent),
            plain,
            "{fields}: otherwise the same request"
        );
    }
    // Off or depth 1: the request is the plain one, byte for byte.
    for fields in [
        r#"{"loop_depth":1}"#,
        r#"{"loop_depth":1,"loop_cd_omega":0.1}"#,
        r#"{"looped":false}"#,
        r#"{"loop_depth":null,"looped":null,"loop_cd_omega":null}"#,
        r#"{"loop_cd_omega":0.1}"#,
    ] {
        let (st, body) = per_chat_turn(&f, None, fields).await;
        assert_eq!(st, 200, "{fields} -> {body}");
        assert_eq!(streamed_request(&f), plain, "{fields}");
    }
    // A wrong type or range is refused before any engine request, with the fixed code.
    for fields in [
        r#"{"loop_depth":0}"#,
        r#"{"loop_depth":17}"#,
        r#"{"loop_depth":2.5}"#,
        r#"{"loop_depth":"2"}"#,
        r#"{"loop_depth":true}"#,
        r#"{"looped":"yes"}"#,
        r#"{"looped":1}"#,
        r#"{"loop_cd_omega":0.3}"#,
        r#"{"loop_cd_omega":-0.1}"#,
        r#"{"loop_cd_omega":"0.1"}"#,
    ] {
        let (st, body) = per_chat_turn(&f, None, fields).await;
        assert_eq!(st, 400, "{fields} -> {body}");
        assert!(body.contains("chat_loop_invalid"), "{fields} -> {body}");
        assert!(
            f.engine.chat_requests.lock().unwrap().is_empty(),
            "{fields}"
        );
        assert!(f.node.hits.lock().unwrap().is_empty(), "{fields}");
    }
}

/// Looped Depth: an engine that does not advertise it (or advertises it off, or malformed) gets the request exactly as
/// before, whatever the turn asks; a smaller advertised maximum clamps.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loop_depth_is_dropped_when_the_engine_does_not_advertise_it() {
    let asks = [
        r#"{"loop_depth":2}"#,
        r#"{"loop_depth":3,"loop_cd_omega":0.1}"#,
        r#"{"looped":true}"#,
    ];
    for advertised in [
        None,
        Some(serde_json::json!({"available": false, "max_depth": 3})),
        Some(serde_json::json!({"loaded": false, "enabled": false, "depth": 1, "max_depth": 1})),
        Some(serde_json::json!({"available": true, "max_depth": "three"})),
        Some(serde_json::json!({"available": "yes", "max_depth": 3})),
        Some(serde_json::json!("on")),
    ] {
        let f = per_chat_front(false).await;
        *f.engine.loop_adapter.lock().unwrap() = advertised.clone();
        let (st, body) = per_chat_turn(&f, None, "").await;
        assert_eq!(st, 200, "{advertised:?} -> {body}");
        let plain = streamed_request(&f);
        for fields in asks {
            let (st, body) = per_chat_turn(&f, None, fields).await;
            assert_eq!(st, 200, "{advertised:?} {fields} -> {body}");
            assert_eq!(streamed_request(&f), plain, "{advertised:?} {fields}");
        }
    }
    // An engine whose live default is already on: an explicit Off says so, no ask inherits it.
    let f = per_chat_front(false).await;
    *f.engine.loop_adapter.lock().unwrap() = Some(serde_json::json!(
        {"loaded": true, "enabled": true, "depth": 2, "max_depth": 3}
    ));
    let (st, body) = per_chat_turn(&f, None, "").await;
    assert_eq!(st, 200, "{body}");
    let plain = streamed_request(&f);
    assert!(plain.get("loop_depth").is_none());
    for fields in [r#"{"loop_depth":1}"#, r#"{"looped":false}"#] {
        let (st, body) = per_chat_turn(&f, None, fields).await;
        assert_eq!(st, 200, "{fields} -> {body}");
        let sent = streamed_request(&f);
        assert_eq!(sent["loop_depth"], 1, "{fields}");
        assert!(sent.get("loop_cd_omega").is_none(), "{fields}");
        assert_eq!(without_loop(sent), plain, "{fields}");
    }
    let (st, body) = per_chat_turn(&f, None, r#"{"loop_depth":3,"loop_cd_omega":0.1}"#).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(streamed_request(&f)["loop_depth"], 3);
    // An engine whose maximum is 2 takes 2 for a deeper ask and for looped: true.
    let f = per_chat_front(false).await;
    *f.engine.loop_adapter.lock().unwrap() =
        Some(serde_json::json!({"available": true, "max_depth": 2}));
    for fields in [r#"{"loop_depth":3}"#, r#"{"looped":true}"#] {
        let (st, body) = per_chat_turn(&f, None, fields).await;
        assert_eq!(st, 200, "{fields} -> {body}");
        assert_eq!(streamed_request(&f)["loop_depth"], 2, "{fields}");
    }
}

// noevia-rs#1034: a client that leaves before its answer begins (a reload within a second of Send).

const HELLO: &str = "Hello from native prepare.";

/// The turn§s user message saved, as the page saves it before it sends.
fn seed_turn(f: &TestFront, chat: &str, message: &str) {
    let data = f.user_dir.parent().unwrap().parent().unwrap();
    let user = js_json::JValue::Str(message.into());
    let entry = chat_turn::js::obj([("role", chat_turn::js::s("user")), ("content", user)]);
    server_projects::transcript::write(
        data,
        &f.user,
        chat,
        &[entry],
        &server_projects::transcript::Base::Any,
        None,
    )
    .unwrap();
}

/// The saved chat§s entries as (role, content).
fn saved_turns(f: &TestFront, chat: &str) -> Vec<(String, String)> {
    let data = f.user_dir.parent().unwrap().parent().unwrap();
    let now = server_projects::transcript::read(data, &f.user, chat).unwrap();
    let js_json::JValue::Arr(history) = now.history else {
        return Vec::new();
    };
    history
        .iter()
        .map(|m| {
            let text = |k: &str| m.get(k).as_str().unwrap_or("").to_owned();
            (text("role"), text("content"))
        })
        .collect()
}

/// `POST /api/chat` as the web client sends a chat turn, the connection returned unread. `turn`: the turn§s name.
async fn send_turn(f: &TestFront, chat: &str, message: &str, turn: Option<&str>) -> TcpStream {
    let body = serde_json::json!({ "chatId": chat, "message": message, "history": [] }).to_string();
    let named = turn.map_or_else(String::new, |t| format!("x-noevia-turn: {t}\r\n"));
    let req = format!(
        "POST /api/chat HTTP/1.1\r\nhost: front.test\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncookie: {}\r\nx-csrf-token: {}\r\nx-noevia-detach: 1\r\n{named}content-length: {}\r\n\r\n{body}",
        f.jar,
        f.csrf,
        body.len()
    );
    let mut s = TcpStream::connect(f.addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    s
}

/// `POST /api/chat/stop` or `/api/chat/running`: the status and the answer.
async fn ask_turn(f: &TestFront, path: &str, chat: &str, turn: &str) -> (u16, String) {
    let body = serde_json::json!({ "chatId": chat, "turn": turn }).to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncookie: {}\r\nx-csrf-token: {}\r\ncontent-length: {}\r\n\r\n{body}",
        f.jar,
        f.csrf,
        body.len()
    );
    let mut s = TcpStream::connect(f.addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let answer = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (status, answer.to_owned())
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// The front§s own preparation is holding on the engine§s model list.
async fn preparing(f: &TestFront) {
    until("the preparation asked the engine", || {
        f.engine.held.load(Ordering::SeqCst) > 0
    })
    .await;
}

/// The client goes, and the front has the time to see it.
async fn leave(client: TcpStream) {
    drop(client);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
}

fn streamed_turns(f: &TestFront) -> usize {
    let asked = f.engine.chat_requests.lock().unwrap();
    asked
        .iter()
        .filter(|r| r["stream"].as_bool() == Some(true))
        .count()
}

fn replied(f: &TestFront, chat: &str) -> bool {
    saved_turns(f, chat)
        .last()
        .is_some_and(|(role, content)| role == "assistant" && content == HELLO)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_gone_before_the_answer_headers_still_gets_its_reply_saved() {
    let f = spawn_front(true, true, false, &[]).await;
    let (chat, message) = ("qa-reload-1", "QA synthetic: reload");
    seed_turn(&f, chat, message);
    f.engine.hold.send_replace(Some("/models"));
    let client = send_turn(&f, chat, message, Some("qa-turn-1")).await;
    preparing(&f).await;
    leave(client).await;
    let (status, answer) = ask_turn(&f, "/api/chat/running", chat, "qa-turn-1").await;
    f.engine.hold.send_replace(None);
    until("the reply was saved", || replied(&f, chat)).await;
    // While it was being prepared, with its client gone, it was still there.
    assert_eq!((status, answer.as_str()), (200, r#"{"running":true}"#));
    assert_eq!(saved_turns(&f, chat).len(), 2);
    assert!(f.node.hits.lock().unwrap().is_empty());
    // The turn ends and is gone.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while ask_turn(&f, "/api/chat/running", chat, "qa-turn-1").await.1 != r#"{"running":false}"# {
        assert!(tokio::time::Instant::now() < deadline, "the turn stays");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_gone_before_the_first_frame_still_gets_its_reply_saved() {
    let f = spawn_front(true, true, false, &[]).await;
    let (chat, message) = ("qa-reload-2", "QA synthetic: reload at the headers");
    seed_turn(&f, chat, message);
    f.engine.hold.send_replace(Some("/v1/chat/completions"));
    let mut client = send_turn(&f, chat, message, Some("qa-turn-2")).await;
    // The status line only: no event of the stream is read.
    let mut head = [0u8; 12];
    client.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 200");
    leave(client).await;
    f.engine.hold.send_replace(None);
    until("the reply was saved", || replied(&f, chat)).await;
}

/// A client that does not name its turn is served as before: leaving before the answer ends the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unnamed_turn_ends_with_a_client_gone_before_the_answer() {
    let f = spawn_front(true, true, false, &[]).await;
    let (chat, message) = ("qa-reload-3", "QA synthetic: old client");
    seed_turn(&f, chat, message);
    f.engine.hold.send_replace(Some("/models"));
    let client = send_turn(&f, chat, message, None).await;
    preparing(&f).await;
    leave(client).await;
    f.engine.hold.send_replace(None);
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(streamed_turns(&f), 0);
    assert_eq!(saved_turns(&f, chat).len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_the_preparation_ends_the_turn() {
    let f = spawn_front(true, true, false, &[]).await;
    let (chat, message) = ("qa-reload-4", "QA synthetic: stop early");
    seed_turn(&f, chat, message);
    f.engine.hold.send_replace(Some("/models"));
    let mut client = send_turn(&f, chat, message, Some("qa-turn-4")).await;
    preparing(&f).await;
    // Another turn§s name stops nothing.
    let (_, answer) = ask_turn(&f, "/api/chat/stop", chat, "qa-turn-other").await;
    assert_eq!(answer, r#"{"stopped":false}"#);
    let (status, answer) = ask_turn(&f, "/api/chat/stop", chat, "qa-turn-4").await;
    assert_eq!((status, answer.as_str()), (200, r#"{"stopped":true}"#));
    // Answered at once, the engine still holding.
    let mut head = [0u8; 12];
    client.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 409");
    leave(client).await;
    f.engine.hold.send_replace(None);
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(streamed_turns(&f), 0);
    assert_eq!(saved_turns(&f, chat).len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_that_arrives_before_its_turn_still_stops_it() {
    let f = spawn_front(true, true, false, &[]).await;
    let (chat, message) = ("qa-reload-5", "QA synthetic: stop first");
    seed_turn(&f, chat, message);
    let (status, answer) = ask_turn(&f, "/api/chat/stop", chat, "qa-turn-5").await;
    assert_eq!((status, answer.as_str()), (200, r#"{"stopped":false}"#));
    let mut client = send_turn(&f, chat, message, Some("qa-turn-5")).await;
    let mut head = [0u8; 12];
    client.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 409");
    assert_eq!(streamed_turns(&f), 0);
    // The next turn of the chat is not touched.
    let next = send_turn(&f, chat, message, Some("qa-turn-5b")).await;
    until("the reply was saved", || replied(&f, chat)).await;
    drop(next);
}

/// noevia#4497: a kept turn whose reply has begun and does not end by itself; its client, still reading.
async fn turn_that_goes_on(f: &TestFront, chat: &str, turn: &str) -> TcpStream {
    seed_turn(f, chat, "QA synthetic: stop me");
    f.engine.stream_stays_open.store(true, Ordering::SeqCst);
    let mut client = send_turn(f, chat, "QA synthetic: stop me", Some(turn)).await;
    let mut read = Vec::new();
    let mut buf = [0u8; 4096];
    let reading = async {
        while !String::from_utf8_lossy(&read).contains(HELLO) {
            let n = client.read(&mut buf).await.unwrap();
            assert!(n > 0, "ended early: {}", String::from_utf8_lossy(&read));
            read.extend_from_slice(&buf[..n]);
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), reading)
        .await
        .unwrap();
    client
}

/// The Stop's answer as JSON, and how long it took.
async fn stop_answer(
    f: &TestFront,
    chat: &str,
    turn: &str,
) -> (serde_json::Value, std::time::Duration) {
    let asked = std::time::Instant::now();
    let (status, answer) = ask_turn(f, "/api/chat/stop", chat, turn).await;
    assert_eq!(status, 200, "{answer}");
    (serde_json::from_str(&answer).unwrap(), asked.elapsed())
}

/// The account's transcripts held by another writer, as a slow disk or a long save holds them.
fn hold_transcripts(f: &TestFront) -> server_projects::lock::FileLock {
    let name = server_projects::transcript::LOCK_NAME;
    server_projects::lock::acquire(&f.user_dir.join(name)).unwrap()
}

/// noevia#4497: the save takes longer than the 2 seconds the web client used to look for it. The client's stream ends
/// at once; the Stop's answer comes with the save, so the chat read right after it holds the stopped reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_answers_once_the_slowly_saved_reply_is_there() {
    let f = spawn_front(true, true, false, &[]).await;
    let chat = "qa-stop-slow";
    let mut client = turn_that_goes_on(&f, chat, "qa-stop-1").await;
    let held = hold_transcripts(&f);
    // Within the 3 s a save waits for the lock.
    let until = tokio::time::Instant::now() + std::time::Duration::from_millis(2400);
    let release = async {
        let ended = tokio::time::timeout_at(until, async {
            let mut buf = [0u8; 4096];
            let mut all = Vec::new();
            // The answer's last chunk: the stream has ended.
            while !all.ends_with(b"0\r\n\r\n") {
                let n = client.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&buf[..n]);
            }
        })
        .await;
        assert!(ended.is_ok(), "the stream waits for the save");
        tokio::time::sleep_until(until).await;
        assert_eq!(saved_turns(&f, chat).len(), 1, "saved too early");
        drop(held);
    };
    let ((answer, took), ()) = tokio::join!(stop_answer(&f, chat, "qa-stop-1"), release);
    assert!(took > std::time::Duration::from_secs(2), "{took:?}");
    assert_eq!(answer["stopped"], true, "{answer}");
    assert_eq!(answer["save"], "saved", "{answer}");
    assert!(replied(&f, chat));
    let data = f.user_dir.parent().unwrap().parent().unwrap();
    let now = server_projects::transcript::read(data, &f.user, chat).unwrap();
    assert_eq!(answer["revision"], now.revision.as_str());
}

/// noevia#4497: the store gives up (its lock stays taken): the Stop says so, and the reply is kept beside the chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_says_that_the_save_failed() {
    let f = spawn_front(true, true, false, &[]).await;
    let chat = "qa-stop-fails";
    let _client = turn_that_goes_on(&f, chat, "qa-stop-2").await;
    let held = hold_transcripts(&f);
    let partial = server_projects::partial::file_for(&f.user_dir, chat);
    let kept = || {
        std::fs::read_to_string(&partial).is_ok_and(|t| t.contains(HELLO) && !t.contains("running"))
    };
    let (answer, _) = stop_answer(&f, chat, "qa-stop-2").await;
    assert!(!kept(), "written without the lock (noevia#2977)");
    drop(held);
    assert_eq!(
        answer,
        serde_json::json!({ "stopped": true, "save": "failed" })
    );
    assert_eq!(saved_turns(&f, chat).len(), 1);
    for _ in 0..100 {
        if kept() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the reply was not kept once the lock was free");
}

/// noevia#4497: the save never ends (its file does not answer): the Stop is answered at its limit all the same, and
/// says that the save goes on. It is a real one: once the file answers, the turn ends.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_is_answered_though_the_save_never_ends() {
    let f = spawn_front(true, true, false, &[]).await;
    let chat = "qa-stop-never";
    let _client = turn_that_goes_on(&f, chat, "qa-stop-3").await;
    // Reading a FIFO nobody writes to waits for ever.
    let file = f.user_dir.join(format!("history-{chat}.json"));
    std::fs::remove_file(&file).unwrap();
    assert!(std::process::Command::new("mkfifo")
        .arg(&file)
        .status()
        .unwrap()
        .success());
    let (answer, took) = stop_answer(&f, chat, "qa-stop-3").await;
    // The blocked read is let go before anything is asserted, or the test could not end.
    let writer = file.clone();
    tokio::task::spawn_blocking(move || std::fs::write(writer, "{}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        answer,
        serde_json::json!({ "stopped": true, "save": "pending" })
    );
    assert!(took >= std::time::Duration::from_secs(4), "{took:?}");
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_deleted_after_its_client_left_is_not_written_again() {
    let f = spawn_front(true, true, false, &[]).await;
    let (chat, message) = ("qa-reload-6", "QA synthetic: deleted");
    seed_turn(&f, chat, message);
    f.engine.hold.send_replace(Some("/models"));
    let client = send_turn(&f, chat, message, Some("qa-turn-6")).await;
    preparing(&f).await;
    leave(client).await;
    // The chat's files in the account's folder.
    let kept = || {
        std::fs::read_dir(&f.user_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(chat))
            .collect::<Vec<_>>()
    };
    assert!(!kept().is_empty());
    // Deleted as the store records it: the tombstone, and the transcript gone.
    std::fs::write(
        f.user_dir.join(server_projects::chats::TOMBSTONES_FILE),
        format!(r#"["{chat}"]"#),
    )
    .unwrap();
    for name in kept() {
        std::fs::remove_file(f.user_dir.join(name)).unwrap();
    }
    f.engine.hold.send_replace(None);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while ask_turn(&f, "/api/chat/running", chat, "qa-turn-6").await.1 != r#"{"running":false}"# {
        assert!(tokio::time::Instant::now() < deadline, "the turn stays");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(kept(), Vec::<String>::new());
}

/// The events of a chat answer.
fn events(sse: &str) -> Vec<serde_json::Value> {
    sse.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// #3603 (live PB54): a message too long for the model, sent as the web sends it (a turn the front keeps), got the
/// refusal and then an empty saved reply, which the page read back over it: "The reply ended without any answer
/// text", the memory meter at 100% and a chat that stayed stuck. Synthetic text only.
#[tokio::test]
async fn a_kept_turn_refused_as_too_long_keeps_the_refusal_and_leaves_the_chat_usable() {
    const TOO_LONG: &str = "This message is too long for the loaded model";
    let f = spawn_front(true, true, true, &[]).await;
    let huge = "QA public-domain filler sentence. ".repeat(4000);
    // The web saves the message before it sends it.
    let history = f.user_dir.join("history-qa-3603.json");
    let saved = serde_json::json!({ "history": [{ "role": "user", "content": huge }] });
    std::fs::write(&history, saved.to_string()).unwrap();

    let kept = [("x-noevia-detach", "1")];
    let body =
        serde_json::json!({ "chatId": "qa-3603", "message": huge, "history": [] }).to_string();
    let (st, sse) = post_chat_with(f.addr, Some(&f.jar), Some(&f.csrf), &kept, &body).await;
    assert_eq!(st, 200, "{sse}");
    let error = events(&sse)
        .into_iter()
        .find(|e| e["type"] == "error")
        .unwrap_or_else(|| panic!("no refusal: {sse}"));
    assert!(
        error["text"].as_str().unwrap().starts_with(TOO_LONG),
        "{error}"
    );
    assert!(f.engine.chat_requests.lock().unwrap().is_empty());

    // The reply is saved as the turn ends.
    let mut entries = Vec::new();
    for _ in 0..100 {
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&history).unwrap()).unwrap();
        entries = file["history"].as_array().unwrap().clone();
        if entries.len() > 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(entries.len(), 2, "the refusal is the saved reply");
    let reply = &entries[1];
    assert_eq!(reply["error"], true, "{reply}");
    assert!(
        reply["failure"]
            .as_str()
            .unwrap_or("")
            .starts_with(TOO_LONG),
        "{reply}"
    );
    assert_eq!(reply["content"], "", "{reply}");
    assert_eq!(error["code"], "message_too_long", "{error}");
    for file in std::fs::read_dir(&f.user_dir).unwrap().flatten() {
        if file.file_name().to_string_lossy().starts_with("context-") {
            let state = std::fs::read_to_string(file.path()).unwrap();
            assert!(!state.contains("\"meter\""), "a meter was saved: {state}");
        }
    }

    // The next message of the same chat is answered, without the refused one.
    let body = serde_json::json!({
        "chatId": "qa-3603",
        "message": "QA synthetic: hi",
        "history": [{ "role": "user", "content": huge }]
    })
    .to_string();
    let (st, sse) = post_chat_with(f.addr, Some(&f.jar), Some(&f.csrf), &kept, &body).await;
    assert_eq!(st, 200, "{sse}");
    assert!(!events(&sse).iter().any(|e| e["type"] == "error"), "{sse}");
    let asked = f.engine.chat_requests.lock().unwrap();
    assert!(!asked.is_empty(), "{sse}");
    assert!(!format!("{:?}", *asked).contains("filler sentence"));
}

/// The owner mints an n8n-style service token (admin session) and returns it.
async fn mint_service_token(f: &TestFront, scopes: &[&str]) -> String {
    let body = serde_json::json!({"label": "n8n", "scopes": scopes}).to_string();
    let mut s = TcpStream::connect(f.addr).await.unwrap();
    let req = format!(
        "POST /api/admin/service-tokens HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncookie: {}\r\nx-csrf-token: {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        f.jar,
        f.csrf,
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("HTTP/1.1 201"), "{text}");
    let json: serde_json::Value =
        serde_json::from_str(text.split_once("\r\n\r\n").unwrap().1).unwrap();
    json["token"].as_str().unwrap().to_owned()
}

/// A front shaped like production (native executor, native prepare ON) whose owner uses the Diary.
async fn prod_front_with_diary() -> TestFront {
    let f = spawn_front(true, true, true, &[]).await;
    let db = Connection::open(server_store::db_path(f._dir.path())).unwrap();
    let rows = db
        .execute(
            "UPDATE user_features SET diary_enabled=1 WHERE user_id=?1",
            [&f.user],
        )
        .unwrap();
    assert_eq!(rows, 1, "the owner's feature row exists");
    f
}

/// The n8n node's plain chat turn (a service token, `chat` scope) for an account that uses the Diary is
/// served in the front, in process: not refused, not relayed to Node. (Production: executor native, prepare on.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_token_chat_turn_is_served_in_process_for_an_account_that_uses_the_diary() {
    let f = prod_front_with_diary().await;
    let token = mint_service_token(&f, &["chat"]).await;
    f.node.hits.lock().unwrap().clear();
    let auth = format!("Bearer {token}");
    let (st, sse) = post_chat_with(
        f.addr,
        None,
        None,
        &[("authorization", auth.as_str())],
        r#"{"message":"hi","spaceId":"chat"}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains("Hello from native prepare."), "{sse}");
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "served in process, never relayed: {:?}",
        *f.node.hits.lock().unwrap()
    );
    // The Diary stays closed to the token even here: its space is refused, with the same plain 403.
    let (st, body) = post_chat_with(
        f.addr,
        None,
        None,
        &[("authorization", auth.as_str())],
        r#"{"message":"hi","spaceId":"diary"}"#,
    )
    .await;
    assert_eq!(st, 403, "{body}");
    assert_eq!(body, r#"{"error":"forbidden"}"#);
    assert!(f.node.hits.lock().unwrap().is_empty());
}

/// A service token's turn that the front defers to Node (here a pinned skill makes it defer) is relayed with
/// the front's marker, so Node offers no Diary tool for it; an ordinary turn carries no marker and a marker a
/// client sends is removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_token_turn_that_goes_to_node_carries_the_front_s_marker_and_nobody_else_s_does()
{
    let f = prod_front_with_diary().await;
    let token = mint_service_token(&f, &["chat"]).await;
    let auth = format!("Bearer {token}");
    let body = r#"{"message":"hi","spaceId":"chat","skillId":"s1"}"#;
    f.node.relays.lock().unwrap().clear();
    let (st, text) = post_chat_with(
        f.addr,
        None,
        None,
        &[("authorization", auth.as_str())],
        body,
    )
    .await;
    // The stand-in core answers 503: the turn was relayed, not refused with the Diary account's 403.
    assert_eq!(st, 503, "{text}");
    let relay = last_relay(&f);
    assert_eq!(relay.path, "/internal/chat/turn");
    assert_eq!(relay.service_header.as_deref(), Some("1"));
    // The owner's own session turn, with a marker of the client's making: relayed without any.
    f.node.relays.lock().unwrap().clear();
    let (st, text) = post_chat_with(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        &[("x-noevia-chat-service", "1")],
        body,
    )
    .await;
    assert_eq!(st, 503, "{text}");
    assert_eq!(last_relay(&f).service_header, None);
}

/// Issue #3797 contract test (native path): per-request `temperature: 0`, `top_k`, `top_p`, and
/// `seed` reach the upstream engine body; unknown sampling keys are dropped; wrong types or
/// out-of-range values return 400 (`chat_sampling_invalid`) before hitting the engine or Node.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_request_sampling_reaches_upstream_drops_unknown_and_rejects_invalid() {
    let f = per_chat_front(false).await;

    // Plain manual turn (no project.sampling): models.ini default applies (no sampling keys sent).
    let (st, body) = per_chat_turn(&f, Some("pb"), "").await;
    assert_eq!(st, 200, "{body}");
    let plain = streamed_request(&f);
    assert!(plain.get("temperature").is_none());
    assert!(plain.get("top_k").is_none());
    assert!(plain.get("top_p").is_none());
    assert!(plain.get("seed").is_none());

    // temperature: 0 + top_k/top_p/seed reach upstream; unknown sampling keys are dropped.
    let (st, body) = per_chat_turn(
        &f,
        Some("pb"),
        r#"{"temperature":0,"top_k":1,"top_p":0.5,"seed":42,"min_p":0.1,"repeat_penalty":1.3,"typical_p":0.8}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    let sent = streamed_request(&f);
    assert_eq!(sent["temperature"].as_f64(), Some(0.0));
    assert_eq!(sent["top_k"].as_u64(), Some(1));
    assert_eq!(sent["top_p"].as_f64(), Some(0.5));
    assert_eq!(sent["seed"].as_u64(), Some(42));
    assert!(sent.get("min_p").is_none());
    assert!(sent.get("repeat_penalty").is_none());
    assert!(sent.get("typical_p").is_none());

    // Auto-routed turn (smart fallback sets temperature 0.5): request temperature: 0 wins.
    let (st, body) = per_chat_turn(&f, None, r#"{"temperature":0}"#).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(streamed_request(&f)["temperature"].as_f64(), Some(0.0));

    // Null fields inherit cleanly on a plain manual turn.
    let (st, body) = per_chat_turn(
        &f,
        Some("pb"),
        r#"{"temperature":null,"top_k":null,"top_p":null,"seed":null}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    let nulled = streamed_request(&f);
    assert!(nulled.get("temperature").is_none());
    assert!(nulled.get("seed").is_none());

    // Wrong types or out-of-range values return 400 before any engine or Node call.
    for fields in [
        r#"{"temperature":-0.1}"#,
        r#"{"temperature":2.1}"#,
        r#"{"temperature":"0"}"#,
        r#"{"temperature":true}"#,
        r#"{"top_k":0}"#,
        r#"{"top_k":201}"#,
        r#"{"top_k":1.5}"#,
        r#"{"top_k":"40"}"#,
        r#"{"top_p":-0.1}"#,
        r#"{"top_p":1.1}"#,
        r#"{"top_p":"0.5"}"#,
        r#"{"seed":-1}"#,
        r#"{"seed":4294967296}"#,
        r#"{"seed":1.5}"#,
        r#"{"seed":"42"}"#,
    ] {
        let (st, body) = per_chat_turn(&f, None, fields).await;
        assert_eq!(st, 400, "{fields} -> {body}");
        assert!(body.contains("chat_sampling_invalid"), "{fields} -> {body}");
        assert!(
            f.engine.chat_requests.lock().unwrap().is_empty(),
            "{fields}: engine must not be called on 400"
        );
        assert!(
            f.node.hits.lock().unwrap().is_empty(),
            "{fields}: node must not be called on 400"
        );
    }
}

/// Issue #3797 persistence & precedence test (native path): per-request overrides beat
/// `project.sampling` for that turn only, leave `projects.json` unchanged, and do not leak to
/// the following turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_request_sampling_precedence_and_project_unchanged() {
    let f = per_chat_front(false).await;
    let projects_path = f.user_dir.join(server_projects::store::PROJECTS_FILE);
    std::fs::write(
        &projects_path,
        r#"{"projects":[
          {"id":"ps","name":"Sampling Project","routing":"manual","model":"good","files":[],"sampling":{"temperature":0.7,"top_p":0.9}}
        ]}"#,
    )
    .unwrap();

    // Override turn: request temperature:0 and seed:123 beat project.sampling; top_p:0.9 inherits.
    let (st, body) = per_chat_turn(&f, Some("ps"), r#"{"temperature":0,"seed":123}"#).await;
    assert_eq!(st, 200, "{body}");
    let sent1 = streamed_request(&f);
    assert_eq!(sent1["temperature"].as_f64(), Some(0.0));
    assert_eq!(sent1["top_p"].as_f64(), Some(0.9));
    assert_eq!(sent1["seed"].as_u64(), Some(123));

    // projects.json on disk is unchanged.
    let stored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&projects_path).unwrap()).unwrap();
    let proj_sampling = &stored["projects"][0]["sampling"];
    assert_eq!(proj_sampling["temperature"].as_f64(), Some(0.7));
    assert_eq!(proj_sampling["top_p"].as_f64(), Some(0.9));
    assert!(proj_sampling.get("seed").is_none());

    // Subsequent plain turn uses original project.sampling with no leaked seed.
    let (st, body) = per_chat_turn(&f, Some("ps"), "").await;
    assert_eq!(st, 200, "{body}");
    let sent2 = streamed_request(&f);
    assert_eq!(sent2["temperature"].as_f64(), Some(0.7));
    assert_eq!(sent2["top_p"].as_f64(), Some(0.9));
    assert!(sent2.get("seed").is_none());
}

/// noevia#4074: a chat's subscription or provider pick (`source` + `model`) is core's turn, which runs it under the project
/// provider's rules or refuses it. It is never answered here by another model, and no routing mode holds it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_pick_goes_to_node_and_never_falls_back_to_auto() {
    const PICKS: [&str; 3] = [
        r#"{"source":"provider:remote","model":"vendor/m-1"}"#,
        r#"{"routing":"manual","source":"cli:claude-cli","model":"claude-cli","effort":"high"}"#,
        r#"{"source":"provider:gone","model":"good"}"#,
    ];
    let on = per_chat_front(true).await;
    for project in [None, Some("pb")] {
        for fields in PICKS {
            let r = deferred_turn(&on, project, "{}", fields).await;
            assert_eq!(
                r.choice_header.as_deref(),
                Some("1"),
                "{project:?} {fields}"
            );
            let sent: serde_json::Value = serde_json::from_str(fields).unwrap();
            assert_eq!(r.body["model"], sent["model"], "{project:?} {fields}");
            assert_eq!(r.body["source"], sent["source"], "{project:?} {fields}");
            assert!(
                on.engine.chat_requests.lock().unwrap().is_empty(),
                "{project:?} {fields}: the engine here answered"
            );
        }
    }
    // Under a mode that may route to the cloud a gone local model is refused (noevia#3556); a provider pick is not
    // a local model, so it is relayed.
    for mode in ["hybrid", "cloud"] {
        let on = gone_pick_front(mode).await;
        for fields in PICKS {
            on.node.hits.lock().unwrap().clear();
            let (st, body) = per_chat_turn(&on, Some("prm"), fields).await;
            assert_eq!(st, 503, "{mode} {fields}: {body}");
            assert!(!on.node.hits.lock().unwrap().is_empty(), "{mode} {fields}");
        }
    }
    // Switch off: the field is not read, and the turn is answered here as it always was.
    let off = per_chat_front(false).await;
    off.node.hits.lock().unwrap().clear();
    let (st, sse) = per_chat_turn(&off, None, PICKS[0]).await;
    assert_eq!(st, 200, "{sse}");
    assert!(off.node.hits.lock().unwrap().is_empty());
    assert_eq!(streamed_model(&off), "good");
}

/// #4104 / #4118 end-to-end native hysteresis & manual-precedence integration test:
/// - Warm Smart absorbs Auto Fast precheck (kills removing the native hysteresis call).
/// - Explicit manual pick always wins over the warm opposite model.
/// - System One `decision_scores` reach `apply_warm_hysteresis` natively: borderline scores
///   (`smart: 0.58, fast: 0.42`) stay on warm Fast, while strong scores (`smart: 0.90, fast: 0.10`)
///   swap to Smart (kills passing `None` for `decision_scores`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_routing_warm_hysteresis_and_manual_precedence_4104() {
    // Mock Laya System One service returning configurable `(selected, scores)` over the offered ids.
    let next_scores: Arc<Mutex<(String, f64, f64)>> =
        Arc::new(Mutex::new(("smart".to_owned(), 0.42, 0.58)));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let decision_addr = listener.local_addr().unwrap();
    let scores_ref = Arc::clone(&next_scores);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let scores_ref = Arc::clone(&scores_ref);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let scores_ref = Arc::clone(&scores_ref);
                    async move {
                        let raw = req.collect().await.unwrap().to_bytes();
                        let v: serde_json::Value =
                            serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null);
                        let (sel, fast_s, smart_s) = scores_ref.lock().unwrap().clone();
                        let mut score_map = serde_json::Map::new();
                        if let Some(opts) = v.get("options").and_then(|o| o.as_array()) {
                            for opt in opts {
                                if let Some(id) = opt.get("id").and_then(|i| i.as_str()) {
                                    let val = match id {
                                        "fast" => fast_s,
                                        "smart" => smart_s,
                                        _ => 0.0,
                                    };
                                    score_map.insert(id.to_owned(), serde_json::json!(val));
                                }
                            }
                        }
                        let reply = serde_json::json!({
                            "selected": sel,
                            "scores": score_map,
                        })
                        .to_string();
                        Ok::<_, std::io::Error>(json_res(200, reply))
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let decision_url = format!("http://{decision_addr}");
    let f = spawn_front(
        true,
        true,
        false,
        &[
            ("NOEVIA_FEATURE_SYSTEM_ONE_ROUTING", "1"),
            ("COWORK_DECISION_URL", decision_url.as_str()),
        ],
    )
    .await;
    *f.engine.served.lock().unwrap() = "qwen-smart".to_owned();
    *f.engine.extra.lock().unwrap() = vec!["qwen-fast".to_owned()];
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"qwen-fast","smart":"qwen-smart"}"#,
    )
    .unwrap();
    std::fs::write(
        f.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[
          {"id":"qa-hyst-auto","name":"QA Hyst Auto","routing":"auto","toolsMode":"manual","toolboxes":[],"files":[]},
          {"id":"qa-hyst-manual","name":"QA Hyst Manual","routing":"manual","model":"qwen-fast","toolsMode":"manual","toolboxes":[],"files":[]}
        ]}"#,
    )
    .unwrap();

    // 1. Warm Smart + Auto simple precheck ("tell me a joke") -> stays on warm qwen-smart.
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-hyst-auto","chatId":"qa-hyst-1","message":"tell me a joke","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert!(!node_turned(&f), "Auto turn must stay native");
    let absorbed_req = streamed_request(&f);
    assert_eq!(
        absorbed_req["model"].as_str(),
        Some("qwen-smart"),
        "warm Smart must absorb Auto Fast precheck instead of cold-swapping"
    );
    // #4118 M4: trivial Fast turn absorbed onto warm Smart keeps thinking off.
    assert!(
        !body.contains("thinkingCap"),
        "absorbed trivial Fast turn on warm Smart must keep thinking off: {body}"
    );

    // 2. Explicit manual pick (qwen-fast) ALWAYS wins even while qwen-smart is warm.
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-hyst-manual","chatId":"qa-hyst-2","message":"tell me a joke","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        streamed_request(&f)["model"].as_str(),
        Some("qwen-fast"),
        "explicit manual model pick must never be overridden by warm hysteresis"
    );

    // 3. Warm Fast + System One borderline score (smart 0.58 vs fast 0.42) -> stays on warm Fast.
    *f.engine.served.lock().unwrap() = "qwen-fast".to_owned();
    *f.engine.extra.lock().unwrap() = vec!["qwen-smart".to_owned()];
    f.engine.load_requests.lock().unwrap().clear();
    *next_scores.lock().unwrap() = ("smart".to_owned(), 0.42, 0.58);
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-hyst-auto","chatId":"qa-hyst-3","message":"QA synthetic: compare two short historical timelines cleanly","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        streamed_request(&f)["model"].as_str(),
        Some("qwen-fast"),
        "borderline System One margin (0.16 < 0.35) must stay on warm Fast"
    );

    // 4. Warm Fast + System One strong score (smart 0.90 vs fast 0.10) -> swaps to Smart.
    *next_scores.lock().unwrap() = ("smart".to_owned(), 0.10, 0.90);
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, body) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-hyst-auto","chatId":"qa-hyst-4","message":"QA synthetic: compare two short historical timelines cleanly","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        streamed_request(&f)["model"].as_str(),
        Some("qwen-smart"),
        "strong System One margin (0.80 >= 0.35) must reach hysteresis and swap to Smart"
    );
}

/// A chat role on a machine an administrator switched off answers on the local engine, and the turn's meta frame says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_role_on_a_switched_off_machine_answers_here_and_the_turn_says_so() {
    let f = spawn_front(
        true,
        true,
        true,
        &[("COWORK_DECISION_URL", "http://127.0.0.1:18040")],
    )
    .await;
    let db = Connection::open(server_store::db_path(f._dir.path())).unwrap();
    db.execute(
        "INSERT OR REPLACE INTO settings(key,value) VALUES('inference:machines',?1)",
        [r#"{"version":1,"machines":[{"id":"m1","name":"Rock","address":"http://machine-a","enabled":false}],"assignments":{"chatSmart":{"machine":"m1","port":8080,"model":"synthetic-27b"}}}"#],
    )
    .unwrap();
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good","code":"good"}"#,
    )
    .unwrap();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-off-smart","message":"QA synthetic: explain step by step why the sky is blue","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""route":"smart""#), "{sse}");
    assert!(
        sse.contains(r#""machineOff":{"role":"smart","machine":"Rock"}"#),
        "{sse}"
    );
    assert!(
        f.node.hits.lock().unwrap().is_empty(),
        "answered here, not on Node or the machine"
    );
    // A role that is not on the machine says nothing.
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-off-fast","message":"QA synthetic: hello there","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""route":"fast""#), "{sse}");
    assert!(!sse.contains("machineOff"), "{sse}");
}

/// #4160: a looping fake model in a web chat turn (detached/kept) cuts the loop, emits the trimmed
/// text on the terminal `repetition_loop` error event so live view switches to it, and stores <= 2
/// copies of the repeated unit plus the "stopped repeating" note so a reload matches live.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_chat_repetition_cut_trims_stored_message_and_reload_matches_4160() {
    let f = spawn_front(true, true, true, &[]).await;
    let sentence = "The quick brown fox jumps over the lazy dog.";
    let unit = format!("{sentence} ");
    let mut sse_chunks = String::new();
    let chunk = |text: &str| {
        format!(
            "data: {}\n\n",
            serde_json::json!({
                "id": "qa-4160",
                "object": "chat.completion.chunk",
                "created": 0,
                "model": "good",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text }, "finish_reason": null }]
            })
        )
    };
    sse_chunks.push_str(&chunk("Summary:\n"));
    for _ in 0..200 {
        sse_chunks.push_str(&chunk(&unit));
    }
    sse_chunks.push_str("data: [DONE]\n\n");
    *f.engine.stream_override.lock().unwrap() = Some(sse_chunks);

    let prompt = "QA synthetic: summarize the harbour status.";
    let history = f.user_dir.join("history-qa-4160-loop.json");
    std::fs::write(
        &history,
        serde_json::json!({ "history": [{ "role": "user", "content": prompt }] }).to_string(),
    )
    .unwrap();

    let kept = [("x-noevia-detach", "1")];
    let body = serde_json::json!({
        "chatId": "qa-4160-loop",
        "message": prompt,
        "history": []
    })
    .to_string();
    let (st, sse) = post_chat_with(f.addr, Some(&f.jar), Some(&f.csrf), &kept, &body).await;
    assert_eq!(st, 200, "{sse}");
    let evs = events(&sse);
    assert!(
        !evs.iter().any(|e| e["type"] == "done"),
        "repetition cut must not emit done: {sse}"
    );
    let err = evs
        .iter()
        .find(|e| e["type"] == "error" && e["code"] == "repetition_loop")
        .unwrap_or_else(|| panic!("expected repetition_loop error event: {sse}"));
    assert_eq!(
        err["text"].as_str(),
        Some(chat_turn::native::text::REPETITION_STOP_WARNING),
        "{err}"
    );
    let live_trimmed = err["trimmedContent"]
        .as_str()
        .unwrap_or_else(|| panic!("repetition_loop error must carry trimmedContent: {err}"));
    assert!(
        live_trimmed.starts_with("Summary:\n"),
        "clean prefix must stay: {live_trimmed:?}"
    );
    let live_copies = live_trimmed.matches(sentence).count();
    assert!(
        (1..=2).contains(&live_copies),
        "live trimmed content must have 1..=2 copies of the unit, got {live_copies}: {live_trimmed:?}"
    );

    // Wait for the server-recorded reply to land in the stored transcript.
    let mut entries = Vec::new();
    for _ in 0..100 {
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&history).unwrap()).unwrap();
        entries = file["history"].as_array().unwrap().clone();
        if entries.len() > 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        entries.len(),
        2,
        "stored transcript must hold user + assistant reply"
    );
    let stored = &entries[1];
    let stored_content = stored["content"].as_str().unwrap_or("");
    let stored_copies = stored_content.matches(sentence).count();
    assert!(
        (1..=2).contains(&stored_copies),
        "stored message must have <= 2 copies of the repeated unit, got {stored_copies}"
    );
    assert_eq!(
        stored_content, live_trimmed,
        "stored content must match live trimmed content"
    );
    assert_eq!(stored["error"], true, "{stored}");
    assert_eq!(
        stored["failure"].as_str(),
        Some(chat_turn::native::text::REPETITION_STOP_WARNING),
        "{stored}"
    );
    assert!(stored.get("interrupted").is_none(), "{stored}");

    // Reload via GET /api/chats/:id/history and confirm it matches live.
    let (get_st, reloaded) = http_json(&f, "GET", "/api/chats/qa-4160-loop/history", None).await;
    assert_eq!(get_st, 200, "{reloaded}");
    let reloaded_reply = &reloaded["history"][1];
    assert_eq!(
        reloaded_reply["content"].as_str(),
        Some(live_trimmed),
        "reload must match live trimmed view"
    );
    assert_eq!(
        reloaded_reply["failure"].as_str(),
        Some(chat_turn::native::text::REPETITION_STOP_WARNING),
        "reload must keep the stopped-repeating note"
    );
    assert!(
        reloaded_reply["content"]
            .as_str()
            .unwrap()
            .matches(sentence)
            .count()
            <= 2
    );
}

/// #4160 acceptance: a 300-row CSV reply is legitimate structured data and must still save in full.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_chat_300_row_csv_saves_in_full_4160() {
    let f = spawn_front(true, true, true, &[]).await;
    let header = "date,item,qty,price,status,warehouse\n";
    let row = "2026-01-01,widget,0,0.00,pending,warehouse-a\n";
    let expected_csv = format!("{header}{}", row.repeat(300));
    let mut sse_chunks = String::new();
    let chunk = |text: &str| {
        format!(
            "data: {}\n\n",
            serde_json::json!({
                "id": "qa-4160-csv",
                "object": "chat.completion.chunk",
                "created": 0,
                "model": "good",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text }, "finish_reason": null }]
            })
        )
    };
    sse_chunks.push_str(&chunk(header));
    for _ in 0..300 {
        sse_chunks.push_str(&chunk(row));
    }
    sse_chunks.push_str(&format!(
        "data: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({
            "id": "qa-4160-csv",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": "good",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 900, "total_tokens": 910 }
        })
    ));
    *f.engine.stream_override.lock().unwrap() = Some(sse_chunks);

    let prompt = "QA synthetic: output a 300-row CSV fixture.";
    let history = f.user_dir.join("history-qa-4160-csv.json");
    std::fs::write(
        &history,
        serde_json::json!({ "history": [{ "role": "user", "content": prompt }] }).to_string(),
    )
    .unwrap();

    let kept = [("x-noevia-detach", "1")];
    let body = serde_json::json!({
        "chatId": "qa-4160-csv",
        "message": prompt,
        "history": []
    })
    .to_string();
    let (st, sse) = post_chat_with(f.addr, Some(&f.jar), Some(&f.csrf), &kept, &body).await;
    assert_eq!(st, 200, "{sse}");
    let evs = events(&sse);
    assert!(
        evs.iter().any(|e| e["type"] == "done"),
        "300-row CSV must complete cleanly without repetition cut: {sse}"
    );
    assert!(
        !evs.iter().any(|e| e["type"] == "error"),
        "300-row CSV must not emit error: {sse}"
    );

    let mut entries = Vec::new();
    for _ in 0..100 {
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&history).unwrap()).unwrap();
        entries = file["history"].as_array().unwrap().clone();
        if entries.len() > 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(entries.len(), 2);
    let stored = entries[1]["content"].as_str().unwrap_or("");
    assert_eq!(
        stored.matches(row).count(),
        300,
        "all 300 CSV rows must save in full"
    );
    assert_eq!(stored, expected_csv);

    let (get_st, reloaded) = http_json(&f, "GET", "/api/chats/qa-4160-csv/history", None).await;
    assert_eq!(get_st, 200, "{reloaded}");
    assert_eq!(
        reloaded["history"][1]["content"].as_str(),
        Some(expected_csv.as_str()),
        "reloaded 300-row CSV must match full saved text"
    );
}

/// #4160 (HIGH #1a): a 300-row CSV in answer content followed by a reasoning-channel loop cuts
/// on the reasoning guard (`repetitionSource: "reasoning"`, no `trimmedContent`) and preserves
/// all 300 CSV rows both in the streamed/saved transcript and on reload.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_chat_300_row_csv_plus_reasoning_loop_keeps_all_300_rows_4160() {
    let f = spawn_front(true, true, true, &[]).await;
    let header = "date,item,qty,price,status,warehouse\n";
    let row = "2026-01-01,widget,0,0.00,pending,warehouse-a\n";
    let expected_csv = format!("{header}{}", row.repeat(300));
    let loop_thought = "Wait, let me double check the row checksum again. ";
    let mut sse_chunks = String::new();
    let content_chunk = |text: &str| {
        format!(
            "data: {}\n\n",
            serde_json::json!({
                "id": "qa-4160-csv-r",
                "object": "chat.completion.chunk",
                "created": 0,
                "model": "good",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text }, "finish_reason": null }]
            })
        )
    };
    let reasoning_chunk = |text: &str| {
        format!(
            "data: {}\n\n",
            serde_json::json!({
                "id": "qa-4160-csv-r",
                "object": "chat.completion.chunk",
                "created": 0,
                "model": "good",
                "choices": [{ "index": 0, "delta": { "reasoning_content": text }, "finish_reason": null }]
            })
        )
    };
    sse_chunks.push_str(&content_chunk(header));
    for _ in 0..300 {
        sse_chunks.push_str(&content_chunk(row));
    }
    // 30 copies (~1,500 chars > 768-char reasoning bar) trip ONLY the reasoning guard.
    for _ in 0..30 {
        sse_chunks.push_str(&reasoning_chunk(loop_thought));
    }
    sse_chunks.push_str(&format!(
        "data: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({
            "id": "qa-4160-csv-r",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": "good",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
        })
    ));
    *f.engine.stream_override.lock().unwrap() = Some(sse_chunks);

    let prompt = "QA synthetic: output a 300-row CSV fixture.";
    let history = f.user_dir.join("history-qa-4160-csv-r.json");
    std::fs::write(
        &history,
        serde_json::json!({ "history": [{ "role": "user", "content": prompt }] }).to_string(),
    )
    .unwrap();

    let kept = [("x-noevia-detach", "1")];
    let body = serde_json::json!({
        "chatId": "qa-4160-csv-r",
        "message": prompt,
        "history": []
    })
    .to_string();
    let (st, sse) = post_chat_with(f.addr, Some(&f.jar), Some(&f.csrf), &kept, &body).await;
    assert_eq!(st, 200, "{sse}");
    let evs = events(&sse);
    let err = evs
        .iter()
        .find(|e| e["type"] == "error" && e["code"] == "repetition_loop")
        .expect("reasoning loop must trigger repetition_loop cut");
    assert_eq!(
        err["repetitionSource"].as_str(),
        Some("reasoning"),
        "must identify reasoning guard: {err}"
    );
    assert!(
        err.get("trimmedContent").is_none(),
        "reasoning-loop cut must NOT emit trimmedContent: {err}"
    );

    let mut entries = Vec::new();
    for _ in 0..100 {
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&history).unwrap()).unwrap();
        entries = file["history"].as_array().unwrap().clone();
        if entries.len() > 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(entries.len(), 2);
    let stored = entries[1]["content"].as_str().unwrap_or("");
    assert_eq!(
        stored.matches(row).count(),
        300,
        "reasoning-loop cut must keep all 300 CSV rows stored"
    );
    assert_eq!(stored, expected_csv);
    assert_eq!(entries[1]["error"].as_bool(), Some(true));
    assert_eq!(
        entries[1]["failure"].as_str(),
        Some(chat_turn::native::text::REPETITION_STOP_WARNING)
    );

    let (get_st, reloaded) = http_json(&f, "GET", "/api/chats/qa-4160-csv-r/history", None).await;
    assert_eq!(get_st, 200, "{reloaded}");
    assert_eq!(
        reloaded["history"][1]["content"].as_str(),
        Some(expected_csv.as_str()),
        "reloaded message must keep all 300 CSV rows"
    );
}

/// #4160 (HIGH #1b): a compound loop — 1,200-char unit x4 whose tail has 20x a 40-char line —
/// must trim to 1-2 copies of the LONG unit (never under-trim only the 40-char tail).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_chat_compound_1200_char_loop_trims_to_single_long_unit_4160() {
    let f = spawn_front(true, true, true, &[]).await;
    let short_line = "Status check ok for sector alpha-0001.\n";
    let head = format!(
        "Section report: {} ",
        "detailed narrative sentence describing the full harbour dispatch summary. ".repeat(5)
    );
    let long_unit = format!("{head}\n{}", short_line.repeat(20));
    assert!(
        long_unit.len() >= 1150 && long_unit.len() <= 1300,
        "long_unit len={}",
        long_unit.len()
    );

    let mut sse_chunks = String::new();
    let chunk = |text: &str| {
        format!(
            "data: {}\n\n",
            serde_json::json!({
                "id": "qa-4160-compound",
                "object": "chat.completion.chunk",
                "created": 0,
                "model": "good",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text }, "finish_reason": null }]
            })
        )
    };
    sse_chunks.push_str(&chunk("Intro:\n"));
    for _ in 0..5 {
        sse_chunks.push_str(&chunk(&format!("{head}\n")));
        for _ in 0..20 {
            sse_chunks.push_str(&chunk(short_line));
        }
    }
    sse_chunks.push_str(&format!(
        "data: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({
            "id": "qa-4160-compound",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": "good",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
        })
    ));
    *f.engine.stream_override.lock().unwrap() = Some(sse_chunks);

    let prompt = "QA synthetic: summarize the sector report.";
    let history = f.user_dir.join("history-qa-4160-compound.json");
    std::fs::write(
        &history,
        serde_json::json!({ "history": [{ "role": "user", "content": prompt }] }).to_string(),
    )
    .unwrap();

    let kept = [("x-noevia-detach", "1")];
    let body = serde_json::json!({
        "chatId": "qa-4160-compound",
        "message": prompt,
        "history": []
    })
    .to_string();
    let (st, sse) = post_chat_with(f.addr, Some(&f.jar), Some(&f.csrf), &kept, &body).await;
    assert_eq!(st, 200, "{sse}");
    let evs = events(&sse);
    let err = evs
        .iter()
        .find(|e| e["type"] == "error" && e["code"] == "repetition_loop")
        .expect("compound 1200-char loop must trigger repetition_loop cut");
    assert_eq!(err["repetitionSource"].as_str(), Some("content"));
    let trimmed = err["trimmedContent"]
        .as_str()
        .expect("content loop must emit trimmedContent");
    let live_copies = trimmed.matches(head.as_str()).count();
    assert!(
        (1..=2).contains(&live_copies),
        "trimmedContent must keep 1..=2 copies of the 1,200-char unit, got {live_copies}"
    );

    let mut entries = Vec::new();
    for _ in 0..100 {
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&history).unwrap()).unwrap();
        entries = file["history"].as_array().unwrap().clone();
        if entries.len() > 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(entries.len(), 2);
    let stored = entries[1]["content"].as_str().unwrap_or("");
    let stored_copies = stored.matches(head.as_str()).count();
    assert!(
        (1..=2).contains(&stored_copies),
        "stored message must keep 1..=2 copies of the 1,200-char unit, got {stored_copies}"
    );
    assert_eq!(stored, trimmed);
}

/// #3627 acceptance: a 600,000-character message receives the `message_too_long` refusal and the
/// HTTP response closes promptly (within a few seconds, with zero keep-alive heartbeats), while
/// still saving the refusal on the kept path, skipping any pre-compaction checkpoint, and keeping
/// the chat usable for the next short message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_600k_message_refuses_and_closes_stream_promptly_3627() {
    const TOO_LONG: &str = "This message is too long for the loaded model";
    let f = spawn_front(true, true, true, &[]).await;
    let huge = "lorem ipsum ".repeat(50_000);
    assert_eq!(huge.len(), 600_000);
    let history = f.user_dir.join("history-qa-3627.json");
    let saved = serde_json::json!({ "history": [{ "role": "user", "content": huge }] });
    std::fs::write(&history, saved.to_string()).unwrap();

    let kept = [("x-noevia-detach", "1")];
    let body = serde_json::json!({
        "chatId": "qa-3627",
        "message": huge,
        "history": []
    })
    .to_string();

    let started = std::time::Instant::now();
    let (st, sse) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        post_chat_with(f.addr, Some(&f.jar), Some(&f.csrf), &kept, &body),
    )
    .await
    .expect("POST /api/chat for a 600k message must close within 5 seconds");
    let elapsed = started.elapsed();

    assert_eq!(st, 200, "{sse}");
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "600k refusal stream took {elapsed:?}, expected < 5s"
    );
    assert!(
        !sse.contains(": keep-alive"),
        "terminal refusal must close before any heartbeat: {sse}"
    );
    let evs = events(&sse);
    let error = evs
        .iter()
        .find(|e| e["type"] == "error")
        .unwrap_or_else(|| panic!("no refusal event in {sse}"));
    assert_eq!(error["code"], "message_too_long", "{error}");
    assert!(
        error["text"].as_str().unwrap_or("").starts_with(TOO_LONG),
        "{error}"
    );
    assert!(
        f.engine.chat_requests.lock().unwrap().is_empty(),
        "no inference call may be made for a 600k refused message"
    );

    // No compaction checkpoint should have been written for a message that never fits.
    for file in std::fs::read_dir(&f.user_dir).unwrap().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with("compaction-checkpoint-"),
            "unexpected compaction checkpoint written for refused 600k message: {name}"
        );
    }

    // #3627 HIGH #1: calling chat_detach::idle() (graceful shutdown) right after the client
    // receives EOF must wait until drive_prepared finishes persisting the refusal.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        noevia_server::chat_detach::idle(),
    )
    .await
    .expect("chat_detach::idle() must resolve promptly once persistence completes");
    let file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&history).unwrap()).unwrap();
    let entries = file["history"].as_array().unwrap().clone();
    assert_eq!(
        entries.len(),
        2,
        "kept refusal must ALREADY be stored by the time chat_detach::idle() returns"
    );
    assert_eq!(entries[1]["error"], true, "{:?}", entries[1]);
    assert!(
        entries[1]["failure"]
            .as_str()
            .unwrap_or("")
            .starts_with(TOO_LONG),
        "{:?}",
        entries[1]
    );

    // Follow-up short message succeeds without re-sending the 600k message.
    let next_body = serde_json::json!({
        "chatId": "qa-3627",
        "message": "QA synthetic: short follow-up",
        "history": [{ "role": "user", "content": huge }]
    })
    .to_string();
    let (next_st, next_sse) =
        post_chat_with(f.addr, Some(&f.jar), Some(&f.csrf), &kept, &next_body).await;
    assert_eq!(next_st, 200, "{next_sse}");
    assert!(
        events(&next_sse).iter().any(|e| e["type"] == "done"),
        "{next_sse}"
    );
}

/// #3635: explicit think/reason prompts in Auto override Auto->Fast thinking-off, while plain short
/// prompts keep unchanged Fast behaviour, and admin reasoning_effort_default caps still apply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_fast_explicit_think_overrides_thinking_off_3635() {
    // Mock System One always returning `fast` so we exercise the override even when the decision
    // model judges a short prompt as Fast.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let decision_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| async move {
                    let _ = req.collect().await;
                    let reply = serde_json::json!({
                        "selected": "fast",
                        "scores": { "fast": 0.92, "smart": 0.08 },
                    })
                    .to_string();
                    Ok::<_, std::io::Error>(json_res(200, reply))
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let decision_url = format!("http://{decision_addr}");
    let f = spawn_front(
        true,
        true,
        false,
        &[
            ("NOEVIA_FEATURE_SYSTEM_ONE_ROUTING", "1"),
            ("COWORK_DECISION_URL", decision_url.as_str()),
        ],
    )
    .await;
    *f.engine.served.lock().unwrap() = "qwen-fast".to_owned();
    *f.engine.extra.lock().unwrap() = vec!["qwen-smart".to_owned()];
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"qwen-fast","smart":"qwen-smart"}"#,
    )
    .unwrap();
    std::fs::write(
        f.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"qa-3635-auto","name":"QA 3635 Auto","routing":"auto","toolsMode":"manual","toolboxes":[],"files":[]}]}"#,
    )
    .unwrap();

    // 1. Explicit think prompt -> promoted to Smart with thinking ON (no enable_thinking:false)
    // and server thinkingCap applied.
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-3635-auto","chatId":"qa-3635-1","message":"12+7, think it through","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    let req = streamed_request(&f);
    assert_eq!(req["model"].as_str(), Some("qwen-smart"), "{req}");
    assert_ne!(
        req["chat_template_kwargs"]["enable_thinking"].as_bool(),
        Some(false),
        "explicit think must keep thinking enabled: {req}"
    );
    assert!(sse.contains(r#""route":"smart""#), "{sse}");
    assert!(
        sse.contains(r#""thinkingCap":"#),
        "thinking cap must still apply: {sse}"
    );

    // 2. Admin reasoning_effort_default=low still caps explicit think turns at low effort.
    let db = Connection::open(server_store::db_path(f._dir.path())).unwrap();
    db.execute(
        "INSERT OR REPLACE INTO settings(key,value) VALUES('reasoning_effort_default','low')",
        [],
    )
    .unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-3635-auto","chatId":"qa-3635-2","message":"12+7, think it through","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    let req = streamed_request(&f);
    assert_eq!(req["model"].as_str(), Some("qwen-smart"), "{req}");
    assert_ne!(
        req["chat_template_kwargs"]["enable_thinking"].as_bool(),
        Some(false),
        "{req}"
    );
    assert!(
        sse.contains(r#""reasoningEffort":"low""#),
        "admin default cap applies: {sse}"
    );
    assert!(
        sse.contains(r#""thinkingCap":512"#),
        "low thinking cap applies: {sse}"
    );

    // 3. Plain short prompt and casual "What do you think?" -> unchanged Fast thinking-off.
    for (chat_id, msg) in [
        ("qa-3635-3", "Say hello"),
        ("qa-3635-4", "What do you think?"),
    ] {
        f.engine.chat_requests.lock().unwrap().clear();
        let body_json = serde_json::json!({
            "projectId": "qa-3635-auto",
            "chatId": chat_id,
            "message": msg,
            "history": [],
        })
        .to_string();
        let (st, sse) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &body_json).await;
        assert_eq!(st, 200, "{msg}: {sse}");
        let req = streamed_request(&f);
        assert_eq!(req["model"].as_str(), Some("qwen-fast"), "{msg}: {req}");
        assert_eq!(
            req["chat_template_kwargs"]["enable_thinking"].as_bool(),
            Some(false),
            "{msg}: Fast must keep enable_thinking:false: {req}"
        );
        assert!(sse.contains(r#""route":"fast""#), "{msg}: {sse}");
        assert!(
            !sse.contains(r#""thinkingCap":"#),
            "{msg}: no thinkingCap when thinking off: {sse}"
        );
    }
}

/// #3635 follow-up: Fast-only workspace (no Smart role configured) keeps thinking ON for explicit
/// think requests even on a nativeThinking Qwen3.5 model, while negations (straight and curly
/// apostrophes) and brainstorming "let's think of a name" stay Fast with enable_thinking:false.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_fast_only_workspace_explicit_think_and_negations_3635() {
    let f = spawn_front(
        true,
        true,
        false,
        &[("COWORK_DECISION_URL", "http://127.0.0.1:18040")],
    )
    .await;
    *f.engine.served.lock().unwrap() = "qwen3.5-9b-fast".to_owned();
    *f.engine.extra.lock().unwrap() = Vec::new();
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"qwen3.5-9b-fast"}"#,
    )
    .unwrap();
    std::fs::write(
        f.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"qa-3635-fast-only","name":"QA 3635 Fast Only","routing":"auto","toolsMode":"manual","toolboxes":[],"files":[]}]}"#,
    )
    .unwrap();

    // 1. Explicit think (and curly apostrophe "Let’s think about this") keeps thinking ON on Fast.
    for (chat_id, msg) in [
        ("qa-3635-fo-1", "12+7, think it through"),
        ("qa-3635-fo-2", "Let\u{2019}s think about this: 12+7"),
    ] {
        f.engine.chat_requests.lock().unwrap().clear();
        let body_json = serde_json::json!({
            "projectId": "qa-3635-fast-only",
            "chatId": chat_id,
            "message": msg,
            "history": [],
        })
        .to_string();
        let (st, sse) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &body_json).await;
        assert_eq!(st, 200, "{msg}: {sse}");
        let req = streamed_request(&f);
        assert_eq!(
            req["model"].as_str(),
            Some("qwen3.5-9b-fast"),
            "{msg}: {req}"
        );
        assert_ne!(
            req["chat_template_kwargs"]["enable_thinking"].as_bool(),
            Some(false),
            "{msg}: Fast-only explicit think must keep thinking enabled: {req}"
        );
        assert!(sse.contains(r#""route":"fast""#), "{msg}: {sse}");
        assert!(
            sse.contains(r#""thinkingCap":"#),
            "{msg}: thinkingCap must apply when thinking stays enabled: {sse}"
        );
    }

    // 2. Negations (straight & curly apostrophes), "without thinking", and "let's think of a name"
    // stay Fast with enable_thinking:false.
    for (chat_id, msg) in [
        ("qa-3635-fo-3", "don't think it through, just say 19"),
        ("qa-3635-fo-4", "don\u{2019}t think it through, just say 19"),
        ("qa-3635-fo-5", "no need to think hard: 12+7"),
        ("qa-3635-fo-6", "12+7 without thinking"),
        ("qa-3635-fo-7", "let\u{2019}s think of a name for a cat"),
    ] {
        f.engine.chat_requests.lock().unwrap().clear();
        let body_json = serde_json::json!({
            "projectId": "qa-3635-fast-only",
            "chatId": chat_id,
            "message": msg,
            "history": [],
        })
        .to_string();
        let (st, sse) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &body_json).await;
        assert_eq!(st, 200, "{msg}: {sse}");
        let req = streamed_request(&f);
        assert_eq!(
            req["model"].as_str(),
            Some("qwen3.5-9b-fast"),
            "{msg}: {req}"
        );
        assert_eq!(
            req["chat_template_kwargs"]["enable_thinking"].as_bool(),
            Some(false),
            "{msg}: negated/brainstorming prompt must stay Fast thinking-off: {req}"
        );
        assert!(sse.contains(r#""route":"fast""#), "{msg}: {sse}");
        assert!(
            !sse.contains(r#""thinkingCap":"#),
            "{msg}: no thinkingCap when thinking off: {sse}"
        );
    }
}

/// #4031: regular chat system prompt derives its tool manifest from the actual bound tools and
/// states plainly when no code-execution tool is bound; a short coding reply keeps full thinkingCap.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regular_chat_grounding_manifest_derived_from_bound_tools_4031() {
    let f = spawn_front(
        true,
        true,
        true,
        &[("COWORK_DECISION_URL", "http://127.0.0.1:18040")],
    )
    .await;
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"chatId":"qa-4031-regular","message":"Write a 10-line Python function parse_semver(s) returning (major, minor, patch) or raising ValueError, plus 3 assert tests. Can you execute Python right now to run those asserts, or only write code?","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    let req = streamed_request(&f);
    let sys = req["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"].as_str() == Some("system"))
        .filter_map(|m| m["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        sys.contains("Tools bound for this turn:"),
        "system prompt must list exact bound tools: {sys}"
    );
    assert!(
        sys.contains("get_current_time"),
        "regular chat core tool must appear in manifest: {sys}"
    );
    assert!(
        sys.contains(chat_prepare::identity::NO_CODE_EXEC_LINE),
        "must state plainly no code-execution tool is bound: {sys}"
    );
    assert!(
        sse.contains(r#""thinkingCap":2048"#),
        "short coding prompt at default effort must get full 2048 thinkingCap: {sse}"
    );
    assert!(
        !sse.contains("Thinking reached its budget"),
        "short reply must not trigger thinking-budget exhaustion: {sse}"
    );
}

/// #3546: native QA chat title saves (both server-created project chats with "New task" and
/// free chats with derived titles) must land on disk BEFORE the `POST /api/chat` stream ends,
/// with zero post-stream polling required.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qa_chat_titles_persist_before_stream_close_3546() {
    let f = spawn_front(true, true, true, &[("NOEVIA_RUST_CHAT_SAVES", "1")]).await;
    // Warm-up so the loaded model is adopted.
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"message":"QA warm up","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");

    // 1. Server-created project chat (starts as "New task") — title must be on disk at stream EOF.
    std::fs::write(
        f.user_dir.join("projects.json"),
        r#"{"projects":[{"id":"p-3546","name":"QA 3546","instructions":"","chats":[{"id":"qa-pre","title":"New task","updatedAt":1,"preview":""}]}]}"#,
    )
    .unwrap();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"p-3546","message":"QA 3546 new project chat prompt","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""type":"title""#), "{sse}");
    let projects_now =
        js_json::wtf16::parse(&std::fs::read_to_string(f.user_dir.join("projects.json")).unwrap())
            .unwrap();
    let js_json::JValue::Arr(projs) = projects_now.get("projects") else {
        panic!("projects");
    };
    let js_json::JValue::Arr(p_chats) = projs[0].get("chats") else {
        panic!("chats");
    };
    assert_eq!(
        p_chats[0].get("title").as_str(),
        Some("QA Synthetic Title"),
        "server-created project chat must already be titled at stream EOF without polling"
    );

    // 2. Pre-created project chat carrying "New task" placeholder — replaced by stream EOF.
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"p-3546","chatId":"qa-pre","message":"QA 3546 pre-created project chat","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""type":"title""#), "{sse}");
    let projects_now =
        js_json::wtf16::parse(&std::fs::read_to_string(f.user_dir.join("projects.json")).unwrap())
            .unwrap();
    let js_json::JValue::Arr(projs) = projects_now.get("projects") else {
        panic!("projects");
    };
    let js_json::JValue::Arr(p_chats) = projs[0].get("chats") else {
        panic!("chats");
    };
    let pre = p_chats
        .iter()
        .find(|c| c.get("id").as_str() == Some("qa-pre"))
        .expect("qa-pre present");
    assert_eq!(
        pre.get("title").as_str(),
        Some("QA Synthetic Title"),
        "pre-created New task project chat must be titled at stream EOF without polling"
    );

    // 3. Free chat starting with its derived title — replaced by stream EOF.
    let free_prompt = "QA 3546 free chat prompt";
    std::fs::write(
        f.user_dir.join(server_projects::chats::FREE_CHATS_FILE),
        format!(r#"[{{"id":"qa-free-3546","title":"{free_prompt}","updatedAt":1}}]"#),
    )
    .unwrap();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        &format!(r#"{{"chatId":"qa-free-3546","message":"{free_prompt}","history":[]}}"#),
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(sse.contains(r#""type":"title""#), "{sse}");
    let free_now = js_json::wtf16::parse(
        &std::fs::read_to_string(f.user_dir.join(server_projects::chats::FREE_CHATS_FILE)).unwrap(),
    )
    .unwrap();
    let js_json::JValue::Arr(free_list) = free_now else {
        panic!("free list");
    };
    assert_eq!(
        free_list[0].get("title").as_str(),
        Some("QA Synthetic Title"),
        "free chat must already be titled at stream EOF without polling"
    );
}

/// #4154 LOW 1: `thinking_off` inheritance from a Fast classification applies ONLY when warm
/// hysteresis absorbs a classified-Fast turn onto warm Smart/Code — never when a turn is routed
/// to Creative (directly or after hysteresis absorption), moved by `#1550` tool-move, or falls back
/// from a missing `roles.fast` to Smart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fast_thinking_off_scoped_to_warm_hysteresis_only_4154() {
    // Mock decision service: for System One route calls, return `fast`; for tool-gate calls,
    // return `get_current_time` so `#1550` tool-move fires cleanly.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let decision_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| async move {
                    let raw = req.collect().await.unwrap().to_bytes();
                    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
                    let ids: Vec<String> = body["options"]
                        .as_array()
                        .map(|xs| {
                            xs.iter()
                                .filter_map(|o| o["id"].as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    let pick = if ids.iter().any(|id| id == "fast") {
                        "fast".to_owned()
                    } else if let Some(t) = ids.iter().find(|id| *id == "get_current_time") {
                        t.clone()
                    } else {
                        ids.first().cloned().unwrap_or_else(|| "none".to_owned())
                    };
                    let rest = 0.08 / (ids.len().saturating_sub(1).max(1) as f64);
                    let mut scores = serde_json::Map::new();
                    for id in &ids {
                        let s = if id == &pick { 0.92 } else { rest };
                        scores.insert(id.clone(), serde_json::json!(s));
                    }
                    let reply = serde_json::json!({
                        "selected": pick,
                        "scores": scores,
                    })
                    .to_string();
                    Ok::<_, std::io::Error>(json_res(200, reply))
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let decision_url = format!("http://{decision_addr}");
    let f = spawn_front(
        true,
        true,
        false,
        &[
            ("NOEVIA_FEATURE_SYSTEM_ONE_ROUTING", "1"),
            ("NOEVIA_FEATURE_TOOL_GATE", "1"),
            ("COWORK_DECISION_URL", decision_url.as_str()),
        ],
    )
    .await;
    let reject_tools = "{{ raise_exception('Conversation roles must alternate') }}";
    f.engine
        .chat_templates
        .lock()
        .unwrap()
        .insert("qwen-fast-4154-nt".to_owned(), reject_tools.to_owned());
    std::fs::write(
        f.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[
          {"id":"qa-4154-auto","name":"QA 4154 Auto","routing":"auto","toolsMode":"manual","toolboxes":[],"files":[]},
          {"id":"qa-4154-tools","name":"QA 4154 Tools","routing":"auto","toolsMode":"auto","toolboxes":[],"files":[]}
        ]}"#,
    )
    .unwrap();

    // 1. Classified Fast -> Creative route (direct): thinking stays ON.
    *f.engine.served.lock().unwrap() = "qwen-creative-4154".to_owned();
    *f.engine.extra.lock().unwrap() = vec![
        "qwen-fast-4154-a".to_owned(),
        "qwen-smart-4154-a".to_owned(),
    ];
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"qwen-fast-4154-a","smart":"qwen-smart-4154-a","creative":"qwen-creative-4154"}"#,
    )
    .unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-4154-auto","chatId":"qa-4154-c1","message":"write a short poem","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(!node_turned(&f), "Creative turn must stay native");
    assert_eq!(
        streamed_request(&f)["model"].as_str(),
        Some("qwen-creative-4154")
    );
    assert!(
        sse.contains(r#""thinkingCap":"#),
        "Fast -> Creative route must keep thinking ON (no thinking_off): {sse}"
    );
    assert_ne!(
        streamed_request(&f)["chat_template_kwargs"]["enable_thinking"].as_bool(),
        Some(false),
        "Fast -> Creative must not send enable_thinking=false"
    );

    // 2. Classified Fast -> absorbed by hysteresis onto warm Smart -> moved to Creative:
    // creative route must clear `fast_absorbed_by_hysteresis` so thinking stays ON.
    *f.engine.served.lock().unwrap() = "qwen-smart-4154-c".to_owned();
    *f.engine.extra.lock().unwrap() = vec!["qwen-fast-4154-c".to_owned()];
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"qwen-fast-4154-c","smart":"qwen-smart-4154-c","creative":"qwen-smart-4154-c"}"#,
    )
    .unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-4154-auto","chatId":"qa-4154-c2","message":"write a short poem","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(
        !node_turned(&f),
        "absorbed -> Creative turn must stay native"
    );
    assert_eq!(
        streamed_request(&f)["model"].as_str(),
        Some("qwen-smart-4154-c")
    );
    assert!(
        sse.contains(r#""thinkingCap":"#),
        "Fast -> Smart (hysteresis) -> Creative must clear thinking_off: {sse}"
    );

    // 3. Classified Fast -> #1550 tool-move to Smart: thinking stays ON.
    *f.engine.served.lock().unwrap() = "qwen-fast-4154-nt".to_owned();
    *f.engine.extra.lock().unwrap() = vec!["qwen-smart-4154-t".to_owned()];
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"fast":"qwen-fast-4154-nt","smart":"qwen-smart-4154-t"}"#,
    )
    .unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-4154-tools","chatId":"qa-4154-tm","message":"what time is it right now?","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(!node_turned(&f), "tool-move turn must stay native");
    assert_eq!(
        streamed_request(&f)["model"].as_str(),
        Some("qwen-smart-4154-t"),
        "tool-move must reroute off tool-rejecting Fast onto Smart"
    );
    assert!(
        sse.contains(r#""thinkingCap":"#),
        "Fast -> tool-move Smart must keep thinking ON (no thinking_off): {sse}"
    );

    // 4. Classified Fast -> missing `roles.fast` fallback to Smart: thinking stays ON.
    *f.engine.served.lock().unwrap() = "qwen-smart-4154-fb".to_owned();
    *f.engine.extra.lock().unwrap() = Vec::new();
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        r#"{"smart":"qwen-smart-4154-fb"}"#,
    )
    .unwrap();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-4154-auto","chatId":"qa-4154-fb","message":"tell me a joke","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(
        !node_turned(&f),
        "missing-fast fallback turn must stay native"
    );
    assert_eq!(
        streamed_request(&f)["model"].as_str(),
        Some("qwen-smart-4154-fb")
    );
    assert!(
        sse.contains(r#""thinkingCap":"#),
        "missing roles.fast fallback to Smart must keep thinking ON: {sse}"
    );
}

/// #4154 LOW 2: on `contextProfile: "high"` turns where only `long_loaded` is true, ToolsGate
/// pre-warm probes the `longVariant` id (not the base id) and `apply_warm_hysteresis` checks
/// `model_allows_tools` against the `-long` id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toolsgate_prewarm_probes_long_variant_when_context_high_4154() {
    let f = spawn_front(
        true,
        true,
        false,
        &[("NOEVIA_FEATURE_SYSTEM_ONE_ROUTING", "1")],
    )
    .await;
    let base = "qwen-smart-4154-hl";
    let long = "qwen-smart-4154-hl-long";
    let fast = "qwen-fast-4154-hl";
    *f.engine.served.lock().unwrap() = long.to_owned();
    *f.engine.extra.lock().unwrap() = vec![base.to_owned(), fast.to_owned()];
    {
        let mut args = f.engine.model_args.lock().unwrap();
        args.insert(
            base.to_owned(),
            vec![
                "-m".to_owned(),
                "/models/qwen-smart-4154-hl.gguf".to_owned(),
            ],
        );
        args.insert(
            long.to_owned(),
            vec![
                "-m".to_owned(),
                "/models/qwen-smart-4154-hl.gguf".to_owned(),
            ],
        );
    }
    let reject_tools = "{{ raise_exception('Conversation roles must alternate') }}";
    f.engine
        .chat_templates
        .lock()
        .unwrap()
        .insert(long.to_owned(), reject_tools.to_owned());
    std::fs::write(
        f.user_dir.join("auto-roles.json"),
        format!(r#"{{"fast":"{fast}","smart":"{base}"}}"#),
    )
    .unwrap();
    std::fs::write(
        f.user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"qa-4154-high","name":"QA 4154 High","routing":"auto","contextProfile":"high","toolsMode":"auto","toolboxes":[],"files":[]}]}"#,
    )
    .unwrap();

    f.engine.props_queries.lock().unwrap().clear();
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"qa-4154-high","chatId":"qa-4154-high-1","message":"tell me a joke","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    assert!(!node_turned(&f), "context_high turn must stay native");

    let queries = f.engine.props_queries.lock().unwrap().clone();
    assert!(
        queries
            .iter()
            .any(|q| q.starts_with(&format!("model={long}&"))),
        "ToolsGate pre-warm must probe {long} when contextProfile=high and long_loaded=true, got: {queries:?}"
    );
    assert!(
        !queries
            .iter()
            .any(|q| q.starts_with(&format!("model={base}&"))),
        "ToolsGate pre-warm must not probe base {base} on contextProfile=high, got: {queries:?}"
    );
    assert_eq!(
        streamed_request(&f)["model"].as_str(),
        Some(fast),
        "tool-rejecting {long} must prevent warm hysteresis from absorbing the turn"
    );
}

/// #4154 LOW 3: when `/models` reports `status.value == "loading"` (with `failed: false`),
/// `engine_load` skips `POST /models/load` and polls until ready (M2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_load_skips_post_when_model_already_loading_4154() {
    let f = spawn_front(true, true, false, &[]).await;
    f.engine.load_requests.lock().unwrap().clear();
    f.engine.loading_polls.store(1, Ordering::SeqCst);

    assert!(
        chat_prepare_native::engine_load(&f.app, "good", Some("lease-loading")).await,
        "engine_load must succeed after polling loading -> loaded"
    );
    assert!(
        f.engine.load_requests.lock().unwrap().is_empty(),
        "engine_load must send zero POST /models/load calls when status.value == loading"
    );
    assert_eq!(
        f.engine.loading_polls.load(Ordering::SeqCst),
        0,
        "initial /models check must have observed the loading state"
    );
    assert_eq!(f.app.config.maint.last_loaded().as_deref(), Some("good"));
}

/// sbstndalton/noevia#3557: a project whose own manual chat model is gone, failed to load, or has a
/// missing file falls back to Auto with a `{role:"chat", was, now, why}` note in both
/// `meta.fallbacks` and `routingDecision.fallbacks`, while non-chat models keep their 409 refusal
/// and the flag-off path stays unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_manual_model_gone_failed_or_missing_file_falls_back_to_auto_with_note() {
    let (loader, _hits) = mock_loader(&["good", "alt", "broken"], 0).await;
    let url = format!("http://{loader}");
    let on = spawn_front(
        true,
        true,
        true,
        &[PER_CHAT_FLAG, ("MODEL_LOADER_URL", url.as_str())],
    )
    .await;
    {
        let mut presets = on.engine.presets.lock().unwrap();
        presets.push("alt".to_owned());
        presets.push("broken".to_owned());
        presets.push("broken-no-file".to_owned());
        let mut failed = on.engine.failed.lock().unwrap();
        failed.push("broken".to_owned());
        failed.push("broken-no-file".to_owned());
    }
    std::fs::write(
        on.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    prime_scan_cache(&on, &["good", "alt", "broken"]);

    let write_projects = |dir: &std::path::Path, routing: &str, model: &str| {
        std::fs::write(
            dir.join(server_projects::store::PROJECTS_FILE),
            serde_json::json!({
                "projects": [{
                    "id": "pm",
                    "name": "PM",
                    "routing": routing,
                    "model": model,
                    "files": []
                }]
            })
            .to_string(),
        )
        .unwrap();
    };

    for (model, why) in [
        ("broken", "load_failed"),
        ("broken-no-file", "model_gone"),
        ("vanished", "model_gone"),
    ] {
        write_projects(&on.user_dir, "manual", model);
        let (st, sse) = per_chat_turn(&on, Some("pm"), "").await;
        assert_eq!(st, 200, "{model}: {sse}");
        let m = meta_of(&sse);
        assert!(is_auto(&m), "{model}: {sse}");
        assert_eq!(m["model"], "good", "{model}: {sse}");
        let note = serde_json::json!({"role":"chat","was":model,"now":"good","why":why});
        assert_eq!(m["fallbacks"][0], note, "{model}: {sse}");
        assert_eq!(m["routingDecision"]["fallbacks"][0], note, "{model}: {sse}");
        assert_eq!(streamed_model(&on), "good", "{model}");
    }

    // Healthy project manual model: stays manual with no fallback note.
    write_projects(&on.user_dir, "manual", "alt");
    let (st, sse) = per_chat_turn(&on, Some("pm"), "").await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert_eq!(m["model"], "alt", "{sse}");
    assert!(m.get("fallbacks").is_none(), "{sse}");

    // Project on routing=auto with a stale model field: Auto answers with no fallback note.
    write_projects(&on.user_dir, "auto", "vanished");
    let (st, sse) = per_chat_turn(&on, Some("pm"), "").await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert!(is_auto(&m), "{sse}");
    assert_eq!(m["model"], "good", "{sse}");
    assert!(m.get("fallbacks").is_none(), "{sse}");

    // Non-chat embedding model on project: still refused with 409 chat_model_not_chat.
    write_projects(&on.user_dir, "manual", "nomic-embed-text");
    let (st, body) = per_chat_turn(&on, Some("pm"), "").await;
    assert_eq!(st, 409, "{body}");
    assert!(body.contains(r#""code":"chat_model_not_chat""#), "{body}");
    assert!(on.engine.chat_requests.lock().unwrap().is_empty());

    // Auto roles pointing at the same failed model: fall_back_stale_roles substitutes the served
    // model `good`, and the chat fallback note leads the list (`why: "load_failed"`).
    std::fs::write(
        on.user_dir.join("auto-roles.json"),
        r#"{"fast":"broken","smart":"broken"}"#,
    )
    .unwrap();
    write_projects(&on.user_dir, "manual", "broken");
    let (st, sse) = per_chat_turn(&on, Some("pm"), "").await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert_eq!(m["model"], "good", "{sse}");
    let expected_chat =
        serde_json::json!({"role":"chat","was":"broken","now":"good","why":"load_failed"});
    assert_eq!(m["fallbacks"][0], expected_chat, "{sse}");
    assert_eq!(m["routingDecision"]["fallbacks"][0], expected_chat, "{sse}");

    // Auto not set up: the loaded model answers (never the project's broken model), with a note.
    std::fs::remove_file(on.user_dir.join("auto-roles.json")).unwrap();
    write_projects(&on.user_dir, "manual", "vanished");
    let (st, sse) = per_chat_turn(&on, Some("pm"), "").await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert_eq!(m["model"], "good", "{sse}");
    assert_eq!(
        m["fallbacks"][0],
        serde_json::json!({"role":"chat","was":"vanished","now":"good","why":"model_gone"}),
        "{sse}"
    );

    // N3: when Auto is unset and the loaded model equals the failed project model (`was == model`),
    // the `was != model` filter omits a self-referential `{role:"chat", was:"broken", now:"broken"}` note.
    if let Some(prev) = on.app.config.maint.last_loaded() {
        on.app.config.maint.clear_last_loaded(&prev);
    }
    assert!(on.app.config.maint.adopt_last_loaded("broken"));
    write_projects(&on.user_dir, "manual", "broken");
    let (st, sse) = per_chat_turn(&on, Some("pm"), "").await;
    assert_eq!(st, 200, "{sse}");
    let m = meta_of(&sse);
    assert_eq!(m["model"], "broken", "{sse}");
    assert!(m.get("fallbacks").is_none(), "{sse}");
    assert!(
        m.get("routingDecision")
            .and_then(|d| d.get("fallbacks"))
            .is_none(),
        "{sse}"
    );

    // Flag OFF: unchanged — meta.model stays the broken model with no fallback note.
    let (loader_off, _hits_off) = mock_loader(&["good", "broken"], 0).await;
    let url_off = format!("http://{loader_off}");
    let off = spawn_front(true, true, true, &[("MODEL_LOADER_URL", url_off.as_str())]).await;
    {
        let mut presets = off.engine.presets.lock().unwrap();
        presets.push("broken".to_owned());
        presets.push("broken-no-file".to_owned());
        let mut failed = off.engine.failed.lock().unwrap();
        failed.push("broken".to_owned());
        failed.push("broken-no-file".to_owned());
    }
    std::fs::write(
        off.user_dir.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    prime_scan_cache(&off, &["good", "broken"]);
    for model in ["broken", "broken-no-file", "vanished"] {
        write_projects(&off.user_dir, "manual", model);
        let (st, sse) = per_chat_turn(&off, Some("pm"), "").await;
        assert_eq!(st, 200, "off {model}: {sse}");
        let m = meta_of(&sse);
        assert_eq!(m["model"], model, "off {model}: {sse}");
        assert!(m.get("fallbacks").is_none(), "off {model}: {sse}");
    }
}

/// sbstndalton/noevia#3560 F3: `served_catalogue_and_loaded` never picks or adopts a row flagged
/// `system: true` by `models.roles.json` (neither `system-routing` nor legacy `laya`), while an
/// unassigned model with a former routing name remains chat-capable and adoptable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn served_catalogue_and_loaded_never_picks_or_adopts_a_system_role_row() {
    let cfg_dir = tempfile::tempdir().unwrap();
    let ini = cfg_dir.path().join("models.ini");
    std::fs::write(&ini, "version = 1\n").unwrap();
    std::fs::write(
        cfg_dir.path().join("models.roles.json"),
        r#"{"syn-sys":"system-routing","syn-legacy":"laya"}"#,
    )
    .unwrap();
    let ini_str = ini.display().to_string();
    let f = spawn_front(true, true, true, &[("LLAMACPP_PRESET_PATH", &ini_str)]).await;
    // Sub-case A: only system-role rows are loaded -> first_loaded is None and nothing is adopted.
    *f.engine.served.lock().unwrap() = "syn-sys".to_owned();
    *f.engine.extra.lock().unwrap() = vec!["syn-legacy".to_owned()];
    *f.engine.load_requests.lock().unwrap() = vec!["syn-legacy".to_owned()];
    let cat = chat_prepare_native::served_catalogue_and_loaded(&f.app)
        .await
        .expect("catalogue");
    assert_eq!(
        cat.first_loaded, None,
        "system rows must not be first_loaded"
    );
    assert_eq!(
        f.app.config.maint.last_loaded(),
        None,
        "system rows must not be adopted"
    );
    for id in ["syn-sys", "syn-legacy"] {
        let row = cat.rows.iter().find(|r| r.name == id).expect(id);
        assert!(!row.chat_capable, "{id} must not be chat_capable");
    }

    // Sub-case B: an unassigned model loaded after the system rows IS picked and adopted.
    f.engine
        .extra
        .lock()
        .unwrap()
        .push("laya_unassigned".to_owned());
    f.engine
        .load_requests
        .lock()
        .unwrap()
        .push("laya_unassigned".to_owned());
    let cat = chat_prepare_native::served_catalogue_and_loaded(&f.app)
        .await
        .expect("catalogue");
    assert_eq!(cat.first_loaded.as_deref(), Some("laya_unassigned"));
    assert_eq!(
        f.app.config.maint.last_loaded().as_deref(),
        Some("laya_unassigned")
    );
    let plain = cat
        .rows
        .iter()
        .find(|r| r.name == "laya_unassigned")
        .expect("laya_unassigned");
    assert!(plain.chat_capable);
}

#[test]
fn stable_prefix_flags_drive_chat_prepare_native() {
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "stable_prefix_flags_prepare_inner",
            "--ignored",
            "--nocapture",
        ])
        .env("NOEVIA_STABLE_SYSTEM_PREFIX", "1")
        .env("NOEVIA_STABLE_TOOL_SCHEMA", "1")
        .env("KIWIX_URL", "http://127.0.0.1:9999")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "inner failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by stable_prefix_flags_drive_chat_prepare_native with env flags enabled"]
async fn stable_prefix_flags_prepare_inner() {
    let f = spawn_front(
        true,
        true,
        true,
        &[("NOEVIA_FRONT_ONLY", "1"), ("NOEVIA_FEATURE_KIWIX", "1")],
    )
    .await;
    noevia_server::chat_facts_native::latch_start_values(&f.app);
    let projects = serde_json::json!({
        "projects": [{
            "id": "proj-sp",
            "name": "QA Stable Prefix",
            "routing": "manual",
            "model": "good",
            "toolsMode": "manual",
            "toolboxes": ["core", "offline-wikipedia"],
            "files": [{
                "id": "f1",
                "name": "notes.txt",
                "attachment": { "state": "stored" }
            }]
        }]
    });
    std::fs::write(
        f.user_dir.join("projects.json"),
        serde_json::to_string(&projects).unwrap(),
    )
    .unwrap();

    let (st, sse) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"proj-sp","chatId":"qa-sp-1","message":"QA hello","history":[]}"#,
    )
    .await;
    assert_eq!(st, 200, "{sse}");
    let reqs = f.engine.chat_requests.lock().unwrap();
    assert!(!reqs.is_empty(), "expected engine request");
    let sys_text = all_system_text(&reqs);
    let user_text = last_user_text(&reqs);
    assert!(
        !sys_text.contains("stored only"),
        "stored-only dynamic block leaked into system: {sys_text:?}"
    );
    assert!(
        user_text.contains(chat_prepare::prompt_prefix::DYNAMIC_CONTEXT_LEAD),
        "missing dynamic context lead in user message: {user_text:?}"
    );
    assert!(
        user_text.contains("stored only"),
        "missing stored-only block in user message: {user_text:?}"
    );
    // `offline-wikipedia` defines wikipedia_search before wikipedia_read in builtin-toolboxes.json,
    // so only chat_prepare_native's stabilize_tools puts wikipedia_read first in runtimeIdentity.
    assert!(
        sys_text.contains(
            "Tools bound for this turn: get_current_time, read_project_file, wikipedia_read, wikipedia_search."
        ),
        "runtimeIdentity bound tools not stabilized: {sys_text:?}"
    );
    let tools = reqs[0]["tools"].as_array().unwrap();
    let tool_names: Vec<&str> = tools
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tool_names,
        vec![
            "get_current_time",
            "read_project_file",
            "wikipedia_read",
            "wikipedia_search"
        ]
    );
}

#[test]
fn stable_prefix_flags_deep_multimodal_and_deep_tools_never_abort() {
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "stable_prefix_flags_deep_payloads_inner",
            "--ignored",
            "--nocapture",
        ])
        .env("NOEVIA_STABLE_SYSTEM_PREFIX", "1")
        .env("NOEVIA_STABLE_TOOL_SCHEMA", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "inner failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by stable_prefix_flags_deep_multimodal_and_deep_tools_never_abort"]
async fn stable_prefix_flags_deep_payloads_inner() {
    let f = spawn_front(true, true, true, &[("NOEVIA_FRONT_ONLY", "1")]).await;
    noevia_server::chat_facts_native::latch_start_values(&f.app);

    let make_nested_json = |depth: usize| -> String {
        let mut s = String::with_capacity(depth * 7 + 4);
        for _ in 0..depth {
            s.push_str(r#"{"x":"#);
        }
        s.push('1');
        for _ in 0..depth {
            s.push('}');
        }
        s
    };

    for depth in [120usize, 150] {
        let nested = make_nested_json(depth);
        let body = format!(
            r#"{{"chatId":"qa-deep-{depth}","message":"hello","history":[{{"role":"user","content":[{{"type":"text","text":"prior"}},{{"type":"meta","data":{nested}}}]}}],"tools":[{{"type":"function","function":{{"name":"t","parameters":{nested}}}}}]}}"#
        );
        let (st, resp) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &body).await;
        if depth <= 120 {
            assert_eq!(st, 200, "depth {depth} should succeed cleanly: {resp}");
        } else {
            // `wtf16::parse` rejects nesting > 128 (`deferred reason=body-json`); with no live
            // Node front behind the stub, the server replies 502 (or 200/400/413) — never aborts.
            assert!(
                matches!(st, 200 | 400 | 413 | 502),
                "unexpected status {st} for depth {depth}: {resp}"
            );
        }
    }
}

#[test]
fn stable_prefix_flags_wide_body_and_project_trip_gate() {
    // Kills G24 and tests L3-r3 joint gating of `body`, `tools`, `project_for_prep`, `code_tasks`.
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "stable_prefix_flags_wide_gate_inner",
            "--ignored",
            "--nocapture",
        ])
        .env("NOEVIA_STABLE_SYSTEM_PREFIX", "1")
        .env("NOEVIA_STABLE_TOOL_SCHEMA", "1")
        .env("KIWIX_URL", "http://127.0.0.1:9999")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "inner failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by stable_prefix_flags_wide_body_and_project_trip_gate"]
async fn stable_prefix_flags_wide_gate_inner() {
    let f = spawn_front(
        true,
        true,
        true,
        &[("NOEVIA_FRONT_ONLY", "1"), ("NOEVIA_FEATURE_KIWIX", "1")],
    )
    .await;
    noevia_server::chat_facts_native::latch_start_values(&f.app);
    let projects = serde_json::json!({
        "projects": [
            {
                "id": "proj-sp-normal",
                "name": "QA Normal",
                "routing": "manual",
                "model": "good",
                "toolsMode": "manual",
                "toolboxes": ["core", "offline-wikipedia"],
                "files": [{
                    "id": "f1",
                    "name": "notes.txt",
                    "attachment": { "state": "stored" }
                }]
            },
            {
                "id": "proj-sp-wide",
                "name": "QA Wide",
                "routing": "manual",
                "model": "good",
                "toolsMode": "manual",
                "toolboxes": ["core", "offline-wikipedia"],
                "pad": vec![0u8; 1_000_005],
                "files": [{
                    "id": "f1",
                    "name": "notes.txt",
                    "attachment": { "state": "stored" }
                }]
            }
        ]
    });
    std::fs::write(
        f.user_dir.join("projects.json"),
        serde_json::to_string(&projects).unwrap(),
    )
    .unwrap();

    // Case 1 (G24): shallow >1,000,000-node HTTP body must trip `chat_prepare_native`'s gate
    // so BOTH flags fall back to OFF (stored-only stays in system, tools remain unsorted).
    let mut pad = String::with_capacity(2_000_020);
    pad.push('0');
    for _ in 0..1_000_004 {
        pad.push_str(",0");
    }
    let wide_body = format!(
        r#"{{"projectId":"proj-sp-normal","chatId":"qa-wide-body","message":"QA hello","history":[],"pad":[{pad}]}}"#
    );
    let (st1, sse1) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &wide_body).await;
    assert_eq!(st1, 200, "wide body should succeed with flags-OFF: {sse1}");
    {
        let reqs = f.engine.chat_requests.lock().unwrap();
        assert!(!reqs.is_empty(), "expected engine request for wide body");
        let sys_text = all_system_text(std::slice::from_ref(&reqs[0]));
        let user_text = last_user_text(std::slice::from_ref(&reqs[0]));
        assert!(
            sys_text.contains("stored only"),
            "G24: wide body must keep stored-only in system: {sys_text:?}"
        );
        assert!(
            !user_text.contains(chat_prepare::prompt_prefix::DYNAMIC_CONTEXT_LEAD),
            "G24: wide body must not move dynamic context to user: {user_text:?}"
        );
        let tool_names: Vec<&str> = reqs[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        let ws = tool_names
            .iter()
            .position(|n| *n == "wikipedia_search")
            .unwrap();
        let wr = tool_names
            .iter()
            .position(|n| *n == "wikipedia_read")
            .unwrap();
        assert!(
            ws < wr,
            "G24: wide body must not sort tools (expected wikipedia_search before wikipedia_read): {tool_names:?}"
        );
    }

    // Case 2 (L3-r3): shallow >1,000,000-node stored project must trip the joint gate so BOTH
    // `stable_system_prefix` AND `stable_tool_schema` fall back to OFF together.
    f.engine.chat_requests.lock().unwrap().clear();
    let (st2, sse2) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"proj-sp-wide","chatId":"qa-wide-proj","message":"QA hello","history":[]}"#,
    )
    .await;
    assert_eq!(
        st2, 200,
        "wide project should succeed with flags-OFF: {sse2}"
    );
    {
        let reqs = f.engine.chat_requests.lock().unwrap();
        assert!(!reqs.is_empty(), "expected engine request for wide project");
        let req2 = std::slice::from_ref(&reqs[0]);
        let sys_text = all_system_text(req2);
        let user_text = last_user_text(req2);
        assert!(
            sys_text.contains("stored only"),
            "L3-r3: wide stored project must keep stored-only in system"
        );
        assert!(
            !user_text.contains(chat_prepare::prompt_prefix::DYNAMIC_CONTEXT_LEAD),
            "L3-r3: wide stored project must not move dynamic context to user"
        );
        let tool_names: Vec<&str> = reqs[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        let ws = tool_names
            .iter()
            .position(|n| *n == "wikipedia_search")
            .unwrap();
        let wr = tool_names
            .iter()
            .position(|n| *n == "wikipedia_read")
            .unwrap();
        assert!(
            ws < wr,
            "L3-r3: wide stored project must not sort tools: {tool_names:?}"
        );
    }
}

fn wrap_single_array(leaf: &str, depth: usize) -> String {
    let mut s = String::with_capacity(depth * 2 + leaf.len());
    for _ in 0..depth {
        s.push('[');
    }
    s.push_str(leaf);
    for _ in 0..depth {
        s.push(']');
    }
    s
}

#[test]
fn stable_prefix_flags_account_memory_boundary_no_split_brain() {
    // Issue #4434 (PR #4427 L3-r4): account::read and memory::read must participate in the
    // single joint request_within_bounds gate in chat_prepare_native so they cannot trigger
    // a split-brain where prepare_with_options trips stable_system_prefix OFF while
    // chat_prepare_native keeps stable_tool_schema ON (and omits stablePrefixGatedOff).
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "stable_prefix_flags_account_memory_boundary_inner",
            "--ignored",
            "--nocapture",
        ])
        .env("NOEVIA_STABLE_SYSTEM_PREFIX", "1")
        .env("NOEVIA_STABLE_TOOL_SCHEMA", "1")
        .env("KIWIX_URL", "http://127.0.0.1:9999")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "inner failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by stable_prefix_flags_account_memory_boundary_no_split_brain"]
async fn stable_prefix_flags_account_memory_boundary_inner() {
    use chat_prepare::prompt_prefix::{
        check_value_bounds, request_within_bounds, request_within_bounds_refs, MAX_CANONICAL_DEPTH,
        MAX_REQUEST_NODES,
    };

    let f = spawn_front(
        true,
        true,
        true,
        &[("NOEVIA_FRONT_ONLY", "1"), ("NOEVIA_FEATURE_KIWIX", "1")],
    )
    .await;
    noevia_server::chat_facts_native::latch_start_values(&f.app);

    // Build account-instructions.json using nested single-element arrays accepted by wtf16::parse
    // (account::read clones them verbatim via has_own/to_js_string), plus 50 memories in
    // account-memory.json (54 nodes). Together they exceed ~600 nodes — far larger than the
    // body wrapper + offline-wikipedia tool schemas.
    let style_nested = wrap_single_array(r#""concise""#, 120);
    let len_nested = wrap_single_array(r#""short""#, 120);
    let tone_nested = wrap_single_array(r#""casual""#, 120);
    let fmt_nested = wrap_single_array(r#""minimal""#, 120);
    let emoji_nested = wrap_single_array(r#""none""#, 120);
    let instr_raw = format!(
        r#"{{"text":"be helpful","style":{style_nested},"advanced":{{"length":{len_nested},"tone":{tone_nested},"formatting":{fmt_nested},"emoji":{emoji_nested}}},"language":"English","updatedAt":1}}"#
    );
    let mem_items: Vec<String> = (0..50).map(|i| format!(r#""memory {i}""#)).collect();
    let mem_raw = format!(
        r#"{{"memories":[{}],"useProjectMemories":true,"updatedAt":1}}"#,
        mem_items.join(",")
    );
    let parsed_instr = chat_prepare::account::read(Some(instr_raw.as_bytes()));
    let parsed_mem = chat_prepare::memory::read(Some(mem_raw.as_bytes()));
    let instr_nodes =
        check_value_bounds(&parsed_instr, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    let mem_nodes =
        check_value_bounds(&parsed_mem, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    eprintln!("PROBE instr_nodes={instr_nodes} mem_nodes={mem_nodes}");

    // First send a tiny probe request on proj-probe to measure exact wire tools node count.
    let probe_proj = serde_json::json!({
        "projects": [{
            "id": "proj-probe",
            "name": "QA Probe",
            "routing": "manual",
            "model": "good",
            "toolsMode": "manual",
            "toolboxes": ["core", "offline-wikipedia"],
            "files": [{
                "id": "f1",
                "name": "notes.txt",
                "attachment": { "state": "stored" }
            }]
        }]
    });
    std::fs::write(
        f.user_dir.join("projects.json"),
        serde_json::to_string(&probe_proj).unwrap(),
    )
    .unwrap();
    let req_body_str = r#"{"projectId":"proj-sp-acct-mem","chatId":"qa-acct-mem","message":"QA hello","history":[]}"#;
    let body_jv = js_json::wtf16::parse(req_body_str).unwrap();
    let body_nodes = check_value_bounds(&body_jv, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    let history_jv = js_json::wtf16::parse("[]").unwrap();

    let (st_probe, sse_probe) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"proj-probe","chatId":"qa-probe","message":"QA hello","history":[]}"#,
    )
    .await;
    assert_eq!(st_probe, 200, "probe failed: {sse_probe}");
    let tools_jv: Vec<js_json::JValue> = {
        let reqs = f.engine.chat_requests.lock().unwrap();
        let tools_json = serde_json::to_string(&reqs[0]["tools"]).unwrap();
        match js_json::wtf16::parse(&tools_json).unwrap() {
            js_json::JValue::Arr(a) => a,
            other => panic!("expected tools array, got {other:?}"),
        }
    };
    let tools_nodes: usize = tools_jv
        .iter()
        .map(|t| check_value_bounds(t, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap())
        .sum();
    eprintln!("PROBE body_nodes={body_nodes} tools_nodes={tools_nodes}");

    // Now construct proj-sp-acct-mem with pad sized so:
    //   body + tools + project <= MAX_REQUEST_NODES (passes old gate)
    //   instr + mem + history + project > MAX_REQUEST_NODES (trips prepare_with_options)
    let base_proj_json = serde_json::json!({
        "id": "proj-sp-acct-mem",
        "name": "QA Acct Mem",
        "routing": "manual",
        "model": "good",
        "toolsMode": "manual",
        "toolboxes": ["core", "offline-wikipedia"],
        "pad": [],
        "files": [{
            "id": "f1",
            "name": "notes.txt",
            "attachment": { "state": "stored" }
        }]
    });
    let base_proj_jv =
        js_json::wtf16::parse(&serde_json::to_string(&base_proj_json).unwrap()).unwrap();
    let base_proj_nodes =
        check_value_bounds(&base_proj_jv, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    let pre_total = body_nodes + tools_nodes + base_proj_nodes;
    let margin = 10usize;
    assert!(
        instr_nodes + mem_nodes > body_nodes + tools_nodes + margin,
        "test setup invalid: instr+mem ({}) must exceed body+tools+margin ({})",
        instr_nodes + mem_nodes,
        body_nodes + tools_nodes + margin
    );
    let pad_len = MAX_REQUEST_NODES - pre_total - margin;
    eprintln!("PROBE base_proj_nodes={base_proj_nodes} pre_total={pre_total} pad_len={pad_len}");

    let target_proj_json = serde_json::json!({
        "projects": [{
            "id": "proj-sp-acct-mem",
            "name": "QA Acct Mem",
            "routing": "manual",
            "model": "good",
            "toolsMode": "manual",
            "toolboxes": ["core", "offline-wikipedia"],
            "pad": vec![0u8; pad_len],
            "files": [{
                "id": "f1",
                "name": "notes.txt",
                "attachment": { "state": "stored" }
            }]
        }]
    });
    let target_proj_jv =
        js_json::wtf16::parse(&serde_json::to_string(&target_proj_json["projects"][0]).unwrap())
            .unwrap();
    assert!(
        request_within_bounds(&[
            std::slice::from_ref(&body_jv),
            tools_jv.as_slice(),
            std::slice::from_ref(&target_proj_jv),
            &[],
        ]),
        "without instructions+mem, old gate should pass"
    );
    assert!(
        !request_within_bounds(&[
            std::slice::from_ref(&body_jv),
            tools_jv.as_slice(),
            std::slice::from_ref(&target_proj_jv),
            &[],
            std::slice::from_ref(&parsed_instr),
            std::slice::from_ref(&parsed_mem),
        ]),
        "with instructions+mem, joint gate must trip"
    );
    assert!(
        !request_within_bounds_refs(&[&parsed_instr, &parsed_mem, &history_jv, &target_proj_jv]),
        "prepare_with_options must trip"
    );

    std::fs::write(f.user_dir.join("account-instructions.json"), instr_raw).unwrap();
    std::fs::write(f.user_dir.join("account-memory.json"), mem_raw).unwrap();
    std::fs::write(
        f.user_dir.join("projects.json"),
        serde_json::to_string(&target_proj_json).unwrap(),
    )
    .unwrap();

    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), req_body_str).await;
    assert_eq!(st, 200, "boundary turn should succeed cleanly: {sse}");
    let reqs = f.engine.chat_requests.lock().unwrap();
    assert!(!reqs.is_empty(), "expected engine request");
    let sys_text = all_system_text(std::slice::from_ref(&reqs[0]));
    let user_text = last_user_text(std::slice::from_ref(&reqs[0]));
    let tool_names: Vec<&str> = reqs[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    let ws = tool_names
        .iter()
        .position(|n| *n == "wikipedia_search")
        .unwrap();
    let wr = tool_names
        .iter()
        .position(|n| *n == "wikipedia_read")
        .unwrap();
    eprintln!(
        "RESULT stored_in_sys={} dyn_in_user={} ws={} wr={}",
        sys_text.contains("stored only"),
        user_text.contains(chat_prepare::prompt_prefix::DYNAMIC_CONTEXT_LEAD),
        ws,
        wr
    );
    assert!(
        sys_text.contains("stored only"),
        "expected stored-only in system (flags-OFF)"
    );
    assert!(
        !user_text.contains(chat_prepare::prompt_prefix::DYNAMIC_CONTEXT_LEAD),
        "expected no dynamic context in user (flags-OFF)"
    );
    assert!(
        ws < wr,
        "split-brain detected! prepare_with_options tripped stable_system_prefix OFF          but chat_prepare_native kept stable_tool_schema ON (sorted tools: {tool_names:?})"
    );
}

#[test]
fn stable_prefix_flags_account_only_and_memory_only_boundaries() {
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "stable_prefix_flags_account_only_and_memory_only_inner",
            "--ignored",
            "--nocapture",
        ])
        .env("NOEVIA_STABLE_SYSTEM_PREFIX", "1")
        .env("NOEVIA_STABLE_TOOL_SCHEMA", "1")
        .env("KIWIX_URL", "http://127.0.0.1:9999")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "inner failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by stable_prefix_flags_account_only_and_memory_only_boundaries"]
async fn stable_prefix_flags_account_only_and_memory_only_inner() {
    use chat_prepare::prompt_prefix::{
        check_value_bounds, request_within_bounds, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES,
    };

    let f = spawn_front(
        true,
        true,
        true,
        &[("NOEVIA_FRONT_ONLY", "1"), ("NOEVIA_FEATURE_KIWIX", "1")],
    )
    .await;
    noevia_server::chat_facts_native::latch_start_values(&f.app);

    let probe_proj = serde_json::json!({
        "projects": [{
            "id": "proj-probe",
            "name": "QA Probe",
            "routing": "manual",
            "model": "good",
            "toolsMode": "manual",
            "toolboxes": ["core", "offline-wikipedia"],
            "files": [{
                "id": "f1",
                "name": "notes.txt",
                "attachment": { "state": "stored" }
            }]
        }]
    });
    std::fs::write(
        f.user_dir.join("projects.json"),
        serde_json::to_string(&probe_proj).unwrap(),
    )
    .unwrap();
    let (st_probe, sse_probe) = post_chat(
        f.addr,
        Some(&f.jar),
        Some(&f.csrf),
        r#"{"projectId":"proj-probe","chatId":"qa-probe","message":"QA hello","history":[]}"#,
    )
    .await;
    assert_eq!(st_probe, 200, "probe failed: {sse_probe}");
    let tools_jv: Vec<js_json::JValue> = {
        let reqs = f.engine.chat_requests.lock().unwrap();
        let tools_json = serde_json::to_string(&reqs[0]["tools"]).unwrap();
        match js_json::wtf16::parse(&tools_json).unwrap() {
            js_json::JValue::Arr(a) => a,
            other => panic!("expected tools array, got {other:?}"),
        }
    };
    let tools_nodes: usize = tools_jv
        .iter()
        .map(|t| check_value_bounds(t, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap())
        .sum();

    let run_case = |chat_id: &str, pad_len: usize, instr_raw: &str, mem_raw: &str| {
        let body_str = format!(
            r#"{{"projectId":"proj-b","chatId":"{chat_id}","message":"QA hello","history":[]}}"#
        );
        let proj_json = serde_json::json!({
            "projects": [{
                "id": "proj-b",
                "name": "QA B",
                "routing": "manual",
                "model": "good",
                "toolsMode": "manual",
                "toolboxes": ["core", "offline-wikipedia"],
                "pad": vec![0u8; pad_len],
                "files": [{
                    "id": "f1",
                    "name": "notes.txt",
                    "attachment": { "state": "stored" }
                }]
            }]
        });
        std::fs::write(f.user_dir.join("account-instructions.json"), instr_raw).unwrap();
        std::fs::write(f.user_dir.join("account-memory.json"), mem_raw).unwrap();
        std::fs::write(
            f.user_dir.join("projects.json"),
            serde_json::to_string(&proj_json).unwrap(),
        )
        .unwrap();
        (body_str, proj_json)
    };

    let base_body =
        r#"{"projectId":"proj-b","chatId":"qa-b-01","message":"QA hello","history":[]}"#;
    let body_jv = js_json::wtf16::parse(base_body).unwrap();
    let body_nodes = check_value_bounds(&body_jv, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    let base_proj_json = serde_json::json!({
        "id": "proj-b",
        "name": "QA B",
        "routing": "manual",
        "model": "good",
        "toolsMode": "manual",
        "toolboxes": ["core", "offline-wikipedia"],
        "pad": [],
        "files": [{
            "id": "f1",
            "name": "notes.txt",
            "attachment": { "state": "stored" }
        }]
    });
    let base_proj_jv =
        js_json::wtf16::parse(&serde_json::to_string(&base_proj_json).unwrap()).unwrap();
    let base_proj_nodes =
        check_value_bounds(&base_proj_jv, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();

    // Helper: inspect whether the engine request saw flags-ON (sorted tools, dynamic in user)
    // or flags-OFF (unsorted tools, stored-only in system).
    let tool_order = |req: &serde_json::Value| -> (usize, usize, bool, bool) {
        let sys_text = all_system_text(std::slice::from_ref(req));
        let user_text = last_user_text(std::slice::from_ref(req));
        let names: Vec<&str> = req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        let ws = names.iter().position(|n| *n == "wikipedia_search").unwrap();
        let wr = names.iter().position(|n| *n == "wikipedia_read").unwrap();
        (
            ws,
            wr,
            sys_text.contains("stored only"),
            user_text.contains(chat_prepare::prompt_prefix::DYNAMIC_CONTEXT_LEAD),
        )
    };

    // Case A (memory-only boundary): flat 54-node account-memory.json + empty account (10 nodes).
    // At total == MAX_REQUEST_NODES + 1, MUST trip both flags OFF.
    // At total == MAX_REQUEST_NODES, MUST pass (exact node-cap boundary; kills +1/-1 off-by-one).
    let empty_instr_raw = r#"{}"#;
    let mem_items: Vec<String> = (0..50).map(|i| format!(r#""mem {i}""#)).collect();
    let full_mem_raw = format!(
        r#"{{"memories":[{}],"useProjectMemories":true,"updatedAt":1}}"#,
        mem_items.join(",")
    );
    let empty_instr = chat_prepare::account::read(Some(empty_instr_raw.as_bytes()));
    let full_mem = chat_prepare::memory::read(Some(full_mem_raw.as_bytes()));
    let empty_instr_nodes =
        check_value_bounds(&empty_instr, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    let full_mem_nodes =
        check_value_bounds(&full_mem, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    let exact_pad_mem = MAX_REQUEST_NODES
        - (body_nodes + tools_nodes + base_proj_nodes + empty_instr_nodes + full_mem_nodes);

    // Exact MAX_REQUEST_NODES: passes!
    let (b_ok, p_ok) = run_case("qa-b-01", exact_pad_mem, empty_instr_raw, &full_mem_raw);
    let p_ok_jv =
        js_json::wtf16::parse(&serde_json::to_string(&p_ok["projects"][0]).unwrap()).unwrap();
    assert!(request_within_bounds(&[
        std::slice::from_ref(&body_jv),
        tools_jv.as_slice(),
        std::slice::from_ref(&p_ok_jv),
        &[],
        std::slice::from_ref(&empty_instr),
        std::slice::from_ref(&full_mem),
    ]));
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &b_ok).await;
    assert_eq!(st, 200, "exact MAX_REQUEST_NODES failed: {sse}");
    let (ws, wr, stored_in_sys, dyn_in_user) =
        tool_order(&f.engine.chat_requests.lock().unwrap()[0]);
    assert!(wr < ws && !stored_in_sys && dyn_in_user, "exact MAX_REQUEST_NODES must stay ON: ws={ws} wr={wr} stored={stored_in_sys} dyn={dyn_in_user}");

    // Exact MAX_REQUEST_NODES + 1 (pushed over by memory::read): trips!
    let (b_over, p_over) = run_case("qa-b-02", exact_pad_mem + 1, empty_instr_raw, &full_mem_raw);
    let p_over_jv =
        js_json::wtf16::parse(&serde_json::to_string(&p_over["projects"][0]).unwrap()).unwrap();
    assert!(request_within_bounds(&[
        std::slice::from_ref(&body_jv),
        tools_jv.as_slice(),
        std::slice::from_ref(&p_over_jv),
        &[],
        std::slice::from_ref(&empty_instr),
    ]));
    assert!(!request_within_bounds(&[
        std::slice::from_ref(&body_jv),
        tools_jv.as_slice(),
        std::slice::from_ref(&p_over_jv),
        &[],
        std::slice::from_ref(&empty_instr),
        std::slice::from_ref(&full_mem),
    ]));
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &b_over).await;
    assert_eq!(st, 200, "memory-only overflow failed: {sse}");
    let (ws, wr, stored_in_sys, dyn_in_user) =
        tool_order(&f.engine.chat_requests.lock().unwrap()[0]);
    assert!(ws < wr && stored_in_sys && !dyn_in_user, "memory-only MAX_REQUEST_NODES+1 must trip OFF: ws={ws} wr={wr} stored={stored_in_sys} dyn={dyn_in_user}");

    // Case B (account-only boundary): empty memory (4 nodes) + nested-array account (~610 nodes).
    // At exact MAX_REQUEST_NODES + 1 pushed over solely by account::read, MUST trip both flags OFF!
    let empty_mem_raw = r#"{}"#;
    let empty_mem = chat_prepare::memory::read(Some(empty_mem_raw.as_bytes()));
    let empty_mem_nodes =
        check_value_bounds(&empty_mem, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    let nested_instr_raw = format!(r#"{{"style":{}}}"#, wrap_single_array(r#""concise""#, 120));
    let nested_instr = chat_prepare::account::read(Some(nested_instr_raw.as_bytes()));
    let nested_instr_nodes =
        check_value_bounds(&nested_instr, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    let exact_pad_acct = MAX_REQUEST_NODES
        - (body_nodes + tools_nodes + base_proj_nodes + nested_instr_nodes + empty_mem_nodes);

    let (b_acct, p_acct) = run_case(
        "qa-b-03",
        exact_pad_acct + 1,
        &nested_instr_raw,
        empty_mem_raw,
    );
    let p_acct_jv =
        js_json::wtf16::parse(&serde_json::to_string(&p_acct["projects"][0]).unwrap()).unwrap();
    assert!(request_within_bounds(&[
        std::slice::from_ref(&body_jv),
        tools_jv.as_slice(),
        std::slice::from_ref(&p_acct_jv),
        &[],
        std::slice::from_ref(&empty_mem),
    ]));
    assert!(!request_within_bounds(&[
        std::slice::from_ref(&body_jv),
        tools_jv.as_slice(),
        std::slice::from_ref(&p_acct_jv),
        &[],
        std::slice::from_ref(&nested_instr),
        std::slice::from_ref(&empty_mem),
    ]));
    f.engine.chat_requests.lock().unwrap().clear();
    let (st, sse) = post_chat(f.addr, Some(&f.jar), Some(&f.csrf), &b_acct).await;
    assert_eq!(st, 200, "account-only overflow failed: {sse}");
    let (ws, wr, stored_in_sys, dyn_in_user) =
        tool_order(&f.engine.chat_requests.lock().unwrap()[0]);
    assert!(ws < wr && stored_in_sys && !dyn_in_user, "account-only MAX_REQUEST_NODES+1 must trip OFF: ws={ws} wr={wr} stored={stored_in_sys} dyn={dyn_in_user}");
}
