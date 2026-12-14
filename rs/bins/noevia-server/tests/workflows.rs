//! Admin-only `/api/workflows/*` routes backed by the configured n8n upstream.
//! Synthetic data only; local disposable mock n8n server on 127.0.0.1:0.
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
    workspace_proxy::Target,
    App,
};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const ADMIN_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MEMBER_ID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const COOKIE_ADMIN: &str = "cowork_session=session-admin; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=session-member; cowork_csrf=csrf";
const SECRET_API_KEY: &str = "synth-n8n-secret-key-never-leak";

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

async fn start_mock_n8n(
    fail_mode: Arc<Mutex<bool>>,
    seen_keys: Arc<Mutex<Vec<String>>>,
) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let fail = Arc::clone(&fail_mode);
            let keys = Arc::clone(&seen_keys);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                for line in req.lines() {
                    if let Some((k, v)) = line.split_once(":") {
                        if k.eq_ignore_ascii_case("x-n8n-api-key") {
                            keys.lock().unwrap().push(v.trim().to_string());
                        }
                    }
                }
                let (status, body) = if *fail.lock().unwrap() {
                    ("500 Internal Server Error", r#"{"message":"upstream boom"}"#.to_string())
                } else if method == "GET" && path.starts_with("/api/v1/workflows") {
                    (
                        "200 OK",
                        r#"{"data":[{"id":"wf-1","name":"Morning Brief","active":true,"createdAt":"2026-12-10T08:00:00Z","updatedAt":"2026-12-13T08:00:00Z","nodes":[{"name":"Trigger"},{"name":"Brief"}]}]}"#.to_string(),
                    )
                } else if method == "POST" && path == "/api/v1/workflows/wf-1/activate" {
                    ("200 OK", r#"{"id":"wf-1","name":"Morning Brief","active":true,"updatedAt":"2026-12-13T09:00:00Z"}"#.to_string())
                } else if method == "POST" && path == "/api/v1/workflows/wf-1/deactivate" {
                    ("200 OK", r#"{"id":"wf-1","name":"Morning Brief","active":false,"updatedAt":"2026-12-13T09:05:00Z"}"#.to_string())
                } else if method == "POST" && path == "/api/v1/workflows/wf-1/run" {
                    ("200 OK", r#"{"data":{"executionId":"exec-99"}}"#.to_string())
                } else if method == "GET" && path.starts_with("/api/v1/executions") {
                    (
                        "200 OK",
                        r#"{"data":[{"id":"exec-99","workflowId":"wf-1","status":"error","finished":false,"startedAt":"2026-12-13T09:10:00Z","stoppedAt":"2026-12-13T09:10:05Z","data":{"resultData":{"error":{"message":"Synthetic timeout"}}}}]}"#.to_string(),
                    )
                } else {
                    ("404 Not Found", r#"{"message":"not found"}"#.to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    addr
}

async fn start_front(
    dir: &std::path::Path,
    n8n: Option<std::net::SocketAddr>,
    api_key: Option<&str>,
) -> std::net::SocketAddr {
    let mut cfg = Config::from_lookup(|k| match k {
        "NOEVIA_RUST_AUTH" => Some("1".into()),
        "UI_DATA_DIR" => Some(dir.to_string_lossy().into_owned()),
        "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:1".into()),
        "NOEVIA_N8N_API_KEY" => api_key.map(str::to_owned),
        _ => None,
    })
    .unwrap();
    cfg.workspace_n8n = n8n.map(|a| Target {
        host: a.ip().to_string(),
        port: a.port(),
    });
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
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, body)
}

#[tokio::test]
async fn workflows_routes_enforce_auth_admin_and_proxy_to_n8n() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let fail = Arc::new(Mutex::new(false));
    let seen_keys = Arc::new(Mutex::new(Vec::new()));
    let n8n_addr = start_mock_n8n(Arc::clone(&fail), Arc::clone(&seen_keys)).await;
    let front = start_front(tmp.path(), Some(n8n_addr), Some(SECRET_API_KEY)).await;

    // 1. Signed-out -> 401
    let (st, _) = send(front, "GET", "/api/workflows", None, None).await;
    assert_eq!(st, 401);

    // 2. Member -> 403
    let (st, _) = send(front, "GET", "/api/workflows", Some(COOKIE_MEMBER), None).await;
    assert_eq!(st, 403);

    // 3. Invalid ID -> 400
    let (st, b) = send(front, "POST", "/api/workflows/bad..id/run", Some(COOKIE_ADMIN), Some("{}")).await;
    assert_eq!(st, 400, "body: {b}");

    // 4. GET /api/workflows -> 200, key sent upstream, never leaked in body
    let (st, body) = send(front, "GET", "/api/workflows", Some(COOKIE_ADMIN), None).await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("Morning Brief"));
    assert!(!body.contains(SECRET_API_KEY), "API key must never leak");
    assert_eq!(seen_keys.lock().unwrap().last().map(String::as_str), Some(SECRET_API_KEY));

    // 5. POST /api/workflows/wf-1/active (false then true)
    let (st, body) = send(front, "POST", "/api/workflows/wf-1/active", Some(COOKIE_ADMIN), Some(r#"{"active":false}"#)).await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("\"active\":false"));

    let (st, body) = send(front, "POST", "/api/workflows/wf-1/active", Some(COOKIE_ADMIN), Some(r#"{"active":true}"#)).await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("\"active\":true"));

    // 6. POST /api/workflows/wf-1/run
    let (st, body) = send(front, "POST", "/api/workflows/wf-1/run", Some(COOKIE_ADMIN), Some("{}")).await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("exec-99"));

    // 7. GET /api/workflows/executions?workflowId=wf-1
    let (st, body) = send(front, "GET", "/api/workflows/executions?workflowId=wf-1", Some(COOKIE_ADMIN), None).await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("exec-99"));
    assert!(body.contains("Synthetic timeout"));

    // 8. Upstream 500 -> 502 sanitized
    *fail.lock().unwrap() = true;
    let (st, body) = send(front, "GET", "/api/workflows", Some(COOKIE_ADMIN), None).await;
    assert_eq!(st, 502, "body: {body}");
    assert!(!body.contains(SECRET_API_KEY));
}

#[tokio::test]
async fn workflows_routes_return_404_when_unconfigured() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path(), None, None).await;
    let (st, _) = send(front, "GET", "/api/workflows", Some(COOKIE_ADMIN), None).await;
    assert_eq!(st, 404);
}
