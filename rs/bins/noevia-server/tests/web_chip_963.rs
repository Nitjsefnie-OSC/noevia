//! noevia-rs#963 (privacy): with the composer's Web chip OFF, a chat turn the native preparation defers to core
//! sends nothing to the web. Live (PB45), an account with a routing mode had its turns deferred
//! (`chat_prepare: deferred reason=routing-modes`); core, which reads no chip, added the web search box for the
//! message and its tool gate prefetched `tavily_search`, which went out. Since noevia-web#337 a route kept local
//! is prepared natively; these accounts are hybrid with a cloud provider, whose turns the sensitivity check still
//! sends to core (`routing-check`).
//!
//! noevia-rs#976: a relayed answer's public tool results are marked `public` for the client's Sources row.
//!
//! The real front and its real internal store listener; a stand-in core that, given a turn, makes the call core
//! made live (the gate's `tavily_search` prefetch, through the front's `POST /v1/mcp/call`, as
//! `NOEVIA_RUST_MCP_CALLS=1` has it) and answers what it got; a synthetic web search MCP server that counts
//! every `tools/call`. Chip OFF: the call is refused and the server is never called. Chip ON: it runs, as before.
//! Synthetic data only; no model runs.
#![cfg(feature = "rust-storage-reads")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod mcp_support;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use mcp_support::*;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The live repro's message (PB45 r3).
const MESSAGE: &str = "QA pb45 r3 repro: search the web for the latest news about the Go programming language and name the source site.";
const ADMISSION: &str = "/internal/inference-admission/lease";
const ANSWER: &str = "qa web answer";
/// What the front answers a web call it refuses (web_chip_turns.rs `refused`).
const REFUSED: &str = "ERROR: tavily_search was not run: Web search is off for this message, so nothing was sent to the web. Ask the user to set Web search to On or Auto in the Tools sheet.";

type UpBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

/// The front's turn marks are per account and process-wide: these tests share accounts, so they run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A third account, for the one test whose mark outlives its turn (the grace after a client leaves).
const C: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
const MEMBER_C: &str = "cowork_session=c-token; cowork_csrf=csrf";

/// How the stand-in core answers a turn.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Makes the web call, then answers JSON with what it got.
    Call,
    /// NDJSON status lines until the front closes the answer (the client left), then the web call.
    LeaveThenCall,
    /// NDJSON: a `tools_scope` with Core tools and Web search, then `done`.
    Scope,
    /// NDJSON: a web search and its result as core streamed it live (no `public`), then `done` (rs#976).
    Search,
    /// The search result without a run through the front (noevia-rs#983).
    SearchUnseen,
}

/// The stand-in core: every turn it was sent, and what the front answered the web call it made for it.
struct Core {
    mode: Mutex<Mode>,
    addr: SocketAddr,
    /// The front's internal store listener (set once the front is up).
    store: OnceLock<SocketAddr>,
    /// The account core makes the call for (core `authn.user.id`).
    user: &'static str,
    turns: Mutex<Vec<serde_json::Value>>,
    calls: Mutex<Vec<(u16, serde_json::Value)>>,
    /// The tool calls a native turn ran through core's execute bridge.
    executed: Mutex<Vec<serde_json::Value>>,
}

fn json(status: u16, body: String) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .header("x-noevia-api", "1")
        .body(Full::new(Bytes::from(body)).map_err(|e| match e {}).boxed())
        .unwrap()
}

async fn core_service(
    core: Arc<Core>,
    req: Request<Incoming>,
) -> Result<Response<UpBody>, std::io::Error> {
    let path = req.uri().path().to_owned();
    let method = req.method().to_string();
    let body = req.into_body().collect().await.unwrap().to_bytes();
    if let Some(rest) = path.strip_prefix(&format!("{ADMISSION}/")) {
        let ticket = rest.split('/').next().unwrap_or("").to_owned();
        return Ok(match method.as_str() {
            "PUT" if !path.ends_with("/renew") => {
                json(201, format!(r#"{{"lease":"{ticket}","ttlMs":60000}}"#))
            }
            "DELETE" => json(204, String::new()),
            _ => json(200, "{}".into()),
        });
    }
    if path == "/internal/chat/tools/execute" {
        // noevia-rs#976: a native turn's web search, run by core's execute bridge: a large synthetic result.
        core.executed
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&body).unwrap_or_default());
        return Ok(json(
            200,
            serde_json::json!({ "text": big_search(), "failed": false }).to_string(),
        ));
    }
    if path != "/internal/chat/turn" {
        return Ok(json(404, r#"{"error":"Not found"}"#.into()));
    }
    core.turns
        .lock()
        .unwrap()
        .push(serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null));
    let mode = *core.mode.lock().unwrap();
    if mode == Mode::Scope {
        let lines = concat!(
            r#"{"type":"tools_scope","text":"Core tools, Web search","boxes":[{"id":"core","label":"Core tools","inApp":true},{"id":"web-search","label":"Web search","inApp":false}]}"#,
            "\n",
            r#"{"type":"done"}"#,
            "\n"
        );
        return Ok(ndjson(
            Full::new(Bytes::from(lines))
                .map_err(|e| match e {})
                .boxed(),
        ));
    }
    if mode == Mode::Search || mode == Mode::SearchUnseen {
        // noevia-rs#983: core runs the search through the front (as with `NOEVIA_RUST_MCP_CALLS=1`), so the front
        // knows where it ran; `SearchUnseen` streams the same result without that run.
        if mode == Mode::Search {
            let answer = web_call(&core).await;
            core.calls.lock().unwrap().push(answer);
        }
        let lines = concat!(
            r#"{"type":"tool","index":0,"name":"tavily_search"}"#,
            "\n",
            r#"{"type":"tool_result","index":0,"name":"tavily_search","text":"{\"results\":[{\"url\":\"https://qa.example/1\"}]}"}"#,
            "\n",
            r#"{"type":"done"}"#,
            "\n"
        );
        return Ok(ndjson(
            Full::new(Bytes::from(lines))
                .map_err(|e| match e {})
                .boxed(),
        ));
    }
    if mode == Mode::LeaveThenCall {
        let (mut tx, rx) = http_body_util::channel::Channel::<Bytes, std::io::Error>::new(1);
        let c = Arc::clone(&core);
        tokio::spawn(async move {
            for _ in 0..1500 {
                let line = Bytes::from_static(b"{\"type\":\"status\",\"text\":\"qa-status\"}\n");
                if tx.send_data(line).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // The front closed the answer: core has not noticed yet, and its prefetch goes out now.
            let answer = web_call(&c).await;
            c.calls.lock().unwrap().push(answer);
        });
        return Ok(ndjson(rx.boxed()));
    }
    let (status, answer) = web_call(&core).await;
    core.calls.lock().unwrap().push((status, answer.clone()));
    Ok(json(
        200,
        serde_json::json!({ "toolResult": answer }).to_string(),
    ))
}

fn ndjson(body: UpBody) -> Response<UpBody> {
    Response::builder()
        .status(200)
        .header("content-type", "application/x-ndjson")
        .header("x-noevia-api", "1")
        .body(body)
        .unwrap()
}

/// Core's tool gate prefetch (`rule: search`) of the turn, through the front.
async fn web_call(core: &Core) -> (u16, serde_json::Value) {
    let call = serde_json::json!({
        "server": "tavily",
        "name": "tavily_search",
        "arguments": { "query": "latest news Go programming language" },
        "user": core.user,
        "write": false,
    })
    .to_string();
    let store = *core.store.get().expect("the front is up");
    store_call(store, &call).await
}

/// [`mcp_support::store`]'s `call`, from the stand-in core's own task.
async fn store_call(addr: SocketAddr, body: &str) -> (u16, serde_json::Value) {
    store(addr, "call", STORE_TOKEN, body).await
}

async fn core(user: &'static str) -> Arc<Core> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core = Arc::new(Core {
        addr: listener.local_addr().unwrap(),
        mode: Mutex::new(Mode::Call),
        store: OnceLock::new(),
        user,
        turns: Mutex::new(Vec::new()),
        calls: Mutex::new(Vec::new()),
        executed: Mutex::new(Vec::new()),
    });
    let c = Arc::clone(&core);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let c = Arc::clone(&c);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req| core_service(Arc::clone(&c), req));
                let _ = hyper::server::conn::http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    core
}

/// The synthetic web search server: the MCP handshake, and every `tools/call` answered with [`ANSWER`].
fn web_search(up: &Upstream) {
    up.set(|r: &Seen| {
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap_or_default();
        if r.method == "POST" && body["method"] == "tools/call" {
            let id = body["id"].clone();
            return reply(
                "200 OK",
                &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[{{"type":"text","text":"{ANSWER}"}}]}}}}"#),
            );
        }
        mcp_reply(r, None).unwrap_or_else(|| reply("404 Not Found", ""))
    });
}

fn tool_calls(up: &Upstream) -> usize {
    up.seen()
        .iter()
        .filter(|s| {
            serde_json::from_str::<serde_json::Value>(&s.body).unwrap_or_default()["method"]
                == "tools/call"
        })
        .count()
}

struct Setup {
    _dir: tempfile::TempDir,
    front: Front,
    core: Arc<Core>,
    up: Upstream,
    cookie: &'static str,
}

/// A front whose account `user` (signed in with `cookie`) has Automatic roles and the routing mode
/// `hybrid` with a cloud provider (its turns are checked by core), its native executor and preparation on (as
/// live), core's tool calls through the front.
async fn setup(user: &'static str, cookie: &'static str, executor: &str) -> Setup {
    setup_with(user, cookie, executor, true).await
}

/// [`setup`], with the front's tool calls (`NOEVIA_RUST_MCP_CALLS`) on or off.
async fn setup_with(
    user: &'static str,
    cookie: &'static str,
    executor: &str,
    calls: bool,
) -> Setup {
    setup_full(user, cookie, executor, calls, None).await
}

/// noevia-web#337: [`setup`] for an account whose routing mode is `local` (prepared and run natively): a stand-in
/// engine that asks for one web search, and the web search box in the front's discovery.
async fn native_setup(user: &'static str, cookie: &'static str) -> (Setup, Arc<Engine>) {
    let engine = engine().await;
    let s = setup_full(user, cookie, "native", true, Some(engine.addr)).await;
    let home = s._dir.path().join("users").join(user);
    std::fs::write(home.join("routing-mode.json"), r#"{"mode":"local"}"#).unwrap();
    std::fs::remove_file(home.join("providers.json")).unwrap();
    write_snapshot(
        &s.front,
        s._dir.path(),
        serde_json::json!({ "boxes": [{
            "id": "web-search", "label": "Web search", "description": "Search the web", "source": "mcp",
            "inApp": false, "server": "tavily",
            "tools": [{ "name": "tavily_search", "description": "Search the web", "write": false }],
        }] }),
    );
    (s, engine)
}

async fn setup_full(
    user: &'static str,
    cookie: &'static str,
    executor: &str,
    calls: bool,
    engine: Option<SocketAddr>,
) -> Setup {
    setup_env(user, cookie, executor, calls, engine, &[]).await
}

/// [`setup_full`] with more environment for the front.
async fn setup_env(
    user: &'static str,
    cookie: &'static str,
    executor: &str,
    calls: bool,
    engine: Option<SocketAddr>,
    more: &[(&'static str, String)],
) -> Setup {
    // A Node start is registered with this process's admission authority before any lease is issued.
    engine_admission::authority::global()
        .node_session("web-chip-963-test", 1)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    if user == C {
        let now = noevia_server::identity::now_ms();
        db.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic','member','x',?1,1,1)", [C]).unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex("c-token"), C, hex("csrf"), now, now + 86400000),
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("users").join(C)).unwrap();
    }
    drop(db);
    let home = dir.path().join("users").join(user);
    std::fs::write(
        home.join("auto-roles.json"),
        r#"{"fast":"good","smart":"good"}"#,
    )
    .unwrap();
    std::fs::write(
        home.join("routing-mode.json"),
        r#"{"mode":"hybrid","whenSensitive":"ask","cloud":{"providerId":"qa-cloud","smart":"qa-cloud-model"}}"#,
    )
    .unwrap();
    std::fs::write(
        home.join("providers.json"),
        r#"{"providers":[{"id":"qa-cloud","label":"QA cloud","baseUrl":"http://127.0.0.1:9/v1"}]}"#,
    )
    .unwrap();
    let up = upstream().await;
    web_search(&up);
    let core = core(user).await;
    let mut env = vec![
        ("NOEVIA_LEGACY_UPSTREAM", format!("http://{}", core.addr)),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_owned()),
        (
            "NOEVIA_START_ID",
            "0123456789abcdef0123456789abcdef".to_owned(),
        ),
        ("NOEVIA_CHAT_EXECUTOR", executor.to_owned()),
        ("NOEVIA_RUST_CHAT_PREPARE", "1".to_owned()),
        ("NOEVIA_FEATURE_ROUTING_MODES", "1".to_owned()),
        ("MCP_SERVERS", format!("tavily|{}/mcp|none", up.base())),
    ];
    if calls {
        env.push(("NOEVIA_RUST_MCP_CALLS", "1".to_owned()));
    }
    if let Some(engine) = engine {
        let ini = dir.path().join("models.ini");
        std::fs::write(
            &ini,
            "[good]\nmodel = /nonexistent/good.gguf\nctx-size = 16384\n",
        )
        .unwrap();
        env.extend([
            ("INFERENCE_BASE_URL", format!("http://{engine}")),
            ("MODEL_MANAGER_KIND", "llamacpp".to_owned()),
            ("LLAMACPP_PRESETS_PATH", ini.display().to_string()),
            ("NOEVIA_RUST_LOAD_REFUSAL", "rust".to_owned()),
            ("NOEVIA_RUST_INFERENCE_BUDGET", "1".to_owned()),
            ("NOEVIA_RUST_CHAT_SAVES", "1".to_owned()),
            ("NOEVIA_RUST_USAGE_WRITES", "1".to_owned()),
        ]);
    }
    env.extend(more.iter().cloned());
    let front = front_env(dir.path(), true, &env).await;
    core.store.set(front.store).unwrap();
    Setup {
        _dir: dir,
        front,
        core,
        up,
        cookie,
    }
}

/// One `POST /api/chat` from the signed-in browser; the status and the answer's text.
async fn chat(s: &Setup, body: &serde_json::Value) -> (u16, String) {
    let addr = s.front.addr;
    let body = body.to_string();
    let mut t = TcpStream::connect(addr).await.unwrap();
    t.write_all(format!("POST /api/chat HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nOrigin: http://{addr}\r\nX-CSRF-Token: csrf\r\nCookie: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", s.cookie, body.len()).as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(60), t.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, text)
}

/// Posts `body`, which core must be sent; returns what core's web call was answered.
async fn deferred(s: &Setup, body: serde_json::Value) -> (u16, serde_json::Value) {
    s.core.turns.lock().unwrap().clear();
    s.core.calls.lock().unwrap().clear();
    let (status, text) = chat(s, &body).await;
    assert_eq!(status, 200, "{body} -> {text}");
    let turns = s.core.turns.lock().unwrap().clone();
    assert_eq!(turns.len(), 1, "the turn went to core: {body} -> {text}");
    assert_eq!(turns[0]["webChip"], body["webChip"], "relayed unchanged");
    let calls = s.core.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "{text}");
    calls[0].clone()
}

/// The live shape: a home chat (no project) of an account with a routing mode.
fn home_turn(chip: Option<bool>) -> serde_json::Value {
    let mut b = serde_json::json!({ "message": MESSAGE, "history": [] });
    if let Some(on) = chip {
        b["webChip"] = serde_json::Value::Bool(on);
    }
    b
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chip_off_routing_modes_turn_sends_nothing_to_the_web() {
    let _serial = SERIAL.lock().await;
    let s = setup(A, ADMIN, "native").await;
    let (status, answer) = deferred(&s, home_turn(Some(false))).await;
    assert_eq!(
        (status, answer),
        (
            200,
            j(&format!(
                r#"{{"text":{},"reduce":false}}"#,
                serde_json::json!(REFUSED)
            ))
        )
    );
    assert_eq!(
        tool_calls(&s.up),
        0,
        "no web search reached the web: {:?}",
        s.up.seen()
    );
    // The turn is over: the account's calls run again (another turn, a research run).
    let call = serde_json::json!({"server":"tavily","name":"tavily_search","arguments":{"query":"qa"},"user":A,"write":false}).to_string();
    let mut answer = serde_json::Value::Null;
    for _ in 0..40 {
        answer = store_call(s.front.store, &call).await.1;
        if answer["text"] == ANSWER {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(answer["text"], ANSWER);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chip_on_routing_modes_turn_still_searches_the_web() {
    let _serial = SERIAL.lock().await;
    let s = setup(B, MEMBER, "native").await;
    let (status, answer) = deferred(&s, home_turn(Some(true))).await;
    assert_eq!((status, answer["text"].as_str()), (200, Some(ANSWER)));
    assert_eq!(tool_calls(&s.up), 1);
}

/// Every other way a chip-OFF turn reaches core: each defer reason the native preparation answers before its
/// tools, and an account the native executor does not run. The front's mark is on the relay they all share.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chip_off_is_held_on_every_path_to_core() {
    let others: &[(&str, serde_json::Value)] = &[
        ("skills", serde_json::json!({ "skillId": "qa-skill" })),
        (
            "compact-shape",
            serde_json::json!({ "compactOnly": 1, "chatId": "qa-963" }),
        ),
        ("project-id", serde_json::json!({ "projectId": 7 })),
        // An older client: no `webChip`, and the web search box not picked (rs#943's chip_on default).
        ("missing-chip", serde_json::json!({ "turnToolboxes": [] })),
    ];
    let _serial = SERIAL.lock().await;
    let native = setup(A, ADMIN, "native").await;
    let not_executor = setup(B, MEMBER, "native:qa-someone-else").await;
    for (s, reason, extra) in others
        .iter()
        .map(|(r, e)| (&native, *r, e.clone()))
        .chain([(&not_executor, "not-executor-account", serde_json::json!({}))])
    {
        let mut on = home_turn(Some(true));
        let mut off = home_turn(Some(false));
        if reason == "missing-chip" {
            off = home_turn(None);
            on = home_turn(None);
            on["turnToolboxes"] = serde_json::json!(["web-search"]);
        }
        for (k, v) in extra.as_object().unwrap() {
            off[k] = v.clone();
            if reason != "missing-chip" {
                on[k] = v.clone();
            }
        }
        let before = tool_calls(&s.up);
        let (status, answer) = deferred(s, off).await;
        assert_eq!(
            (status, answer["text"].as_str()),
            (200, Some(REFUSED)),
            "{reason}"
        );
        assert_eq!(
            tool_calls(&s.up),
            before,
            "{reason}: nothing reached the web"
        );
        // The chip-OFF turn's mark goes with its answer (web_chip_turns.rs `hold`).
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (status, answer) = deferred(s, on).await;
        assert_eq!(
            (status, answer["text"].as_str()),
            (200, Some(ANSWER)),
            "{reason}: chip ON"
        );
        assert_eq!(tool_calls(&s.up), before + 1, "{reason}");
    }
}

/// Review finding 1: the client leaves mid-answer (not detached) while core already has its web call on the
/// way. The front closes core's answer at once, but the mark stays for its grace, so the call is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_web_call_after_the_client_left_is_still_refused() {
    let _serial = SERIAL.lock().await;
    let s = setup(C, MEMBER_C, "native:qa-someone-else").await;
    *s.core.mode.lock().unwrap() = Mode::LeaveThenCall;
    let addr = s.front.addr;
    let body = home_turn(Some(false)).to_string();
    let mut t = TcpStream::connect(addr).await.unwrap();
    t.write_all(format!("POST /api/chat HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nOrigin: http://{addr}\r\nX-CSRF-Token: csrf\r\nCookie: {MEMBER_C}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&seen).contains("qa-status") {
        let n = tokio::time::timeout(Duration::from_secs(30), t.read(&mut buf))
            .await
            .expect("the turn's first event")
            .unwrap();
        assert!(n > 0, "{}", String::from_utf8_lossy(&seen));
        seen.extend_from_slice(&buf[..n]);
    }
    assert_eq!(s.core.turns.lock().unwrap().len(), 1, "relayed");
    // The tab closes.
    drop(t);
    let mut calls = Vec::new();
    for _ in 0..400 {
        calls = s.core.calls.lock().unwrap().clone();
        if !calls.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        calls.len(),
        1,
        "core made its call after the front closed the answer"
    );
    assert_eq!(calls[0].1["text"], REFUSED, "{:?}", calls[0]);
    assert_eq!(tool_calls(&s.up), 0, "nothing reached the web");
}

/// Review finding 2: with the front's tool calls off, core would run its web calls itself, unguarded. A turn
/// with `webChip: false` is refused before it reaches core; an older client's turn (no chip) and a chip-ON
/// turn are relayed as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_fronts_tool_calls_a_chip_off_turn_never_reaches_core() {
    let _serial = SERIAL.lock().await;
    let s = setup_with(A, ADMIN, "native", false).await;
    let (status, text) = chat(&s, &home_turn(Some(false))).await;
    assert_eq!(status, 409, "{text}");
    assert!(text.contains("cannot keep it off the web"), "{text}");
    assert!(s.core.turns.lock().unwrap().is_empty(), "never relayed");
    for body in [home_turn(None), home_turn(Some(true))] {
        s.core.turns.lock().unwrap().clear();
        let (status, text) = chat(&s, &body).await;
        assert_eq!(status, 200, "{body} -> {text}");
        assert_eq!(s.core.turns.lock().unwrap().len(), 1, "{body}");
    }
}

/// Review finding 4: core's `tools_scope` lists the boxes it offered, Web search among them on a chip-OFF turn;
/// the client must never show "Using: Web search" for it. Chip ON keeps the scope as core wrote it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chip_off_turn_never_shows_web_search_in_use() {
    let _serial = SERIAL.lock().await;
    let s = setup(B, MEMBER, "native:qa-someone-else").await;
    *s.core.mode.lock().unwrap() = Mode::Scope;
    let (status, text) = chat(&s, &home_turn(Some(false))).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        text.contains("tools_scope") && text.contains("Core tools"),
        "{text}"
    );
    assert!(
        !text.contains("Web search") && !text.contains("web-search"),
        "{text}"
    );
    let (status, text) = chat(&s, &home_turn(Some(true))).await;
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("Core tools, Web search"), "{text}");
}

/// noevia-rs#976: a web search on a routing-mode turn core runs reaches the client marked `public`, which is what
/// its Sources row needs (core's live answer had no `public`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relayed_web_search_reaches_the_client_marked_public() {
    let _serial = SERIAL.lock().await;
    let s = setup(B, MEMBER, "native").await;
    let result = |text: &str| {
        text.lines()
            .filter_map(|l| l.find('{').map(|i| &l[i..]))
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|v| v["type"] == "tool_result")
            .unwrap_or_else(|| panic!("a tool result: {text}"))
    };
    *s.core.mode.lock().unwrap() = Mode::Search;
    let (status, text) = chat(&s, &home_turn(Some(true))).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(s.core.turns.lock().unwrap().len(), 1, "relayed: {text}");
    assert_eq!(
        s.core.calls.lock().unwrap().len(),
        1,
        "run through the front"
    );
    let found = result(&text);
    assert_eq!(found["name"], "tavily_search");
    assert_eq!(found["public"], true, "{found}");
    // noevia-rs#983: the same result of a run the front never saw (another server's tool of that name) is not public.
    *s.core.mode.lock().unwrap() = Mode::SearchUnseen;
    let (status, text) = chat(&s, &home_turn(Some(true))).await;
    assert_eq!(status, 200, "{text}");
    let found = result(&text);
    assert_eq!(found["public"], serde_json::Value::Null, "{found}");
}

/// The stand-in engine of a native turn: `good` served and loaded; a streamed call that offers `tavily_search` and
/// has no tool result yet asks for one search, any other answers. Every streamed call is kept.
struct Engine {
    addr: SocketAddr,
    chats: Mutex<Vec<serde_json::Value>>,
    /// When non-empty, round 0 emits these `(tool_name, args_json)` tool calls verbatim even if a
    /// tool was not offered, so tests can verify blocked tools are never callable when named by the model.
    forced_calls: Mutex<Vec<(&'static str, &'static str)>>,
}

fn sse(body: String) -> Response<UpBody> {
    Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .body(Full::new(Bytes::from(body)).map_err(|e| match e {}).boxed())
        .unwrap()
}

async fn engine() -> Arc<Engine> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine = Arc::new(Engine {
        addr: listener.local_addr().unwrap(),
        chats: Mutex::new(Vec::new()),
        forced_calls: Mutex::new(Vec::new()),
    });
    let e = Arc::clone(&engine);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let e = Arc::clone(&e);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let e = Arc::clone(&e);
                    async move {
                        let path = req.uri().path().to_owned();
                        let raw = req.into_body().collect().await.unwrap().to_bytes();
                        if path == "/models" || path == "/v1/models" {
                            return Ok::<_, std::io::Error>(json(
                                200,
                                r#"{"object":"list","data":[{"id":"good","status":{"value":"loaded","args":[]}}]}"#.into(),
                            ));
                        }
                        if path == "/props" {
                            return Ok(json(200, r#"{"n_ctx":16384,"default_generation_settings":{"n_ctx":16384},"total_slots":2,"build_info":"qa-stub"}"#.into()));
                        }
                        if path == "/models/load" {
                            return Ok(json(200, r#"{"success":true}"#.into()));
                        }
                        if path != "/v1/chat/completions" {
                            return Ok(json(404, r#"{"error":"not found"}"#.into()));
                        }
                        let v: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
                        if v["stream"] != true {
                            return Ok(json(200, r#"{"id":"qa","object":"chat.completion","created":0,"model":"good","choices":[{"index":0,"message":{"role":"assistant","content":"QA Title"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8}}"#.into()));
                        }
                        e.chats.lock().unwrap().push(v.clone());
                        let offered = v["tools"].as_array().is_some_and(|t| {
                            t.iter().any(|t| t["function"]["name"] == "tavily_search")
                        });
                        let answered = v["messages"]
                            .as_array()
                            .is_some_and(|m| m.iter().any(|m| m["role"] == "tool"));
                        let forced = e.forced_calls.lock().unwrap().clone();
                        if !forced.is_empty() && !answered {
                            let calls: Vec<serde_json::Value> = forced
                                .iter()
                                .enumerate()
                                .map(|(idx, (name, args))| {
                                    serde_json::json!({
                                        "index": idx,
                                        "id": format!("call_qa_forced_{idx}"),
                                        "type": "function",
                                        "function": { "name": name, "arguments": args }
                                    })
                                })
                                .collect();
                            let call = serde_json::json!({"id":"qa-tc","object":"chat.completion.chunk","created":0,"model":"good","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":calls},"finish_reason":null}]});
                            let end = serde_json::json!({"id":"qa-tc","object":"chat.completion.chunk","created":0,"model":"good","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}});
                            return Ok(sse(format!(
                                "data: {call}\n\ndata: {end}\n\ndata: [DONE]\n\n"
                            )));
                        }
                        if offered && !answered {
                            let call = serde_json::json!({"id":"qa-tc","object":"chat.completion.chunk","created":0,"model":"good","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_qa_1","type":"function","function":{"name":"tavily_search","arguments":"{\"query\":\"latest news Go programming language\"}"}}]},"finish_reason":null}]});
                            let end = serde_json::json!({"id":"qa-tc","object":"chat.completion.chunk","created":0,"model":"good","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}});
                            return Ok(sse(format!(
                                "data: {call}\n\ndata: {end}\n\ndata: [DONE]\n\n"
                            )));
                        }
                        Ok(sse("data: {\"id\":\"qa\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"good\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"QA answer from the sources.\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"qa\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"good\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\ndata: [DONE]\n\n".into()))
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    engine
}

/// A large synthetic web search result (about 15k characters, as live): 12 pages with long snippets.
fn big_search() -> String {
    let results: Vec<serde_json::Value> = (0..12)
        .map(|i| {
            serde_json::json!({
                "title": format!("QA synthetic page {i}"),
                "url": format!("https://qa.example/{i}"),
                "content": format!("QA synthetic snippet {i}. {}", "x".repeat(1100)),
                "score": 0.5,
                "raw_content": null,
            })
        })
        .collect();
    serde_json::json!({ "query": "latest news Go programming language", "answer": null, "images": [], "results": results, "response_time": 1.2 }).to_string()
}

/// The events of a chat answer (de-chunked, one JSON event per line).
fn events(answer: &str) -> Vec<serde_json::Value> {
    let (head, mut rest) = answer.split_once("\r\n\r\n").unwrap_or(("", answer));
    let mut body = String::new();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        while let Some((len, after)) = rest.split_once("\r\n") {
            let Ok(n) = usize::from_str_radix(len.trim(), 16) else {
                break;
            };
            if n == 0 || after.len() < n {
                break;
            }
            body.push_str(&after[..n]);
            rest = after[n..].strip_prefix("\r\n").unwrap_or(&after[n..]);
        }
    } else {
        body.push_str(rest);
    }
    body.lines()
        .filter_map(|l| l.find('{').map(|i| &l[i..]))
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// noevia-web#337, noevia-rs#976: an account with routing mode `local` (its turns relayed to core before) has its
/// web search prepared and run here. The streamed result is marked `public` (the client's Sources row) and is
/// JSON the client can read, within its 4000-unit cap, the pages' links kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_routing_mode_local_web_search_is_native_public_and_valid_json() {
    let _serial = SERIAL.lock().await;
    let (s, _engine) = native_setup(A, ADMIN).await;
    let (status, text) = chat(&s, &home_turn(Some(true))).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        s.core.turns.lock().unwrap().is_empty(),
        "prepared here: {text}"
    );
    assert_eq!(
        s.core.executed.lock().unwrap().len(),
        1,
        "one search: {text}"
    );
    let evs = events(&text);
    let meta = evs
        .iter()
        .find(|e| e["type"] == "meta")
        .unwrap_or_else(|| panic!("{text}"));
    assert_eq!(
        meta["routing"],
        serde_json::json!({ "route": "local", "reason": "mode" })
    );
    let result = evs
        .iter()
        .find(|e| e["type"] == "tool_result")
        .unwrap_or_else(|| panic!("a tool result: {text}"));
    assert_eq!(result["name"], "tavily_search");
    assert_eq!(result["public"], true, "{result}");
    let shown = result["text"].as_str().unwrap();
    assert!(
        shown.encode_utf16().count() <= chat_turn::client_result::PER_RESULT,
        "{}",
        shown.len()
    );
    let parsed: serde_json::Value = serde_json::from_str(shown).expect("the client reads JSON");
    let pages = parsed["results"].as_array().unwrap();
    assert!(!pages.is_empty(), "{shown}");
    for (i, p) in pages.iter().enumerate() {
        assert_eq!(p["url"], format!("https://qa.example/{i}"));
    }
}

/// noevia-web#337 with the rs#963 shape: the same account's turn with web search Off, now prepared here, offers no web
/// search to the model and nothing reaches the web. Off is `webMode: "off"` (#3960), which the client sends with
/// `webChip: false`; on a turn prepared here the chip's `false` alone is an older client's default, not a choice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_routing_mode_local_chip_off_turn_offers_no_web_search() {
    let _serial = SERIAL.lock().await;
    let (s, engine) = native_setup(B, MEMBER).await;
    let mut body = home_turn(Some(false));
    body["webMode"] = serde_json::json!("off");
    let (status, text) = chat(&s, &body).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        s.core.turns.lock().unwrap().is_empty(),
        "prepared here: {text}"
    );
    let chats = engine.chats.lock().unwrap().clone();
    assert!(!chats.is_empty(), "the model answered: {text}");
    for c in &chats {
        assert!(
            !c["tools"]
                .as_array()
                .is_some_and(|t| t.iter().any(|t| t["function"]["name"] == "tavily_search")),
            "no web search offered: {c}"
        );
    }
    assert!(s.core.executed.lock().unwrap().is_empty());
    assert_eq!(tool_calls(&s.up), 0);
    assert!(text.contains("QA answer from the sources."), "{text}");
}

/// noevia-rs#978 (items 2 and 4, and PB48 live round 1) on a full request: an account on routing mode `local` with
/// the Diary add-on. Outside the Diary the Diary box is a personal one (#3983): an ordinary chat is offered it only
/// once the person switched it on. With that saved, and the history the web client sends (no tool entries, #1700). A carried follow-up the gate
/// picks no read for gets the grounding line in the model's system text; so does a turn that names the Diary
/// itself with no read picked; one the gate requires a Diary read for does not; a request for new writing in that
/// chat is offered no Diary tool and gets no line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_diary_grounding_line_reaches_the_model_only_when_no_diary_read_runs() {
    let _serial = SERIAL.lock().await;
    let engine = engine().await;
    // Nothing listens at the decision URL: the gate's Stage 2 has no answer and picks no tool.
    let s = setup_env(
        B,
        MEMBER,
        "native",
        true,
        Some(engine.addr),
        &[
            ("NOEVIA_FEATURE_TOOL_GATE", "1".to_owned()),
            ("COWORK_DECISION_URL", "http://127.0.0.1:9".to_owned()),
        ],
    )
    .await;
    let home = s._dir.path().join("users").join(B);
    std::fs::write(home.join("routing-mode.json"), r#"{"mode":"local"}"#).unwrap();
    std::fs::remove_file(home.join("providers.json")).unwrap();
    server_store::rusqlite::Connection::open(s._dir.path().join("cowork.db"))
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO user_features(user_id, diary_enabled, onboarded, updated_at) VALUES(?1, 1, 1, 0)",
            [B],
        )
        .unwrap();
    let tool =
        |n: &str| serde_json::json!({ "name": n, "description": "synthetic", "write": false });
    write_snapshot(
        &s.front,
        s._dir.path(),
        serde_json::json!({ "boxes": [{
            "id": "diary", "label": "Diary", "description": "Read the diary", "source": "mcp",
            "inApp": true, "server": "noevia",
            "tools": [tool("diary_read_today"), tool("diary_read_month"), tool("diary_list_months")],
        }] }),
    );
    let history = serde_json::json!([
        { "role": "user", "content": "What did I write in my diary most recently?" },
        { "role": "assistant", "content": "Your newest entry is Tue Nov 24 (synthetic QA)." },
    ]);
    let line = chat_prepare::offer::DIARY_GROUNDING;
    // The first model request of the turn: its system text and the tool names it offers.
    let ask = |chat_id: &'static str, message: &'static str, history: serde_json::Value| {
        let (s, engine) = (&s, &engine);
        async move {
            engine.chats.lock().unwrap().clear();
            let body =
                serde_json::json!({ "chatId": chat_id, "message": message, "history": history });
            let (status, text) = chat(s, &body).await;
            assert_eq!(status, 200, "{text}");
            assert!(
                s.core.turns.lock().unwrap().is_empty(),
                "prepared here: {text}"
            );
            let chats = engine.chats.lock().unwrap().clone();
            let first = chats
                .first()
                .unwrap_or_else(|| panic!("the model was asked: {text}"))
                .clone();
            let system: Vec<&str> = first["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "system")
                .filter_map(|m| m["content"].as_str())
                .collect();
            let tools: Vec<String> = first["tools"]
                .as_array()
                .map(|t| {
                    t.iter()
                        .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            (system.join("\n\n"), tools)
        }
    };
    let diary_offered = |tools: &[String]| tools.iter().any(|t| t.starts_with("diary_"));

    // Not switched on: an ordinary chat is offered no Diary tool, even when it names the Diary, and gets no line.
    let (system, tools) = ask("qa-978-0", "What is in my dairy?", serde_json::json!([])).await;
    assert!(!diary_offered(&tools), "{tools:?}");
    assert!(!system.contains(line), "{system}");
    std::fs::write(
        home.join("account-preferences.json"),
        r#"{"tools":{"personal":["diary"],"off":[]}}"#,
    )
    .unwrap();

    // Carried, and the gate picks nothing: the line is in the route note.
    let (system, tools) = ask("qa-978-1", "And the one after that?", history.clone()).await;
    assert!(diary_offered(&tools), "{tools:?}");
    assert!(system.contains(line), "{system}");

    // item 4: the message names the Diary itself and the gate picks no read (Automatic routes the misspelt
    // "my dairy"; the gate rules do not know it).
    let (system, tools) = ask("qa-978-2", "What is in my dairy?", serde_json::json!([])).await;
    assert!(diary_offered(&tools), "{tools:?}");
    assert!(system.contains(line), "{system}");

    // Carried, and the gate requires a Diary read on the first round: no line.
    let (system, tools) = ask("qa-978-3", "And the time before that?", history.clone()).await;
    assert!(diary_offered(&tools), "{tools:?}");
    assert!(!system.contains(line), "{system}");

    // PB48 r1: a poem after Diary turns is offered no Diary tool and gets no line, as in a fresh chat.
    let (system, tools) = ask("qa-978-4", "Write a short poem about autumn.", history).await;
    assert!(!diary_offered(&tools), "{tools:?}");
    assert!(!system.contains(line), "{system}");
}

/// One `POST /api/chat` as an API client: a service token and nothing else (no cookie, origin or CSRF token).
async fn token_chat(s: &Setup, token: &str, body: &str) -> (u16, String) {
    let addr = s.front.addr;
    let mut t = TcpStream::connect(addr).await.unwrap();
    t.write_all(format!("POST /api/chat HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(60), t.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, text)
}

/// The web tools the engine was offered since the last look, over all its requests of the turn.
fn web_tools_offered(engine: &Engine, text: &str) -> Vec<String> {
    let chats = std::mem::take(&mut *engine.chats.lock().unwrap());
    assert!(!chats.is_empty(), "the model answered: {text}");
    chats
        .iter()
        .flat_map(|c| c["tools"].as_array().cloned().unwrap_or_default())
        .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
        .filter(|n| n.starts_with("tavily_"))
        .collect()
}

/// An n8n workflow's chat (integrations/n8n: a service token, `webChip: false`, no `webMode`), prepared here: off is
/// off, so the model is offered no web tool and nothing reaches the web. Deployed workflows send exactly this body.
/// The older web client's same `webChip: false` is not a choice and stays automatic (#3960).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_api_clients_web_chip_false_is_off() {
    let _serial = SERIAL.lock().await;
    let (s, engine) = native_setup(A, ADMIN).await;
    const TOKEN: &str = "nvs_qa-n8n-synthetic";
    let now = noevia_server::identity::now_ms();
    let db = server_store::rusqlite::Connection::open(s._dir.path().join("cowork.db")).unwrap();
    db.execute(
        "INSERT INTO device_grants VALUES('qa-n8n',?1,'service:n8n:chat',?2,?2,?3,'ip','ua')",
        (A, now, now + 86400000),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-n8n','access',?2,?3,NULL,NULL)",
        (hex(TOKEN), now, now + 86400000),
    )
    .unwrap();
    drop(db);
    let n8n = serde_json::json!({ "mode": "chat", "spaceId": "chat", "message": MESSAGE, "history": [], "webChip": false })
        .to_string();

    let (status, text) = token_chat(&s, TOKEN, &n8n).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        s.core.turns.lock().unwrap().is_empty(),
        "prepared here: {text}"
    );
    assert_eq!(web_tools_offered(&engine, &text), Vec::<String>::new());
    assert!(s.core.executed.lock().unwrap().is_empty());
    assert_eq!(tool_calls(&s.up), 0);

    // The same body from a signed-in browser.
    let (status, text) = chat(&s, &serde_json::from_str(&n8n).unwrap()).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        web_tools_offered(&engine, &text).contains(&"tavily_search".to_owned()),
        "a browser's chip false stays automatic: {text}"
    );
}

/// #3992: `webMode: "on"` (with no `webChip` field) enables web search on both deferred and native chat paths,
/// and `webMode: "off"` refuses even when a stray `webChip: true` is present, with Tools-sheet wording (no "Web chip").
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_mode_on_and_off_on_deferred_and_native_paths_3992() {
    let _serial = SERIAL.lock().await;
    // 1. Deferred path (Rust relay -> Node core).
    let s = setup(A, ADMIN, "native").await;
    let on_body = serde_json::json!({ "message": MESSAGE, "history": [], "webMode": "on" });
    let (status, answer) = deferred(&s, on_body.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(answer["text"], ANSWER);
    assert_eq!(tool_calls(&s.up), 1);
    assert_eq!(
        s.core.turns.lock().unwrap()[0]["webMode"],
        serde_json::json!("on"),
        "webMode must be relayed unchanged to core"
    );

    let off_body = serde_json::json!({
        "message": MESSAGE,
        "history": [],
        "webMode": "off",
        "webChip": true
    });
    let (status, answer) = deferred(&s, off_body).await;
    assert_eq!(status, 200);
    let refused_text = answer["text"].as_str().unwrap_or("");
    assert_eq!(refused_text, REFUSED);
    assert!(
        !refused_text.to_lowercase().contains("web chip"),
        "refusal must not mention removed Web chip: {refused_text}"
    );
    assert!(
        refused_text.contains("Tools sheet"),
        "refusal must direct the user to the Tools sheet: {refused_text}"
    );
    assert_eq!(tool_calls(&s.up), 1, "off turn must not call upstream web");

    // 2. Rust-native path: `webMode: "on"` without `webChip` offers tavily_search even on a plain prompt.
    let (ns, engine) = native_setup(A, ADMIN).await;
    let plain_on = serde_json::json!({
        "mode": "chat",
        "spaceId": "chat",
        "message": "Write a haiku about cedar trees.",
        "history": [],
        "webMode": "on"
    });
    let (status, text) = chat(&ns, &plain_on).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        ns.core.turns.lock().unwrap().is_empty(),
        "prepared natively: {text}"
    );
    assert!(
        web_tools_offered(&engine, &text).contains(&"tavily_search".to_owned()),
        "webMode=on must offer tavily_search natively: {text}"
    );

    // Rust-native `webMode: "off"` even with stray `webChip: true` offers no web tools.
    let off_native = serde_json::json!({
        "mode": "chat",
        "spaceId": "chat",
        "message": MESSAGE,
        "history": [],
        "webMode": "off",
        "webChip": true
    });
    let (status, text) = chat(&ns, &off_native).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(web_tools_offered(&engine, &text), Vec::<String>::new());
    assert_eq!(tool_calls(&ns.up), 0);
}

/// #3992: Admin/account permissions always win over `webMode: "on"`.
/// When all curated web-search tools are blocked in `tool_policies`, `webMode: "on"` must not enable web search
/// on either the deferred relay path or the Rust-native path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn account_without_web_permission_plus_web_mode_on_stays_off_3992() {
    let _serial = SERIAL.lock().await;
    let block_web = |dir: &std::path::Path| {
        let db = server_store::rusqlite::Connection::open(dir.join("cowork.db")).unwrap();
        for tool in ["tavily_search", "tavily_extract", "tavily_research"] {
            db.execute(
                "INSERT OR REPLACE INTO tool_policies(user_id,tool,mode,updated_at) VALUES(?1,?2,?3,1)",
                (A, tool, "block"),
            )
            .unwrap();
        }
    };

    // 1. Deferred relay path: even with webMode=on, front refuses the web tool call.
    let s = setup(A, ADMIN, "native").await;
    block_web(s._dir.path());
    let on_body = serde_json::json!({
        "message": MESSAGE,
        "history": [],
        "webMode": "on"
    });
    let (status, answer) = deferred(&s, on_body.clone()).await;
    assert_eq!(status, 200);
    let refused_text = answer["text"].as_str().unwrap_or("");
    assert!(
        refused_text.contains("not allowed for this account"),
        "expected account-blocked refusal, got: {refused_text}"
    );
    assert!(
        !refused_text.to_lowercase().contains("web chip"),
        "refusal must not mention removed Web chip: {refused_text}"
    );
    assert_eq!(tool_calls(&s.up), 0, "blocked account must never reach web");

    // 2. Rust-native path: even with webMode=on, no tavily_* tools are offered and nothing reaches web.
    let (ns, engine) = native_setup(A, ADMIN).await;
    block_web(ns._dir.path());
    let (status, text) = chat(
        &ns,
        &serde_json::json!({
            "mode": "chat",
            "spaceId": "chat",
            "message": MESSAGE,
            "history": [],
            "webMode": "on"
        }),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(
        web_tools_offered(&engine, &text),
        Vec::<String>::new(),
        "blocked account must not be offered web tools even with webMode=on: {text}"
    );
    assert_eq!(tool_calls(&ns.up), 0);
}

/// #3992 follow-up: partial account web block with `webMode: "on"` on BOTH Rust-native and deferred relay paths.
/// Covers:
/// 1) `tavily_extract` blocked while `tavily_search` allowed
/// 2) `tavily_search` blocked while `tavily_extract` allowed
/// 3) `tavily_research` blocked while `tavily_search` allowed
/// Asserts that the blocked tool is never offered, never callable even if the model names it, and
/// never listed in the footer, while the allowed tool executes cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_account_web_block_native_and_deferred_3992() {
    let _serial = SERIAL.lock().await;
    let cases: [(&str, &str, &str, &str); 3] = [
        (
            "tavily_extract",
            r#"{"urls":["https://qa.example/a"]}"#,
            "tavily_search",
            r#"{"query":"qa partial block search"}"#,
        ),
        (
            "tavily_search",
            r#"{"query":"qa partial block search"}"#,
            "tavily_extract",
            r#"{"urls":["https://qa.example/b"]}"#,
        ),
        (
            "tavily_research",
            r#"{"input":"qa partial block research"}"#,
            "tavily_search",
            r#"{"query":"qa partial block research fallback"}"#,
        ),
    ];

    // 1. Rust-native path: full snapshot with all three Tavily tools; model explicitly attempts BOTH tools.
    for (blocked_tool, blocked_args, allowed_tool, allowed_args) in cases {
        let (ns, engine) = native_setup(A, ADMIN).await;
        write_snapshot(
            &ns.front,
            ns._dir.path(),
            serde_json::json!({ "boxes": [{
                "id": "web-search",
                "label": "Web search",
                "description": "Search the web",
                "source": "mcp",
                "inApp": false,
                "server": "tavily",
                "tools": [
                    { "name": "tavily_search", "description": "Search the web", "write": false },
                    { "name": "tavily_extract", "description": "Extract a web page", "write": false },
                    { "name": "tavily_research", "description": "Research a topic", "write": false }
                ],
            }] }),
        );
        {
            let db =
                server_store::rusqlite::Connection::open(ns._dir.path().join("cowork.db")).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO tool_policies(user_id,tool,mode,updated_at) VALUES(?1,?2,?3,1)",
                (A, blocked_tool, "block"),
            )
            .unwrap();
        }
        *engine.forced_calls.lock().unwrap() =
            vec![(blocked_tool, blocked_args), (allowed_tool, allowed_args)];

        let (status, text) = chat(
            &ns,
            &serde_json::json!({
                "mode": "chat",
                "spaceId": "chat",
                "message": MESSAGE,
                "history": [],
                "webMode": "on"
            }),
        )
        .await;
        assert_eq!(status, 200, "case block={blocked_tool}: {text}");
        assert!(
            ns.core.turns.lock().unwrap().is_empty(),
            "native path must not defer: {text}"
        );
        let offered = web_tools_offered(&engine, &text);
        assert!(
            !offered.iter().any(|t| t == blocked_tool),
            "blocked {blocked_tool} must never be offered: {offered:?}"
        );
        assert!(
            offered.iter().any(|t| t == allowed_tool),
            "allowed {allowed_tool} must be offered: {offered:?}"
        );
        let executed: Vec<String> = ns
            .core
            .executed
            .lock()
            .unwrap()
            .iter()
            .filter_map(|v| v["name"].as_str().map(str::to_owned))
            .collect();
        assert!(
            !executed.iter().any(|t| t == blocked_tool),
            "blocked {blocked_tool} must never execute even when model names it: {executed:?}"
        );
        assert!(
            executed.iter().any(|t| t == allowed_tool),
            "allowed {allowed_tool} must execute: {executed:?}"
        );
        let evs = events(&text);
        for scope in evs.iter().filter(|e| e["type"] == "tools_scope") {
            let scope_text = scope["text"].as_str().unwrap_or("");
            assert!(
                !scope_text.contains(blocked_tool),
                "blocked tool name must not appear in footer: {scope}"
            );
        }
    }

    // 2. Rust deferred relay path (`POST /v1/mcp/call`): per-tool policy enforced fail-closed even while webMode=on.
    for (blocked_tool, blocked_args, allowed_tool, allowed_args) in cases {
        let s = setup(A, ADMIN, "native").await;
        {
            let db =
                server_store::rusqlite::Connection::open(s._dir.path().join("cowork.db")).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO tool_policies(user_id,tool,mode,updated_at) VALUES(?1,?2,?3,1)",
                (A, blocked_tool, "block"),
            )
            .unwrap();
        }
        let before_calls = tool_calls(&s.up);
        let blocked_body = serde_json::json!({
            "server": "tavily",
            "name": blocked_tool,
            "arguments": serde_json::from_str::<serde_json::Value>(blocked_args).unwrap(),
            "user": A,
            "write": false,
        })
        .to_string();
        let (st_blocked, ans_blocked) = store_call(s.front.store, &blocked_body).await;
        assert_eq!(st_blocked, 200);
        assert!(
            ans_blocked["text"]
                .as_str()
                .unwrap_or("")
                .contains("not allowed for this account"),
            "expected per-tool block refusal for {blocked_tool}, got {ans_blocked}"
        );
        assert_eq!(
            tool_calls(&s.up),
            before_calls,
            "blocked {blocked_tool} must never reach upstream MCP server"
        );

        let allowed_body = serde_json::json!({
            "server": "tavily",
            "name": allowed_tool,
            "arguments": serde_json::from_str::<serde_json::Value>(allowed_args).unwrap(),
            "user": A,
            "write": false,
        })
        .to_string();
        let (st_allowed, ans_allowed) = store_call(s.front.store, &allowed_body).await;
        assert_eq!(st_allowed, 200);
        assert_eq!(
            ans_allowed["text"], ANSWER,
            "allowed {allowed_tool} must succeed while {blocked_tool} is blocked: {ans_allowed}"
        );
        assert_eq!(tool_calls(&s.up), before_calls + 1);
    }
}
