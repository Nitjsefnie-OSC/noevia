//! Versioned, hash-pinned Constitution storage and role-gated routes:
//!   GET  /api/constitution                 (all signed-in users, read-only for members)
//!   PUT  /api/admin/constitution           (admin only)
//!   GET  /api/admin/constitution/history   (admin only)
//!   POST /api/admin/constitution/rollback  (admin only)
//! Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    dead_code
)]
use noevia_server::{
    config::Config,
    serve::{serve, Limits},
    App,
};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const ADMIN_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MEMBER_ID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const COOKIE_ADMIN: &str = "cowork_session=session-admin; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=session-member; cowork_csrf=csrf";
const SERVICE_BEARER: &str = "svc_synth_constitution_token";

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn seed(dir: &std::path::Path) {
    let db = Connection::open(server_store::db_path(dir)).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, name, role, token) in [
        (ADMIN_ID, "ada", "admin", "session-admin"),
        (MEMBER_ID, "bob", "member", "session-member"),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,?2,'Synthetic',?3,'x',?1,1,1)",
            (uid, name, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
    }
}

async fn start_front(data_dir: &std::path::Path) -> std::net::SocketAddr {
    let dir_s = data_dir.to_string_lossy().to_string();
    let cfg = Config::from_lookup(|k| match k {
        "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".to_string()),
        "UI_DATA_DIR" => Some(dir_s.clone()),
        _ => None,
    })
    .unwrap();
    let app = App::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = serve(listener, app, Limits::default(), std::future::pending()).await;
    });
    addr
}

async fn send(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Option<&str>,
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let b = body.unwrap_or("");
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
        if method != "GET" {
            req.push_str(&format!("X-CSRF-Token: csrf\r\nOrigin: http://{addr}\r\n"));
        }
    }
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(b);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (status, body)
}

#[tokio::test]
async fn constitution_roles_versioning_rollback_and_hash_pinning() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;

    // 1. Signed-out read -> 401
    let (st, _) = send(front, "GET", "/api/constitution", None, None, None).await;
    assert_eq!(st, 401);

    // 2. Member write / history / rollback -> 403
    let (st, _) = send(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_MEMBER),
        None,
        Some(r##"{"content":"# Core v1"}"##),
    )
    .await;
    assert_eq!(st, 403);
    let (st, _) = send(
        front,
        "GET",
        "/api/admin/constitution/history",
        Some(COOKIE_MEMBER),
        None,
        None,
    )
    .await;
    assert_eq!(st, 403);
    let (st, _) = send(
        front,
        "POST",
        "/api/admin/constitution/rollback",
        Some(COOKIE_MEMBER),
        None,
        Some(r#"{"seq":1}"#),
    )
    .await;
    assert_eq!(st, 403);

    // 3. Service-token write -> 401 or 403 (never 200)
    let (st, _) = send(
        front,
        "PUT",
        "/api/admin/constitution",
        None,
        Some(SERVICE_BEARER),
        Some(r##"{"content":"# Service attempt"}"##),
    )
    .await;
    assert!(st == 401 || st == 403, "expected 401/403, got {st}");

    // 4. Admin writes v1 and v2
    let (st, body1) = send(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        None,
        Some(r#"{"content":"Rule 1: Protect privacy.","summary":"Initial v1"}"#),
    )
    .await;
    assert_eq!(st, 200, "body: {body1}");
    assert!(body1.contains("\"seq\":1"));

    let (st, body2) = send(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        None,
        Some(r#"{"content":"Rule 1: Protect privacy.\nRule 2: Fail closed.","summary":"Add rule 2"}"#),
    )
    .await;
    assert_eq!(st, 200, "body: {body2}");
    assert!(body2.contains("\"seq\":2"));

    // 5. All signed-in users (member + admin) can read active constitution; member gets readOnly: true
    let (st, mread) = send(
        front,
        "GET",
        "/api/constitution",
        Some(COOKIE_MEMBER),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200, "body: {mread}");
    assert!(mread.contains("Rule 2: Fail closed."));
    assert!(mread.contains("\"readOnly\":true"));

    let (st, aread) = send(
        front,
        "GET",
        "/api/constitution",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200, "body: {aread}");
    assert!(aread.contains("\"readOnly\":false"));

    // 6. Admin history lists both versions
    let (st, hist) = send(
        front,
        "GET",
        "/api/admin/constitution/history",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200, "body: {hist}");
    assert!(hist.contains("\"seq\":1"));
    assert!(hist.contains("\"seq\":2"));

    // 7. Admin rollback to seq 1 restores v1
    let (st, rb) = send(
        front,
        "POST",
        "/api/admin/constitution/rollback",
        Some(COOKIE_ADMIN),
        None,
        Some(r#"{"seq":1}"#),
    )
    .await;
    assert_eq!(st, 200, "body: {rb}");
    let (st, after_rb) = send(
        front,
        "GET",
        "/api/constitution",
        Some(COOKIE_MEMBER),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200, "body: {after_rb}");
    assert!(after_rb.contains("Rule 1: Protect privacy."));
    assert!(!after_rb.contains("Rule 2: Fail closed."));

    // 8. Tamper CONSTITUTION.md on disk -> hash pin mismatch refused (500 HASH_MISMATCH)
    std::fs::write(
        tmp.path().join("constitution").join("CONSTITUTION.md"),
        "TAMPERED",
    )
    .unwrap();
    let (st, tampered) = send(
        front,
        "GET",
        "/api/constitution",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 500, "body: {tampered}");
    assert!(tampered.contains("HASH_MISMATCH"));
}
