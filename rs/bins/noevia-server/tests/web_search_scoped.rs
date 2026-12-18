//! End-to-end HTTP tests for `/api/web/search` and `/api/web/fetch` (`Scope::WebSearch`).
//!
//! Proves (synthetic data only, against a real `noevia-server` HTTP front and stub tool bridge):
//! - Scope isolation: `web_search` is standalone, reaches only `POST /api/web/search` and
//!   `POST /api/web/fetch`, never sets `Set-Cookie`, ignores incoming cookies, and rejects session
//!   cookies, device tokens, and other service scopes.
//! - Account web policy: when `"web-search"` is off in `account-preferences.json` OR the tool
//!   (`tavily_search` / `tavily_extract`) is blocked in `tool_policies`, returns 403 and sends
//!   ZERO requests to the backend.
//! - Diary egress gate: Diary/journal/private queries and URLs (including percent-encoded) return
//!   403 and send ZERO requests to the backend.
//! - Caps & sanitization: body > 8 KiB, query > 500 chars, unknown JSON fields, private/SSRF fetch
//!   URLs are rejected with ZERO backend calls; `max_results` is clamped to 5; HTML/script/style
//!   is stripped and output is capped to `MAX_SEARCH_TEXT_BYTES` / `MAX_FETCH_TEXT_BYTES`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use axum::{extract::State, routing::post, Json, Router};
use noevia_server::{
    config::Config,
    serve::{serve, Limits},
    web_search_routes::{MAX_FETCH_TEXT_BYTES, MAX_SEARCH_TEXT_BYTES},
    App,
};
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

const ADMIN: &str = "cccccccc-3333-4ccc-8ccc-cccccccccccc";
const COOKIE_ADMIN: &str = "cowork_session=qa-token-admin; cowork_csrf=csrf";
const DEVICE: &str = "nva_qa-device-token-0001";
const BRIDGE_SECRET: &str = "qa-synthetic-bridge-secret-0123456789";
const DAY: i64 = 86_400_000;

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now() -> i64 {
    noevia_server::identity::now_ms()
}

#[derive(Clone)]
struct StubState {
    calls: Arc<Mutex<Vec<Value>>>,
    reply_text: Arc<Mutex<String>>,
}

async fn stub_tool(State(st): State<StubState>, Json(body): Json<Value>) -> Json<Value> {
    st.calls.lock().unwrap().push(body);
    let text = st.reply_text.lock().unwrap().clone();
    Json(json!({ "text": text }))
}

struct Reply {
    status: u16,
    headers: String,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    fn has_set_cookie(&self) -> bool {
        self.headers
            .lines()
            .any(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
    }
}

async fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[String],
    body: &str,
) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for h in headers {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    s.write_all(head.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), s.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    Reply {
        status: h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        headers: h.to_string(),
        body: b.to_string(),
    }
}

fn bearer(token: &str) -> Vec<String> {
    vec![
        format!("Authorization: Bearer {token}"),
        "Content-Type: application/json".into(),
    ]
}

fn cookie(addr: SocketAddr, cookie: &str) -> Vec<String> {
    vec![
        format!("Cookie: {cookie}"),
        "X-CSRF-Token: csrf".into(),
        format!("Origin: http://{addr}"),
        "Content-Type: application/json".into(),
    ]
}

fn seed(dir: &Path) -> Connection {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS tool_policies (user_id TEXT NOT NULL, tool TEXT NOT NULL, mode TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY (user_id, tool));",
    )
    .unwrap();
    let n = now();
    db.execute(
        "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic QA','admin','x',?1,1,1)",
        [ADMIN],
    )
    .unwrap();
    db.execute(
        "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
        (hex("qa-token-admin"), ADMIN, hex("csrf"), n, n + DAY),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_grants VALUES('qa-device-grant',?1,'Mac',?2,?2,?3,'ip','ua')",
        (ADMIN, n, n + DAY),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-device-grant','access',?2,?3,NULL,NULL)",
        (hex(DEVICE), n, n + DAY),
    )
    .unwrap();
    db
}

fn write_tool_prefs(dir: &Path, user_id: &str, off: &[&str]) {
    let user_dir = server_projects::store::user_dir(dir, user_id).unwrap();
    std::fs::create_dir_all(&user_dir).unwrap();
    let prefs = json!({
        "version": 1,
        "tools": {
            "on": [],
            "off": off,
        }
    });
    std::fs::write(
        user_dir.join("account-preferences.json"),
        serde_json::to_string(&prefs).unwrap(),
    )
    .unwrap();
}

async fn boot(dir: &Path) -> (SocketAddr, StubState, oneshot::Sender<()>) {
    let stub = StubState {
        calls: Arc::new(Mutex::new(Vec::new())),
        reply_text: Arc::new(Mutex::new("Plain synthetic search result".to_owned())),
    };
    let stub_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stub_addr = stub_listener.local_addr().unwrap();
    let stub_router = Router::new()
        .route("/internal/research/tool", post(stub_tool))
        .with_state(stub.clone());
    tokio::spawn(async move {
        let _ = axum::serve(stub_listener, stub_router).await;
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", format!("http://{stub_addr}")),
        ("NOEVIA_PROJECT_STORE_TOKEN", BRIDGE_SECRET.into()),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("TRUST_PROXY", "true".into()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".into()),
    ]);
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let (stop, rx) = oneshot::channel();
    tokio::spawn(serve(listener, app, Limits::default(), async {
        let _ = rx.await;
    }));
    (addr, stub, stop)
}

async fn issue(addr: SocketAddr, label: &str, scopes: &[&str]) -> Reply {
    send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        &json!({ "label": label, "scopes": scopes }).to_string(),
    )
    .await
}

#[tokio::test]
async fn web_search_scope_isolation_and_no_cookies() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let (addr, stub, _stop) = boot(d.path()).await;

    // Combining web_search with another scope is rejected at mint time.
    let bad_mix = issue(addr, "bad-mix", &["web_search", "chat"]).await;
    assert_eq!(bad_mix.status, 400, "{}", bad_mix.body);

    // Mint dedicated web_search token and a separate chat token.
    let r_web = issue(addr, "hermes-web", &["web_search"]).await;
    assert_eq!(r_web.status, 201, "{}", r_web.body);
    let web_tok = r_web.json()["token"].as_str().unwrap().to_owned();

    let r_chat = issue(addr, "n8n-chat", &["chat"]).await;
    assert_eq!(r_chat.status, 201, "{}", r_chat.body);
    let chat_tok = r_chat.json()["token"].as_str().unwrap().to_owned();

    // Unauthenticated, session cookie only, device token, and chat service token are refused.
    let no_auth = send(
        addr,
        "POST",
        "/api/web/search",
        &["Content-Type: application/json".into()],
        r#"{"query":"rust"}"#,
    )
    .await;
    assert_eq!(no_auth.status, 401);

    let sess_only = send(
        addr,
        "POST",
        "/api/web/search",
        &cookie(addr, COOKIE_ADMIN),
        r#"{"query":"rust"}"#,
    )
    .await;
    assert_eq!(sess_only.status, 401);

    let dev_only = send(
        addr,
        "POST",
        "/api/web/search",
        &bearer(DEVICE),
        r#"{"query":"rust"}"#,
    )
    .await;
    assert_eq!(dev_only.status, 401);

    let wrong_scope = send(
        addr,
        "POST",
        "/api/web/search",
        &bearer(&chat_tok),
        r#"{"query":"rust"}"#,
    )
    .await;
    assert_eq!(wrong_scope.status, 403);

    // web_search token cannot reach other routes or non-POST methods.
    for (m, p) in [
        ("POST", "/api/chat"),
        ("GET", "/api/diary"),
        ("GET", "/api/brain/pages/Home"),
        ("GET", "/api/admin/service-tokens"),
        ("GET", "/api/web/search"),
        ("GET", "/api/web/fetch"),
    ] {
        let r = send(addr, m, p, &bearer(&web_tok), "").await;
        assert!(
            r.status == 403 || r.status == 405,
            "expected 403/405 for {m} {p}, got {} {}",
            r.status,
            r.body
        );
    }
    assert_eq!(
        stub.calls.lock().unwrap().len(),
        0,
        "refused calls must not reach backend"
    );

    // Valid web_search token works and never sets Set-Cookie (even when Cookie is sent).
    let mut hdrs = bearer(&web_tok);
    hdrs.push(format!("Cookie: {COOKIE_ADMIN}"));
    let ok = send(
        addr,
        "POST",
        "/api/web/search",
        &hdrs,
        r#"{"query":"rust tokio timeout","max_results":99}"#,
    )
    .await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert!(!ok.has_set_cookie(), "must never emit Set-Cookie");
    assert_eq!(ok.json()["ok"], true);
    assert_eq!(ok.json()["tool"], "tavily_search");
    let calls = stub.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["user"], ADMIN);
    assert_eq!(calls[0]["name"], "tavily_search");
    assert_eq!(calls[0]["args"]["max_results"], 5); // clamped to cap
}

#[tokio::test]
async fn account_web_off_and_per_tool_block_refuse_with_zero_backend_calls() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let (addr, stub, _stop) = boot(d.path()).await;

    let r_web = issue(addr, "hermes-web", &["web_search"]).await;
    let web_tok = r_web.json()["token"].as_str().unwrap().to_owned();

    // 1. Account toggles "web-search" OFF in saved preferences -> BOTH search and fetch refused.
    write_tool_prefs(d.path(), ADMIN, &["web-search"]);
    let r1 = send(
        addr,
        "POST",
        "/api/web/search",
        &bearer(&web_tok),
        r#"{"query":"rust releases"}"#,
    )
    .await;
    assert_eq!(r1.status, 403, "{}", r1.body);
    assert_eq!(r1.json()["code"], "web_search_disabled");

    let r2 = send(
        addr,
        "POST",
        "/api/web/fetch",
        &bearer(&web_tok),
        r#"{"url":"https://93.184.216.34/doc"}"#,
    )
    .await;
    assert_eq!(r2.status, 403, "{}", r2.body);
    assert_eq!(r2.json()["code"], "web_search_disabled");
    assert_eq!(
        stub.calls.lock().unwrap().len(),
        0,
        "web-search OFF must produce zero backend requests"
    );

    // 2. Re-enable "web-search" in prefs, but block tavily_search in tool_policies -> search blocked, fetch allowed.
    write_tool_prefs(d.path(), ADMIN, &[]);
    db.execute(
        "INSERT INTO tool_policies(user_id,tool,mode,updated_at) VALUES(?1,'tavily_search','block',1)",
        [ADMIN],
    )
    .unwrap();
    let r3 = send(
        addr,
        "POST",
        "/api/web/search",
        &bearer(&web_tok),
        r#"{"query":"rust releases"}"#,
    )
    .await;
    assert_eq!(r3.status, 403, "{}", r3.body);
    assert_eq!(r3.json()["code"], "web_tool_blocked");
    assert_eq!(stub.calls.lock().unwrap().len(), 0);

    let r4 = send(
        addr,
        "POST",
        "/api/web/fetch",
        &bearer(&web_tok),
        r#"{"url":"https://93.184.216.34/doc"}"#,
    )
    .await;
    assert_eq!(r4.status, 200, "{}", r4.body);
    assert_eq!(stub.calls.lock().unwrap().len(), 1);
    assert_eq!(stub.calls.lock().unwrap()[0]["name"], "tavily_extract");

    // 3. Reverse: allow tavily_search, block tavily_extract -> fetch blocked, search allowed.
    db.execute("DELETE FROM tool_policies", []).unwrap();
    db.execute(
        "INSERT INTO tool_policies(user_id,tool,mode,updated_at) VALUES(?1,'tavily_extract','block',1)",
        [ADMIN],
    )
    .unwrap();
    let r5 = send(
        addr,
        "POST",
        "/api/web/fetch",
        &bearer(&web_tok),
        r#"{"url":"https://93.184.216.34/doc"}"#,
    )
    .await;
    assert_eq!(r5.status, 403, "{}", r5.body);
    assert_eq!(r5.json()["code"], "web_tool_blocked");
    assert_eq!(stub.calls.lock().unwrap().len(), 1);

    let r6 = send(
        addr,
        "POST",
        "/api/web/search",
        &bearer(&web_tok),
        r#"{"query":"rust releases"}"#,
    )
    .await;
    assert_eq!(r6.status, 200, "{}", r6.body);
    assert_eq!(stub.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn diary_queries_and_urls_are_refused_before_any_backend_call() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let (addr, stub, _stop) = boot(d.path()).await;

    let r_web = issue(addr, "hermes-web", &["web_search"]).await;
    let web_tok = r_web.json()["token"].as_str().unwrap().to_owned();

    for q in [
        "what did I write in my diary yesterday",
        "search my journal entries for April",
        "Tagebuch Zusammenfassung",
        "/var/lib/noevia-diary/entries",
        "keep this private never send to cloud",
    ] {
        let r = send(
            addr,
            "POST",
            "/api/web/search",
            &bearer(&web_tok),
            &json!({ "query": q }).to_string(),
        )
        .await;
        assert_eq!(r.status, 403, "query {q}: {}", r.body);
        assert_eq!(r.json()["code"], "diary_egress_blocked");
    }

    for u in [
        "https://93.184.216.34/my-diary/2026",
        "https://93.184.216.34/search?q=my%20diary",
        "https://93.184.216.34/noevia-diary/export",
    ] {
        let r = send(
            addr,
            "POST",
            "/api/web/fetch",
            &bearer(&web_tok),
            &json!({ "url": u }).to_string(),
        )
        .await;
        assert_eq!(r.status, 403, "url {u}: {}", r.body);
        assert_eq!(r.json()["code"], "diary_egress_blocked");
    }

    assert_eq!(
        stub.calls.lock().unwrap().len(),
        0,
        "Diary queries/URLs must produce zero backend calls"
    );
}

#[tokio::test]
async fn size_caps_ssrf_and_plain_text_sanitization_hold() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let (addr, stub, _stop) = boot(d.path()).await;

    let r_web = issue(addr, "hermes-web", &["web_search"]).await;
    let web_tok = r_web.json()["token"].as_str().unwrap().to_owned();

    // Oversized body (> 8 KiB) -> 413, 0 backend calls.
    let huge_body = format!(r#"{{"query":"{}"}}"#, "a".repeat(9000));
    let r_big = send(
        addr,
        "POST",
        "/api/web/search",
        &bearer(&web_tok),
        &huge_body,
    )
    .await;
    assert_eq!(r_big.status, 413);

    // Oversized query (> 500 chars) -> 400, 0 backend calls.
    let long_q = json!({ "query": "a".repeat(501) }).to_string();
    let r_q = send(addr, "POST", "/api/web/search", &bearer(&web_tok), &long_q).await;
    assert_eq!(r_q.status, 400);

    // Unknown JSON field -> 400, 0 backend calls.
    let r_extra = send(
        addr,
        "POST",
        "/api/web/search",
        &bearer(&web_tok),
        r#"{"query":"rust","cookies":"abc"}"#,
    )
    .await;
    assert_eq!(r_extra.status, 400);

    // Private/SSRF fetch URLs -> 400, 0 backend calls.
    for bad_url in [
        "http://127.0.0.1:8080/admin",
        "http://10.0.0.1/internal", // host-hygiene: allow private-ipv4 -- SSRF test fixture
        "http://169.254.169.254/latest/meta-data/", // host-hygiene: allow link-local-ula -- SSRF metadata test fixture
        "file:///etc/passwd",
        "http://user:pass@93.184.216.34/",
    ] {
        let r = send(
            addr,
            "POST",
            "/api/web/fetch",
            &bearer(&web_tok),
            &json!({ "url": bad_url }).to_string(),
        )
        .await;
        assert_eq!(r.status, 400, "url {bad_url}: {}", r.body);
    }
    assert_eq!(stub.calls.lock().unwrap().len(), 0);

    // Oversized HTML response from backend -> stripped to plain text and capped strictly.
    let huge_html = format!(
        "<html><script>stealCookies()</script><style>body{{color:red}}</style><p>{}</p></html>",
        "alpha beta ".repeat(3000)
    );
    *stub.reply_text.lock().unwrap() = huge_html;

    let r_search = send(
        addr,
        "POST",
        "/api/web/search",
        &bearer(&web_tok),
        r#"{"query":"rust docs"}"#,
    )
    .await;
    assert_eq!(r_search.status, 200, "{}", r_search.body);
    let sj = r_search.json();
    let stext = sj["text"].as_str().unwrap();
    assert_eq!(sj["truncated"], true);
    assert!(stext.len() <= MAX_SEARCH_TEXT_BYTES);
    assert!(
        !stext.contains("<script") && !stext.contains("stealCookies") && !stext.contains("<p>")
    );

    let r_fetch = send(
        addr,
        "POST",
        "/api/web/fetch",
        &bearer(&web_tok),
        r#"{"url":"https://93.184.216.34/doc"}"#,
    )
    .await;
    assert_eq!(r_fetch.status, 200, "{}", r_fetch.body);
    let fj = r_fetch.json();
    let ftext = fj["text"].as_str().unwrap();
    assert_eq!(fj["truncated"], true);
    assert!(ftext.len() <= MAX_FETCH_TEXT_BYTES);
    assert!(!ftext.contains("<script") && !ftext.contains("stealCookies"));
}

#[tokio::test]
async fn corrupt_prefs_and_missing_data_dir_fail_closed_with_zero_backend_calls() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let (addr, stub, _stop) = boot(d.path()).await;

    let r_web = issue(addr, "hermes-web", &["web_search"]).await;
    assert_eq!(r_web.status, 201, "{}", r_web.body);
    let web_tok = r_web.json()["token"].as_str().unwrap().to_owned();

    // 1. Corrupt JSON in account-preferences.json -> 403 web_search_disabled, 0 backend calls.
    let user_dir = server_projects::store::user_dir(d.path(), ADMIN).unwrap();
    std::fs::create_dir_all(&user_dir).unwrap();
    for bad in [
        "{not valid json",
        r#"{"version":1,"tools":"not-an-object"}"#,
        "[]",
    ] {
        std::fs::write(user_dir.join("account-preferences.json"), bad).unwrap();
        let rs = send(
            addr,
            "POST",
            "/api/web/search",
            &bearer(&web_tok),
            r#"{"query":"rust docs"}"#,
        )
        .await;
        assert_eq!(rs.status, 403, "corrupt prefs {bad}: {}", rs.body);
        assert_eq!(rs.json()["code"], "web_search_disabled");

        let rf = send(
            addr,
            "POST",
            "/api/web/fetch",
            &bearer(&web_tok),
            r#"{"url":"https://93.184.216.34/doc"}"#,
        )
        .await;
        assert_eq!(rf.status, 403, "corrupt prefs {bad}: {}", rf.body);
        assert_eq!(rf.json()["code"], "web_search_disabled");
    }
    assert_eq!(
        stub.calls.lock().unwrap().len(),
        0,
        "corrupt prefs must produce zero backend calls"
    );

    // 2. Missing app.config.data_dir (None) -> HTTP 403 web_search_disabled, 0 backend calls.
    // Remove the corrupt prefs file first so only `data_dir = None` can trigger refusal.
    std::fs::remove_file(user_dir.join("account-preferences.json")).unwrap();
    let stub2 = StubState {
        calls: Arc::new(Mutex::new(Vec::new())),
        reply_text: Arc::new(Mutex::new("should never be returned".to_owned())),
    };
    let stub2_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stub2_addr = stub2_listener.local_addr().unwrap();
    let stub2_router = Router::new()
        .route("/internal/research/tool", post(stub_tool))
        .with_state(stub2.clone());
    tokio::spawn(async move {
        let _ = axum::serve(stub2_listener, stub2_router).await;
    });

    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let env2: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", format!("http://{stub2_addr}")),
        ("NOEVIA_PROJECT_STORE_TOKEN", BRIDGE_SECRET.into()),
        ("UI_DATA_DIR", d.path().display().to_string()),
        ("TRUST_PROXY", "true".into()),
        ("PUBLIC_ORIGIN", format!("http://{addr2}")),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".into()),
    ]);
    let mut app2 = App::new(Config::from_lookup(|k| env2.get(k).cloned()).unwrap());
    Arc::get_mut(&mut app2)
        .expect("fresh App Arc must be unique")
        .config
        .data_dir = None;
    let (stop2, rx2) = oneshot::channel::<()>();
    tokio::spawn(serve(listener2, app2, Limits::default(), async {
        let _ = rx2.await;
    }));

    let r_nodir_s = send(
        addr2,
        "POST",
        "/api/web/search",
        &bearer(&web_tok),
        r#"{"query":"rust docs"}"#,
    )
    .await;
    assert_eq!(r_nodir_s.status, 403, "no data_dir: {}", r_nodir_s.body);
    assert_eq!(r_nodir_s.json()["code"], "web_search_disabled");

    let r_nodir_f = send(
        addr2,
        "POST",
        "/api/web/fetch",
        &bearer(&web_tok),
        r#"{"url":"https://93.184.216.34/doc"}"#,
    )
    .await;
    assert_eq!(r_nodir_f.status, 403, "no data_dir: {}", r_nodir_f.body);
    assert_eq!(r_nodir_f.json()["code"], "web_search_disabled");
    assert_eq!(
        stub2.calls.lock().unwrap().len(),
        0,
        "missing data_dir must produce zero backend calls"
    );
    drop(stop2);
}
