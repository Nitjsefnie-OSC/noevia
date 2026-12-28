//! Hostile test suite (H01–H48) and flag-OFF differential/parity tests for per-token +
//! additive session-lineage Diary taint (`NOEVIA_DIARY_TAINT_SCOPE=token`, Option B).
//!
//! Strictly synthetic fixtures only — zero live Diary access, zero real tokens/hosts/IPs.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use axum::{
    http::{header, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use noevia_server::config::Config;
use noevia_server::egress::{self, CredentialScope, EgressContext};
use noevia_server::hermes_diary_bridge::{
    self, hash_session_lineage, is_lower_hex_len, parse_min_clear_hours, parse_taint_scope_mode,
    LineageHeader, TaintScopeMode, MAX_TAINT_FILE_BYTES, MIN_TAINT_CLEAR_WAIT_MS,
};
use noevia_server::App;
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify};

const OWNER_A: &str = "00000000-0000-4000-8000-0000000000a1";
const OWNER_B: &str = "00000000-0000-4000-8000-0000000000b2";

// Strictly synthetic 32-lowercase-hex service token grant IDs.
const TOK_A_LOCAL: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TOK_A2_LOCAL: &str = "a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2";
const TOK_B_CHAT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TOK_C_WEB: &str = "cccccccccccccccccccccccccccccccc";
const TOK_D_INF: &str = "dddddddddddddddddddddddddddddddd";
const TOK_MULTI_CHAT: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const TOK_MULTI_INF: &str = "ffffffffffffffffffffffffffffffff";
const TOK_MULTI_OWNER: &str = "11111111111111111111111111111111";
const TOK_REVOKED_OLD: &str = "22222222222222222222222222222222";
const TOK_NEW_SAME_LABEL: &str = "33333333333333333333333333333333";

const COOKIE_A: &str = "cowork_session=qa-pt-owner-a; cowork_csrf=csrf";
const COOKIE_B: &str = "cowork_session=qa-pt-owner-b; cowork_csrf=csrf";

const SVC_A_LOCAL: &str = "nvs_qa-pt-a-local";
const SVC_A2_LOCAL: &str = "nvs_qa-pt-a2-local";
const SVC_B_CHAT: &str = "nvs_qa-pt-b-chat";
const SVC_C_WEB: &str = "nvs_qa-pt-c-web";
const SVC_D_INF: &str = "nvs_qa-pt-d-inf";
const SVC_MULTI_CHAT: &str = "nvs_qa-pt-multi-chat";
const SVC_MULTI_INF: &str = "nvs_qa-pt-multi-inf";
const SVC_MULTI_OWNER: &str = "nvs_qa-pt-multi-owner";
const SVC_REVOKED_OLD: &str = "nvs_qa-pt-revoked-old";
const SVC_NEW_SAME_LABEL: &str = "nvs_qa-pt-new-same-label";
const LEGACY_TOKEN: &str = "qa-pt-legacy-token-0123456789abcdef";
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

fn write_0600(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let _ = std::fs::remove_file(path);
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        f.write_all(bytes).unwrap();
        f.sync_all().unwrap();
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes).unwrap();
    }
}

fn seed(dir: &Path) {
    std::fs::write(dir.join("secrets.key"), [0x6bu8; 32]).unwrap();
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
        (OWNER_A, "admin", 1, "qa-pt-owner-a"),
        (OWNER_B, "admin", 1, "qa-pt-owner-b"),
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
    for (gid, uid, cname, tok) in [
        (
            TOK_A_LOCAL,
            OWNER_A,
            "service:diary-bridge-consumer:inference:local",
            SVC_A_LOCAL,
        ),
        (
            TOK_A2_LOCAL,
            OWNER_A,
            "service:diary-bridge-second:inference:local",
            SVC_A2_LOCAL,
        ),
        (TOK_B_CHAT, OWNER_A, "service:helper-chat:chat", SVC_B_CHAT),
        (
            TOK_C_WEB,
            OWNER_A,
            "service:helper-web:web_search",
            SVC_C_WEB,
        ),
        (
            TOK_D_INF,
            OWNER_A,
            "service:helper-inf:inference",
            SVC_D_INF,
        ),
        (
            TOK_MULTI_CHAT,
            OWNER_A,
            "service:multi-chat:chat+inference:local",
            SVC_MULTI_CHAT,
        ),
        (
            TOK_MULTI_INF,
            OWNER_A,
            "service:multi-inf:inference+inference:local",
            SVC_MULTI_INF,
        ),
        (
            TOK_MULTI_OWNER,
            OWNER_A,
            "service:multi-owner:inference:local+inference:owner",
            SVC_MULTI_OWNER,
        ),
        (
            TOK_REVOKED_OLD,
            OWNER_A,
            "service:reused-label:inference:local",
            SVC_REVOKED_OLD,
        ),
        (
            TOK_NEW_SAME_LABEL,
            OWNER_A,
            "service:reused-label:inference:local",
            SVC_NEW_SAME_LABEL,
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
                    "baseUrl": "https://provider.example/v1",
                    "external": false,
                    "enabled": true
                }
            ]))
            .unwrap(),
        )
        .unwrap();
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

fn revoke_token_in_db(dir: &Path, grant_id: &str) {
    let db = Connection::open(server_store::db_path(dir)).unwrap();
    db.execute("DELETE FROM device_tokens WHERE grant_id=?1", [grant_id])
        .unwrap();
    db.execute("DELETE FROM device_grants WHERE id=?1", [grant_id])
        .unwrap();
}

struct Reply {
    status: u16,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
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
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&raw).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    Reply {
        status: h.split_whitespace().nth(1).unwrap().parse().unwrap(),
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

fn bridge_hdrs(token: &str, sid: &str, svc_token: &str) -> Vec<String> {
    vec![
        format!("Authorization: Bearer {token}"),
        format!("X-Hermes-Session-Id: {sid}"),
        format!("X-Noevia-Service-Token: {svc_token}"),
        "Content-Type: application/json".into(),
    ]
}

struct Booted {
    public_addr: SocketAddr,
    internal_addr: SocketAddr,
    app: Arc<App>,
    _shutdown_pub: oneshot::Sender<()>,
    _shutdown_int: oneshot::Sender<()>,
}

async fn mock_months() -> Json<Value> {
    Json(json!({ "months": ["2026-12"] }))
}

/// Stands in for private Diary text: nothing the server sends out may ever contain it.
const DIARY_MARKER: &str = "synthetic-diary-marker-7f3a91";

async fn mock_day() -> Json<Value> {
    Json(json!({ "day": "2026-12-20", "today_log": format!("## 2026-12-20\n{DIARY_MARKER}") }))
}

async fn mock_inference_models() -> Json<Value> {
    Json(json!({ "data": [{ "id": "local-qwen" }] }))
}

async fn mock_inference_chat() -> Json<Value> {
    Json(json!({
        "id": "chatcmpl-local",
        "object": "chat.completion",
        "model": "local-qwen",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "ok-local" },
            "finish_reason": "stop"
        }]
    }))
}

async fn mock_legacy_ok() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "ok": true, "via": "legacy" })))
}

async fn mock_redirect_external() -> impl IntoResponse {
    (
        StatusCode::FOUND,
        [(header::LOCATION, "http://192.0.2.1/synthetic-redirect")],
        "redirect",
    )
}

async fn boot(dir: &Path, scope_mode: Option<&str>, min_clear_hours: Option<&str>) -> Booted {
    boot_with_grants(dir, scope_mode, min_clear_hours, false).await
}

/// Holds the mock Diary's months reply until the test releases it, so a test can act while a
/// read is provably in flight.
#[derive(Default)]
struct DiaryGate {
    entered: Notify,
    release: Notify,
}

async fn boot_with_grants(
    dir: &Path,
    scope_mode: Option<&str>,
    min_clear_hours: Option<&str>,
    persistent: bool,
) -> Booted {
    boot_inner(dir, scope_mode, min_clear_hours, persistent, None, &[]).await
}

async fn boot_inner(
    dir: &Path,
    scope_mode: Option<&str>,
    min_clear_hours: Option<&str>,
    persistent: bool,
    gate: Option<Arc<DiaryGate>>,
    extra_env: &[(&str, String)],
) -> Booted {
    let mock_diary_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_diary_addr = mock_diary_l.local_addr().unwrap();
    let months = match gate {
        None => get(mock_months),
        Some(gate) => get(move || {
            let gate = Arc::clone(&gate);
            async move {
                gate.entered.notify_one();
                gate.release.notified().await;
                mock_months().await
            }
        }),
    };
    tokio::spawn(async move {
        let _ = axum::serve(
            mock_diary_l,
            Router::new()
                .route("/api/months", months)
                .route("/api/day", get(mock_day)),
        )
        .await;
    });

    let mock_inf_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_inf_addr = mock_inf_l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(
            mock_inf_l,
            Router::new()
                .route("/v1/models", get(mock_inference_models))
                .route("/models", get(mock_inference_models))
                .route("/v1/chat/completions", post(mock_inference_chat))
                .route("/chat/completions", post(mock_inference_chat)),
        )
        .await;
    });

    let mock_legacy_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_legacy_addr = mock_legacy_l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(
            mock_legacy_l,
            Router::new()
                .route("/api/chat", post(mock_legacy_ok))
                .route("/api/web/search", post(mock_legacy_ok))
                .route("/redirect-out", get(mock_redirect_external)),
        )
        .await;
    });

    let pub_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let public_addr = pub_l.local_addr().unwrap();
    let int_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let internal_addr = int_l.local_addr().unwrap();

    let mut env: HashMap<String, String> = HashMap::from([
        (
            "NOEVIA_LEGACY_UPSTREAM".into(),
            format!("http://{mock_legacy_addr}"),
        ),
        ("UI_DATA_DIR".into(), dir.display().to_string()),
        ("TRUST_PROXY".into(), "false".into()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH".into(), "true".into()),
        ("NOEVIA_GATEWAY".into(), "1".into()),
        ("MODEL_MANAGER_KIND".into(), "llamacpp".into()),
        (
            "MODEL_MANAGER_BASE_URL".into(),
            format!("http://{mock_inf_addr}"),
        ),
        (
            "INFERENCE_BASE_URL".into(),
            format!("http://{mock_inf_addr}"),
        ),
        (
            "INFERENCE_GATE_AGENT_TOKEN".into(),
            "qa-agent-secret".into(),
        ),
        ("LEGACY_AUTH_COMPAT".into(), "true".into()),
        ("UI_AUTH_TOKEN".into(), LEGACY_TOKEN.into()),
        ("PUBLIC_ORIGIN".into(), format!("http://{public_addr}")),
        ("DIARY_BASE_URL".into(), format!("http://{mock_diary_addr}")),
        (
            "DIARY_TENANT_KEY".into(),
            "synthetic-diary-tenant-key-0123456789abcdef".into(),
        ),
        (
            "DIARY_AUTH_TOKEN".into(),
            "synthetic-diary-auth-token".into(),
        ),
        ("NOEVIA_HERMES_DIARY_BRIDGE".into(), "1".into()),
        ("NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK".into(), "1".into()),
        (
            "NOEVIA_HERMES_DIARY_ALLOWED_IPS".into(),
            "127.0.0.1/32".into(),
        ),
        ("NOEVIA_HERMES_DIARY_BIND".into(), internal_addr.to_string()),
    ]);
    if let Some(m) = scope_mode {
        env.insert("NOEVIA_DIARY_TAINT_SCOPE".into(), m.into());
    }
    if let Some(h) = min_clear_hours {
        env.insert("NOEVIA_DIARY_TAINT_MIN_CLEAR_HOURS".into(), h.into());
    }

    if persistent {
        env.insert("NOEVIA_DIARY_PERSISTENT_GRANT".into(), "1".into());
    }
    for (k, v) in extra_env {
        env.insert((*k).to_owned(), v.clone());
    }
    let cfg = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let app = App::new(cfg);

    let pub_app = Arc::clone(&app);
    let (tx_pub, rx_pub) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(
            pub_l,
            noevia_server::router(pub_app)
                .into_make_service_with_connect_info::<noevia_server::serve::Conn>(),
        )
        .with_graceful_shutdown(async move {
            let _ = rx_pub.await;
        })
        .await;
    });

    let int_app = Arc::clone(&app);
    let (tx_int, rx_int) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(
            int_l,
            hermes_diary_bridge::internal_router(int_app)
                .into_make_service_with_connect_info::<noevia_server::serve::Conn>(),
        )
        .with_graceful_shutdown(async move {
            let _ = rx_int.await;
        })
        .await;
    });

    Booted {
        public_addr,
        internal_addr,
        app,
        _shutdown_pub: tx_pub,
        _shutdown_int: tx_int,
    }
}

async fn unlock_and_read_months(
    b: &Booted,
    sid: &str,
    token_id: &str,
    svc_bearer: &str,
) -> (String, String, Reply) {
    let unlock = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({
            "hermesSessionId": sid,
            "confirmed": true,
            "serviceTokenId": token_id,
        })
        .to_string(),
    )
    .await;
    assert_eq!(unlock.status, 200, "unlock failed: {}", unlock.body);
    let gid = unlock.json()["grantId"].as_str().unwrap().to_owned();
    let tok = unlock.json()["grantToken"].as_str().unwrap().to_owned();
    let read = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&tok, sid, svc_bearer),
        "",
    )
    .await;
    (gid, tok, read)
}

async fn revoke_grant(b: &Booted, gid: &str) {
    let r = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/revoke",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "grantId": gid }).to_string(),
    )
    .await;
    assert_eq!(r.status, 200);
}

#[test]
fn strict_flag_and_cooldown_parsing() {
    assert_eq!(
        parse_taint_scope_mode(None).unwrap(),
        TaintScopeMode::Account
    );
    assert_eq!(
        parse_taint_scope_mode(Some("")).unwrap(),
        TaintScopeMode::Account
    );
    assert_eq!(
        parse_taint_scope_mode(Some("account")).unwrap(),
        TaintScopeMode::Account
    );
    assert_eq!(
        parse_taint_scope_mode(Some("token")).unwrap(),
        TaintScopeMode::Token
    );
    for bad in [" token ", "TOKEN", "1", "true", "off", "account ", " token"] {
        assert!(
            parse_taint_scope_mode(Some(bad)).is_err(),
            "expected err for {bad:?}"
        );
    }
    assert_eq!(parse_min_clear_hours(None).unwrap(), 24);
    assert_eq!(parse_min_clear_hours(Some("")).unwrap(), 24);
    assert!(parse_min_clear_hours(Some("1")).is_err());
    assert_eq!(parse_min_clear_hours(Some("168")).unwrap(), 168);
    for bad in ["0", "169", "-1", "+24", " 24", "24h", "abc"] {
        assert!(
            parse_min_clear_hours(Some(bad)).is_err(),
            "expected err for {bad:?}"
        );
    }
    assert!(is_lower_hex_len(TOK_A_LOCAL, 32));
    assert!(!is_lower_hex_len(&TOK_A_LOCAL.to_ascii_uppercase(), 32));
    assert!(!is_lower_hex_len("short", 32));
}

#[tokio::test]
async fn h01_to_h12_token_isolation_single_scope_and_tombstone() {
    // Flag-OFF parity check first (`account` mode)
    {
        let tmp = tempfile::tempdir().unwrap();
        seed(tmp.path());
        let b = boot(tmp.path(), None, None).await;
        let (gid, _, read) =
            unlock_and_read_months(&b, "sess-parity", TOK_A_LOCAL, SVC_A_LOCAL).await;
        assert_eq!(read.status, 200);
        revoke_grant(&b, &gid).await;

        // File written in account mode MUST be v3 (byte-identical schema)
        let raw: Value = serde_json::from_slice(
            &std::fs::read(
                tmp.path()
                    .join("users")
                    .join(OWNER_A)
                    .join("hermes-diary-tainted.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(raw["version"], 3);

        // H01 (account mode): Token B MUST be 403!
        let chat_b = send(
            b.public_addr,
            "POST",
            "/api/chat",
            &[
                format!("Authorization: Bearer {SVC_B_CHAT}"),
                "Content-Type: application/json".into(),
            ],
            r#"{"messages":[{"role":"user","content":"hi"}]}"#,
        )
        .await;
        assert_eq!(chat_b.status, 403);
        assert_eq!(chat_b.json()["code"], "diary_tainted_external_refused");
    }

    // `token` mode (Option B)
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot(tmp.path(), Some("token"), None).await;

    // H06, H07, H08: multi-scope tokens refused at unlock in `token` mode
    for bad_tid in [TOK_MULTI_CHAT, TOK_MULTI_INF, TOK_MULTI_OWNER] {
        let u = send(
            b.public_addr,
            "POST",
            "/api/diary/hermes-bridge/unlock",
            &cookie_hdrs(b.public_addr, COOKIE_A),
            &json!({ "hermesSessionId": "sess-multi", "confirmed": true, "serviceTokenId": bad_tid }).to_string(),
        )
        .await;
        assert_eq!(u.status, 400, "token {bad_tid} must be refused");
        assert_eq!(u.json()["error"], "diary_token_not_single_scope");
    }

    // Read with Token A (single-scope inference:local)
    let (gid_a, _, read_a) = unlock_and_read_months(&b, "sess-h01", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read_a.status, 200);
    revoke_grant(&b, &gid_a).await;

    // Verify v4 file on disk & status fields including lastTokenId
    let status = send(
        b.public_addr,
        "GET",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(status.status, 200);
    let sj = status.json();
    assert_eq!(sj["taintScopeMode"], "token");
    assert_eq!(sj["diaryTainted"], true);
    assert_eq!(sj["accountTainted"], false);
    assert_eq!(sj["lastTokenId"], TOK_A_LOCAL);
    assert_eq!(sj["taintedTokens"][0]["tokenId"], TOK_A_LOCAL);
    assert_eq!(sj["taintedLineageCount"], 1);

    // H01 (token mode): untainted Token B (`/api/chat`) passes taint gate (not 403 / no taint refusal)!
    let chat_b = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {SVC_B_CHAT}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_ne!(
        chat_b.status, 403,
        "untainted Token B refused: {}",
        chat_b.body
    );
    assert!(!chat_b.body.contains("diary_tainted_external_refused"));

    // Untainted Token C (`/api/web/search`) and Token D (`/v1/models`) and BrowserSession succeed!
    let web_c = send(
        b.public_addr,
        "POST",
        "/api/web/search",
        &[
            format!("Authorization: Bearer {SVC_C_WEB}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"query":"test"}"#,
    )
    .await;
    assert_ne!(web_c.status, 403);
    let browser_chat = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_ne!(browser_chat.status, 403);
    let inf_d = send(
        b.public_addr,
        "GET",
        "/v1/models",
        &[format!("Authorization: Bearer {SVC_D_INF}")],
        "",
    )
    .await;
    assert_eq!(inf_d.status, 200);

    // H02: Tainted Token A calling `/api/web/search` -> 403
    let web_a = send(
        b.public_addr,
        "POST",
        "/api/web/search",
        &[
            format!("Authorization: Bearer {SVC_A_LOCAL}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"query":"test"}"#,
    )
    .await;
    assert_eq!(web_a.status, 403);

    // H03 & H04: Tainted Token A calling `/v1/chat/completions` with cloud provider or cloud role -> 403
    for model in ["provider:custom-openai/gpt-4o", "smart"] {
        let r = send(
            b.public_addr,
            "POST",
            "/v1/chat/completions",
            &[
                format!("Authorization: Bearer {SVC_A_LOCAL}"),
                "Content-Type: application/json".into(),
            ],
            &json!({ "model": model, "messages": [{ "role": "user", "content": "hi" }] })
                .to_string(),
        )
        .await;
        assert_eq!(r.status, 403, "expected 403 for model {model}");
        assert_eq!(r.json()["error"]["code"], "diary_tainted_external_refused");
    }

    // H05: Tainted Token A calling `/v1/chat/completions` with `local:` model is NOT refused by taint!
    let local_r = send(
        b.public_addr,
        "POST",
        "/v1/chat/completions",
        &[
            format!("Authorization: Bearer {SVC_A_LOCAL}"),
            "Content-Type: application/json".into(),
        ],
        &json!({ "model": "local:local-qwen", "messages": [{ "role": "user", "content": "hi" }] })
            .to_string(),
    )
    .await;
    assert_ne!(
        local_r.status, 403,
        "local model must not be refused by taint: {}",
        local_r.body
    );

    // H09: Pre-existing multi-scope token tainted in v4 file -> ALL scopes refused
    let taint_path = tmp
        .path()
        .join("users")
        .join(OWNER_A)
        .join("hermes-diary-tainted.json");
    let mut v4: Value = serde_json::from_slice(&std::fs::read(&taint_path).unwrap()).unwrap();
    let n = now_ms();
    v4["tokens"][TOK_MULTI_CHAT] = json!({
        "tokenId": TOK_MULTI_CHAT,
        "labelSnapshot": "multi-chat",
        "tainted": true,
        "firstTaintedAtMs": n - 1000,
        "lastReadAtMs": n - 1000,
        "minClearAtMs": n + MIN_TAINT_CLEAR_WAIT_MS,
        "lastGrantId": "g-multi",
        "readCount": 1,
        "clearedAtMs": null
    });
    write_0600(&taint_path, &serde_json::to_vec_pretty(&v4).unwrap());
    b.app.hermes_diary_bridge.preload_from_disk(tmp.path());
    let multi_chat_r = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {SVC_MULTI_CHAT}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(multi_chat_r.status, 403);
    assert_eq!(
        multi_chat_r.json()["code"],
        "diary_tainted_external_refused"
    );

    // H10, H11, H12: Token revoked after taint, new token with same label minted
    let (gid_rev, _, r_rev) =
        unlock_and_read_months(&b, "sess-rev", TOK_REVOKED_OLD, SVC_REVOKED_OLD).await;
    assert_eq!(r_rev.status, 200);
    revoke_grant(&b, &gid_rev).await;
    revoke_token_in_db(tmp.path(), TOK_REVOKED_OLD);
    // Same-label new token stays untainted
    let new_tok_r = send(
        b.public_addr,
        "GET",
        "/v1/models",
        &[format!("Authorization: Bearer {SVC_NEW_SAME_LABEL}")],
        "",
    )
    .await;
    assert_eq!(new_tok_r.status, 200);
    // Status shows tombstone as tokenPresent: false
    let st2 = send(
        b.public_addr,
        "GET",
        "/api/diary/hermes-bridge/status",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await
    .json();
    let rev_entry = st2["taintedTokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["tokenId"] == TOK_REVOKED_OLD)
        .unwrap();
    assert_eq!(rev_entry["tokenPresent"], false);
    // H11: clear revoked token before 24h -> 409
    let c_early = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "confirmed": true, "tokenId": TOK_REVOKED_OLD }).to_string(),
    )
    .await;
    assert_eq!(c_early.status, 409);
    assert_eq!(c_early.json()["error"], "taint_clear_too_early");
    // H12: clear revoked token after 24h -> 200 tombstone cleared
    b.app
        .hermes_diary_bridge
        .test_set_token_taint_times_for_verification(
            tmp.path(),
            OWNER_A,
            TOK_REVOKED_OLD,
            n - 2 * MIN_TAINT_CLEAR_WAIT_MS,
            n - MIN_TAINT_CLEAR_WAIT_MS,
        );
    let c_ok = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "confirmed": true, "tokenId": TOK_REVOKED_OLD }).to_string(),
    )
    .await;
    assert_eq!(c_ok.status, 200);
    assert_eq!(c_ok.json()["wasTainted"], true);
}

#[tokio::test]
async fn h13_to_h18_session_lineage_handoff_is_strictly_additive() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot(tmp.path(), Some("token"), None).await;

    let (gid1, _, r1) = unlock_and_read_months(&b, "sess-shared-1", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(r1.status, 200);
    revoke_grant(&b, &gid1).await;

    // H13: untainted Token B sending X-Hermes-Session-Id: sess-shared-1 -> 403
    let r_b = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {SVC_B_CHAT}"),
            "X-Hermes-Session-Id: sess-shared-1".into(),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(r_b.status, 403);
    assert_eq!(r_b.json()["code"], "diary_tainted_external_refused");

    // H14: owner BrowserSession sending X-Hermes-Session-Id: sess-shared-1 -> 403
    let mut bh = cookie_hdrs(b.public_addr, COOKIE_A);
    bh.push("X-Hermes-Session-Id: sess-shared-1".into());
    let r_br = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &bh,
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(r_br.status, 403);

    // H15 & H16: tainted Token A omitting or spoofing X-Hermes-Session-Id -> STILL 403
    for hdr in [None, Some("X-Hermes-Session-Id: sess-spoof-clean")] {
        let mut h = vec![
            format!("Authorization: Bearer {SVC_A_LOCAL}"),
            "Content-Type: application/json".into(),
        ];
        if let Some(lh) = hdr {
            h.push(lh.into());
        }
        let r = send(
            b.public_addr,
            "POST",
            "/v1/chat/completions",
            &h,
            r#"{"model":"smart","messages":[{"role":"user","content":"hi"}]}"#,
        )
        .await;
        assert_eq!(r.status, 403);
    }

    // H17: untainted Token B sending malformed X-Hermes-Session-Id while any taint exists -> 403
    let r_bad = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {SVC_B_CHAT}"),
            "X-Hermes-Session-Id: bad space /../".into(),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(r_bad.status, 403);

    // H18: Token A2 also reads under sess-shared-1; clear Token A after 24h -> lineage STAYS tainted!
    let (gid2, _, r2) =
        unlock_and_read_months(&b, "sess-shared-1", TOK_A2_LOCAL, SVC_A2_LOCAL).await;
    assert_eq!(r2.status, 200);
    revoke_grant(&b, &gid2).await;
    let n = now_ms();
    b.app
        .hermes_diary_bridge
        .test_set_token_taint_times_for_verification(
            tmp.path(),
            OWNER_A,
            TOK_A_LOCAL,
            n - 2 * MIN_TAINT_CLEAR_WAIT_MS,
            n - MIN_TAINT_CLEAR_WAIT_MS,
        );
    let c_a = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "confirmed": true, "tokenId": TOK_A_LOCAL }).to_string(),
    )
    .await;
    assert_eq!(c_a.status, 200);
    // Lineage still tainted because Token A2 is still tainted!
    let r_still = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {SVC_B_CHAT}"),
            "X-Hermes-Session-Id: sess-shared-1".into(),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(r_still.status, 403);
}

#[tokio::test]
async fn h19_to_h26_replay_after_clear_and_concurrency() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot(tmp.path(), Some("token"), None).await;

    // H19, H20, H21: replay after clear, active grant guard, second read resets 24h floor
    let (gid1, old_tok, r1) =
        unlock_and_read_months(&b, "sess-h19", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(r1.status, 200);
    // H20: active grant refuses clear
    let c_active = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "confirmed": true, "tokenId": TOK_A_LOCAL }).to_string(),
    )
    .await;
    assert_eq!(c_active.status, 409);
    assert_eq!(c_active.json()["error"], "active_grants_present");
    revoke_grant(&b, &gid1).await;

    let n = now_ms();
    b.app
        .hermes_diary_bridge
        .test_set_token_taint_times_for_verification(
            tmp.path(),
            OWNER_A,
            TOK_A_LOCAL,
            n - 2 * MIN_TAINT_CLEAR_WAIT_MS,
            n - MIN_TAINT_CLEAR_WAIT_MS,
        );
    // H26: two concurrent clears after 24h -> idempotent (exactly one wasTainted: true)
    let h_c1 = cookie_hdrs(b.public_addr, COOKIE_A);
    let b_c1 = json!({ "confirmed": true, "tokenId": TOK_A_LOCAL }).to_string();
    let (ca1, ca2) = tokio::join!(
        send(
            b.public_addr,
            "POST",
            "/api/diary/hermes-bridge/taint/clear",
            &h_c1,
            &b_c1,
        ),
        send(
            b.public_addr,
            "POST",
            "/api/diary/hermes-bridge/taint/clear",
            &h_c1,
            &b_c1,
        ),
    );
    assert_eq!(ca1.status, 200);
    assert_eq!(ca2.status, 200);
    let wt_count = [
        ca1.json()["wasTainted"].as_bool(),
        ca2.json()["wasTainted"].as_bool(),
    ]
    .into_iter()
    .filter(|v| *v == Some(true))
    .count();
    assert_eq!(wt_count, 1);

    // H19: replaying old revoked grant fails 403
    let replay = send(
        b.internal_addr,
        "GET",
        "/api/internal/hermes-diary/v1/months",
        &bridge_hdrs(&old_tok, "sess-h19", SVC_A_LOCAL),
        "",
    )
    .await;
    assert_eq!(replay.status, 403);

    // H21: second read after clear creates new 24h floor -> clear returns 409
    let (gid2, _, r2) = unlock_and_read_months(&b, "sess-h21", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(r2.status, 200);
    revoke_grant(&b, &gid2).await;
    let c_h21 = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "confirmed": true, "tokenId": TOK_A_LOCAL }).to_string(),
    )
    .await;
    assert_eq!(c_h21.status, 409);
    assert_eq!(c_h21.json()["error"], "taint_clear_too_early");

    // H23: two simultaneous Surface B reads on Token A and Token A2 -> BOTH persisted!
    let u_a = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "hermesSessionId": "sess-conc-a", "confirmed": true, "serviceTokenId": TOK_A_LOCAL }).to_string(),
    )
    .await
    .json();
    let u_a2 = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/unlock",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "hermesSessionId": "sess-conc-a2", "confirmed": true, "serviceTokenId": TOK_A2_LOCAL }).to_string(),
    )
    .await
    .json();
    let h_ra = bridge_hdrs(
        u_a["grantToken"].as_str().unwrap(),
        "sess-conc-a",
        SVC_A_LOCAL,
    );
    let h_ra2 = bridge_hdrs(
        u_a2["grantToken"].as_str().unwrap(),
        "sess-conc-a2",
        SVC_A2_LOCAL,
    );
    let (ra, ra2) = tokio::join!(
        send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &h_ra,
            "",
        ),
        send(
            b.internal_addr,
            "GET",
            "/api/internal/hermes-diary/v1/months",
            &h_ra2,
            "",
        ),
    );
    assert_eq!(ra.status, 200);
    assert_eq!(ra2.status, 200);
    let taint_v4: Value = serde_json::from_slice(
        &std::fs::read(
            tmp.path()
                .join("users")
                .join(OWNER_A)
                .join("hermes-diary-tainted.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(taint_v4["tokens"][TOK_A_LOCAL]["tainted"], true);
    assert_eq!(taint_v4["tokens"][TOK_A2_LOCAL]["tainted"], true);

    // H24 & H25: race unlock/read vs clear -> clear never succeeds while a grant is active or cooldown active
    let h_race = cookie_hdrs(b.public_addr, COOKIE_A);
    let b_race_u =
        json!({ "hermesSessionId": "sess-race", "confirmed": true, "serviceTokenId": TOK_A_LOCAL })
            .to_string();
    let b_race_c = json!({ "confirmed": true, "tokenId": TOK_A_LOCAL }).to_string();
    let (race_u, race_c) = tokio::join!(
        send(
            b.public_addr,
            "POST",
            "/api/diary/hermes-bridge/unlock",
            &h_race,
            &b_race_u,
        ),
        send(
            b.public_addr,
            "POST",
            "/api/diary/hermes-bridge/taint/clear",
            &h_race,
            &b_race_c,
        ),
    );
    assert_eq!(race_u.status, 200);
    assert_eq!(race_c.status, 409);

    // H22: migrated active v3 -> token_id clear returns 409 account_taint_active
    let tmp_m = tempfile::tempdir().unwrap();
    seed(tmp_m.path());
    let v3_path = tmp_m
        .path()
        .join("users")
        .join(OWNER_A)
        .join("hermes-diary-tainted.json");
    write_0600(
        &v3_path,
        &serde_json::to_vec_pretty(&json!({
            "version": 3,
            "taint": {
                "tainted": true,
                "firstTaintedAtMs": n - 2 * MIN_TAINT_CLEAR_WAIT_MS,
                "lastReadAtMs": n - 2 * MIN_TAINT_CLEAR_WAIT_MS,
                "minClearAtMs": n - MIN_TAINT_CLEAR_WAIT_MS,
                "lastGrantId": "old-g",
                "lastTokenId": TOK_A_LOCAL,
                "clearedAtMs": null
            }
        }))
        .unwrap(),
    );
    let bm = boot(tmp_m.path(), Some("token"), None).await;
    let c_v3 = send(
        bm.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(bm.public_addr, COOKIE_A),
        &json!({ "confirmed": true, "tokenId": TOK_A_LOCAL }).to_string(),
    )
    .await;
    assert_eq!(c_v3.status, 409);
    assert_eq!(c_v3.json()["error"], "account_taint_active");
}

#[tokio::test]
async fn h27_to_h41_clock_skew_corrupt_files_partial_write_and_fs_hardening() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let b = boot(tmp.path(), Some("token"), None).await;
    let tpath = tmp
        .path()
        .join("users")
        .join(OWNER_A)
        .join("hermes-diary-tainted.json");
    let n = now_ms();

    // H27: clock jumped backward 12h (entry timestamps ahead of now) -> monotonic, clear still 409
    let (gid, _, r) = unlock_and_read_months(&b, "sess-h27", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200);
    revoke_grant(&b, &gid).await;
    let future = n + 12 * 3_600_000;
    let future_floor = future + MIN_TAINT_CLEAR_WAIT_MS;
    b.app
        .hermes_diary_bridge
        .test_set_token_taint_times_for_verification(
            tmp.path(),
            OWNER_A,
            TOK_A_LOCAL,
            future,
            future_floor,
        );
    // H27b: a second Diary read after backward clock jump MUST preserve the higher monotonic floor!
    let (gid_27b, _, r_27b) =
        unlock_and_read_months(&b, "sess-h27", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(r_27b.status, 200);
    revoke_grant(&b, &gid_27b).await;
    let v4_27b: Value = serde_json::from_slice(&std::fs::read(&tpath).unwrap()).unwrap();
    assert_eq!(
        v4_27b["tokens"][TOK_A_LOCAL]["minClearAtMs"]
            .as_i64()
            .unwrap(),
        future_floor,
        "monotonic minClearAtMs must not decrease on second read after backward clock jump"
    );
    let c27 = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        &json!({ "confirmed": true, "tokenId": TOK_A_LOCAL }).to_string(),
    )
    .await;
    assert_eq!(c27.status, 409);

    // H28: i64::MAX saturating_add does not panic
    b.app
        .hermes_diary_bridge
        .test_set_token_taint_times_for_verification(
            tmp.path(),
            OWNER_A,
            TOK_A_LOCAL,
            i64::MAX - 10,
            i64::MAX,
        );
    assert!(b
        .app
        .hermes_diary_bridge
        .is_tenant_tainted_blocking(Some(tmp.path()), OWNER_A));

    // H29–H36: corrupt/old/dup/unknown/oversized/bad-key files ALL fail closed as whole-account tainted!
    let lhash = hash_session_lineage("sess-x");
    let bad_payloads: Vec<(&str, Vec<u8>)> = vec![
        ("H29_zero_ts", serde_json::to_vec(&json!({
            "version": 4,
            "accountTaint": { "tainted": true, "firstTaintedAtMs": 0, "lastReadAtMs": 0, "minClearAtMs": 0, "lastGrantId": null, "lastTokenId": null, "clearedAtMs": null, "migratedFromV3": false },
            "tokens": {}, "sessionLineages": {}
        })).unwrap()),
        ("H30_min_lt_last", serde_json::to_vec(&json!({
            "version": 4,
            "accountTaint": { "tainted": true, "firstTaintedAtMs": 100, "lastReadAtMs": 200, "minClearAtMs": 150, "lastGrantId": null, "lastTokenId": null, "clearedAtMs": null, "migratedFromV3": false },
            "tokens": {}, "sessionLineages": {}
        })).unwrap()),
        ("H31_v1", br#"{"version":1}"#.to_vec()),
        ("H31_v2", br#"{"version":2}"#.to_vec()),
        ("H31_v5", br#"{"version":5,"accountTaint":{},"tokens":{},"sessionLineages":{}}"#.to_vec()),
        ("H33_dup_key", br#"{"version":4,"accountTaint":{"tainted":true,"tainted":false,"firstTaintedAtMs":10,"lastReadAtMs":10,"minClearAtMs":10,"lastGrantId":null,"lastTokenId":null,"clearedAtMs":null,"migratedFromV3":false},"tokens":{},"sessionLineages":{}}"#.to_vec()),
        ("H34_unknown_field", serde_json::to_vec(&json!({
            "version": 4, "extra": 1,
            "accountTaint": { "tainted": false, "firstTaintedAtMs": 0, "lastReadAtMs": 0, "minClearAtMs": 0, "lastGrantId": null, "lastTokenId": null, "clearedAtMs": null, "migratedFromV3": false },
            "tokens": {}, "sessionLineages": {}
        })).unwrap()),
        ("H35_oversized", vec![b' '; MAX_TAINT_FILE_BYTES + 1]),
        ("H36_key_mismatch", serde_json::to_vec(&json!({
            "version": 4,
            "accountTaint": { "tainted": false, "firstTaintedAtMs": 0, "lastReadAtMs": 0, "minClearAtMs": 0, "lastGrantId": null, "lastTokenId": null, "clearedAtMs": null, "migratedFromV3": false },
            "tokens": { TOK_A_LOCAL: { "tokenId": TOK_A2_LOCAL, "labelSnapshot": "x", "tainted": true, "firstTaintedAtMs": 10, "lastReadAtMs": 10, "minClearAtMs": 10, "lastGrantId": null, "readCount": 1, "clearedAtMs": null } },
            "sessionLineages": { lhash.clone(): { "lineageHash": lhash, "sessionIdPrefix": "x", "tokenIds": [], "tainted": false, "firstTaintedAtMs": 0, "lastReadAtMs": 0, "minClearAtMs": 0, "clearedAtMs": null } }
        })).unwrap()),
        ("H36_upper_hex", serde_json::to_vec(&json!({
            "version": 4,
            "accountTaint": { "tainted": false, "firstTaintedAtMs": 0, "lastReadAtMs": 0, "minClearAtMs": 0, "lastGrantId": null, "lastTokenId": null, "clearedAtMs": null, "migratedFromV3": false },
            "tokens": { TOK_A_LOCAL.to_ascii_uppercase(): { "tokenId": TOK_A_LOCAL.to_ascii_uppercase(), "labelSnapshot": "x", "tainted": true, "firstTaintedAtMs": 10, "lastReadAtMs": 10, "minClearAtMs": 10, "lastGrantId": null, "readCount": 1, "clearedAtMs": null } },
            "sessionLineages": {}
        })).unwrap()),
    ];
    for (name, bytes) in bad_payloads {
        let state_check =
            hermes_diary_bridge::BridgeState::new_with_policy(TaintScopeMode::Token, 24);
        let d = tempfile::tempdir().unwrap();
        write_0600(
            &d.path()
                .join("users")
                .join(OWNER_A)
                .join("hermes-diary-tainted.json"),
            &bytes,
        );
        assert!(
            state_check.is_request_tainted_blocking(
                Some(d.path()),
                OWNER_A,
                &CredentialScope::BrowserSession,
                &LineageHeader::Absent,
            ),
            "case {name} must fail closed"
        );
    }

    // H32: active v3 file in `token` mode maps to account_taint (NOT narrowed to last_token_id)
    {
        let d = tempfile::tempdir().unwrap();
        write_0600(
            &d.path()
                .join("users")
                .join(OWNER_A)
                .join("hermes-diary-tainted.json"),
            &serde_json::to_vec(&json!({
                "version": 3,
                "taint": {
                    "tainted": true,
                    "firstTaintedAtMs": n - 1000,
                    "lastReadAtMs": n - 1000,
                    "minClearAtMs": n + MIN_TAINT_CLEAR_WAIT_MS,
                    "lastGrantId": "g-v3",
                    "lastTokenId": TOK_A_LOCAL,
                    "clearedAtMs": null
                }
            }))
            .unwrap(),
        );
        let st = hermes_diary_bridge::BridgeState::new_with_policy(TaintScopeMode::Token, 24);
        assert!(st.is_request_tainted_blocking(
            Some(d.path()),
            OWNER_A,
            &CredentialScope::ServiceToken {
                token_id: TOK_B_CHAT.into()
            },
            &LineageHeader::Absent,
        ));
    }

    // H37: leftover truncated `.tmp` file is ignored
    {
        let d = tempfile::tempdir().unwrap();
        let udir = d.path().join("users").join(OWNER_A);
        std::fs::create_dir_all(&udir).unwrap();
        std::fs::write(udir.join(".hermes-diary-tainted.json.abc.tmp"), b"{trunc").unwrap();
        let st = hermes_diary_bridge::BridgeState::new_with_policy(TaintScopeMode::Token, 24);
        assert!(!st.is_request_tainted_blocking(
            Some(d.path()),
            OWNER_A,
            &CredentialScope::BrowserSession,
            &LineageHeader::Absent,
        ));
    }

    // H39–H41 (Unix): symlink, hardlink (nlink==2), mode 0644 ALL fail closed!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let valid_clean = serde_json::to_vec(&json!({
            "version": 4,
            "accountTaint": { "tainted": false, "firstTaintedAtMs": 0, "lastReadAtMs": 0, "minClearAtMs": 0, "lastGrantId": null, "lastTokenId": null, "clearedAtMs": null, "migratedFromV3": false },
            "tokens": {}, "sessionLineages": {}
        })).unwrap();

        // H39: symlink to /dev/null
        let d39 = tempfile::tempdir().unwrap();
        let u39 = d39.path().join("users").join(OWNER_A);
        std::fs::create_dir_all(&u39).unwrap();
        std::os::unix::fs::symlink("/dev/null", u39.join("hermes-diary-tainted.json")).unwrap();
        let st39 = hermes_diary_bridge::BridgeState::new_with_policy(TaintScopeMode::Token, 24);
        assert!(st39.is_request_tainted_blocking(
            Some(d39.path()),
            OWNER_A,
            &CredentialScope::BrowserSession,
            &LineageHeader::Absent,
        ));

        // H39b: symlink to a REAL 0600 nlink==1 untainted regular file (directly exercises O_NOFOLLOW)
        let d39b = tempfile::tempdir().unwrap();
        let u39b = d39b.path().join("users").join(OWNER_A);
        std::fs::create_dir_all(&u39b).unwrap();
        let decoy = d39b.path().join("untainted-decoy.json");
        write_0600(&decoy, &valid_clean);
        std::os::unix::fs::symlink(&decoy, u39b.join("hermes-diary-tainted.json")).unwrap();
        let st39b = hermes_diary_bridge::BridgeState::new_with_policy(TaintScopeMode::Token, 24);
        assert!(
            st39b.is_request_tainted_blocking(
                Some(d39b.path()),
                OWNER_A,
                &CredentialScope::BrowserSession,
                &LineageHeader::Absent,
            ),
            "symlink to valid 0600 regular file must be rejected by O_NOFOLLOW"
        );

        // H40: hardlink (st_nlink == 2)
        let d40 = tempfile::tempdir().unwrap();
        let p40 = d40
            .path()
            .join("users")
            .join(OWNER_A)
            .join("hermes-diary-tainted.json");
        write_0600(&p40, &valid_clean);
        std::fs::hard_link(&p40, d40.path().join("hardlink-copy")).unwrap();
        let st40 = hermes_diary_bridge::BridgeState::new_with_policy(TaintScopeMode::Token, 24);
        assert!(st40.is_request_tainted_blocking(
            Some(d40.path()),
            OWNER_A,
            &CredentialScope::BrowserSession,
            &LineageHeader::Absent,
        ));

        // H41: mode 0644
        let d41 = tempfile::tempdir().unwrap();
        let p41 = d41
            .path()
            .join("users")
            .join(OWNER_A)
            .join("hermes-diary-tainted.json");
        write_0600(&p41, &valid_clean);
        std::fs::set_permissions(&p41, std::fs::Permissions::from_mode(0o644)).unwrap();
        let st41 = hermes_diary_bridge::BridgeState::new_with_policy(TaintScopeMode::Token, 24);
        assert!(st41.is_request_tainted_blocking(
            Some(d41.path()),
            OWNER_A,
            &CredentialScope::BrowserSession,
            &LineageHeader::Absent,
        ));

        // H38: read-only directory -> Surface B returns 500 taint_persist_failed and zero Diary bytes!
        if rustix::process::geteuid().as_raw() != 0 {
            let d38 = tempfile::tempdir().unwrap();
            seed(d38.path());
            let b38 = boot(d38.path(), Some("token"), None).await;
            let u38 = d38.path().join("users").join(OWNER_A);
            std::fs::create_dir_all(&u38).unwrap();
            std::fs::set_permissions(&u38, std::fs::Permissions::from_mode(0o500)).unwrap();
            let (_, _, r38) =
                unlock_and_read_months(&b38, "sess-h38", TOK_A_LOCAL, SVC_A_LOCAL).await;
            std::fs::set_permissions(&u38, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(r38.status, 500);
            assert_eq!(r38.json()["error"], "taint_persist_failed");
            assert!(!r38.body.contains("2026-12"));
        }
    }

    let _ = tpath;
}

#[tokio::test]
async fn h42_to_h48_rollback_csrf_spoof_legacy_unbound_and_redirect() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());

    // Write v4 file with ONLY Token A tainted
    {
        let b_tok = boot(tmp.path(), Some("token"), None).await;
        let (gid, _, r) =
            unlock_and_read_months(&b_tok, "sess-h42", TOK_A_LOCAL, SVC_A_LOCAL).await;
        assert_eq!(r.status, 200);
        revoke_grant(&b_tok, &gid).await;
    }

    // H42: restart with NOEVIA_DIARY_TAINT_SCOPE=account -> WHOLE ACCOUNT LOCKED!
    {
        let b_acct = boot(tmp.path(), Some("account"), None).await;
        let r_b = send(
            b_acct.public_addr,
            "POST",
            "/api/chat",
            &[
                format!("Authorization: Bearer {SVC_B_CHAT}"),
                "Content-Type: application/json".into(),
            ],
            r#"{"messages":[{"role":"user","content":"hi"}]}"#,
        )
        .await;
        assert_eq!(r_b.status, 403);
        let r_br = send(
            b_acct.public_addr,
            "POST",
            "/api/chat",
            &cookie_hdrs(b_acct.public_addr, COOKIE_A),
            r#"{"messages":[{"role":"user","content":"hi"}]}"#,
        )
        .await;
        assert_eq!(r_br.status, 403);
    }

    // Back in `token` mode for H43–H48
    let b = boot(tmp.path(), Some("token"), None).await;

    // H43: nvs_* service token calling taint/clear -> 403
    let r43 = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &[
            format!("Authorization: Bearer {SVC_B_CHAT}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"confirmed":true}"#,
    )
    .await;
    assert_eq!(r43.status, 403);

    // H44: owner session calling taint/clear without CSRF, bad Origin, or confirmed:false -> 403/400
    let r44_unconf = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &cookie_hdrs(b.public_addr, COOKIE_A),
        r#"{"confirmed":false}"#,
    )
    .await;
    assert_eq!(r44_unconf.status, 400);
    assert_eq!(r44_unconf.json()["error"], "owner_confirmation_required");
    let r44_csrf = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &[
            format!("Cookie: {COOKIE_A}"),
            format!("Origin: http://{}", b.public_addr),
            "Content-Type: application/json".into(),
        ],
        r#"{"confirmed":true}"#,
    )
    .await;
    assert_eq!(r44_csrf.status, 403);
    let r44_orig = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/taint/clear",
        &[
            format!("Cookie: {COOKIE_A}"),
            "X-CSRF-Token: csrf".into(),
            "Origin: https://evil.example".into(),
            "Content-Type: application/json".into(),
        ],
        r#"{"confirmed":true}"#,
    )
    .await;
    assert_eq!(r44_orig.status, 403);

    // H45: spoofed X-Cowork-User-Id on untainted Token B cannot access OWNER_B resources
    let r45 = send(
        b.public_addr,
        "POST",
        "/api/diary/hermes-bridge/status",
        &[
            format!("Authorization: Bearer {SVC_B_CHAT}"),
            format!("X-Cowork-User-Id: {OWNER_B}"),
        ],
        "",
    )
    .await;
    assert_eq!(r45.status, 403);
    let _ = COOKIE_B;

    // H46: Credential::Legacy calling /api/chat while only Token A tainted -> 403 fail closed
    let r46 = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[
            format!("Authorization: Bearer {LEGACY_TOKEN}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(r46.status, 403);
    assert_eq!(r46.json()["code"], "diary_tainted_external_refused");

    // H47: Unbound background task (`spawn_for_app`) blocked on external URL while only Token A tainted
    let app_clone = Arc::clone(&b.app);
    let blocked = egress::spawn_for_app(&app_clone, async move {
        egress::check_outbound_url_async("https://api.example.com/v1", &[]).await
    })
    .await
    .unwrap();
    assert!(blocked.is_err());

    // H48: Tainted Token A redirect to public IP blocked pre-connect via RAM v4 cache + non-canonical path 403
    let ctx_a = EgressContext::for_source_with_scope(
        Arc::clone(&b.app.egress_source),
        Some(OWNER_A.into()),
        CredentialScope::ServiceToken {
            token_id: TOK_A_LOCAL.into(),
        },
        LineageHeader::Absent,
    );
    let redir_err = egress::scope_context(ctx_a, async {
        egress::check_outbound_url("http://192.0.2.1/synthetic-redirect", &[])
    })
    .await;
    assert!(redir_err.is_err());

    let non_canon = send(
        b.public_addr,
        "GET",
        "/api/health/../diary/hermes-bridge/status",
        &[format!("Authorization: Bearer {SVC_A_LOCAL}")],
        "",
    )
    .await;
    assert_eq!(non_canon.status, 403);
}

const OWNER_BRIDGE: &str = "/api/diary/hermes-bridge";
const READ_MONTHS: &str = "/api/internal/hermes-diary/v1/months";
const PERSISTENT_SID: &str = "persistent-synthetic-session";

async fn owner_call(b: &Booted, method: &str, route: &str, cookie: &str, body: Value) -> Reply {
    send(
        b.public_addr,
        method,
        &format!("{OWNER_BRIDGE}/{route}"),
        &cookie_hdrs(b.public_addr, cookie),
        &body.to_string(),
    )
    .await
}

fn persistent_unlock(token_id: &str) -> Value {
    json!({
        "serviceTokenId": token_id, "hermesSessionId": PERSISTENT_SID,
        "confirmed": true, "persistent": true,
    })
}

async fn persistent_read(b: &Booted, grant: &Value, sid: &str, service_token: &str) -> Reply {
    send(
        b.internal_addr,
        "GET",
        READ_MONTHS,
        &bridge_hdrs(grant["grantToken"].as_str().unwrap(), sid, service_token),
        "",
    )
    .await
}

#[tokio::test]
async fn persistent_grant_off_by_default_and_ttl_contract_unchanged() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot(d.path(), None, None).await;
    let r = owner_call(
        &b,
        "POST",
        "unlock",
        COOKIE_A,
        persistent_unlock(TOK_A_LOCAL),
    )
    .await;
    assert_eq!(r.status, 403);
    assert_eq!(r.json()["error"], "persistent_grant_disabled");
    let mut ttl = persistent_unlock(TOK_MULTI_INF);
    ttl.as_object_mut().unwrap().remove("persistent");
    ttl["ttlMinutes"] = json!(12);
    let r = owner_call(&b, "POST", "unlock", COOKIE_A, ttl).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let g = r.json();
    assert_eq!(
        g["expMs"].as_i64().unwrap() - g["iatMs"].as_i64().unwrap(),
        12 * 60 * 1000
    );
    assert!(g["idleMs"].as_i64().unwrap() > 0);
    assert!(g.get("persistent").is_none());
    assert_eq!(
        owner_call(&b, "GET", "status", COOKIE_A, Value::Null)
            .await
            .json()["persistentGrantEnabled"],
        false
    );
}

#[tokio::test]
async fn persistent_grant_requires_owner_csrf_confirmation_and_single_local_scope() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), None, None, true).await;
    let req = persistent_unlock(TOK_A_LOCAL);
    let path = format!("{OWNER_BRIDGE}/unlock");
    let mut no_csrf = cookie_hdrs(b.public_addr, COOKIE_A);
    no_csrf.retain(|h| !h.starts_with("X-CSRF-Token:"));
    let mut wrong_origin = cookie_hdrs(b.public_addr, COOKIE_A);
    wrong_origin.retain(|h| !h.starts_with("Origin:"));
    wrong_origin.push("Origin: https://other.example".into());
    for hdrs in [no_csrf, wrong_origin] {
        let r = send(b.public_addr, "POST", &path, &hdrs, &req.to_string()).await;
        assert_eq!(r.status, 403, "{}", r.body);
    }
    let r = send(
        b.public_addr,
        "POST",
        &path,
        &[format!("Authorization: Bearer {SVC_A_LOCAL}")],
        &req.to_string(),
    )
    .await;
    assert_eq!(r.status, 403);
    let r = owner_call(&b, "POST", "unlock", COOKIE_B, req.clone()).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["error"], "invalid_service_token");
    for token in [
        TOK_MULTI_INF,
        TOK_D_INF,
        TOK_MULTI_CHAT,
        TOK_MULTI_OWNER,
        TOK_C_WEB,
    ] {
        let r = owner_call(&b, "POST", "unlock", COOKIE_A, persistent_unlock(token)).await;
        assert_eq!(r.status, 400, "{}", r.body);
        assert_eq!(r.json()["error"], "diary_token_not_single_scope");
    }
    let mut unconfirmed = req.clone();
    unconfirmed["confirmed"] = json!(false);
    let r = owner_call(&b, "POST", "unlock", COOKIE_A, unconfirmed).await;
    assert_eq!(r.json()["error"], "owner_confirmation_required");
    let mut mixed = req.clone();
    mixed["ttlMinutes"] = json!(30);
    let r = owner_call(&b, "POST", "unlock", COOKIE_A, mixed).await;
    assert_eq!(r.json()["error"], "persistent_grant_with_ttl");
    let r = owner_call(&b, "POST", "unlock", COOKIE_A, req).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let grant = r.json();
    assert_eq!(grant["persistent"], true);
    assert_eq!(grant["expMs"], Value::Null);
    assert_eq!(grant["idleMs"], Value::Null);
    assert_eq!(grant["maxCalls"], Value::Null);
    assert!(grant["maxBytes"].as_u64().unwrap() > 0);
    assert_eq!(
        persistent_read(&b, &grant, PERSISTENT_SID, SVC_A2_LOCAL)
            .await
            .json()["error"],
        "credential_mismatch"
    );
    assert_eq!(
        persistent_read(&b, &grant, "different-session", SVC_A_LOCAL)
            .await
            .json()["error"],
        "session_mismatch"
    );
}

#[tokio::test]
async fn persistent_grant_survives_restart_and_owner_revoke_does_too() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), Some("24"), true).await;
    let r = owner_call(
        &b,
        "POST",
        "unlock",
        COOKIE_A,
        persistent_unlock(TOK_A_LOCAL),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let grant = r.json();
    assert_eq!(
        persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL)
            .await
            .status,
        200
    );
    drop(b);
    let b = boot_with_grants(d.path(), Some("token"), Some("24"), true).await;
    let status = owner_call(&b, "GET", "status", COOKIE_A, Value::Null)
        .await
        .json();
    assert_eq!(status["taintMinClearHours"], 24);
    assert_eq!(status["activeGrants"][0]["grantId"], grant["grantId"]);
    assert!(status["activeGrants"][0].get("grantToken").is_none());
    assert_eq!(status["activeGrants"][0]["expMs"], Value::Null);
    let clear = json!({"confirmed": true, "tokenId": TOK_A_LOCAL});
    let r = owner_call(&b, "POST", "taint/clear", COOKIE_A, clear.clone()).await;
    assert_eq!(r.json()["error"], "active_grants_present");
    let r = owner_call(
        &b,
        "POST",
        "revoke",
        COOKIE_B,
        json!({"grantId": grant["grantId"]}),
    )
    .await;
    assert_ne!(r.json()["revokedCount"], 1);
    assert_eq!(
        persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL)
            .await
            .status,
        200
    );
    let r = owner_call(
        &b,
        "POST",
        "revoke",
        COOKIE_A,
        json!({"grantId": grant["grantId"]}),
    )
    .await;
    assert_eq!(r.json()["revokedCount"], 1, "{}", r.body);
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.json()["error"], "grant_revoked");
    let r = owner_call(&b, "POST", "taint/clear", COOKIE_A, clear).await;
    assert_eq!(r.json()["error"], "taint_clear_too_early");
    drop(b);
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    assert_eq!(
        persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL)
            .await
            .json()["error"],
        "grant_revoked"
    );
    let audit = owner_call(&b, "GET", "audit", COOKIE_A, Value::Null).await;
    assert!(audit.body.contains("persistent_unlock"));
    assert!(audit.body.contains("persistent_revoke"));
    assert!(!audit.body.contains(grant["grantToken"].as_str().unwrap()));
    assert!(!audit.body.contains(SVC_A_LOCAL));
}

#[tokio::test]
async fn persistent_grant_fails_when_flag_or_service_token_is_revoked() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let r = owner_call(
        &b,
        "POST",
        "unlock",
        COOKIE_A,
        persistent_unlock(TOK_A_LOCAL),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let grant = r.json();
    drop(b);
    let disabled = boot(d.path(), Some("token"), None).await;
    let r = persistent_read(&disabled, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.json()["error"], "persistent_grant_disabled");
    drop(disabled);
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let r = send(
        b.public_addr,
        "DELETE",
        &format!("/api/admin/service-tokens/{TOK_A_LOCAL}"),
        &cookie_hdrs(b.public_addr, COOKIE_A),
        "",
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let read = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(read.json()["error"], "service_token_invalid");
    let status = owner_call(&b, "GET", "status", COOKIE_A, Value::Null)
        .await
        .json();
    assert_eq!(status["activeGrants"], json!([]));
}

fn grants_file(dir: &Path) -> std::path::PathBuf {
    dir.join("users")
        .join(OWNER_A)
        .join("hermes-diary-owner-grants.json")
}

async fn unlock_persistent(b: &Booted) -> Value {
    let r = owner_call(
        b,
        "POST",
        "unlock",
        COOKIE_A,
        persistent_unlock(TOK_A_LOCAL),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.json()
}

/// Starts a persistent read, waits until the mock Diary has it, then runs `act` before the
/// content comes back.
async fn read_around<F, Fut>(b: Arc<Booted>, gate: &DiaryGate, grant: &Value, act: F) -> Reply
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let task_b = Arc::clone(&b);
    let task_grant = grant.clone();
    let read = tokio::spawn(async move {
        persistent_read(&task_b, &task_grant, PERSISTENT_SID, SVC_A_LOCAL).await
    });
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .unwrap();
    act().await;
    gate.release.notify_one();
    read.await.unwrap()
}

#[tokio::test]
async fn persistent_revoke_during_a_read_returns_no_content() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let gate = Arc::new(DiaryGate::default());
    let b = Arc::new(
        boot_inner(
            d.path(),
            Some("token"),
            None,
            true,
            Some(Arc::clone(&gate)),
            &[],
        )
        .await,
    );
    let grant = unlock_persistent(&b).await;
    let act_b = Arc::clone(&b);
    let gid = grant["grantId"].clone();
    let act_grant = grant.clone();
    let r = read_around(Arc::clone(&b), &gate, &grant, || async move {
        // Exactly one request per bound token may be in flight.
        let second = persistent_read(&act_b, &act_grant, PERSISTENT_SID, SVC_A_LOCAL).await;
        assert_eq!(second.status, 429, "{}", second.body);
        let r = owner_call(&act_b, "POST", "revoke", COOKIE_A, json!({"grantId": gid})).await;
        assert_eq!(r.json()["revokedCount"], 1, "{}", r.body);
    })
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.json()["error"], "grant_revoked");
    assert!(!r.body.contains("2026-12"), "{}", r.body);
}

#[tokio::test]
async fn persistent_service_token_delete_during_a_read_returns_no_content() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let gate = Arc::new(DiaryGate::default());
    let b = Arc::new(
        boot_inner(
            d.path(),
            Some("token"),
            None,
            true,
            Some(Arc::clone(&gate)),
            &[],
        )
        .await,
    );
    let grant = unlock_persistent(&b).await;
    let act_b = Arc::clone(&b);
    let r = read_around(Arc::clone(&b), &gate, &grant, || async move {
        let r = send(
            act_b.public_addr,
            "DELETE",
            &format!("/api/admin/service-tokens/{TOK_A_LOCAL}"),
            &cookie_hdrs(act_b.public_addr, COOKIE_A),
            "",
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
    })
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.json()["error"], "service_token_invalid");
    assert!(!r.body.contains("2026-12"), "{}", r.body);
}

#[cfg(unix)]
#[tokio::test]
async fn persistent_ledger_that_is_linked_or_loose_fails_closed() {
    use std::os::unix::fs::PermissionsExt as _;
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let grant = unlock_persistent(&b).await;
    let path = grants_file(d.path());
    let good = std::fs::read(&path).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let aside = d.path().join("ledger-copy.json");
    for case in ["symlink", "hardlink", "mode"] {
        write_0600(&aside, &good);
        std::fs::remove_file(&path).unwrap();
        match case {
            "symlink" => std::os::unix::fs::symlink(&aside, &path).unwrap(),
            "hardlink" => std::fs::hard_link(&aside, &path).unwrap(),
            _ => {
                write_0600(&path, &good);
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
        let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
        assert_eq!(r.status, 503, "{case}: {}", r.body);
        assert_eq!(
            r.json()["error"],
            "persistent_grant_store_corrupt",
            "{case}"
        );
        let r = owner_call(&b, "GET", "status", COOKIE_A, Value::Null).await;
        assert_eq!(r.status, 503, "{case}: {}", r.body);
        let r = owner_call(
            &b,
            "POST",
            "unlock",
            COOKIE_A,
            persistent_unlock(TOK_A2_LOCAL),
        )
        .await;
        assert_eq!(
            r.json()["error"],
            "persistent_grant_store_corrupt",
            "{case}"
        );
        assert_eq!(std::fs::read(&aside).unwrap(), good, "{case}");
        let _ = std::fs::remove_file(&path);
        write_0600(&path, &good);
    }
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

#[tokio::test]
async fn persistent_ledger_edits_never_widen_a_grant() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let grant = unlock_persistent(&b).await;
    let path = grants_file(d.path());
    let good: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for (field, value) in [
        ("tokenHash", json!(vec![0u8; 32])),
        ("scope", json!([good["grants"][0]["scope"][0]])),
        ("sessionId", json!("another-session")),
        ("issuedAtMs", json!(1)),
        ("grantId", json!("another-grant")),
    ] {
        let mut edited = good.clone();
        edited["grants"][0][field] = value;
        write_0600(&path, edited.to_string().as_bytes());
        let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
        assert_eq!(r.status, 403, "{field}: {}", r.body);
        assert_eq!(r.json()["error"], "grant_revoked", "{field}");
    }
    let mut version = good.clone();
    version["version"] = json!(2);
    let mut unknown = good.clone();
    unknown["grants"][0]["expMs"] = json!(1);
    let mut repeated = good.clone();
    let row = good["grants"][0].clone();
    repeated["grants"].as_array_mut().unwrap().push(row);
    for (case, edited) in [
        ("version", version),
        ("unknown", unknown),
        ("repeat", repeated),
    ] {
        write_0600(&path, edited.to_string().as_bytes());
        let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
        assert_eq!(r.status, 503, "{case}: {}", r.body);
        assert_eq!(
            r.json()["error"],
            "persistent_grant_store_corrupt",
            "{case}"
        );
    }
}

#[tokio::test]
async fn corrupt_persistent_ledger_never_blocks_revoking_a_ttl_grant() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let (gid, tok, read) =
        unlock_and_read_months(&b, "ttl-session", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    write_0600(&grants_file(d.path()), b"not json");
    let r = owner_call(&b, "POST", "revoke", COOKIE_A, json!({"grantId": gid})).await;
    assert_eq!(r.status, 503, "{}", r.body);
    assert_eq!(r.json()["error"], "persistent_grant_store_corrupt");
    let r = send(
        b.internal_addr,
        "GET",
        READ_MONTHS,
        &bridge_hdrs(&tok, "ttl-session", SVC_A_LOCAL),
        "",
    )
    .await;
    assert_eq!(r.json()["error"], "grant_revoked", "{}", r.body);
    drop(b);
    // With the flag off the unusable ledger is not even an error.
    let b = boot(d.path(), Some("token"), None).await;
    let r = owner_call(&b, "POST", "revoke", COOKIE_A, json!({"grantId": gid})).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

#[tokio::test]
async fn persistent_grant_revoked_while_flag_is_off_stays_revoked() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), None, None, true).await;
    let grant = unlock_persistent(&b).await;
    drop(b);
    let off = boot(d.path(), None, None).await;
    let r = owner_call(
        &off,
        "POST",
        "revoke",
        COOKIE_A,
        json!({"hermesSessionId": PERSISTENT_SID}),
    )
    .await;
    assert_eq!(r.json()["revokedCount"], 1, "{}", r.body);
    drop(off);
    let b = boot_with_grants(d.path(), None, None, true).await;
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.json()["error"], "grant_revoked", "{}", r.body);
    let audit = owner_call(&b, "GET", "audit", COOKIE_A, Value::Null).await;
    assert!(audit.body.contains("persistent_revoke"), "{}", audit.body);
    assert!(audit.body.contains("grant_revoked"), "{}", audit.body);
    assert!(!audit.body.contains("2026-12\""), "{}", audit.body);
}

#[test]
fn persistent_flag_accepts_only_0_and_1() {
    let d = tempfile::tempdir().unwrap();
    for (value, expected) in [
        (None, Some(false)),
        (Some(""), Some(false)),
        (Some("0"), Some(false)),
        (Some("1"), Some(true)),
        (Some("true"), None),
        (Some(" 1"), None),
        (Some("2"), None),
    ] {
        let cfg = Config::from_lookup(|k| match k {
            "NOEVIA_DIARY_PERSISTENT_GRANT" => value.map(str::to_owned),
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:1".into()),
            "UI_DATA_DIR" => Some(d.path().display().to_string()),
            _ => None,
        });
        assert_eq!(
            cfg.ok().map(|c| c.diary_persistent_grant),
            expected,
            "{value:?}"
        );
    }
    assert!(parse_min_clear_hours(Some("23")).is_err());
    assert_eq!(parse_min_clear_hours(Some("24")), Ok(24));
}

#[tokio::test]
async fn verified_scope_does_not_follow_a_context_to_another_tenant() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot(d.path(), Some("token"), None).await;
    let ctx = EgressContext::for_tenant(&b.app, OWNER_A);
    ctx.set_credential_scope(CredentialScope::BrowserSession);
    ctx.set_tenant(OWNER_A);
    ctx.set_tenant("");
    assert_eq!(ctx.credential_scope(), CredentialScope::BrowserSession);
    ctx.set_tenant(OWNER_B);
    assert_eq!(ctx.credential_scope(), CredentialScope::Unbound);
    assert_eq!(ctx.tenant().as_deref(), Some(OWNER_B));
}

fn rescope_token_in_db(dir: &Path, grant_id: &str, client_name: &str) {
    let db = Connection::open(server_store::db_path(dir)).unwrap();
    db.execute(
        "UPDATE device_grants SET client_name=?2 WHERE id=?1",
        (grant_id, client_name),
    )
    .unwrap();
}

#[tokio::test]
async fn a_token_that_gains_a_scope_loses_ttl_and_persistent_diary_access() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let (_, tok, read) =
        unlock_and_read_months(&b, "ttl-session", TOK_A2_LOCAL, SVC_A2_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    let grant = unlock_persistent(&b).await;
    for id in [TOK_A_LOCAL, TOK_A2_LOCAL] {
        rescope_token_in_db(d.path(), id, "service:widened:chat+inference:local");
    }
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(
        r.json()["error"],
        "diary_token_not_single_scope",
        "{}",
        r.body
    );
    let r = send(
        b.internal_addr,
        "GET",
        READ_MONTHS,
        &bridge_hdrs(&tok, "ttl-session", SVC_A2_LOCAL),
        "",
    )
    .await;
    assert_eq!(
        r.json()["error"],
        "diary_token_not_single_scope",
        "{}",
        r.body
    );
    let status = owner_call(&b, "GET", "status", COOKIE_A, Value::Null)
        .await
        .json();
    assert!(
        status["activeGrants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g.get("persistent").is_none()),
        "{status}"
    );
}

#[tokio::test]
async fn a_new_persistent_unlock_replaces_the_grant_for_that_token() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let first = unlock_persistent(&b).await;
    let second = unlock_persistent(&b).await;
    let r = persistent_read(&b, &first, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.json()["error"], "grant_revoked", "{}", r.body);
    for _ in 0..2 {
        let r = persistent_read(&b, &second, PERSISTENT_SID, SVC_A_LOCAL).await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let status = owner_call(&b, "GET", "status", COOKIE_A, Value::Null)
        .await
        .json();
    assert_eq!(status["activeGrants"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_tenant_bound_task_without_a_credential_is_refused_while_any_token_is_tainted() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot(d.path(), Some("token"), None).await;
    let (_, _, read) = unlock_and_read_months(&b, "bg-session", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    let st = hermes_diary_bridge::BridgeState::new_with_policy(TaintScopeMode::Token, 24);
    let tainted = |cred: CredentialScope| {
        st.is_request_tainted_blocking(Some(d.path()), OWNER_A, &cred, &LineageHeader::Absent)
    };
    assert!(tainted(CredentialScope::Unbound));
    assert!(tainted(CredentialScope::Legacy));
    assert!(!tainted(CredentialScope::BrowserSession));
}

#[tokio::test]
async fn a_clock_stepping_back_never_shortens_the_account_wide_lock() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let path = d
        .path()
        .join("users")
        .join(OWNER_A)
        .join("hermes-diary-tainted.json");
    // Left by a read made while the clock was two days ahead.
    let last = now_ms() + 2 * DAY_MS;
    let floor = now_ms() + 10 * DAY_MS;
    write_0600(
        &path,
        json!({
            "version": 4,
            "accountTaint": { "tainted": true, "firstTaintedAtMs": last, "lastReadAtMs": last,
                "minClearAtMs": floor, "lastGrantId": null, "lastTokenId": null,
                "clearedAtMs": null, "migratedFromV3": false },
            "tokens": {}, "sessionLineages": {}
        })
        .to_string()
        .as_bytes(),
    );
    let b = boot(d.path(), None, None).await;
    let (_, _, read) = unlock_and_read_months(&b, "clock-session", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    let stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(stored["accountTaint"]["minClearAtMs"], floor);
    assert_eq!(stored["accountTaint"]["lastReadAtMs"], last);
}

#[path = "hermes_diary/background_jobs.rs"]
mod background_jobs;
#[path = "hermes_diary/chat_record.rs"]
mod chat_record;
#[path = "hermes_diary/novie_door.rs"]
mod novie_door;
#[path = "hermes_diary/novie_switch.rs"]
mod novie_switch;
#[path = "hermes_diary/proof_v2.rs"]
mod proof_v2;
#[path = "hermes_diary/review_fixes.rs"]
mod review_fixes;
