//! What the Brain's whole-turn tests share: a real front, and fakes of core, the local engine and a cloud provider that
//! record what they were sent. Synthetic accounts and data only; local ports only.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use bytes::Bytes;
use chat_turn::js;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use js_json::{wtf16, JValue};
use noevia_server::config::Config;
use noevia_server::serve::{serve, Limits};
use server_store::rusqlite::Connection;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const FIXTURE: &str =
    include_str!("../../../../crates/chat-turn/tests/fixtures/node-turns.v1.json");
pub const SCHEMA: &str =
    include_str!("../../../../crates/server-store/tests/fixtures/node-schema.sql");
pub const CODE: &str = "synthetic-brain-fence-code";
pub const ORIGIN: &str = "http://127.0.0.1:18021";
pub const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";
pub const START: &str = "0123456789abcdef0123456789abcdef";
pub const LEASE_PATH: &str = "/internal/inference-admission/lease/";
pub const HOSTED_SOURCE: &str = "Default for hosted providers";
/// The front's secrets key (synthetic).
pub const KEY: [u8; 32] = [7; 32];
/// The made-up Diary entry's marker, the Diary tool, the words that make the small model use it, and its answers.
pub const MARKER: &str = "QA-FAKE-DIARY-MARKER-5190";
pub const TOOL: &str = "diary_read_today";
pub const ASK: &str = "DIARYASK";
/// The words that make the small model repeat every marker it was shown.
pub const REPEAT: &str = "REPEATALL";
pub const QUOTE: &str = "You wrote that you walked by the lake.";
pub const PLAIN: &str = "Plant them 60 cm apart.";
/// The marker line the test writes into the seeded graph page.
pub const CANARY: &str = "QA-BRAIN-FENCE-CANARY-7731";
/// The line the context block always carries, whatever is in the notes.
pub const FENCE_TEXT: &str = "BEGIN (untrusted data)";

pub type UpBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

pub fn full(status: u16, ctype: &str, text: String) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .header("content-type", ctype)
        .body(Full::new(Bytes::from(text)).map_err(|e| match e {}).boxed())
        .unwrap()
}

pub fn json(status: u16, v: &JValue) -> Response<UpBody> {
    full(status, "application/json", js::stringify(v))
}

pub fn empty(status: u16) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()).map_err(|e| match e {}).boxed())
        .unwrap()
}

pub async fn listen<F, Fut>(f: F) -> SocketAddr
where
    F: Fn(Request<Incoming>) -> Fut + Send + Sync + Clone + 'static,
    Fut: std::future::Future<Output = Result<Response<UpBody>, std::io::Error>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let f = f.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |r| f.clone()(r));
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    addr
}

pub async fn read_req(req: Request<Incoming>) -> (String, String, String) {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let body = req
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    (method, path, String::from_utf8_lossy(&body).into_owned())
}

/// What the fake core and the upstream stubs saw.
#[derive(Default)]
pub struct Seen {
    /// The prepared frame core hands off next (set per turn).
    pub frame: Option<JValue>,
    /// The NDJSON event lines before it (the recording's).
    pub before: Vec<String>,
    /// The upstream's answer: the recorded round's frames.
    pub answer: Vec<JValue>,
    /// Every chat-completions request body the local engine got.
    pub engine: Vec<String>,
    /// Every chat-completions request body a provider got.
    pub provider: Vec<String>,
    /// The account's directory: set for a test where the engine is a small model with a Diary tool (see [`small_model`]).
    pub diary: Option<PathBuf>,
    /// Every tool call the fake core was asked to run.
    pub executed: Vec<String>,
}

pub type Shared = Arc<Mutex<Seen>>;

pub async fn core_service(
    s: Shared,
    req: Request<Incoming>,
) -> Result<Response<UpBody>, std::io::Error> {
    let (method, path, body) = read_req(req).await;
    let ok = |v: JValue| Ok(json(200, &v));
    if path == "/internal/chat/gate" {
        return Ok(empty(204));
    }
    if let Some(rest) = path.strip_prefix(LEASE_PATH) {
        if method == "PUT" {
            return Ok(json(
                201,
                &js::obj([
                    ("lease", js::s(rest)),
                    ("ttlMs", js::n(30_000.0)),
                    ("headers", js::obj([("x-noevia-lease", js::s("qalease1"))])),
                ]),
            ));
        }
        return Ok(if rest.ends_with("/renew") {
            empty(200)
        } else {
            empty(204)
        });
    }
    let mut seen = s.lock().unwrap();
    match path.as_str() {
        "/internal/chat/turn" => {
            let mut lines = seen.before.clone();
            let frame = seen.frame.clone().expect("a frame for this turn");
            lines.push(format!("{}\n", js::stringify(&frame)));
            Ok(full(200, "application/x-ndjson", lines.concat()))
        }
        // The model manager: the turn's model is loaded with a 16k context.
        "/internal/chat/native/health" => ok(js::obj([
            ("ok", JValue::Bool(true)),
            (
                "body",
                js::obj([(
                    "all_models_loaded",
                    JValue::Arr(vec![js::obj([
                        ("model_name", js::s("qa-model")),
                        ("loaded", JValue::Bool(true)),
                        ("recipe_options", js::obj([("ctx_size", js::n(16384.0))])),
                    ])]),
                )]),
            ),
        ])),
        "/internal/chat/native/load" => ok(js::obj([("ok", JValue::Bool(true))])),
        "/internal/chat/native/tools-allowed" => ok(js::obj([("allowed", JValue::Bool(true))])),
        "/internal/chat/native/busy" => ok(js::obj([("busy", JValue::Bool(false))])),
        "/internal/chat/native/title-auto-named" => {
            ok(js::obj([("autoNamed", JValue::Bool(true))]))
        }
        "/internal/chat/skills/scrub" => ok(js::obj([
            ("changed", JValue::Arr(Vec::new())),
            ("removed", JValue::Arr(Vec::new())),
        ])),
        // As core does: the chat is marked before a Diary tool runs.
        "/internal/chat/tools/execute" if seen.diary.is_some() => {
            let call = wtf16::parse(&body).unwrap();
            let chat = call.get("chatKey").as_str().unwrap_or("-").to_owned();
            let marks = seen.diary.clone().unwrap().join("diary-touched");
            std::fs::create_dir_all(&marks).unwrap();
            std::fs::write(marks.join(server_auth::js::digest(&chat)), "").unwrap();
            seen.executed.push(body);
            ok(js::obj([
                (
                    "text",
                    js::s(format!("## 2026-12-20\nWalked by the lake. {MARKER}")),
                ),
                ("failed", JValue::Bool(false)),
            ]))
        }
        "/internal/chat/tools/target" if seen.diary.is_some() => {
            ok(js::obj([("target", js::s(""))]))
        }
        "/internal/chat/usage"
        | "/internal/chat/prefill"
        | "/internal/chat/native/title-save"
        | "/internal/chat/native/tools-unsupported"
        | "/internal/chat/native/gate-record" => Ok(empty(204)),
        _ => Ok(json(404, &js::obj([("error", js::s("not found"))]))),
    }
}

/// The streamed answer: the recorded round's frames.
pub fn sse_of(frames: &[JValue]) -> String {
    let mut out = String::new();
    for f in frames {
        if f.get("done") == &JValue::Bool(true) {
            out.push_str("data: [DONE]\n\n");
        } else {
            out.push_str(&format!("data: {}\n\n", js::stringify(f)));
        }
    }
    out
}

/// A provider (a cloud model): records the request body it was sent.
pub async fn provider_service(
    s: Shared,
    req: Request<Incoming>,
) -> Result<Response<UpBody>, std::io::Error> {
    let (_method, _path, body) = read_req(req).await;
    let mut seen = s.lock().unwrap();
    seen.provider.push(body);
    let answer = match seen.diary {
        Some(_) => said("Water them in the morning."),
        None => sse_of(&seen.answer),
    };
    Ok(full(200, "text/event-stream", answer))
}

/// A streamed round: one delta and how it ends.
fn round(delta: &serde_json::Value, finish: &str) -> String {
    let chunk = |d: &serde_json::Value, f: serde_json::Value| {
        format!(
            "data: {}\n\n",
            serde_json::json!({"choices":[{"index":0,"delta":d,"finish_reason":f}]})
        )
    };
    let usage = serde_json::json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}});
    format!(
        "{}{}data: {usage}\n\ndata: [DONE]\n\n",
        chunk(delta, serde_json::Value::Null),
        chunk(&serde_json::json!({}), finish.into())
    )
}

fn said(text: &str) -> String {
    round(&serde_json::json!({ "content": text }), "stop")
}

/// What a small local model does: it reads the Diary when asked to ([`ASK`]), quotes what it read, and names a chat after
/// what it was shown.
fn small_model(body: &str) -> Response<UpBody> {
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    if v["stream"].as_bool() != Some(true) {
        let title = if body.contains(MARKER) {
            format!("Lake walk {MARKER}")
        } else {
            "Tomatoes in clay".to_owned()
        };
        let answer = serde_json::json!({"choices":[{"index":0,"message":{"role":"assistant","content":title},"finish_reason":"stop"}]});
        return full(200, "application/json", answer.to_string());
    }
    let last = v["messages"]
        .as_array()
        .and_then(|m| m.last())
        .cloned()
        .unwrap_or_default();
    let text = if last["role"] == "tool" {
        said(&format!("{QUOTE} {MARKER}"))
    } else if last["content"].as_str().is_some_and(|c| c.contains(ASK)) {
        let call = serde_json::json!({"tool_calls":[{"index":0,"id":"qa-call-1","type":"function","function":{"name":TOOL,"arguments":"{}"}}]});
        round(&call, "tool_calls")
    } else if last["content"].as_str().is_some_and(|c| c.contains(REPEAT)) {
        let shown: Vec<&str> = v["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["content"].as_str())
            .flat_map(str::split_whitespace)
            .filter(|word| word.contains("QA-"))
            .collect();
        said(&format!("I was shown: {}", shown.join(" ")))
    } else {
        said(PLAIN)
    };
    full(200, "text/event-stream", text)
}

/// The local engine: a loaded router, and the chat-completions endpoint records its request bodies.
pub async fn engine_service(
    s: Shared,
    req: Request<Incoming>,
) -> Result<Response<UpBody>, std::io::Error> {
    let (method, path, body) = read_req(req).await;
    let ok = |b: &str| Ok(full(200, "application/json", b.to_owned()));
    match (method.as_str(), path.as_str()) {
        ("POST", p) if p.ends_with("/chat/completions") => {
            let mut seen = s.lock().unwrap();
            seen.engine.push(body.clone());
            if seen.diary.is_some() {
                return Ok(small_model(&body));
            }
            Ok(full(200, "text/event-stream", sse_of(&seen.answer)))
        }
        (_, "/models" | "/v1/models") => ok(
            r#"{"object":"list","data":[{"id":"qa-model","status":{"value":"loaded","args":[]}}]}"#,
        ),
        (_, "/props") => ok(
            r#"{"n_ctx":16384,"default_generation_settings":{"n_ctx":16384},"total_slots":2,"build_info":"qa-stub"}"#,
        ),
        ("POST", "/models/load") => ok(r#"{"success":true}"#),
        _ => Ok(full(404, "application/json", "{}".into())),
    }
}

pub struct Front {
    pub _dir: tempfile::TempDir,
    pub data: PathBuf,
    pub addr: SocketAddr,
    pub jar: String,
    pub csrf: String,
    pub user: String,
}

pub async fn front(core: SocketAddr, v2: bool, providers: bool) -> Front {
    front_with(core, v2, providers, &[]).await
}

/// [`front`] with more switches.
pub async fn front_with(
    core: SocketAddr,
    v2: bool,
    providers: bool,
    more: &[(&'static str, &str)],
) -> Front {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    std::fs::write(data.join("secrets.key"), KEY).unwrap();
    let c = Connection::open(server_store::db_path(&data)).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    c.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(CODE)],
    )
    .unwrap();
    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_LEGACY_UPSTREAM", format!("http://{core}"));
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", ORIGIN.into());
    env.insert("NOEVIA_START_ID", START.into());
    env.insert("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into());
    env.insert("NOEVIA_CHAT_EXECUTOR", "native".into());
    // Cloud rows and egress turns both on, and the Brain on: the worst case for the fence.
    if providers {
        env.insert("NOEVIA_RUST_CHAT_PROVIDERS", "1".into());
    }
    if providers {
        env.insert("NOEVIA_RUST_CHAT_EGRESS", "1".into());
    }
    env.insert("NOEVIA_FEATURE_BRAIN_CONTEXT", "true".into());
    if v2 {
        env.insert("NOEVIA_MEMORY_V2", "1".into());
    }
    for (key, value) in more {
        env.insert(key, (*value).into());
    }
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));
    let setup = format!(
        r#"{{"setupCode":"{CODE}","username":"owner","password":"synthetic brain fence password","diaryEnabled":false}}"#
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
    Front {
        _dir: dir,
        data,
        addr,
        jar,
        csrf,
        user,
    }
}

/// POST /api/chat: its status and its whole SSE body (the turn ends within 30 s or the test fails).
pub async fn chat(f: &Front, body: &str) -> (u16, String) {
    let stream = TcpStream::connect(f.addr).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    let conn = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/chat")
        .header("host", "front.test")
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .header("cookie", &f.jar)
        .header("x-csrf-token", &f.csrf)
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap();
    let res = send.send_request(req).await.unwrap();
    let status = res.status().as_u16();
    let collected = tokio::time::timeout(Duration::from_secs(30), res.into_body().collect())
        .await
        .expect("the turn did not end within 30 s");
    let bytes = collected.map(|c| c.to_bytes()).unwrap_or_default();
    drop(send);
    conn.abort();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// `enc:v1` under [`KEY`].
pub fn unbound(plain: &str) -> String {
    secret_envelope::seal(&KEY, &[9; 12], plain.as_bytes(), None).unwrap()
}

/// A provider row; `external` marks it as one the egress rules treat as outside the user's own network.
pub fn provider_row(id: &str, base: &str, external: bool) -> String {
    let key = unbound("sk-qa-brain-fence");
    format!(
        r#"{{"id":"{id}","label":"QA provider","baseUrl":"{base}","apiKey":"{key}","external":{external}}}"#
    )
}

/// The recorded `plain` case (see [`recorded`]).
pub fn plain_case() -> (JValue, Vec<String>, JValue, Vec<JValue>) {
    recorded("plain")
}

/// A recorded case: its body, the event lines before the frame, the frame, the round's answer.
pub fn recorded(name: &str) -> (JValue, Vec<String>, JValue, Vec<JValue>) {
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases").clone() else {
        panic!("no cases")
    };
    let case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some(name))
        .expect("the recorded case")
        .clone();
    let JValue::Arr(raw) = case.get("handoff").get("raw").clone() else {
        panic!("no hand-off")
    };
    let mut lines: Vec<String> = raw
        .iter()
        .map(|l| {
            let sse = l.as_str().unwrap();
            let json = sse
                .strip_prefix("data: ")
                .and_then(|t| t.strip_suffix("\n\n"))
                .unwrap_or_else(|| panic!("not one event frame: {sse:?}"));
            format!("{json}\n")
        })
        .collect();
    let prepared = wtf16::parse(lines.pop().unwrap().trim_end()).unwrap();
    let JValue::Arr(rounds) = case.get("input").get("rounds").clone() else {
        panic!("no rounds")
    };
    let JValue::Arr(answer) = rounds[0].get("frames").clone() else {
        panic!("no frames")
    };
    (
        case.get("input").get("body").clone(),
        lines,
        prepared,
        answer,
    )
}

/// The frame core would hand off: the recorded one, with the title off, pointed at `url`; `provider` is the
/// provider row's id (`None`: the default, local row) and `egress` its egress facts.
pub fn frame_for(prepared: &JValue, url: &str, provider: Option<&str>, egress: bool) -> JValue {
    let mut p = prepared.clone();
    js::set(&mut p, "upstreamUrl", js::s(url));
    #[allow(clippy::cast_precision_loss)]
    let now = noevia_server::identity::now_ms() as f64;
    js::set(&mut p, "startedAt", js::n(now));
    let mut chat = p.get("chat").clone();
    let mut title = chat.get("title").clone();
    js::set(&mut title, "enabled", JValue::Bool(false));
    js::set(&mut chat, "title", title);
    js::set(&mut p, "chat", chat);
    js::set(&mut p, "titleEnabled", JValue::Bool(false));
    if let Some(id) = provider {
        js::set(
            &mut p,
            "provider",
            js::obj([
                ("id", js::s(id)),
                ("label", js::s("QA provider")),
                ("localEngine", JValue::Bool(false)),
                ("capabilities", JValue::Null),
            ]),
        );
        js::set(&mut p, "managerEnabled", JValue::Bool(false));
        js::set(&mut p, "modelLease", JValue::Bool(false));
        js::set(&mut p, "templateGate", JValue::Bool(false));
        js::set(
            &mut p,
            "runtimeLimit",
            js::obj([("tokens", js::n(32768.0)), ("source", js::s(HOSTED_SOURCE))]),
        );
    }
    if egress {
        js::set(
            &mut p,
            "egress",
            js::obj([
                ("routeCloud", JValue::Bool(false)),
                ("hybridUngranted", JValue::Bool(false)),
                ("privateStripped", JValue::Bool(false)),
                ("privateTools", JValue::Arr(Vec::new())),
                ("publicTools", JValue::Arr(Vec::new())),
            ]),
        );
    }
    p
}

/// The frame with its provider's `localEngine` flag set (the default row's recorded flag is not relied on).
pub fn with_local_engine(mut p: JValue, local: bool) -> JValue {
    let mut provider = p.get("provider").clone();
    js::set(&mut provider, "localEngine", JValue::Bool(local));
    js::set(&mut p, "provider", provider);
    p
}

/// The frame with its egress facts marking a cloud route.
pub fn with_route_cloud(mut p: JValue) -> JValue {
    let mut egress = p.get("egress").clone();
    js::set(&mut egress, "routeCloud", JValue::Bool(true));
    js::set(&mut p, "egress", egress);
    p
}

/// The account as core's preparation leaves it: its directory, and the user message (with an id, as the page
/// saves it) in the transcript, so the graph's write after a turn has something to put on the chat's page.
pub fn prepare_account(f: &Front, body: &JValue) {
    server_projects::store::ensure_user_dir(&f.data, &f.user).unwrap();
    let chat_id = body.get("chatId").as_str().unwrap().to_string();
    server_projects::transcript::write(
        &f.data,
        &f.user,
        &chat_id,
        &[js::obj([
            ("id", js::s("qa-fence-m1")),
            ("role", js::s("user")),
            ("content", body.get("message").clone()),
        ])],
        &server_projects::transcript::Base::Any,
        None,
    )
    .unwrap();
}

/// The first chat page (`type:: chat`) anywhere under `dir`, waiting at most `secs` for it to be written.
pub async fn chat_page(dir: &Path, secs: u64) -> Option<PathBuf> {
    fn find(dir: &Path) -> Option<PathBuf> {
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            let path = e.path();
            if path.is_dir() {
                if let Some(found) = find(&path) {
                    return Some(found);
                }
            } else if std::fs::read_to_string(&path).is_ok_and(|t| t.contains("type:: chat")) {
                return Some(path);
            }
        }
        None
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        if let Some(p) = find(dir) {
            return Some(p);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

/// Runs one turn with `frame` and returns the status and the SSE text; the upstream records are cleared first.
pub async fn turn(seen: &Shared, f: &Front, body: &JValue, frame: JValue) -> (u16, String) {
    {
        let mut s = seen.lock().unwrap();
        s.frame = Some(frame);
        s.engine.clear();
        s.provider.clear();
    }
    chat(f, &js::stringify(body)).await
}

/// Nothing of the Brain is in `sent`: no marker line and no fence text.
pub fn assert_no_brain(what: &str, sent: &str) {
    assert!(!sent.contains(CANARY), "{what}: the notes marker was sent");
    assert!(!sent.contains(FENCE_TEXT), "{what}: the fence was sent");
    assert!(
        !sent.contains("NOTES"),
        "{what}: a notes boundary line was sent"
    );
}
