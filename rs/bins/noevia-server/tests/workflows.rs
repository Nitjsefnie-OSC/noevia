//! Admin-only `/api/workflows/*` routes backed by the configured n8n upstream.
//! Synthetic data only; local disposable mock n8n server on 127.0.0.1:0 using
//! real n8n 2.49.8 public API v1 response shapes (including numeric IDs).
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
    seen_webhooks: Arc<Mutex<Vec<String>>>,
) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let fail = Arc::clone(&fail_mode);
            let keys = Arc::clone(&seen_keys);
            let hooks = Arc::clone(&seen_webhooks);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let mut lines = req.lines();
                let first = lines.next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let mut has_key = false;
                for l in lines {
                    if let Some((k, v)) = l.split_once(':') {
                        if k.eq_ignore_ascii_case("x-n8n-api-key") {
                            has_key = true;
                            keys.lock().unwrap().push(v.trim().to_string());
                        }
                    }
                }
                let (status, body) = if *fail.lock().unwrap() {
                    (
                        "500 Internal Server Error",
                        r#"{"message":"upstream boom"}"#.to_string(),
                    )
                } else if method == "GET" && path.starts_with("/api/v1/workflows?") {
                    (
                        "200 OK",
                        r#"{"data":[{"id":"wf-1","name":"Morning Brief","active":true,"createdAt":"2026-12-10T08:00:00.000Z","updatedAt":"2026-12-13T09:00:00.000Z","nodes":[{"type":"n8n-nodes-base.webhook","parameters":{"path":"morning-brief","httpMethod":"POST"}}]},{"id":7,"name":"Manual Only","active":true,"createdAt":"2026-12-11T08:00:00.000Z","updatedAt":"2026-12-13T09:00:00.000Z","nodes":[{"type":"n8n-nodes-base.manualTrigger","parameters":{}}]}],"nextCursor":null}"#.to_string(),
                    )
                } else if method == "GET" && path == "/api/v1/workflows/wf-1" {
                    (
                        "200 OK",
                        r#"{"id":"wf-1","name":"Morning Brief","active":true,"nodes":[{"type":"n8n-nodes-base.webhook","parameters":{"path":"morning-brief","httpMethod":"POST"}}]}"#.to_string(),
                    )
                } else if method == "GET" && path == "/api/v1/workflows/7" {
                    (
                        "200 OK",
                        r#"{"id":7,"name":"Manual Only","active":true,"nodes":[{"type":"n8n-nodes-base.manualTrigger","parameters":{}}]}"#.to_string(),
                    )
                } else if method == "POST" && path == "/api/v1/workflows/wf-1/activate" {
                    (
                        "200 OK",
                        r#"{"id":"wf-1","name":"Morning Brief","active":true,"updatedAt":"2026-12-13T09:05:00.000Z"}"#.to_string(),
                    )
                } else if method == "POST" && path == "/api/v1/workflows/wf-1/deactivate" {
                    (
                        "200 OK",
                        r#"{"id":"wf-1","name":"Morning Brief","active":false,"updatedAt":"2026-12-13T09:05:00.000Z"}"#.to_string(),
                    )
                } else if method == "POST" && path == "/webhook/morning-brief" {
                    hooks.lock().unwrap().push(path.to_string());
                    if has_key {
                        // The webhook must never receive the n8n API key.
                        hooks
                            .lock()
                            .unwrap()
                            .push("API_KEY_LEAKED_TO_WEBHOOK".to_string());
                    }
                    (
                        "200 OK",
                        r#"{"message":"Workflow was started"}"#.to_string(),
                    )
                } else if method == "GET" && path.starts_with("/api/v1/executions") {
                    // Real n8n 2.49.8 shape: numeric execution id & numeric workflowId supported
                    (
                        "200 OK",
                        r#"{"data":[{"id":42,"workflowId":7,"status":"error","finished":true,"mode":"webhook","startedAt":"2026-12-13T09:06:00.000Z","stoppedAt":"2026-12-13T09:06:02.000Z","data":{"resultData":{"error":{"message":"Synthetic timeout"}}}}],"nextCursor":null}"#.to_string(),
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
    data_dir: &std::path::Path,
    n8n: Option<std::net::SocketAddr>,
    api_key: Option<&str>,
) -> std::net::SocketAddr {
    let dir_s = data_dir.to_string_lossy().to_string();
    let mut cfg = Config::from_lookup(|k| match k {
        "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".to_string()),
        "UI_DATA_DIR" => Some(dir_s.clone()),
        "NOEVIA_N8N_API_KEY" => api_key.map(str::to_string),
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
    include_csrf_origin: bool,
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let b = body.unwrap_or("");
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
        if method != "GET" && include_csrf_origin {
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
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (status, body)
}

#[tokio::test]
async fn workflows_routes_enforce_auth_admin_and_proxy_to_n8n() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let fail = Arc::new(Mutex::new(false));
    let seen_keys = Arc::new(Mutex::new(Vec::new()));
    let seen_hooks = Arc::new(Mutex::new(Vec::new()));
    let n8n_addr = start_mock_n8n(
        Arc::clone(&fail),
        Arc::clone(&seen_keys),
        Arc::clone(&seen_hooks),
    )
    .await;
    let front = start_front(tmp.path(), Some(n8n_addr), Some(SECRET_API_KEY)).await;

    // 1. Signed-out -> 401
    let (st, _) = send(front, "GET", "/api/workflows", None, None, true).await;
    assert_eq!(st, 401);

    // 2. Member -> 403
    let (st, _) = send(
        front,
        "GET",
        "/api/workflows",
        Some(COOKIE_MEMBER),
        None,
        true,
    )
    .await;
    assert_eq!(st, 403);

    // 3. Mutating POST without Origin/CSRF -> 403 (same gate_blocking protection as other admin POSTs)
    let (st, _) = send(
        front,
        "POST",
        "/api/workflows/wf-1/run",
        Some(COOKIE_ADMIN),
        Some("{}"),
        false,
    )
    .await;
    assert_eq!(st, 403);

    // 4. Invalid ID -> 400
    let (st, b) = send(
        front,
        "POST",
        "/api/workflows/bad..id/run",
        Some(COOKIE_ADMIN),
        Some("{}"),
        true,
    )
    .await;
    assert_eq!(st, 400, "body: {b}");

    // 5. GET /api/workflows -> 200, numeric id normalized to "7", key never leaked
    let (st, body) = send(
        front,
        "GET",
        "/api/workflows",
        Some(COOKIE_ADMIN),
        None,
        true,
    )
    .await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("Morning Brief"));
    assert!(body.contains("\"id\":\"7\""));
    assert!(body.contains("\"canRun\":true"));
    assert!(body.contains("\"canRun\":false"));
    assert!(!body.contains(SECRET_API_KEY), "API key must never leak");
    assert_eq!(
        seen_keys.lock().unwrap().last().map(String::as_str),
        Some(SECRET_API_KEY)
    );

    // 6. POST /api/workflows/wf-1/active (false then true)
    let (st, body) = send(
        front,
        "POST",
        "/api/workflows/wf-1/active",
        Some(COOKIE_ADMIN),
        Some(r#"{"active":false}"#),
        true,
    )
    .await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("\"active\":false"));

    let (st, body) = send(
        front,
        "POST",
        "/api/workflows/wf-1/active",
        Some(COOKIE_ADMIN),
        Some(r#"{"active":true}"#),
        true,
    )
    .await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("\"active\":true"));

    // 7. POST /api/workflows/wf-1/run -> triggers webhook /webhook/morning-brief (n8n serves at its own root; the prefixed path is 404 on real n8n 2.49.8)
    let (st, body) = send(
        front,
        "POST",
        "/api/workflows/wf-1/run",
        Some(COOKIE_ADMIN),
        Some("{}"),
        true,
    )
    .await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("\"mode\":\"webhook\""));
    assert_eq!(
        seen_hooks.lock().unwrap().as_slice(),
        ["/webhook/morning-brief"]
    );

    // 8. POST /api/workflows/7/run (no webhook trigger) -> 501 RUN_UNAVAILABLE
    let (st, body) = send(
        front,
        "POST",
        "/api/workflows/7/run",
        Some(COOKIE_ADMIN),
        Some("{}"),
        true,
    )
    .await;
    assert_eq!(st, 501, "body: {body}");
    assert!(body.contains("RUN_UNAVAILABLE"));

    // 9. GET /api/workflows/executions -> numeric id 42 & workflowId 7 normalized to strings
    let (st, body) = send(
        front,
        "GET",
        "/api/workflows/executions?workflowId=7",
        Some(COOKIE_ADMIN),
        None,
        true,
    )
    .await;
    assert_eq!(st, 200, "body: {body}");
    assert!(body.contains("\"id\":\"42\""));
    assert!(body.contains("\"workflowId\":\"7\""));
    assert!(body.contains("Synthetic timeout"));

    // 10. Upstream failure -> 502 sanitized
    *fail.lock().unwrap() = true;
    let (st, body) = send(
        front,
        "GET",
        "/api/workflows",
        Some(COOKIE_ADMIN),
        None,
        true,
    )
    .await;
    assert_eq!(st, 502, "body: {body}");
    assert!(!body.contains("upstream boom"));
}

#[tokio::test]
async fn workflows_routes_return_404_when_unconfigured() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path(), None, None).await;
    let (st, _) = send(
        front,
        "GET",
        "/api/workflows",
        Some(COOKIE_ADMIN),
        None,
        true,
    )
    .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn workflows_routes_return_503_when_api_key_missing() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let fail = Arc::new(Mutex::new(false));
    let seen_keys = Arc::new(Mutex::new(Vec::new()));
    let seen_hooks = Arc::new(Mutex::new(Vec::new()));
    let n8n_addr = start_mock_n8n(
        Arc::clone(&fail),
        Arc::clone(&seen_keys),
        Arc::clone(&seen_hooks),
    )
    .await;
    // workspace_n8n is configured, but NOEVIA_N8N_API_KEY is unset -> 503 N8N_KEY_MISSING without calling n8n
    let front = start_front(tmp.path(), Some(n8n_addr), None).await;
    let (st, body) = send(
        front,
        "GET",
        "/api/workflows",
        Some(COOKIE_ADMIN),
        None,
        true,
    )
    .await;
    assert_eq!(st, 503, "body: {body}");
    assert!(body.contains("N8N_KEY_MISSING"), "body: {body}");
    assert!(body.contains("\"/app/n8n/\""), "body: {body}");
    assert!(
        seen_keys.lock().unwrap().is_empty(),
        "n8n must not be called when API key is missing"
    );
}
