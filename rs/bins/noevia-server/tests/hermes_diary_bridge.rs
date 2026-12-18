//! End-to-end HTTP security & functional tests for the owner-explicit, local-only, read-only
//! Hermes Diary bridge (`docs/spec-hermes-diary-bridge.md`, approved D1–D10).
//!
//! Uses ONLY synthetic temp SQLite databases, synthetic secrets.key, and an in-process synthetic
//! mock Diary HTTP sidecar — NEVER touches any live Diary or real user data.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use noevia_server::config::Config;
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

const OWNER_A: &str = "00000000-0000-4000-8000-0000000000a1";
const OWNER_B: &str = "00000000-0000-4000-8000-0000000000b2";
const MEMBER: &str = "00000000-0000-4000-8000-0000000000c3";
const COOKIE_A: &str = "cowork_session=qa-token-owner-a; cowork_csrf=csrf";
const COOKIE_B: &str = "cowork_session=qa-token-owner-b; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=qa-token-member; cowork_csrf=csrf";
const DEVICE_A: &str = "nva_qa-device-access-owner-a";
const SYNTHETIC_SECRET_LINE: &str = "SYNTHETIC_DIARY_SECRET_999_NEVER_IN_LOGS";
const SYNTHETIC_FACT_1: &str = "Owner prefers concise bullet points and dark coffee.";
const SYNTHETIC_FACT_2: &str = "Owner goes trail running on Saturday mornings.";
const DAY_MS: i64 = 86_400_000;

const LOCAL_PROVIDER: &str =
    r#"{"kind":"llamacpp","external":false,"baseUrl":"http://127.0.0.1:8080/v1","label":"Local"}"#;
const CLOUD_PROVIDER: &str =
    r#"{"kind":"openai","external":true,"baseUrl":"https://api.openai.com/v1","label":"OpenAI"}"#;

fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_ms() -> i64 {
    noevia_server::identity::now_ms()
}

#[derive(Clone, Debug)]
struct SidecarCall {
    method: String,
    path: String,
    user_id: String,
    assertion_prefix_ok: bool,
}

#[derive(Clone, Default)]
struct MockDiaryState {
    calls: Arc<Mutex<Vec<SidecarCall>>>,
}

fn record_sidecar_call(st: &MockDiaryState, method: &str, path: &str, headers: &HeaderMap) {
    let uid = headers
        .get("x-cowork-user-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let assertion_ok = headers
        .get("x-cowork-tenant-assertion")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.starts_with("v2."));
    st.calls.lock().unwrap().push(SidecarCall {
        method: method.to_owned(),
        path: path.to_owned(),
        user_id: uid,
        assertion_prefix_ok: assertion_ok,
    });
}

async fn mock_months(State(st): State<MockDiaryState>, headers: HeaderMap) -> Json<Value> {
    record_sidecar_call(&st, "GET", "/api/months", &headers);
    Json(json!({ "months": ["2026-11", "2026-12"] }))
}

async fn mock_day(
    State(st): State<MockDiaryState>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Json<Value> {
    let q = uri.query().unwrap_or("");
    record_sidecar_call(&st, "GET", &format!("/api/day?{q}"), &headers);
    if q.contains("month=2026-12") {
        let log = format!(
            "## Wednesday, December 16, 2026\n### 09:00 — Morning\nDec 16 synthetic entry\n\
             ## Thursday, December 17, 2026\n### 10:00 — Work\n{SYNTHETIC_SECRET_LINE}\n\
             ## Friday, December 18, 2026\n### 11:00 — Evening\nDec 18 synthetic entry\n"
        );
        return Json(json!({ "month": "2026-12", "log": log, "standing": "" }));
    }
    Json(json!({
        "day": "2026-12-18",
        "today_log": format!("## Friday, December 18, 2026\n### 08:00 — Today\n{SYNTHETIC_SECRET_LINE}"),
        "standing": ""
    }))
}

async fn mock_read_file(
    State(st): State<MockDiaryState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    let path = body.get("path").and_then(Value::as_str).unwrap_or("");
    record_sidecar_call(&st, "POST", &format!("/api/file:{path}"), &headers);
    Json(json!({
        "path": path,
        "content": format!("# Synthetic Memory\n{SYNTHETIC_SECRET_LINE}\n")
    }))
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

    fn has_header_substr(&self, needle: &str) -> bool {
        self.headers
            .to_ascii_lowercase()
            .contains(&needle.to_ascii_lowercase())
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
    tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes))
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

fn cookie_hdrs(addr: SocketAddr, cookie: &str) -> Vec<String> {
    vec![
        format!("Cookie: {cookie}"),
        "X-CSRF-Token: csrf".into(),
        format!("Origin: http://{addr}"),
        "Content-Type: application/json".into(),
    ]
}

fn bridge_hdrs(token: &str, sid: &str, provider: Option<&str>) -> Vec<String> {
    let mut h = vec![
        format!("Authorization: Bearer {token}"),
        format!("X-Hermes-Session-Id: {sid}"),
        "X-Noevia-Model-Id: local-qwen".into(),
        "Content-Type: application/json".into(),
    ];
    if let Some(p) = provider {
        h.push(format!("X-Noevia-Model-Provider: {p}"));
    }
    h
}

fn seed(dir: &Path) {
    // Synthetic 32-byte secrets.key for HKDF-SHA256 grant signing.
    std::fs::write(dir.join("secrets.key"), [0x5au8; 32]).unwrap();
    let db_p = server_store::db_path(dir);
    if let Some(parent) = db_p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let db = Connection::open(&db_p).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let n = now_ms();
    for (id, role, tok) in [
        (OWNER_A, "admin", "qa-token-owner-a"),
        (OWNER_B, "admin", "qa-token-owner-b"),
        (MEMBER, "member", "qa-token-member"),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic',?2,'x',?1,1,1)",
            (id, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO user_features(user_id,diary_enabled,updated_at) VALUES(?1,1,1)",
            [id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (sha256_hex(tok), id, sha256_hex("csrf"), n, n + DAY_MS),
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO device_grants VALUES('qa-dev-a',?1,'Phone',?2,?2,?3,'127.0.0.1','ua')",
        (OWNER_A, n, n + DAY_MS),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-dev-a','access',?2,?3,NULL,NULL)",
        (sha256_hex(DEVICE_A), n, n + DAY_MS),
    )
    .unwrap();
}

async fn boot(
    dir: &Path,
    bridge_enabled: bool,
) -> (SocketAddr, MockDiaryState, oneshot::Sender<()>) {
    let mock = MockDiaryState::default();
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_router = Router::new()
        .route("/api/months", get(mock_months))
        .route("/api/day", get(mock_day))
        .route("/api/file", post(mock_read_file))
        .with_state(mock.clone());
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_router).await;
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("TRUST_PROXY", "true".into()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "true".into()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".into()),
        ("DIARY_BASE_URL", format!("http://{mock_addr}")),
        (
            "DIARY_TENANT_KEY",
            "synthetic-diary-tenant-key-0123456789abcdef".into(),
        ),
        ("DIARY_AUTH_TOKEN", "synthetic-diary-auth-token".into()),
    ]);
    if bridge_enabled {
        env.insert("NOEVIA_HERMES_DIARY_BRIDGE", "1".into());
        env.insert(
            "NOEVIA_HERMES_DIARY_ALLOWED_IPS",
            "127.0.0.1/32,::1/128".into(),
        );
    }
    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let app = noevia_server::App::new(config);
    let router = noevia_server::router(app);
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<noevia_server::serve::Conn>(),
        )
        .with_graceful_shutdown(async {
            let _ = rx.await;
        })
        .await;
    });
    (addr, mock, tx)
}

#[tokio::test]
async fn bridge_is_off_by_default_and_inert() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let (addr, mock, shutdown) = boot(tmp.path(), false).await;

    let r1 = send(
        addr,
        "GET",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(r1.status, 404);
    assert_eq!(r1.json()["error"], "bridge_disabled");

    let r2 = send(addr, "GET", "/api/internal/hermes-diary/v1/months", &[], "").await;
    assert_eq!(r2.status, 404);
    assert_eq!(r2.json()["error"], "bridge_disabled");
    assert!(mock.calls.lock().unwrap().is_empty());

    let _ = shutdown.send(());
}

#[tokio::test]
async fn owner_unlock_read_only_cross_tenant_refusals_and_fact_approval_flow() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let (addr, mock, shutdown) = boot(tmp.path(), true).await;

    // --- 1. Auth separation on Surface A ---
    let unauth = send(addr, "POST", "/api/diary/hermes-bridge/unlock", &[], "{}").await;
    assert_eq!(unauth.status, 401);

    let member_try = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(addr, COOKIE_MEMBER),
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(member_try.status, 403);
    assert_eq!(member_try.json()["error"], "owner_session_required");

    let device_try = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &[
            format!("Authorization: Bearer {DEVICE_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(device_try.status, 403);

    // Explicit owner confirmation required; read-only scopes only; TTL capped at 60m.
    let unconfirmed = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-1","confirmed":false}"#,
    )
    .await;
    assert_eq!(unconfirmed.status, 400);

    let write_scope = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-1","confirmed":true,"scope":["write"]}"#,
    )
    .await;
    assert_eq!(write_scope.status, 400);

    let bad_ttl = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-1","confirmed":true,"ttlMinutes":61}"#,
    )
    .await;
    assert_eq!(bad_ttl.status, 400);

    // Owner A unlocks session `sess-1`.
    let unlock = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-1","confirmed":true,"ttlMinutes":15}"#,
    )
    .await;
    assert_eq!(unlock.status, 200, "unlock failed: {}", unlock.body);
    assert!(unlock.has_header_substr("cache-control: private, no-store"));
    assert!(!unlock.has_header_substr("set-cookie:"));
    let uj = unlock.json();
    let grant_id = uj["grantId"].as_str().unwrap().to_owned();
    let token = uj["grantToken"].as_str().unwrap().to_owned();
    assert!(token.starts_with("ndb1."));
    assert_eq!(uj["diaryTainted"], true);

    // --- 2. Session taint policy (D6/D7/D8) ---
    let pol = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/session-policy",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(pol.status, 200);
    assert_eq!(pol.json()["diaryTainted"], true);
    assert_eq!(pol.json()["allowExternalProviders"], false);
    assert_eq!(pol.json()["allowExternalTools"], false);
    assert_eq!(pol.json()["ephemeralTranscript"], true);
    assert_eq!(
        pol.json()["memoryWriteMode"],
        "owner_approved_proposals_only"
    );

    // --- 3. Refuse writes, deletes, exports, query-string tokens, cloud models, bad tools ---
    for (m, p) in [
        ("POST", "/api/internal/hermes-diary/v1/entries/append"),
        ("POST", "/api/internal/hermes-diary/v1/entries/edit"),
        ("PUT", "/api/internal/hermes-diary/v1/file"),
        ("DELETE", "/api/internal/hermes-diary/v1/day"),
        ("GET", "/api/internal/hermes-diary/v1/workspace-export"),
    ] {
        let r = send(
            addr,
            m,
            p,
            &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
            "{}",
        )
        .await;
        assert!(
            r.status == 403 || r.status == 405,
            "{m} {p} must be refused, got {} {}",
            r.status,
            r.body
        );
        assert_eq!(r.json()["error"], "route_forbidden");
    }
    assert!(
        mock.calls.lock().unwrap().is_empty(),
        "zero sidecar calls on refused writes"
    );

    let q_tok = send(
        addr,
        "GET",
        &format!("/api/internal/hermes-diary/v1/months?token={token}"),
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(q_tok.status, 400);
    assert_eq!(q_tok.json()["error"], "query_token_forbidden");

    let cloud_try = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-1", Some(CLOUD_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(cloud_try.status, 403);
    assert_eq!(cloud_try.json()["error"], "local_model_required");

    let missing_prov = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-1", None),
        "",
    )
    .await;
    assert_eq!(missing_prov.status, 403);
    assert_eq!(missing_prov.json()["error"], "local_model_required");

    let mut bad_tool_hdrs = bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER));
    bad_tool_hdrs.push("X-Hermes-Tool-Name: tavily_search".into());
    let bad_tool = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bad_tool_hdrs,
        "",
    )
    .await;
    assert_eq!(bad_tool.status, 403);
    assert_eq!(bad_tool.json()["error"], "invalid_diary_tool");

    let wrong_sid = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-OTHER", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(wrong_sid.status, 403);
    assert_eq!(wrong_sid.json()["error"], "session_mismatch");

    // --- 4. Cross-tenant refusals (header, query param, and Surface A cross-owner actions) ---
    let mut xtenant_hdr = bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER));
    xtenant_hdr.push(format!("X-Cowork-User-ID: {OWNER_B}"));
    let xt1 = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &xtenant_hdr,
        "",
    )
    .await;
    assert_eq!(xt1.status, 403);
    assert_eq!(xt1.json()["error"], "cross_tenant_forbidden");

    let xt2 = send(
        addr,
        "GET",
        &format!("/api/internal/hermes-diary/v1/months?userId={OWNER_B}"),
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(xt2.status, 403);
    assert_eq!(xt2.json()["error"], "cross_tenant_forbidden");

    let xt_revoke = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/revoke",
        &cookie_hdrs(addr, COOKIE_B),
        &json!({ "grantId": grant_id }).to_string(),
    )
    .await;
    assert_eq!(xt_revoke.status, 403);
    assert_eq!(xt_revoke.json()["error"], "cross_tenant_forbidden");

    assert!(
        mock.calls.lock().unwrap().is_empty(),
        "still zero sidecar calls after all refusals"
    );

    // --- 5. Legitimate read-only bounded reads (with signed v2 tenant assertions for OWNER_A) ---
    let months = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(months.status, 200, "months failed: {}", months.body);
    assert_eq!(months.json()["months"], json!(["2026-11", "2026-12"]));

    let day17 = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/day?date=2026-12-17",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(day17.status, 200);
    let day17_text = day17.json()["text"].as_str().unwrap().to_owned();
    assert!(day17_text.contains(SYNTHETIC_SECRET_LINE));
    assert!(!day17_text.contains("Dec 16 synthetic entry"));
    assert!(!day17_text.contains("Dec 18 synthetic entry"));

    let range_ok = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/range?from=2026-12-16&to=2026-12-18",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(range_ok.status, 200);
    assert_eq!(range_ok.json()["entries"], 3);

    // Date range > 14 days refused before hitting sidecar.
    let calls_before_big_range = mock.calls.lock().unwrap().len();
    let range_too_big = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/range?from=2026-12-01&to=2026-12-20",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(range_too_big.status, 400);
    assert_eq!(range_too_big.json()["error"], "range_too_large");
    assert_eq!(mock.calls.lock().unwrap().len(), calls_before_big_range);

    // Context file allowlist: MEMORY.md allowed, traversal & Entries refused.
    let ctx_ok = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/context?path=MEMORY.md",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(ctx_ok.status, 200);
    assert!(ctx_ok.json()["text"]
        .as_str()
        .unwrap()
        .contains("Synthetic Memory"));

    let ctx_bad = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/context?path=../secrets.key",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(ctx_bad.status, 403);
    assert_eq!(ctx_bad.json()["error"], "path_forbidden");

    // Cross-tenant Hermes session ID collision: OWNER_B cannot unlock a session tainted by OWNER_A.
    let hijack_sid = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(addr, COOKIE_B),
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(hijack_sid.status, 403);
    assert_eq!(hijack_sid.json()["error"], "cross_tenant_forbidden");

    // Verify EVERY upstream call to synthetic Diary sidecar was strictly read-only for OWNER_A with a v2 assertion.
    {
        let calls = mock.calls.lock().unwrap();
        assert!(!calls.is_empty());
        for c in calls.iter() {
            assert!(
                (c.method == "GET" && (c.path == "/api/months" || c.path.starts_with("/api/day")))
                    || (c.method == "POST" && c.path == "/api/file:MEMORY.md"),
                "unexpected non-readonly sidecar call: {} {}",
                c.method,
                c.path
            );
            assert_eq!(c.user_id, OWNER_A, "cross-tenant sidecar call: {c:?}");
            assert!(c.assertion_prefix_ok, "missing v2 tenant assertion: {c:?}");
        }
    }

    // --- 6. Approved D6 per-fact proposal & owner-approve/reject flow ---
    // Raw Diary quote refused.
    let raw_quote = send(
        addr,
        "POST",
        "/api/internal/hermes-diary/v1/facts/propose",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        &json!({
            "fact": format!("## Friday, December 18, 2026 **Me:** {SYNTHETIC_SECRET_LINE}"),
            "sourceScope": "2026-12-18"
        })
        .to_string(),
    )
    .await;
    assert_eq!(raw_quote.status, 400);
    assert_eq!(raw_quote.json()["error"], "raw_diary_quote_forbidden");

    // Propose Fact 1 and Fact 2 -> both remain Pending (NOT saved yet!).
    let p1 = send(
        addr,
        "POST",
        "/api/internal/hermes-diary/v1/facts/propose",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        &json!({ "fact": SYNTHETIC_FACT_1, "sourceScope": "2026-12-17" }).to_string(),
    )
    .await;
    assert_eq!(p1.status, 202);
    assert_eq!(p1.json()["status"], "pending");
    assert_eq!(p1.json()["saved"], false);
    let p1_id = p1.json()["proposalId"].as_str().unwrap().to_owned();

    let p2 = send(
        addr,
        "POST",
        "/api/internal/hermes-diary/v1/facts/propose",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        &json!({ "fact": SYNTHETIC_FACT_2, "sourceScope": "2026-12-18" }).to_string(),
    )
    .await;
    assert_eq!(p2.status, 202);
    let p2_id = p2.json()["proposalId"].as_str().unwrap().to_owned();

    // Before owner approval, Hermes sees ZERO approved facts.
    let pre_approved = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/facts/approved",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(pre_approved.status, 200);
    assert_eq!(pre_approved.json()["facts"].as_array().unwrap().len(), 0);

    // Owner B cannot view or approve Owner A's proposed facts!
    let b_facts = send(
        addr,
        "GET",
        "/api/diary/hermes-bridge/facts",
        &cookie_hdrs(addr, COOKIE_B),
        "",
    )
    .await;
    assert_eq!(b_facts.status, 200);
    assert_eq!(b_facts.json()["pending"].as_array().unwrap().len(), 0);

    let b_approve = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/facts/approve",
        &cookie_hdrs(addr, COOKIE_B),
        &json!({ "proposalId": p1_id }).to_string(),
    )
    .await;
    assert_eq!(b_approve.status, 403);
    assert_eq!(b_approve.json()["error"], "cross_tenant_forbidden");

    // Owner A approves Fact 1 and rejects Fact 2.
    let a_approve = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/facts/approve",
        &cookie_hdrs(addr, COOKIE_A),
        &json!({ "proposalId": p1_id }).to_string(),
    )
    .await;
    assert_eq!(a_approve.status, 200);
    assert_eq!(a_approve.json()["status"], "approved");

    let a_reject = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/facts/reject",
        &cookie_hdrs(addr, COOKIE_A),
        &json!({ "proposalId": p2_id }).to_string(),
    )
    .await;
    assert_eq!(a_reject.status, 200);
    assert_eq!(a_reject.json()["status"], "rejected");

    // Double decision refused (409).
    let a_reapprove = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/facts/approve",
        &cookie_hdrs(addr, COOKIE_A),
        &json!({ "proposalId": p2_id }).to_string(),
    )
    .await;
    assert_eq!(a_reapprove.status, 409);

    // Now Hermes sees ONLY Fact 1, and persisted file holds ONLY Fact 1.
    let post_approved = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/facts/approved",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(post_approved.status, 200);
    let facts_arr = post_approved.json()["facts"].as_array().unwrap().clone();
    assert_eq!(facts_arr.len(), 1);
    assert_eq!(facts_arr[0]["fact"], SYNTHETIC_FACT_1);

    let persisted = std::fs::read_to_string(
        tmp.path()
            .join("users")
            .join(OWNER_A)
            .join("hermes-diary-approved-facts.json"),
    )
    .unwrap();
    assert!(persisted.contains(SYNTHETIC_FACT_1));
    assert!(!persisted.contains(SYNTHETIC_FACT_2));

    // --- 7. Instant revocation ---
    let rev = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/revoke",
        &cookie_hdrs(addr, COOKIE_A),
        &json!({ "grantId": grant_id }).to_string(),
    )
    .await;
    assert_eq!(rev.status, 200);
    assert_eq!(rev.json()["revokedCount"], 1);

    let after_revoke = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-1", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(after_revoke.status, 403);
    assert_eq!(after_revoke.json()["error"], "grant_revoked");

    // --- 8. Audit completeness & ZERO confidential content in audit API + on-disk JSONL ---
    let audit_a = send(
        addr,
        "GET",
        "/api/diary/hermes-bridge/audit",
        &cookie_hdrs(addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(audit_a.status, 200);
    assert!(
        !audit_a.body.contains(SYNTHETIC_SECRET_LINE),
        "Diary text leaked into audit API!"
    );
    assert!(
        !audit_a.body.contains(SYNTHETIC_FACT_1),
        "Fact text leaked into audit API!"
    );
    assert!(
        !audit_a.body.contains(SYNTHETIC_FACT_2),
        "Rejected fact leaked into audit API!"
    );
    assert!(
        !audit_a.body.contains(&token),
        "Grant token leaked into audit API!"
    );

    let entries = audit_a.json()["entries"].as_array().unwrap().clone();
    let event_types: Vec<&str> = entries
        .iter()
        .filter_map(|e| e.get("eventType").and_then(Value::as_str))
        .collect();
    for expected in [
        "unlock",
        "read",
        "fact_proposed",
        "fact_approved",
        "fact_rejected",
        "denied",
        "revoke",
    ] {
        assert!(
            event_types.contains(&expected),
            "missing audit eventType {expected} in {event_types:?}"
        );
    }

    let disk_audit = std::fs::read_to_string(
        tmp.path()
            .join("users")
            .join(OWNER_A)
            .join("hermes-diary-audit.jsonl"),
    )
    .unwrap();
    assert!(
        !disk_audit.contains(SYNTHETIC_SECRET_LINE),
        "Diary text leaked to disk audit!"
    );
    assert!(
        !disk_audit.contains(SYNTHETIC_FACT_1),
        "Fact text leaked to disk audit!"
    );
    assert!(
        !disk_audit.contains(&token),
        "Grant token leaked to disk audit!"
    );

    // Owner B cannot see Owner A's audit entries.
    let audit_b = send(
        addr,
        "GET",
        "/api/diary/hermes-bridge/audit",
        &cookie_hdrs(addr, COOKIE_B),
        "",
    )
    .await;
    assert_eq!(audit_b.status, 200);
    assert_eq!(audit_b.json()["entries"].as_array().unwrap().len(), 0);

    let _ = shutdown.send(());
}

#[tokio::test]
async fn rate_limit_blocks_seventh_read_within_minute() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let (addr, mock, shutdown) = boot(tmp.path(), true).await;

    let unlock = send(
        addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-rate","confirmed":true}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    for i in 0..6 {
        let r = send(
            addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &bridge_hdrs(&token, "sess-rate", Some(LOCAL_PROVIDER)),
            "",
        )
        .await;
        assert_eq!(r.status, 200, "read #{i} failed: {}", r.body);
    }
    let seventh = send(
        addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-rate", Some(LOCAL_PROVIDER)),
        "",
    )
    .await;
    assert_eq!(seventh.status, 429);
    assert_eq!(seventh.json()["error"], "rate_limited");
    assert_eq!(mock.calls.lock().unwrap().len(), 6);

    let _ = shutdown.send(());
}
