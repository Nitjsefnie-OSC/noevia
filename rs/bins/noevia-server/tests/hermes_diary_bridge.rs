//! End-to-end HTTP security & functional tests for the owner-explicit, local-only, read-only
//! Hermes Diary bridge (`docs/spec-hermes-diary-bridge.md`, approved D1–D10, R71 F1–F11).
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
use noevia_server::hermes_diary_bridge::{
    self, MAX_BYTES_PER_GRANT, MAX_CALLS_PER_GRANT, MAX_CONTEXT_BYTES, MAX_DAY_BYTES,
};
use noevia_server::App;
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
const OWNER_NO_DIARY: &str = "00000000-0000-4000-8000-0000000000d4";
const MEMBER: &str = "00000000-0000-4000-8000-0000000000c3";

const COOKIE_A: &str = "cowork_session=qa-token-owner-a; cowork_csrf=csrf";
const COOKIE_B: &str = "cowork_session=qa-token-owner-b; cowork_csrf=csrf";
const COOKIE_NO_DIARY: &str = "cowork_session=qa-token-owner-nodiary; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=qa-token-member; cowork_csrf=csrf";
const DEVICE_A: &str = "nva_qa-device-access-owner-a";
const SERVICE_INF_A: &str = "nvs_qa-service-inference-owner-a";
const SERVICE_INF_B: &str = "nvs_qa-service-inference-owner-b";
const LEGACY_TOKEN: &str = "qa-synthetic-legacy-admin-token-0123456789";

const SYNTHETIC_SECRET_LINE: &str = "SYNTHETIC_DIARY_SECRET_999_NEVER_IN_LOGS";
const SYNTHETIC_FACT_1: &str = "Owner prefers concise bullet points and dark coffee.";
const SYNTHETIC_FACT_2: &str = "Owner goes trail running on Saturday mornings.";
const DAY_MS: i64 = 86_400_000;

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
    large_day_log: Arc<Mutex<Option<String>>>,
    large_context: Arc<Mutex<Option<String>>>,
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
        .is_some_and(|s| s.starts_with("v2."));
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
    axum::extract::RawQuery(q): axum::extract::RawQuery,
) -> Json<Value> {
    let qs = q.unwrap_or_default();
    record_sidecar_call(&st, "GET", &format!("/api/day?{qs}"), &headers);
    if let Some(big) = st.large_day_log.lock().unwrap().clone() {
        return Json(json!({ "today": "2026-12-18", "log": big }));
    }
    let log = format!(
        "## Tuesday, December 1, 2026\nEarly month entry.\n\
         ## Thursday, December 10, 2026\nMid month synthetic entry: {SYNTHETIC_SECRET_LINE}\n\
         ## Friday, December 18, 2026\nToday synthetic entry: {SYNTHETIC_SECRET_LINE}\n"
    );
    Json(json!({ "today": "2026-12-18", "log": log }))
}

async fn mock_read_file(
    State(st): State<MockDiaryState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    let path = body.get("path").and_then(Value::as_str).unwrap_or("");
    record_sidecar_call(&st, "POST", &format!("/api/file:{path}"), &headers);
    let content = st
        .large_context
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| format!("# Synthetic Memory\n{SYNTHETIC_SECRET_LINE}\n"));
    Json(json!({ "path": path, "content": content }))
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

fn bridge_hdrs(token: &str, sid: &str, lease: Option<&str>) -> Vec<String> {
    let mut h = vec![
        format!("Authorization: Bearer {token}"),
        format!("X-Hermes-Session-Id: {sid}"),
        "Content-Type: application/json".into(),
    ];
    if let Some(l) = lease {
        h.push(format!("X-Noevia-Turn-Lease: {l}"));
    }
    h
}

fn seed(dir: &Path) {
    // Synthetic 32-byte secrets.key for HKDF-SHA256 grant & lease signing.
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

    // Service inference tokens (`nvs_`) for OWNER_A and OWNER_B.
    for (gid, uid, tok) in [
        ("qa-svc-inf-a", OWNER_A, SERVICE_INF_A),
        ("qa-svc-inf-b", OWNER_B, SERVICE_INF_B),
    ] {
        db.execute(
            "INSERT INTO device_grants VALUES(?1,?2,'service:hermes:inference',?3,?3,?4,'127.0.0.1','svc')",
            (gid, uid, n, n + DAY_MS),
        )
        .unwrap();
        db.execute(
            "INSERT INTO device_tokens VALUES(?1,?2,'access',?3,?4,NULL,NULL)",
            (sha256_hex(tok), gid, n, n + DAY_MS),
        )
        .unwrap();
    }

    // Seed per-user roles + a spoofed cloud provider row with `"external": false` (F1 regression).
    for uid in [OWNER_A, OWNER_B] {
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

async fn boot_with_opts(
    dir: &Path,
    bridge_enabled: bool,
    allowed_ips: &str,
    allow_loopback: bool,
    trust_proxy: bool,
    with_internal_bind: bool,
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

    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR", dir.display().to_string()),
        (
            "TRUST_PROXY",
            if trust_proxy { "true" } else { "false" }.into(),
        ),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "true".into()),
        ("NOEVIA_GATEWAY", "1".into()),
        ("MODEL_MANAGER_KIND", "llamacpp".into()),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".into()),
        ("INFERENCE_GATE_AGENT_TOKEN", "qa-agent-lane-secret".into()),
        ("LEGACY_AUTH_COMPAT", "true".into()),
        ("UI_AUTH_TOKEN", LEGACY_TOKEN.into()),
        ("PUBLIC_ORIGIN", format!("http://{public_addr}")),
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
        env.insert("NOEVIA_HERMES_DIARY_ALLOWED_IPS", allowed_ips.into());
        if allow_loopback {
            env.insert("NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK", "1".into());
        }
        if with_internal_bind {
            env.insert("NOEVIA_HERMES_DIARY_BIND", internal_addr.to_string());
        }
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
    boot_with_opts(dir, enabled, "127.0.0.1/32,::1/128", true, true, true).await
}

async fn mint_local_lease(public_addr: SocketAddr, svc_token: &str, sid: &str) -> String {
    let r = send(
        public_addr,
        "POST",
        "/v1/diary-bridge/lease",
        &[
            format!("Authorization: Bearer {svc_token}"),
            "Content-Type: application/json".into(),
        ],
        &json!({ "hermesSessionId": sid, "model": "fast" }).to_string(),
    )
    .await;
    assert_eq!(r.status, 200, "mint lease failed: {}", r.body);
    r.json()["leaseToken"].as_str().unwrap().to_owned()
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

    // Gateway lease endpoint is also inert when bridge is OFF.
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

    // 1. Unauthenticated -> 401
    let unauth = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &[],
        "{}",
    )
    .await;
    assert_eq!(unauth.status, 401);

    // 2. Member session -> 403 owner_session_required
    let member_try = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_MEMBER),
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(member_try.status, 403);
    assert_eq!(member_try.json()["error"], "owner_session_required");

    // 3. Valid nva_ device token -> 403 owner_session_required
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

    // 6. Admin with diary_enabled = 0 -> 403 owner_session_required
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

    // 7. Surface A CSRF & Origin checks on POST
    let missing_csrf = send(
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
    assert_eq!(missing_csrf.status, 403);

    let wrong_csrf = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &[
            format!("Cookie: {COOKIE_A}"),
            "X-CSRF-Token: wrong-csrf-token".into(),
            format!("Origin: http://{}", b.public_addr),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-1","confirmed":true}"#,
    )
    .await;
    assert_eq!(wrong_csrf.status, 403);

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

    // 8. HEAD on Surface A refused
    let head_a = send(
        b.public_addr,
        "HEAD",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(head_a.status, 405);
}

#[tokio::test]
async fn network_isolation_internal_listener_forwarding_headers_and_ip_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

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
    let lease = mint_local_lease(b.public_addr, SERVICE_INF_A, "sess-net").await;

    // 1. Public :8021 listener REFUSES Surface B (403 internal_listener_required).
    let on_public = send(
        b.public_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-net", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(on_public.status, 403);
    assert_eq!(on_public.json()["error"], "internal_listener_required");

    // 2. Internal listener REFUSES every forwarding header (X-Forwarded-For, Forwarded, X-Real-IP, CF-Connecting-IP).
    for hdr in [
        "X-Forwarded-For: 203.0.113.5",
        "Forwarded: for=203.0.113.5",
        "X-Real-IP: 203.0.113.5",
        "CF-Connecting-IP: 203.0.113.5",
    ] {
        let mut h = bridge_hdrs(&token, "sess-net", Some(&lease));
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

    // 3. Dedicated IP-refusal test: allowlist permits only a different private host, so connecting from 127.0.0.1 -> 403 ip_not_allowed!
    let b_strict = boot_with_opts(
        tmp.path(),
        true,
        "10.99.0.1/32", // host-hygiene: allow private-ipv4 -- synthetic IP refusal test
        false,
        true,
        false,
    )
    .await;
    let r_ip = send(
        b_strict.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-net", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(r_ip.status, 403);
    assert_eq!(r_ip.json()["error"], "ip_not_allowed");
    assert!(b.mock.calls.lock().unwrap().is_empty());
    assert!(b_strict.mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn gateway_lease_op7_cloud_refusal_and_persistent_taint_enforcement() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot_default(tmp.path(), true).await;

    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"hermesSessionId":"sess-f1","confirmed":true}"#,
    )
    .await;
    assert_eq!(unlock.status, 200);
    let token = unlock.json()["grantToken"].as_str().unwrap().to_owned();

    // 1. Cloud provider row labelled `external: false` (custom-openai -> https://api.openai.com/v1)
    // MUST be refused by `POST /v1/diary-bridge/lease` via `provider_egress` op 7!
    let cloud_false_lease = send(
        b.public_addr,
        "POST",
        "/v1/diary-bridge/lease",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"hermesSessionId":"sess-f1","model":"fast","providerId":"custom-openai"}"#,
    )
    .await;
    assert_eq!(cloud_false_lease.status, 403);
    assert_eq!(
        cloud_false_lease.json()["error"]["code"],
        "local_model_required"
    );

    // 2. Role resolving to `provider:*` (`smart`) or direct `provider:*` ref -> 403 local_model_required
    for req_m in ["smart", "provider:custom-openai/gpt-4o"] {
        let r = send(
            b.public_addr,
            "POST",
            "/v1/diary-bridge/lease",
            &[
                format!("Authorization: Bearer {SERVICE_INF_A}"),
                "Content-Type: application/json".into(),
            ],
            &json!({ "hermesSessionId": "sess-f1", "model": req_m }).to_string(),
        )
        .await;
        assert_eq!(r.status, 403, "expected refusal for model={req_m}");
        assert_eq!(r.json()["error"]["code"], "local_model_required");
    }

    // 3. Spoofed client header X-Noevia-Model-Provider WITHOUT server-issued lease -> 403 local_model_required!
    let mut spoof_h = bridge_hdrs(&token, "sess-f1", None);
    spoof_h.push(
        r#"X-Noevia-Model-Provider: {"kind":"llamacpp","external":false,"baseUrl":"http://127.0.0.1:8080/v1","label":"Spoofed"}"#.into(),
    );
    let spoofed = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &spoof_h,
        "",
    )
    .await;
    assert_eq!(spoofed.status, 403);
    assert_eq!(spoofed.json()["error"], "local_model_required");

    // 4. Forged lease token or lease for another session -> 403 local_model_required!
    let forged_lease = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-f1", Some("ndl1.eyJ2IjoxfQ.badtag")),
        "",
    )
    .await;
    assert_eq!(forged_lease.status, 403);
    assert_eq!(forged_lease.json()["error"], "local_model_required");

    let other_sid_lease = mint_local_lease(b.public_addr, SERVICE_INF_A, "sess-other").await;
    let wrong_sid_lease = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-f1", Some(&other_sid_lease)),
        "",
    )
    .await;
    assert_eq!(wrong_sid_lease.status, 403);
    assert_eq!(wrong_sid_lease.json()["error"], "local_model_required");

    // 5. Valid server-issued lease for `sess-f1` (`model: "fast"` -> `local-qwen`) SUCCEEDS!
    let good_lease = mint_local_lease(b.public_addr, SERVICE_INF_A, "sess-f1").await;
    let ok_read = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-f1", Some(&good_lease)),
        "",
    )
    .await;
    assert_eq!(ok_read.status, 200);
    assert_eq!(ok_read.json()["months"], json!(["2026-11", "2026-12"]));

    // 6. Gateway `/v1/chat/completions` refuses external provider for Diary-tainted `sess-f1`
    //    AND taint persists across a fresh server restart!
    let tainted_chat = send(
        b.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "X-Hermes-Session-Id: sess-f1".into(),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"smart","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(tainted_chat.status, 403);
    assert_eq!(
        tainted_chat.json()["error"]["code"],
        "diary_tainted_external_refused"
    );

    // Reboot a brand-new App on the same `data_dir` and prove taint STILL blocks external chat!
    drop(b);
    let b2 = boot_default(tmp.path(), true).await;
    let tainted_after_restart = send(
        b2.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "X-Hermes-Session-Id: sess-f1".into(),
            "Content-Type: application/json".into(),
        ],
        r#"{"model":"provider:custom-openai/gpt-4o","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(tainted_after_restart.status, 403);
    assert_eq!(
        tainted_after_restart.json()["error"]["code"],
        "diary_tainted_external_refused"
    );
    // And `/v1/models` hides the external `smart` role for the tainted session.
    let models_tainted = send(
        b2.public_addr,
        "GET",
        "/v1/models",
        &[
            format!("Authorization: Bearer {SERVICE_INF_A}"),
            "X-Hermes-Session-Id: sess-f1".into(),
        ],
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
    assert!(ids.contains(&"fast"));
    assert!(!ids.contains(&"smart"));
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
    let lease = mint_local_lease(b.public_addr, SERVICE_INF_A, "sess-probes").await;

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
    let lease_narrow = mint_local_lease(b.public_addr, SERVICE_INF_A, "sess-narrow").await;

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
            &bridge_hdrs(&tok_narrow, "sess-narrow", Some(&lease_narrow)),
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
            &bridge_hdrs(&token, "sess-probes", Some(&lease)),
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

    // Cross-tenant header & query overrides refused (including X-Noevia-User-Id — F10).
    for (extra_hdr, extra_q) in [
        (Some(format!("X-Cowork-User-ID: {OWNER_B}")), ""),
        (Some(format!("X-Noevia-User-Id: {OWNER_B}")), ""),
        (None, &format!("?userId={OWNER_B}")),
    ] {
        let mut h = bridge_hdrs(&token, "sess-probes", Some(&lease));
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
    let mismatch_h = bridge_hdrs(&token, "SECRET_RAW_HDR_LEAK_XYZ_999", Some(&lease));
    let mismatch = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &mismatch_h,
        "",
    )
    .await;
    assert_eq!(mismatch.status, 403);
    assert_eq!(mismatch.json()["error"], "session_mismatch");

    // Tool name check: non-diary refused.
    let mut bad_tool_h = bridge_hdrs(&token, "sess-probes", Some(&lease));
    bad_tool_h.push("X-Hermes-Tool-Name: web_search".into());
    let bad_tool = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bad_tool_h,
        "",
    )
    .await;
    assert_eq!(bad_tool.status, 403);
    assert_eq!(bad_tool.json()["error"], "invalid_diary_tool");

    // F10: Invalid / overlong ?tz= fails closed (400 invalid_tz) with 0 sidecar calls.
    let bad_tz = send(
        b.internal_addr,
        "GET",
        &format!("/api/internal/hermes-diary/v1/day?tz={}", "A".repeat(80)),
        &bridge_hdrs(&token, "sess-probes", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(bad_tz.status, 400);
    assert_eq!(bad_tz.json()["error"], "invalid_tz");

    assert!(b.mock.calls.lock().unwrap().is_empty());

    // F10: Atomic mixed cross-tenant revoke — OWNER_B cannot mutate own grant when mixing OWNER_A's grantId.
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
    assert_eq!(
        status_b.json()["activeGrants"].as_array().unwrap().len(),
        1,
        "OWNER_B grant must NOT be revoked by failed mixed cross-tenant revoke"
    );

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
        "OWNER_A audit entries must survive 505 unauthenticated requests, got {}",
        entries.len()
    );
    let audit_disk = std::fs::read_to_string(
        tmp.path()
            .join("users")
            .join(OWNER_A)
            .join("hermes-diary-audit.jsonl"),
    )
    .unwrap();
    for forbidden in [
        "SECRET_RAW_HDR_LEAK_XYZ_999",
        token.as_str(),
        lease.as_str(),
    ] {
        assert!(
            !audit_resp.body.contains(forbidden),
            "leaked {forbidden} in audit API"
        );
        assert!(
            !audit_disk.contains(forbidden),
            "leaked {forbidden} in audit disk JSONL"
        );
    }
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
    let lease = mint_local_lease(b.public_addr, SERVICE_INF_A, "sess-1").await;

    // Valid bounded reads (day, range, context).
    let day = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/day?date=2026-12-18",
        &bridge_hdrs(&token, "sess-1", Some(&lease)),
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
        &bridge_hdrs(&token, "sess-1", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(range.status, 200);
    assert_eq!(range.json()["daysMatched"], 2);

    let ctx = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/context?path=MEMORY.md",
        &bridge_hdrs(&token, "sess-1", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(ctx.status, 200);

    // Verify all sidecar calls were strictly read-only for OWNER_A with v2 assertions.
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
        &bridge_hdrs(&token, "sess-1", Some(&lease)),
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
        &bridge_hdrs(&token, "sess-1", Some(&lease)),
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

    // Now approval succeeds cleanly, and prop2 is rejected.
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

    // /facts/approved returns ONLY approved fact #1 and writes a "facts_read" audit entry.
    let approved_list = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/facts/approved",
        &bridge_hdrs(&token, "sess-1", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(approved_list.status, 200);
    assert_eq!(approved_list.json()["facts"].as_array().unwrap().len(), 1);
    assert_eq!(approved_list.json()["facts"][0]["fact"], SYNTHETIC_FACT_1);

    // Verify ZERO confidential text, facts, or tokens leaked into audit API or disk JSONL!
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
        lease.as_str(),
    ] {
        assert!(
            !audit_resp.body.contains(forbidden),
            "leaked {forbidden} in audit API"
        );
        assert!(
            !audit_disk.contains(forbidden),
            "leaked {forbidden} in audit disk JSONL"
        );
    }
}

#[tokio::test]
async fn live_account_eligibility_invalid_source_scope_and_instant_revoke() {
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
    let lease = mint_local_lease(b.public_addr, SERVICE_INF_A, "sess-elig").await;

    // F8: strict sourceScope grammar refuses arbitrary text.
    let bad_scope = send(
        b.internal_addr,
        "POST",
        "/api/internal/hermes-diary/v1/facts/propose",
        &bridge_hdrs(&token, "sess-elig", Some(&lease)),
        r#"{"fact":"Valid short fact.","sourceScope":"arbitrary-diary-text-leak"}"#,
    )
    .await;
    assert_eq!(bad_scope.status, 400);
    assert_eq!(bad_scope.json()["error"], "invalid_source_scope");

    // F5: Live DB eligibility re-check on EVERY Surface B call (diary_enabled=0, demote to member, disable user).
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
        &bridge_hdrs(&token, "sess-elig", Some(&lease)),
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
        &bridge_hdrs(&token, "sess-elig", Some(&lease)),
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
        &bridge_hdrs(&token, "sess-elig", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(r_disabled.status, 403);
    assert_eq!(b.mock.calls.lock().unwrap().len(), calls_before);

    // Instant revoke invalidates grant immediately.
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
        &bridge_hdrs(&token, "sess-elig", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(after_rev.status, 403);
    assert_eq!(after_rev.json()["error"], "grant_revoked");
}

#[tokio::test]
async fn rate_limits_lockout_caps_clipping_concurrency_expiry_and_restart() {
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
    let lease = mint_local_lease(b.public_addr, SERVICE_INF_A, "sess-lim").await;

    // 1. Per-call 16 KiB /day and 32 KiB /context clipping (`truncated: true`).
    *b.mock.large_day_log.lock().unwrap() = Some("x".repeat(MAX_DAY_BYTES + 4096));
    let big_day = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/day",
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(big_day.status, 200);
    assert_eq!(big_day.json()["truncated"], true);
    assert_eq!(
        big_day.json()["content"].as_str().unwrap().len(),
        MAX_DAY_BYTES
    );

    *b.mock.large_context.lock().unwrap() = Some("y".repeat(MAX_CONTEXT_BYTES + 4096));
    let big_ctx = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/context?path=MEMORY.md",
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(big_ctx.status, 200);
    assert_eq!(big_ctx.json()["truncated"], true);
    assert_eq!(
        big_ctx.json()["content"].as_str().unwrap().len(),
        MAX_CONTEXT_BYTES
    );

    // 2. Remaining 4 reads succeed (total 6/min), 7th returns 429 rate_limited.
    for _ in 0..4 {
        let r = send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &bridge_hdrs(&token, "sess-lim", Some(&lease)),
            "",
        )
        .await;
        assert_eq!(r.status, 200);
    }
    let seventh = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(seventh.status, 429);
    assert_eq!(seventh.json()["error"], "rate_limited");

    // 3. /session-policy does NOT refresh idle timer (F6), and idle/TTL expiry returns 403 grant_expired.
    let near_idle = now_ms() - (4 * 60 * 1000 + 59_000);
    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(&gid, None, Some(near_idle), None, None, None,));
    let pol = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/session-policy",
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(pol.status, 200);
    assert_eq!(
        b.app.hermes_diary_bridge.test_grant_last_used_ms(&gid),
        Some(near_idle),
        "/session-policy must NOT refresh last_used_ms (F6)"
    );
    // Simulate crossing 5-minute idle threshold without any read — if /session-policy had refreshed
    // `last_used_ms`, this check would still fail; instead explicitly test past-idle & past-TTL:
    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(
            &gid,
            None,
            Some(now_ms() - 301_000),
            None,
            None,
            None,
        ));
    let idle_exp = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/session-policy",
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(idle_exp.status, 403);
    assert_eq!(idle_exp.json()["error"], "grant_expired");

    // 4. Concurrency guard (in_flight=true -> 429 rate_limited), 20-call cap & 128 KiB byte cap (-> 429 cap_exceeded), TTL expiry.
    assert!(b
        .app
        .hermes_diary_bridge
        .test_mutate_grant_for_verification(
            &gid,
            None,
            Some(now_ms()),
            Some(0),
            Some(0),
            Some(true),
        ));
    let conc = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(conc.status, 429);
    assert_eq!(conc.json()["error"], "rate_limited");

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
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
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
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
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
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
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
            &bridge_hdrs("ndb1.eyJ2IjoxfQ.forgedtag", "sess-lim", Some(&lease)),
            "",
        )
        .await;
        assert_eq!(bad.status, 401);
    }
    let locked = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(&lease)),
        "",
    )
    .await;
    assert_eq!(locked.status, 429);
    assert_eq!(locked.json()["error"], "rate_limited");

    // 6. Server restart invalidates grants (`401 grant_invalid`) while preserving audit history on disk!
    drop(b);
    let b2 = boot_default(tmp.path(), true).await;
    let lease2 = mint_local_lease(b2.public_addr, SERVICE_INF_A, "sess-lim").await;
    let after_restart = send(
        b2.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&token, "sess-lim", Some(&lease2)),
        "",
    )
    .await;
    assert_eq!(after_restart.status, 401);
    assert_eq!(after_restart.json()["error"], "grant_invalid");

    // Persisted audit log still readable via Surface A after restart (F4).
    let audit_after_restart = send(
        b2.public_addr,
        "GET",
        "/api/diary/hermes-bridge/audit",
        &cookie_hdrs(b2.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(audit_after_restart.status, 200);
    assert!(!audit_after_restart.json()["entries"]
        .as_array()
        .unwrap()
        .is_empty());
}
