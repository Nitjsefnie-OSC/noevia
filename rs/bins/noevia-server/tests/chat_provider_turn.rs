//! noevia#2996 stage A2: a plain provider row's turn through `POST /api/chat` of a real front, with
//! `NOEVIA_RUST_CHAT_PROVIDERS` off and on (the provider-row slice of the closed noevia-rs#607).
//! A fake core on a local port answers as Node; with the switch on it hands off the recorded `plain`
//! turn (node-turns.v1.json) re-pointed at a provider row, with the frame facts core's
//! `plainProviderRow` writes (no manager, no lease, no title, the hosted limit); a loopback stub
//! answers as the provider. Checked:
//! - switch off: the caps header is exactly today's (no `providers`), core runs the turn itself and
//!   the provider is never asked by the front;
//! - switch on: the caps name `providers`; the stub gets the one round without the local engine's
//!   lease header, with the row's key read through provider_key.rs `chat_row_key`: a key bound to
//!   the row and an unbound `enc:v1` key are sent as the bearer; a bound key copied to another row,
//!   from the shared file, or bound to another account sends no bearer; a frame whose address is not
//!   the row's ends with the native failure text before the stub is asked.
//!
//! Synthetic keys and data only; local ports only.
#![cfg(feature = "rust-storage-reads")]
#![allow(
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
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const FIXTURE: &str = include_str!("../../../crates/chat-turn/tests/fixtures/node-turns.v1.json");
const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const CODE: &str = "synthetic-chat-provider-code";
const ORIGIN: &str = "http://127.0.0.1:18021";
const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";
const START: &str = "0123456789abcdef0123456789abcdef";
const LEASE_PATH: &str = "/internal/inference-admission/lease/";
const HOSTED_SOURCE: &str = "Default for hosted providers";
/// The front's secrets key (synthetic).
const KEY: [u8; 32] = [7; 32];
/// Another account (the copied-key case).
const OTHER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

type UpBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

fn full(status: u16, ctype: &str, text: String) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .header("content-type", ctype)
        .body(Full::new(Bytes::from(text)).map_err(|e| match e {}).boxed())
        .unwrap()
}

fn json(status: u16, v: &JValue) -> Response<UpBody> {
    full(status, "application/json", js::stringify(v))
}

fn empty(status: u16) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()).map_err(|e| match e {}).boxed())
        .unwrap()
}

async fn listen<F, Fut>(f: F) -> SocketAddr
where
    F: Fn(Request<Incoming>) -> Fut + Send + Sync + Clone + 'static,
    Fut: std::future::Future<Output = Result<Response<UpBody>, std::io::Error>> + Send + 'static,
{
    listen_at("127.0.0.1:0", f).await
}

async fn listen_at<F, Fut>(at: &str, f: F) -> SocketAddr
where
    F: Fn(Request<Incoming>) -> Fut + Send + Sync + Clone + 'static,
    Fut: std::future::Future<Output = Result<Response<UpBody>, std::io::Error>> + Send + 'static,
{
    let listener = TcpListener::bind(at).await.unwrap();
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

async fn read_req(req: Request<Incoming>) -> (String, String, HashMap<String, String>, String) {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let headers = req
        .headers()
        .iter()
        .map(|(k, v)| {
            (
                k.to_string(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let body = req
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    (
        method,
        path,
        headers,
        String::from_utf8_lossy(&body).into_owned(),
    )
}

/// What the fake core and the provider stub saw.
#[derive(Default)]
struct Seen {
    /// The prepared frame core hands off next (set per turn).
    frame: Option<JValue>,
    /// The NDJSON event lines before it (the recording's).
    before: Vec<String>,
    caps: Vec<Option<String>>,
    /// Paths core was asked that it does not answer.
    unknown: Vec<String>,
    /// The provider's requests: path, its headers, its body.
    provider: Vec<(String, HashMap<String, String>, JValue)>,
    /// The provider's answer: the recorded round's frames.
    answer: Vec<JValue>,
    /// Optional per-request scripted answers (1st request uses index 0, etc.).
    answers: Vec<Vec<JValue>>,
    /// Bodies received by `/internal/chat/tools/execute`.
    tool_exec: Vec<JValue>,
}

type Shared = Arc<Mutex<Seen>>;

async fn core_service(
    s: Shared,
    req: Request<Incoming>,
) -> Result<Response<UpBody>, std::io::Error> {
    let (method, path, headers, body) = read_req(req).await;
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
            seen.caps
                .push(headers.get("x-noevia-chat-handoff-caps").cloned());
            let mut lines = seen.before.clone();
            // No frame: core runs the turn itself (Node's own answer, no hand-off).
            match seen.frame.clone() {
                Some(frame) => lines.push(format!("{}\n", js::stringify(&frame))),
                None => lines.push(format!(
                    "{}\n",
                    js::stringify(&js::obj([
                        ("type", js::s("token")),
                        ("text", js::s("Answered by Node.")),
                    ]))
                )),
            }
            Ok(full(200, "application/x-ndjson", lines.concat()))
        }
        "/internal/chat/native/tools-allowed" => ok(js::obj([("allowed", JValue::Bool(true))])),
        "/internal/chat/tools/execute" => {
            seen.tool_exec
                .push(wtf16::parse(&body).unwrap_or(JValue::Null));
            ok(js::obj([
                ("text", js::s("ERROR: blocked by test core")),
                ("failed", JValue::Bool(false)),
                ("notRun", JValue::Bool(true)),
            ]))
        }
        "/internal/chat/tools/target" => ok(js::obj([
            ("target", js::s("QA file")),
            ("kind", js::s("drive")),
        ])),
        "/internal/chat/tools/grant" => ok(js::obj([("granted", JValue::Bool(false))])),
        "/internal/chat/native/busy" => ok(js::obj([("busy", JValue::Bool(false))])),
        "/internal/chat/native/title-auto-named" => {
            ok(js::obj([("autoNamed", JValue::Bool(true))]))
        }
        "/internal/chat/skills/scrub" => ok(js::obj([
            ("changed", JValue::Arr(Vec::new())),
            ("removed", JValue::Arr(Vec::new())),
        ])),
        "/internal/chat/usage"
        | "/internal/chat/prefill"
        | "/internal/chat/native/title-save"
        | "/internal/chat/native/tools-unsupported"
        | "/internal/chat/native/gate-record" => Ok(empty(204)),
        _ => {
            seen.unknown.push(format!("{method} {path}"));
            Ok(json(404, &js::obj([("error", js::s("not found"))])))
        }
    }
}

async fn provider_service(
    s: Shared,
    req: Request<Incoming>,
) -> Result<Response<UpBody>, std::io::Error> {
    let (_method, path, headers, body) = read_req(req).await;
    let mut seen = s.lock().unwrap();
    let idx = seen.provider.len();
    seen.provider
        .push((path, headers, wtf16::parse(&body).unwrap_or(JValue::Null)));
    let frames = seen.answers.get(idx).unwrap_or(&seen.answer);
    let mut out = String::new();
    for f in frames {
        if f.get("done") == &JValue::Bool(true) {
            out.push_str("data: [DONE]\n\n");
        } else {
            out.push_str(&format!("data: {}\n\n", js::stringify(f)));
        }
    }
    Ok(full(200, "text/event-stream", out))
}

struct Front {
    _dir: tempfile::TempDir,
    app: Arc<noevia_server::App>,
    data: PathBuf,
    addr: SocketAddr,
    jar: String,
    csrf: String,
    user: String,
}

async fn front(core: SocketAddr, providers: Option<&str>) -> Front {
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
    if let Some(v) = providers {
        env.insert("NOEVIA_RUST_CHAT_PROVIDERS", v.into());
    }
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    let setup = format!(
        r#"{{"setupCode":"{CODE}","username":"owner","password":"synthetic chat provider password","diaryEnabled":false}}"#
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
        app,
        data,
        addr,
        jar,
        csrf,
        user,
    }
}

/// POST /api/chat: its status and its whole SSE body (the turn ends within 30 s or the test fails).
async fn chat(f: &Front, body: &str) -> (u16, String) {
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

/// POST /api/chat as [`chat`]; when its card shows, the account is locked (if `lock`) and the card answered "no":
/// that answer's status and the whole SSE body.
async fn chat_told_no(f: &Front, body: &str, lock: bool) -> (Option<u16>, String) {
    let post = |path: String, body: String| {
        Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "front.test")
            .header("origin", ORIGIN)
            .header("content-type", "application/json")
            .header("cookie", &f.jar)
            .header("x-csrf-token", &f.csrf)
            .body(Full::new(Bytes::from(body)))
            .unwrap()
    };
    let connect = || async {
        let stream = TcpStream::connect(f.addr).await.unwrap();
        let io = hyper_util::rt::TokioIo::new(stream);
        let (send, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
        tokio::spawn(conn);
        send
    };
    let mut turn = connect().await;
    let ask = post("/api/chat".into(), body.into());
    let mut stream = turn.send_request(ask).await.unwrap().into_body();
    let (mut out, mut told) = (String::new(), None);
    let whole = async {
        while let Some(Ok(frame)) = stream.frame().await {
            if let Ok(data) = frame.into_data() {
                out.push_str(&String::from_utf8_lossy(&data));
            }
            let card = out
                .split("\n\n")
                .filter_map(|e| wtf16::parse(e.strip_prefix("data: ")?).ok())
                .find(|e| e.get("type").as_str() == Some("tool_pending"))
                .and_then(|e| e.get("id").as_str().map(str::to_string));
            let (None, Some(id)) = (told, card) else {
                continue;
            };
            if lock {
                let now = noevia_server::identity::now_ms();
                f.app
                    .hermes_diary_bridge
                    .test_set_tenant_taint_times_for_verification(
                        &f.data,
                        &f.user,
                        now,
                        now + 86_400_000,
                    );
            }
            let no = r#"{"decision":"deny"}"#.to_string();
            let mut answer = connect().await;
            let res = answer
                .send_request(post(format!("/api/tool-approvals/{id}"), no))
                .await
                .unwrap();
            told = Some(res.status().as_u16());
        }
    };
    tokio::time::timeout(Duration::from_secs(30), whole)
        .await
        .expect("the turn did not end within 30 s");
    (told, out)
}

/// The recorded `plain` case's prepared frame as core's `plainProviderRow` would write it for `url`.
fn provider_frame(prepared: &JValue, id: &str, url: &str) -> JValue {
    let mut p = prepared.clone();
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
    js::set(&mut p, "upstreamUrl", js::s(url));
    #[allow(clippy::cast_precision_loss)]
    let now = noevia_server::identity::now_ms() as f64;
    js::set(&mut p, "startedAt", js::n(now));
    js::set(&mut p, "managerEnabled", JValue::Bool(false));
    js::set(&mut p, "modelLease", JValue::Bool(false));
    js::set(&mut p, "templateGate", JValue::Bool(false));
    js::set(
        &mut p,
        "runtimeLimit",
        js::obj([("tokens", js::n(32768.0)), ("source", js::s(HOSTED_SOURCE))]),
    );
    let mut chat = p.get("chat").clone();
    let mut title = chat.get("title").clone();
    js::set(&mut title, "enabled", JValue::Bool(false));
    js::set(&mut chat, "title", title);
    js::set(&mut p, "chat", chat);
    p
}

/// `enc:v2` bound to `owner`'s file (`None`: the shared file) and row `row`, under [`KEY`].
fn bound(owner: Option<&str>, row: &str, plain: &str, n: u8) -> String {
    let who = match owner {
        Some(a) => secret_envelope::Owner::Account(a),
        None => secret_envelope::Owner::Shared,
    };
    let b = secret_envelope::Binding::provider_key(who, row).unwrap();
    secret_envelope::seal_bound(&KEY, &[n; 12], plain.as_bytes(), &b).unwrap()
}

/// `enc:v1` under [`KEY`].
fn unbound(plain: &str) -> String {
    secret_envelope::seal(&KEY, &[9; 12], plain.as_bytes(), None).unwrap()
}

fn provider_row(id: &str, base: &str, key: &str) -> String {
    format!(r#"{{"id":"{id}","label":"QA provider","baseUrl":"{base}","apiKey":"{key}"}}"#)
}

/// The recorded `plain` case: its body, the event lines before the frame, the frame, the round's answer.
fn plain_case() -> (JValue, Vec<String>, JValue, Vec<JValue>) {
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases").clone() else {
        panic!("no cases")
    };
    let case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .expect("the plain case")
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

/// The account as core's preparation leaves it: its directory and the user message in the transcript.
fn prepare_account(f: &Front, body: &JValue) {
    server_projects::store::ensure_user_dir(&f.data, &f.user).unwrap();
    let chat_id = body.get("chatId").as_str().unwrap().to_string();
    server_projects::transcript::write(
        &f.data,
        &f.user,
        &chat_id,
        &[js::obj([
            ("role", js::s("user")),
            ("content", body.get("message").clone()),
        ])],
        &server_projects::transcript::Base::Any,
        None,
    )
    .unwrap();
}

/// One front process per binary run (the admission authority is process-wide): the switch-off front
/// first, then the switch-on one, in one test so they never overlap.
#[tokio::test(flavor = "multi_thread")]
async fn provider_row_turns_stay_in_node_with_the_switch_off_and_run_here_with_it_on() {
    std::env::remove_var("DEFAULT_PROVIDER_ID");
    std::env::remove_var("SECRETS_KEY_PREVIOUS");
    // The front's admission authority needs a Node start to issue leases under.
    engine_admission::authority::global()
        .node_session("qa-chat-provider-boot", 1)
        .unwrap();
    let (body, before, prepared, answer) = plain_case();
    let seen: Shared = Arc::new(Mutex::new(Seen {
        before,
        answer,
        ..Seen::default()
    }));
    let s = Arc::clone(&seen);
    let core = listen(move |r| core_service(Arc::clone(&s), r)).await;
    let s = Arc::clone(&seen);
    let provider = listen(move |r| provider_service(Arc::clone(&s), r)).await;
    let base = format!("http://{provider}/v1");
    let url = format!("{base}/chat/completions");

    // --- Switch off: today's caps, core keeps the turn, the front never calls the row.
    for off in [None, Some("0")] {
        let f = front(core, off).await;
        prepare_account(&f, &body);
        let dir = f.data.join("users").join(&f.user);
        std::fs::create_dir_all(&dir).unwrap();
        let key = bound(Some(&f.user), "qa-provider", "sk-qa-bound-private", 1);
        std::fs::write(
            dir.join("providers.json"),
            format!(
                r#"{{"providers":[{}]}}"#,
                provider_row("qa-provider", &base, &key)
            ),
        )
        .unwrap();
        {
            let mut s = seen.lock().unwrap();
            s.frame = None;
            s.caps.clear();
        }
        let (status, sse) = chat(&f, &js::stringify(&body)).await;
        assert_eq!(status, 200, "{sse}");
        let s = seen.lock().unwrap();
        assert_eq!(
            s.caps,
            vec![Some(chat_turn::handoff::HANDOFF_CAPS.to_string())],
            "{off:?}"
        );
        assert!(s.provider.is_empty(), "the front called the row: {off:?}");
        assert!(sse.contains("Answered by Node."), "{off:?}: {sse}");
    }

    // --- Switch on: the front runs a plain provider row's turn, its key read through chat_row_key.
    let f = front(core, Some("1")).await;
    prepare_account(&f, &body);
    let dir = f.data.join("users").join(&f.user);
    std::fs::create_dir_all(&dir).unwrap();
    let mine = bound(Some(&f.user), "qa-provider", "sk-qa-bound-private", 1);
    let team = bound(None, "qa-shared", "sk-qa-bound-shared", 2);
    let foreign = bound(Some(OTHER), "qa-foreign", "sk-qa-other-account", 3);
    std::fs::write(
        dir.join("providers.json"),
        format!(
            r#"{{"providers":[{}]}}"#,
            [
                provider_row("qa-provider", &base, &mine),
                provider_row("qa-unbound", &base, &unbound("sk-qa-unbound")),
                provider_row("qa-moved", &base, &mine),
                provider_row("qa-shared-copy", &base, &team),
                provider_row("qa-foreign", &base, &foreign),
            ]
            .join(",")
        ),
    )
    .unwrap();
    std::fs::write(
        f.data.join("shared-providers.json"),
        format!(
            r#"{{"providers":[{}]}}"#,
            provider_row("qa-shared", &base, &team)
        ),
    )
    .unwrap();
    let caps = format!("{},providers", chat_turn::handoff::HANDOFF_CAPS);
    for (row, bearer) in [
        ("qa-provider", Some("Bearer sk-qa-bound-private")),
        ("qa-shared", Some("Bearer sk-qa-bound-shared")),
        ("qa-unbound", Some("Bearer sk-qa-unbound")),
        ("qa-moved", None),
        ("qa-shared-copy", None),
        ("qa-foreign", None),
    ] {
        {
            let mut s = seen.lock().unwrap();
            s.frame = Some(provider_frame(&prepared, row, &url));
            s.caps.clear();
            s.provider.clear();
        }
        let (status, sse) = chat(&f, &js::stringify(&body)).await;
        assert_eq!(status, 200, "{row}: {sse}");
        let s = seen.lock().unwrap();
        assert_eq!(s.caps, vec![Some(caps.clone())], "{row}");
        assert_eq!(
            s.provider.len(),
            1,
            "{row}: one round; core asked {:?}; {sse}",
            s.unknown
        );
        let (path, headers, sent) = &s.provider[0];
        assert_eq!(path, "/v1/chat/completions", "{row}");
        assert_eq!(sent.get("model").as_str(), Some("qa-model"), "{row}");
        assert_eq!(
            headers.get("authorization").map(String::as_str),
            bearer,
            "{row}"
        );
        assert!(
            !headers.contains_key("x-noevia-lease"),
            "{row}: no local lease on a provider row"
        );
        assert!(sse.contains("Hello from "), "{row}: {sse}");
        assert!(
            sse.contains(HOSTED_SOURCE),
            "{row}: the hosted limit reaches the context event: {sse}"
        );
        assert!(
            !sse.contains(chat_turn::native::FAILED_TEXT),
            "{row}: {sse}"
        );
        assert!(!sse.contains("sk-qa-"), "{row}: a key reached the client");
    }

    // A frame whose address is not the row's: the native failure text, the provider never asked.
    {
        let mut s = seen.lock().unwrap();
        s.frame = Some(provider_frame(
            &prepared,
            "qa-provider",
            "http://127.0.0.1:9/v1/chat/completions",
        ));
        s.provider.clear();
    }
    let (status, sse) = chat(&f, &js::stringify(&body)).await;
    assert_eq!(status, 200, "{sse}");
    assert!(sse.contains(chat_turn::native::FAILED_TEXT), "{sse}");
    assert!(!sse.contains("Hello from "), "{sse}");
    assert!(seen.lock().unwrap().provider.is_empty());

    // noevia#4217: a plain custom provider row (`Plan::Provider`) marks every tool-bridge call with
    // `"egress": true` + `turnFence`, and refuses tool calls without a turn fence before reaching core.
    let done_answer = seen.lock().unwrap().answer.clone();
    let tool_round = vec![
        js::obj([(
            "choices",
            JValue::Arr(vec![js::obj([(
                "delta",
                js::obj([(
                    "tool_calls",
                    JValue::Arr(vec![js::obj([
                        ("index", js::n(0.0)),
                        ("id", js::s("call_4217")),
                        ("type", js::s("function")),
                        (
                            "function",
                            js::obj([
                                ("name", js::s("nc_webdav_read_file")),
                                ("arguments", js::s(r#"{"path":"/Diary/2026-12-01.md"}"#)),
                            ]),
                        ),
                    ])]),
                )]),
            )])]),
        )]),
        js::obj([(
            "choices",
            JValue::Arr(vec![js::obj([
                ("delta", js::obj::<&str>([])),
                ("finish_reason", js::s("tool_calls")),
            ])]),
        )]),
        js::obj([("done", JValue::Bool(true))]),
    ];

    let with_tool = |mut p: JValue, fence: Option<&str>| {
        js::set(
            &mut p,
            "tools",
            JValue::Arr(vec![js::obj([
                ("type", js::s("function")),
                (
                    "function",
                    js::obj([
                        ("name", js::s("nc_webdav_read_file")),
                        ("parameters", js::obj([("type", js::s("object"))])),
                    ]),
                ),
            ])]),
        );
        js::set(&mut p, "routes", JValue::Arr(Vec::new()));
        let mut chat = p.get("chat").clone();
        js::set(&mut chat, "key", js::s("qa-chat-4217"));
        if let Some(tok) = fence {
            js::set(&mut chat, "turnFence", js::s(tok));
        } else {
            js::set(&mut chat, "turnFence", JValue::Null);
        }
        js::set(&mut p, "chat", chat);
        p
    };

    // Fenced Plan::Provider turn: tool bridge receives `"egress": true` and the turn's fence token.
    let token = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
    {
        let mut s = seen.lock().unwrap();
        s.frame = Some(with_tool(
            provider_frame(&prepared, "qa-provider", &url),
            Some(token),
        ));
        s.provider.clear();
        s.tool_exec.clear();
        s.answers = vec![tool_round.clone(), done_answer.clone()];
    }
    let (status, sse) = chat(&f, &js::stringify(&body)).await;
    assert_eq!(status, 200, "{sse}");
    assert!(!sse.contains(chat_turn::native::FAILED_TEXT), "{sse}");
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.provider.len(), 2, "expected tool + final rounds: {sse}");
        assert_eq!(s.tool_exec.len(), 1, "expected 1 tool execute call: {sse}");
        let exec = &s.tool_exec[0];
        assert_eq!(
            exec.get("egress"),
            &JValue::Bool(true),
            "{}",
            js::stringify(exec)
        );
        assert_eq!(
            exec.get("turnFence").get("token").as_str(),
            Some(token),
            "{}",
            js::stringify(exec)
        );
    }

    // Unfenced Plan::Provider turn: tool call is refused before reaching core.
    {
        let mut s = seen.lock().unwrap();
        s.frame = Some(with_tool(
            provider_frame(&prepared, "qa-provider", &url),
            None,
        ));
        s.provider.clear();
        s.tool_exec.clear();
        s.answers = vec![tool_round, done_answer];
    }
    let (status, sse) = chat(&f, &js::stringify(&body)).await;
    assert_eq!(status, 200, "{sse}");
    assert!(!sse.contains(chat_turn::native::FAILED_TEXT), "{sse}");
    {
        let s = seen.lock().unwrap();
        assert_eq!(
            s.provider.len(),
            2,
            "expected tool + final rounds without early failure: {sse}"
        );
        assert!(
            s.tool_exec.is_empty(),
            "unfenced Plan::Provider tool call reached core: {sse}"
        );
    }

    // A "no" while the account is locked (plain_no.rs): the chat goes on, and the address outside, which it
    // had used until then, is not asked again. `ip6-localhost` is a name the lock counts as outside.
    let s = Arc::clone(&seen);
    let outside = listen_at("[::1]:0", move |r| provider_service(Arc::clone(&s), r)).await;
    let base = format!("http://ip6-localhost:{}/v1", outside.port());
    std::fs::write(
        dir.join("providers.json"),
        format!(
            r#"{{"providers":[{}]}}"#,
            provider_row("qa-provider", &base, &mine)
        ),
    )
    .unwrap();
    let write_round = wtf16::parse(
        r#"[{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"qa-call","type":"function","function":{"name":"drive_trash_file","arguments":"{\"fileId\":\"qa\"}"}}]}}]},{"choices":[{"delta":{},"finish_reason":"tool_calls"}]},{"done":true}]"#,
    )
    .unwrap();
    let JValue::Arr(write_round) = write_round else {
        panic!("not a round")
    };
    for (lock, asked) in [(false, 2), (true, 1)] {
        let url = format!("{base}/chat/completions");
        let mut p = provider_frame(&prepared, "qa-provider", &url);
        let mut turn = p.get("turn").clone();
        js::set(&mut turn, "declineEndsReply", JValue::Bool(false));
        js::set(&mut p, "turn", turn);
        let mut chat = p.get("chat").clone();
        js::set(&mut chat, "turnFence", js::s(token));
        js::set(&mut p, "chat", chat);
        {
            let mut s = seen.lock().unwrap();
            s.frame = Some(p);
            s.provider.clear();
            s.tool_exec.clear();
            let last = s.answer.clone();
            s.answers = vec![write_round.clone(), last];
        }
        let (told, sse) = chat_told_no(&f, &js::stringify(&body), lock).await;
        assert_eq!(told, Some(200), "locked {lock}: {sse}");
        let s = seen.lock().unwrap();
        assert_eq!(s.provider.len(), asked, "locked {lock}: {sse}");
        assert!(s.tool_exec.is_empty(), "locked {lock}: the tool ran: {sse}");
        assert_eq!(sse.contains("Hello from "), !lock, "locked {lock}: {sse}");
    }
}
