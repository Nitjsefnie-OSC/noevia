//! End-to-end HTTP security tests for the owner-explicit local-only read-only Hermes Diary bridge
//! (`docs/spec-hermes-diary-bridge.md`, Decisions D1–D10, r3 credential-taint architecture).
//!
//! Strictly synthetic QA fixtures only — never reads or touches `/var/lib/noevia-diary` or live data.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use axum::{
    extract::{Query, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use noevia_server::config::Config;
use noevia_server::hermes_diary_bridge::{
    self, IDLE_TIMEOUT_MS, MAX_APPROVED_FACTS_BYTES, MAX_BYTES_PER_GRANT, MAX_CALLS_PER_GRANT,
    MAX_CONTEXT_BYTES, MAX_DAY_BYTES, MAX_POLICY_PER_MIN, MAX_TAINTED_CREDENTIALS_PER_TENANT,
    TAINT_GRACE_MS,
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
const SERVICE_INF_B: &str = "nvs_qa-service-inference-owner-b";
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
    let date = q
        .get("date")
        .cloned()
        .unwrap_or_else(|| "2026-12-18".into());
    record_mock_call(&st, "GET", &format!("/api/day?date={date}"), &headers);
    let content = st.large_day_log.lock().unwrap().clone().unwrap_or_else(|| {
        format!(
            "# 2026-12\n\n## Tuesday, December 1, 2026\nOlder synthetic entry.\n\n## Thursday, December 10, 2026\nMiddle synthetic entry.\n\n## Friday, December 18, 2026\nToday synthetic entry: {SYNTHETIC_SECRET_LINE}\n"
        )
    });
    Json(json!({
        "date": date,
        "month": "2026-12",
        "log": content,
    }))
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
            "qa-svc-inf-b",
            OWNER_B,
            "service:hermes:inference",
            SERVICE_INF_B,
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
    let app = noevia_server::App::new(config);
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
        r#"{"hermesSessionId":"sess-1","confirmed":false}"#,
    )
    .await;
    assert_eq!(no_confirm.status, 400);
    assert_eq!(no_confirm.json()["error"], "owner_confirmation_required");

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
        r#"{"hermesSessionId":"sess-nb","confirmed":true}"#,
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
        r#"{"hermesSessionId":"sess-net","confirmed":true}"#,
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
async fn credential_taint_gateway_embeddings_web_and_cloud_inference_base_url() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    // 0. Self-service lease endpoint is DELETED (404 not_found).
    let lease_gone = send(
        b.public_addr,
        "POST",
        "/v1/diary-bridge/lease",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-t","model":"fast"}"#,
    )
    .await;
    assert_eq!(lease_gone.status, 404);

    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-t","confirmed":true}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    // 1. Surface B requires valid, same-tenant, admin `X-Noevia-Service-Token`.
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

    // 2. Before any Surface B read succeeds, SERVICE_INF_A is NOT tainted (sees `smart` external role).
    let pre_models = send(
        b.public_addr,
        "GET",
        "/v1/models",
        &[format!("Authorization: Bearer {SERVICE_INF_A}")],
        "",
    )
    .await;
    assert_eq!(pre_models.status, 200);
    let pre_json = pre_models.json();
    let pre_ids: Vec<&str> = pre_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(pre_ids.contains(&"smart"));

    // 3. Perform ONE valid Surface B read with SERVICE_INF_A -> taints `qa-svc-inf-a` until exp + 15m!
    let ok_read = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-t", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(ok_read.status, 200);

    // Grant is now bound to `qa-svc-inf-a`: using a DIFFERENT service token of OWNER_A -> 403 credential_mismatch!
    let wrong_cred = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-t", Some(SERVICE_INF_A2)),
        "",
    )
    .await;
    assert_eq!(wrong_cred.status, 403);
    assert_eq!(wrong_cred.json()["error"], "credential_mismatch");

    // 4. Credential taint enforcement WITHOUT ANY voluntary X-Hermes-Session-Id header!
    // 4a. GET /v1/models strips external roles (`smart`) and `provider:*` rows.
    let models_tainted = send(
        b.public_addr,
        "GET",
        "/v1/models",
        &[format!("Authorization: Bearer {SERVICE_INF_A}")],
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
        "tainted credential must hide external providers and external roles, got {ids:?}"
    );

    // 4b. N6: GET /v1/models/{id} strips tainted external role & provider:* (404 model_not_found).
    for ext_id in ["smart", "provider:custom-openai/gpt-4o"] {
        let m_by_id = send(
            b.public_addr,
            "GET",
            &format!("/v1/models/{ext_id}"),
            &[format!("Authorization: Bearer {SERVICE_INF_A}")],
            "",
        )
        .await;
        assert_eq!(m_by_id.status, 404, "expected 404 on /v1/models/{ext_id}");
    }

    // 4c. POST /v1/chat/completions (both stream: false AND stream: true!) -> 403 diary_tainted_external_refused!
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
                format!("Authorization: Bearer {SERVICE_INF_A}"),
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
        assert_eq!(
            chat_ext.status, 403,
            "expected 403 for model={req_m} stream={stream}, got {}",
            chat_ext.body
        );
        assert_eq!(
            chat_ext.json()["error"]["code"],
            "diary_tainted_external_refused"
        );
    }

    // 4d. /v1/completions and /v1/responses -> 403 diary_tainted_external_refused!
    for extra_path in ["/v1/completions", "/v1/responses"] {
        let r = send(
            b.public_addr,
            "POST",
            extra_path,
            &[
                format!("Authorization: Bearer {SERVICE_INF_A}"),
                "Content-Type: application/json".into(),
            ],
            r#"{"model":"smart","prompt":"hi"}"#,
        )
        .await;
        assert_eq!(r.status, 403, "expected 403 on {extra_path}");
        assert_eq!(r.json()["error"]["code"], "diary_tainted_external_refused");
    }

    // 4e. /api/web/search and /api/web/fetch -> 403 diary_tainted_external_refused!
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

    // 4f. Untainted credentials (OWNER_A's separate SERVICE_INF_A2 and OWNER_B's SERVICE_INF_B) still see `smart`.
    for untainted_tok in [SERVICE_INF_A2, SERVICE_INF_B] {
        let r = send(
            b.public_addr,
            "GET",
            "/v1/models/smart",
            &[format!("Authorization: Bearer {untainted_tok}")],
            "",
        )
        .await;
        assert_eq!(r.status, 200, "untainted token must still resolve smart");
    }

    // 5. Server restart preserves credential taint on disk!
    drop(b);
    let b2 = boot_default(tmp.path(), true).await;
    let post_restart = send(
        b2.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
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
    drop(b2);

    // 6. Item 2 / N2: Cloud INFERENCE_BASE_URL (`https://api.openai.com/v1`) is classified as EXTERNAL!
    //    - Surface B refuses with 403 local_model_required (0 sidecar calls)
    //    - Tainted SERVICE_INF_A hitting /v1/chat/completions (even `fast`!) AND /v1/embeddings -> 403!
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
        r#"{"hermesSessionId":"sess-cloud","confirmed":true}"#,
    )
    .await;
    assert_eq!(unlock_c.status, 200);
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

    // 7. After grant expiry + 15 min (`TAINT_GRACE_MS`), taint expires cleanly.
    assert_eq!(TAINT_GRACE_MS, 15 * 60 * 1000);
    b_cloud
        .app
        .hermes_diary_bridge
        .test_set_taint_until_for_verification(
            tmp.path(),
            OWNER_A,
            "qa-svc-inf-a",
            now_ms() - 1000,
        );
    let after_exp = send(
        b_cloud.public_addr,
        "GET",
        "/v1/models/smart",
        &[format!("Authorization: Bearer {SERVICE_INF_A}")],
        "",
    )
    .await;
    assert_eq!(after_exp.status, 200);
}

#[tokio::test]
async fn corrupt_taint_store_fails_closed_and_per_tenant_cap_enforced() {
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

    // Surface B MUST refuse with 500 taint_store_corrupt (never releases Diary bytes or overwrites corrupt file).
    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-corrupt","confirmed":true}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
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

    // 2. Bounded per-tenant taint store: 64 active entries -> 65th credential gets 429 taint_store_full!
    let future = now_ms() + 600_000;
    let creds: Vec<Value> = (0..MAX_TAINTED_CREDENTIALS_PER_TENANT)
        .map(|i| {
            json!({
                "tokenId": format!("qa-filled-tok-{i}"),
                "taintedAtMs": now_ms(),
                "taintedUntilMs": future,
            })
        })
        .collect();
    std::fs::write(
        &taint_path,
        serde_json::to_vec(&json!({ "version": 2, "credentials": creds })).unwrap(),
    )
    .unwrap();
    let full = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&tok, "sess-corrupt", Some(SERVICE_INF_A)),
        "",
    )
    .await;
    assert_eq!(full.status, 429);
    assert_eq!(full.json()["error"], "taint_store_full");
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
        r#"{"hermesSessionId":"sess-probes","confirmed":true,"ttlMinutes":15}"#,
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
        r#"{"hermesSessionId":"sess-narrow","confirmed":true,"scope":["months"]}"#,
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
        r#"{"hermesSessionId":"sess-b","confirmed":true}"#,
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
        r#"{"hermesSessionId":"sess-n6","confirmed":true}"#,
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
        r#"{"hermesSessionId":"sess-1","confirmed":true,"ttlMinutes":15}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    // Valid bounded reads (day, range, context).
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
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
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
        r#"{"hermesSessionId":"sess-elig","confirmed":true,"ttlMinutes":15}"#,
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
        r#"{"hermesSessionId":"sess-lim","confirmed":true}"#,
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
        r#"{"hermesSessionId":"sess-after-restart","confirmed":true}"#,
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
