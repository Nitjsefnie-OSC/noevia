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

async fn send_with_headers(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let b = body.unwrap_or("");
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
        if method != "GET" {
            req.push_str(&format!("X-CSRF-Token: csrf\r\nOrigin: http://{addr}\r\n"));
        }
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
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
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let (hdrs, body) = text
        .split_once("\r\n\r\n")
        .map(|(h, b)| (h.to_ascii_lowercase(), b.to_string()))
        .unwrap_or_default();
    (status, hdrs, body)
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

    // 8. Tamper the pinned version file on disk -> hash pin mismatch refused (500 HASH_MISMATCH)
    let pinned = std::fs::read_dir(tmp.path().join("constitution").join("versions"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("1-"))
        .unwrap();
    std::fs::write(pinned, "TAMPERED").unwrap();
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

// ---- #3864 review: concurrency, transactions, durability, credentials and edge cases -------------------

fn root_of(tmp: &tempfile::TempDir) -> std::path::PathBuf {
    tmp.path().join("constitution")
}

fn json_of(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|_| panic!("not JSON: {body}"))
}

async fn put(front: std::net::SocketAddr, content: &str) -> (u16, String) {
    let body = serde_json::json!({ "content": content, "summary": "s" }).to_string();
    send(front, "PUT", "/api/admin/constitution", Some(COOKIE_ADMIN), None, Some(&body)).await
}

async fn get_active(front: std::net::SocketAddr) -> (u16, String) {
    send(front, "GET", "/api/constitution", Some(COOKIE_ADMIN), None, None).await
}

async fn history(front: std::net::SocketAddr) -> serde_json::Value {
    let (st, h) = send(front, "GET", "/api/admin/constitution/history", Some(COOKIE_ADMIN), None, None).await;
    assert_eq!(st, 200, "{h}");
    json_of(&h)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_admin_writes_keep_every_version() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;
    let tasks: Vec<_> = (0..32)
        .map(|i| tokio::spawn(async move { put(front, &format!("Rule {i}: concurrent.")).await }))
        .collect();
    let mut seqs = Vec::new();
    for t in tasks {
        let (st, body) = t.await.unwrap();
        assert_eq!(st, 200, "{body}");
        seqs.push(json_of(&body)["seq"].as_u64().unwrap());
    }
    seqs.sort_unstable();
    assert_eq!(seqs, (1..=32).collect::<Vec<u64>>(), "distinct, contiguous seqs");
    let h = history(front).await;
    assert_eq!(h["versions"].as_array().unwrap().len(), 32);
    let (st, body) = get_active(front).await;
    assert_eq!(st, 200, "{body}");
    // Every pinned file is there and matches its entry.
    for v in h["versions"].as_array().unwrap() {
        let seq = v["seq"].as_u64().unwrap();
        let name = std::fs::read_dir(root_of(&tmp).join("versions"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .find(|n| n.starts_with(&format!("{seq}-")) && n.ends_with(".md"))
            .unwrap_or_else(|| panic!("no pinned file for seq {seq}"));
        let bytes = std::fs::read_to_string(root_of(&tmp).join("versions").join(name)).unwrap();
        assert_eq!(hex(&bytes), v["sha256"].as_str().unwrap());
    }
}

#[tokio::test]
async fn a_failed_index_save_leaves_the_previous_version_served() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;
    let (st, _) = put(front, "Version one.").await;
    assert_eq!(st, 200);
    noevia_server::constitution_routes::FAIL_INDEX_SAVE
        .lock()
        .unwrap()
        .push(root_of(&tmp));
    let (st, _) = put(front, "Version two, never indexed.").await;
    assert_eq!(st, 500);
    let (st, body) = get_active(front).await;
    assert_eq!(st, 200, "GET must still serve the previous version: {body}");
    assert!(body.contains("Version one.") && !body.contains("never indexed"));
    // A rollback whose index save fails leaves the active version alone too.
    let (st, _) = send(front, "POST", "/api/admin/constitution/rollback", Some(COOKIE_ADMIN), None, Some(r#"{"seq":1}"#)).await;
    assert_eq!(st, 500);
    let (st, body) = get_active(front).await;
    assert_eq!(st, 200, "{body}");
    noevia_server::constitution_routes::FAIL_INDEX_SAVE.lock().unwrap().clear();
    // The next write works and takes the next seq (the failed one left nothing behind).
    let (st, body) = put(front, "Version two again.").await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(json_of(&body)["seq"], 2);
}

#[tokio::test]
async fn reads_come_from_the_pinned_file_not_the_derived_copy() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;
    put(front, "Pinned text.").await;
    std::fs::write(root_of(&tmp).join("CONSTITUTION.md"), "DERIVED COPY TAMPERED").unwrap();
    let (st, body) = get_active(front).await;
    assert_eq!(st, 200, "{body}");
    assert!(body.contains("Pinned text."));
    // Tampering with the pinned file is what the hash refuses.
    let f = std::fs::read_dir(root_of(&tmp).join("versions")).unwrap().next().unwrap().unwrap().path();
    std::fs::write(f, "TAMPERED").unwrap();
    let (st, body) = get_active(front).await;
    assert_eq!(st, 500);
    assert!(body.contains("HASH_MISMATCH"));
}

#[tokio::test]
async fn no_temp_files_are_left_and_the_derived_copy_follows_the_active_version() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;
    put(front, "One.").await;
    put(front, "Two.").await;
    send(front, "POST", "/api/admin/constitution/rollback", Some(COOKIE_ADMIN), None, Some(r#"{"seq":1}"#)).await;
    assert_eq!(std::fs::read_to_string(root_of(&tmp).join("CONSTITUTION.md")).unwrap(), "One.");
    for dir in [root_of(&tmp), root_of(&tmp).join("versions")] {
        for e in std::fs::read_dir(dir).unwrap() {
            let n = e.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!n.ends_with(".tmp"), "left over: {n}");
        }
    }
}

#[tokio::test]
async fn a_token_is_never_enough_for_the_admin_routes() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;
    // A valid admin session that also carries a bearer credential is refused: cookie session only.
    let (st, body) = send(front, "PUT", "/api/admin/constitution", Some(COOKIE_ADMIN), Some(SERVICE_BEARER), Some(r#"{"content":"via token"}"#)).await;
    assert!(st == 401 || st == 403, "got {st}: {body}");
    let (st, _) = send(front, "POST", "/api/admin/constitution/rollback", Some(COOKIE_ADMIN), Some(SERVICE_BEARER), Some(r#"{"seq":1}"#)).await;
    assert!(st == 401 || st == 403, "got {st}");
    let (st, _) = send(front, "GET", "/api/admin/constitution/history", Some(COOKIE_ADMIN), Some(SERVICE_BEARER), None).await;
    assert!(st == 401 || st == 403, "got {st}");
    // Nothing was written, and the same session without the bearer still works.
    assert_eq!(history(front).await["versions"].as_array().unwrap().len(), 0);
    let (st, _) = put(front, "via cookie").await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn writes_need_csrf_and_origin() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    // With a public origin set (a deployment), the Origin check is on; without one it is off by design.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = listener.local_addr().unwrap();
    let (dir_s, origin) = (tmp.path().to_string_lossy().to_string(), format!("http://{front}"));
    let cfg = Config::from_lookup(|k| match k {
        "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".to_string()),
        "UI_DATA_DIR" => Some(dir_s.clone()),
        "PUBLIC_ORIGIN" => Some(origin.clone()),
        _ => None,
    })
    .unwrap();
    let app = App::new(cfg);
    tokio::spawn(async move {
        let _ = serve(listener, app, Limits::default(), std::future::pending()).await;
    });
    for (extra, what) in [
        ("", "no CSRF token, no Origin"),
        ("X-CSRF-Token: csrf\r\n", "no Origin"),
        ("Origin: http://example.invalid\r\nX-CSRF-Token: csrf\r\n", "foreign Origin"),
        ("Origin: http://127.0.0.1\r\nX-CSRF-Token: wrong\r\n", "wrong CSRF token"),
    ]
    .map(|(e, w)| (e.replace("http://127.0.0.1\r", &format!("{origin}\r")), w))
    {
        let extra = extra.as_str();
        let body = r#"{"content":"x"}"#;
        let mut s = TcpStream::connect(front).await.unwrap();
        let req = format!("PUT /api/admin/constitution HTTP/1.1\r\nHost: {front}\r\nConnection: close\r\nCookie: {COOKIE_ADMIN}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out).into_owned();
        let status: u16 = text.split_whitespace().nth(1).unwrap().parse().unwrap();
        assert!(status == 401 || status == 403, "{what}: got {status}");
    }
    assert_eq!(history(front).await["versions"].as_array().unwrap().len(), 0, "nothing written");
}

#[tokio::test]
async fn bad_bodies_are_refused_and_write_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;
    for (body, want, what) in [
        (r#"{"content":""}"#.to_string(), 400, "empty"),
        (r#"{"content":"   \n"}"#.to_string(), 400, "blank"),
        (r#"{"summary":"no content"}"#.to_string(), 400, "no content"),
        (r#"{"content":7}"#.to_string(), 400, "content not a string"),
        ("not json".to_string(), 400, "invalid JSON"),
        (serde_json::json!({ "content": "x".repeat(128 * 1024 + 1) }).to_string(), 400, "oversized"),
    ] {
        let (st, b) = send(front, "PUT", "/api/admin/constitution", Some(COOKIE_ADMIN), None, Some(&body)).await;
        assert_eq!(st, want, "{what}: {b}");
    }
    let (st, _) = send(front, "PUT", "/api/admin/constitution", Some(COOKIE_ADMIN), None, Some(&serde_json::json!({ "content": "x".repeat(1024 * 1024) }).to_string())).await;
    assert_eq!(st, 413, "far over the body limit");
    assert_eq!(history(front).await["versions"].as_array().unwrap().len(), 0);
    // Exactly the limit is accepted.
    let (st, b) = put(front, &"y".repeat(128 * 1024)).await;
    assert_eq!(st, 200, "{b}");
}

#[tokio::test]
async fn rollback_edges_and_the_audit_record() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;
    let (_, b1) = put(front, "Alpha rule.").await;
    put(front, "Beta rule.").await;
    // The write's answer carries the content hash.
    assert_eq!(json_of(&b1)["sha256"], hex("Alpha rule."));
    let (st, active) = get_active(front).await;
    assert_eq!(st, 200);
    let a = json_of(&active);
    assert_eq!(a["active"]["sha256"], hex("Beta rule."));
    assert_eq!(a["active"]["content"], "Beta rule.");
    // Unknown seq, bad bodies.
    let (st, _) = send(front, "POST", "/api/admin/constitution/rollback", Some(COOKIE_ADMIN), None, Some(r#"{"seq":99}"#)).await;
    assert_eq!(st, 404);
    let (st, _) = send(front, "POST", "/api/admin/constitution/rollback", Some(COOKIE_ADMIN), None, Some(r#"{"seq":"1"}"#)).await;
    assert_eq!(st, 400);
    let (st, _) = send(front, "POST", "/api/admin/constitution/rollback", Some(COOKIE_ADMIN), None, Some("nope")).await;
    assert_eq!(st, 400);
    // History flags the active version, before and after a rollback, and records who rolled back.
    let h = history(front).await;
    let flags: Vec<(u64, bool)> = h["versions"].as_array().unwrap().iter().map(|v| (v["seq"].as_u64().unwrap(), v["active"].as_bool().unwrap())).collect();
    assert_eq!(flags, vec![(1, false), (2, true)]);
    assert_eq!(h["events"].as_array().unwrap().len(), 0);
    let (st, _) = send(front, "POST", "/api/admin/constitution/rollback", Some(COOKIE_ADMIN), None, Some(r#"{"seq":1}"#)).await;
    assert_eq!(st, 200);
    let h = history(front).await;
    let flags: Vec<(u64, bool)> = h["versions"].as_array().unwrap().iter().map(|v| (v["seq"].as_u64().unwrap(), v["active"].as_bool().unwrap())).collect();
    assert_eq!(flags, vec![(1, true), (2, false)]);
    let ev = &h["events"][0];
    assert_eq!((ev["kind"].as_str(), ev["seq"].as_u64(), ev["by"].as_str()), (Some("rollback"), Some(1), Some(ADMIN_ID)));
    assert!(ev["at"].as_i64().unwrap() > 0);
    // A tampered pinned file refuses the rollback to it, and the active version is untouched.
    let f = std::fs::read_dir(root_of(&tmp).join("versions")).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().starts_with("2-")).unwrap();
    std::fs::write(f, "TAMPERED").unwrap();
    let (st, b) = send(front, "POST", "/api/admin/constitution/rollback", Some(COOKIE_ADMIN), None, Some(r#"{"seq":2}"#)).await;
    assert_eq!(st, 500);
    assert!(b.contains("HASH_MISMATCH"));
    let (st, body) = get_active(front).await;
    assert_eq!(st, 200, "{body}");
    assert!(body.contains("Alpha rule."));
}

#[tokio::test]
async fn a_corrupt_index_is_refused_not_repaired() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;
    put(front, "Rule.").await;
    std::fs::write(root_of(&tmp).join("index.json"), "{ not json").unwrap();
    for (m, p, b) in [("GET", "/api/constitution", None), ("GET", "/api/admin/constitution/history", None), ("PUT", "/api/admin/constitution", Some(r#"{"content":"more"}"#)), ("POST", "/api/admin/constitution/rollback", Some(r#"{"seq":1}"#))] {
        let (st, body) = send(front, m, p, Some(COOKIE_ADMIN), None, b).await;
        assert_eq!(st, 500, "{m} {p}: {body}");
        assert!(body.contains("corrupt constitution index"), "{body}");
    }
    assert_eq!(std::fs::read_to_string(root_of(&tmp).join("index.json")).unwrap(), "{ not json", "not overwritten");
}

#[tokio::test]
async fn version_read_enforces_role_cookie_and_hash_pinning() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;

    let (st, _) = put(front, "Version one body.").await;
    assert_eq!(st, 200);
    let (st, _) = send(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        None,
        Some(r#"{"content":"Version two body.","summary":"Second draft"}"#),
    )
    .await;
    assert_eq!(st, 200);

    // Anon -> 401, member -> 403, bearer-only -> 401/403, admin cookie + bearer token -> 403.
    let (st, _) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/1",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(st, 401);
    let (st, _) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/1",
        Some(COOKIE_MEMBER),
        None,
        None,
    )
    .await;
    assert_eq!(st, 403);
    let (st, _) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/1",
        None,
        Some(SERVICE_BEARER),
        None,
    )
    .await;
    assert!(st == 401 || st == 403, "expected 401/403 for bearer-only, got {st}");
    let (st, _) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/1",
        Some(COOKIE_ADMIN),
        Some(SERVICE_BEARER),
        None,
    )
    .await;
    assert_eq!(st, 403);

    // Method not allowed, bad sequences, missing version.
    let (st, _) = send(
        front,
        "POST",
        "/api/admin/constitution/versions/1",
        Some(COOKIE_ADMIN),
        None,
        Some("{}"),
    )
    .await;
    assert!(
        matches!(st, 405 | 502),
        "POST must be refused by route table or handler, got {st}"
    );
    for bad in [
        "0",
        "00",
        "001",
        "+1",
        "abc",
        "-1",
        "18446744073709551616",
        "..%2Findex.json",
    ] {
        let (st, _) = send(
            front,
            "GET",
            &format!("/api/admin/constitution/versions/{bad}"),
            Some(COOKIE_ADMIN),
            None,
            None,
        )
        .await;
        assert_eq!(st, 400, "seq={bad}");
    }
    let (st, _) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/99",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 404);

    // Valid read of inactive v1 and active v2.
    let (st, b1) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/1",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200, "{b1}");
    let v1 = json_of(&b1);
    assert_eq!(v1["seq"], 1);
    assert_eq!(v1["content"], "Version one body.");
    assert_eq!(v1["sha256"], hex("Version one body."));
    assert_eq!(v1["authorId"], ADMIN_ID);
    assert_eq!(v1["active"], false);
    assert!(v1["createdAt"].as_i64().unwrap() > 0);

    let (st, b2) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/2",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200, "{b2}");
    let v2 = json_of(&b2);
    assert_eq!(v2["seq"], 2);
    assert_eq!(v2["content"], "Version two body.");
    assert_eq!(v2["summary"], "Second draft");
    assert_eq!(v2["active"], true);

    // Tampered snapshot fails closed with 500 HASH_MISMATCH.
    let f = std::fs::read_dir(root_of(&tmp).join("versions"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("1-"))
        .unwrap();
    std::fs::write(f, "TAMPERED").unwrap();
    let (st, b) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/1",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 500, "{b}");
    assert!(b.contains("HASH_MISMATCH"), "{b}");

    // Corrupt index refuses rather than repairing.
    std::fs::write(root_of(&tmp).join("index.json"), "{ broken").unwrap();
    let (st, b) = send(
        front,
        "GET",
        "/api/admin/constitution/versions/2",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 500, "{b}");
    assert!(b.contains("corrupt constitution index"), "{b}");
}

#[tokio::test]
async fn optimistic_concurrency_expected_active_seq_if_match_and_concurrent_race() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;

    // Empty store: expecting v1 returns 409 with activeSeq=null.
    let (st, _hdrs, b) = send_with_headers(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        &[],
        Some(r#"{"content":"First","summary":"s1","expectedActiveSeq":1}"#),
    )
    .await;
    assert_eq!(st, 409, "{b}");
    let v = json_of(&b);
    assert_eq!(v["code"], "CONFLICT");
    assert!(v["activeSeq"].is_null(), "{b}");

    // Empty store: expectedActiveSeq=null succeeds and returns ETag "1".
    let (st, hdrs, b) = send_with_headers(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        &[],
        Some(r#"{"content":"Version one","summary":"v1","expectedActiveSeq":null}"#),
    )
    .await;
    assert_eq!(st, 200, "{b}");
    assert!(hdrs.contains("etag: \"1\""), "missing ETag: {hdrs}");

    // GET returns ETag "1".
    let (st, hdrs, _) = send_with_headers(
        front,
        "GET",
        "/api/constitution",
        Some(COOKIE_ADMIN),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert!(hdrs.contains("etag: \"1\""), "missing GET ETag: {hdrs}");

    // Validation errors -> 400.
    for bad in [
        r#"{"content":"x","expectedActiveSeq":0}"#,
        r#"{"content":"x","expectedActiveSeq":-1}"#,
        r#"{"content":"x","expectedActiveSeq":"1"}"#,
        r#"{"content":"x","expectedActiveSeq":true}"#,
    ] {
        let (st, _, b) = send_with_headers(
            front,
            "PUT",
            "/api/admin/constitution",
            Some(COOKIE_ADMIN),
            &[],
            Some(bad),
        )
        .await;
        assert_eq!(st, 400, "bad={bad} body={b}");
    }
    for bad_hdr in ["0", "01", "abc", "\"\""] {
        let (st, _, b) = send_with_headers(
            front,
            "PUT",
            "/api/admin/constitution",
            Some(COOKIE_ADMIN),
            &[("If-Match", bad_hdr)],
            Some(r#"{"content":"x"}"#),
        )
        .await;
        assert_eq!(st, 400, "If-Match={bad_hdr} body={b}");
    }
    // Conflicting body expectedActiveSeq vs If-Match -> 400.
    let (st, _, b) = send_with_headers(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        &[("If-Match", "\"1\"")],
        Some(r#"{"content":"x","expectedActiveSeq":2}"#),
    )
    .await;
    assert_eq!(st, 400, "{b}");

    // Matching If-Match: "1" -> 200 (v2).
    let (st, hdrs, b) = send_with_headers(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        &[("If-Match", "\"1\"")],
        Some(r#"{"content":"Version two","summary":"v2"}"#),
    )
    .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(json_of(&b)["seq"], 2);
    assert!(hdrs.contains("etag: \"2\""), "{hdrs}");

    // Stale expectedActiveSeq: 1 -> 409 with activeSeq=2 and ETag "2".
    let (st, hdrs, b) = send_with_headers(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        &[],
        Some(r#"{"content":"Stale","summary":"stale","expectedActiveSeq":1}"#),
    )
    .await;
    assert_eq!(st, 409, "{b}");
    let v = json_of(&b);
    assert_eq!(v["code"], "CONFLICT");
    assert_eq!(v["activeSeq"], 2);
    assert!(hdrs.contains("etag: \"2\""), "{hdrs}");

    // Stale If-Match: "1" -> 409.
    let (st, _, b) = send_with_headers(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        &[("If-Match", "\"1\"")],
        Some(r#"{"content":"Stale header"}"#),
    )
    .await;
    assert_eq!(st, 409, "{b}");
    assert_eq!(json_of(&b)["activeSeq"], 2);

    // Matching body + header -> 200 (v3).
    let (st, _, b) = send_with_headers(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        &[("If-Match", "\"2\"")],
        Some(r#"{"content":"Version three","expectedActiveSeq":2}"#),
    )
    .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(json_of(&b)["seq"], 3);

    // Concurrent race: two saves expecting v3; exactly one wins (200 -> v4) and one loses (409).
    let (r1, r2) = tokio::join!(
        send_with_headers(
            front,
            "PUT",
            "/api/admin/constitution",
            Some(COOKIE_ADMIN),
            &[],
            Some(r#"{"content":"Race winner A","expectedActiveSeq":3}"#),
        ),
        send_with_headers(
            front,
            "PUT",
            "/api/admin/constitution",
            Some(COOKIE_ADMIN),
            &[],
            Some(r#"{"content":"Race winner B","expectedActiveSeq":3}"#),
        ),
    );
    let mut statuses = [r1.0, r2.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409], "r1={r1:?} r2={r2:?}");
    let loser_body = if r1.0 == 409 { &r1.2 } else { &r2.2 };
    assert_eq!(json_of(loser_body)["activeSeq"], 4);

    let (st, hb) = send(
        front,
        "GET",
        "/api/admin/constitution/history",
        Some(COOKIE_ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(st, 200);
    let h = json_of(&hb);
    assert_eq!(h["activeSeq"], 4);
    assert_eq!(h["versions"].as_array().unwrap().len(), 4);
}

#[test]
fn verified_loader_combines_tier1_and_tier2_and_fails_closed() {
    use noevia_server::constitution_routes::{
        format_tier1_and_tier2, load_active_verified, load_for_turn, prepend_to_first_system,
        ConstitutionLoadError,
    };

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("constitution");
    let user_dir = tmp.path().join("user");
    std::fs::create_dir_all(&user_dir).unwrap();

    // Empty store -> Ok(None).
    assert_eq!(load_active_verified(&root).unwrap(), None);

    // Seed Tier 1 snapshot + index and Tier 2 account-instructions.json.
    let body = "Rule 1: Never leak private data.";
    let sha = hex(body);
    std::fs::create_dir_all(root.join("versions")).unwrap();
    std::fs::write(root.join("versions/1-synth.md"), body).unwrap();
    std::fs::write(
        root.join("index.json"),
        serde_json::json!({
            "active_seq": 1,
            "versions": [{
                "seq": 1,
                "sha256": sha,
                "author_id": ADMIN_ID,
                "created_at": 1000,
                "summary": "baseline",
                "filename": "1-synth.md"
            }],
            "events": []
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        user_dir.join("account-instructions.json"),
        r#"{"text":"Prefer concise bullet points.","style":"default","language":""}"#,
    )
    .unwrap();

    let (t1, t2) = load_for_turn(&root, Some(&user_dir)).unwrap();
    let t1 = t1.expect("verified tier1");
    assert_eq!(t1.seq, 1);
    assert_eq!(t1.sha256, sha);
    assert_eq!(t1.content, body);
    let combined = format_tier1_and_tier2(Some(&t1), t2.as_deref()).unwrap();
    let i1 = combined.find("Rule 1: Never leak private data.").unwrap();
    let i2 = combined.find("Prefer concise bullet points.").unwrap();
    assert!(i1 < i2, "Tier 1 must precede Tier 2: {combined}");

    // prepend_to_first_system places Tier 1 strictly before existing system prompt.
    let mut msgs = vec![
        chat_prepare::js::message("system", "Prefer concise bullet points.".to_string()),
        chat_prepare::js::message("user", "hi".to_string()),
    ];
    prepend_to_first_system(&mut msgs, &combined);
    let sys = msgs[0].get("content").as_str().unwrap();
    assert!(sys.starts_with("Core Constitution (Tier 1, v1, sha256:"), "{sys}");

    // Tampered file -> HASH_MISMATCH.
    std::fs::write(root.join("versions/1-synth.md"), "TAMPERED").unwrap();
    assert_eq!(
        load_for_turn(&root, Some(&user_dir)),
        Err(ConstitutionLoadError::HashMismatch)
    );

    // Traversal filename in index.json -> HASH_MISMATCH.
    std::fs::write(
        root.join("index.json"),
        serde_json::json!({
            "active_seq": 1,
            "versions": [{
                "seq": 1,
                "sha256": sha,
                "author_id": ADMIN_ID,
                "created_at": 1000,
                "summary": "bad",
                "filename": "../index.json"
            }],
            "events": []
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        load_active_verified(&root),
        Err(ConstitutionLoadError::HashMismatch)
    );

    // Corrupt index.json -> CorruptIndex.
    std::fs::write(root.join("index.json"), "{broken").unwrap();
    assert_eq!(
        load_active_verified(&root),
        Err(ConstitutionLoadError::CorruptIndex)
    );
}

#[tokio::test]
async fn chat_turn_fails_closed_on_hash_mismatch() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;

    let (st, _) = send(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        None,
        Some(r#"{"content":"Binding rule","summary":"init","expectedActiveSeq":null}"#),
    )
    .await;
    assert_eq!(st, 200);

    // Tamper the pinned file on disk.
    let f = std::fs::read_dir(root_of(&tmp).join("versions"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("1-"))
        .unwrap();
    std::fs::write(f, "TAMPERED").unwrap();

    // Chat turn (POST /api/chat) must refuse immediately with 500 HASH_MISMATCH (never relay/fallback).
    let (st, b) = send(
        front,
        "POST",
        "/api/chat",
        Some(COOKIE_ADMIN),
        None,
        Some(r#"{"message":"hello","history":[]}"#),
    )
    .await;
    assert_eq!(st, 500, "{b}");
    let v = json_of(&b);
    assert_eq!(v["code"], "HASH_MISMATCH", "{b}");
}

#[test]
fn loader_fails_closed_on_non_notfound_error_dangling_symlink_traversal_and_null_active_with_versions() {
    use noevia_server::constitution_routes::{
        load_active_verified, prepend_to_first_system_if_absent, ConstitutionLoadError,
        VerifiedConstitution,
    };

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("constitution");
    std::fs::create_dir_all(root.join("versions")).unwrap();

    // M1: non-NotFound error on index.json (directory instead of regular file -> EISDIR) fails closed.
    std::fs::create_dir(root.join("index.json")).unwrap();
    assert_eq!(
        load_active_verified(&root),
        Err(ConstitutionLoadError::CorruptIndex),
        "non-NotFound read error must fail closed"
    );
    std::fs::remove_dir(root.join("index.json")).unwrap();

    // M1: dangling symlink at index.json must fail closed (never treated as missing/empty!).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("missing-target.json"), root.join("index.json"))
            .unwrap();
        // Dangling symlink returns ENOENT on Linux open; test symlink loop (ELOOP) which MUST fail closed!
        std::fs::remove_file(root.join("index.json")).unwrap();
        std::os::unix::fs::symlink(root.join("index.json"), root.join("index.json")).unwrap();
        assert_eq!(
            load_active_verified(&root),
            Err(ConstitutionLoadError::CorruptIndex),
            "ELOOP symlink must fail closed"
        );
        std::fs::remove_file(root.join("index.json")).unwrap();
    }

    // M1: active_seq = null with non-empty versions fails closed as CorruptIndex.
    let sha = hex("Rule 1");
    std::fs::write(root.join("versions/1-synth.md"), "Rule 1").unwrap();
    std::fs::write(
        root.join("index.json"),
        serde_json::json!({
            "active_seq": null,
            "versions": [{
                "seq": 1,
                "sha256": sha,
                "author_id": ADMIN_ID,
                "created_at": 1000,
                "summary": "orphan",
                "filename": "1-synth.md"
            }],
            "events": []
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        load_active_verified(&root),
        Err(ConstitutionLoadError::CorruptIndex)
    );

    // L3: strict Path::components() rejects ./, absolute, nested, and parent filenames.
    for bad in ["./1-synth.md", "sub/1-synth.md", "/etc/passwd", "../index.json", ""] {
        std::fs::write(
            root.join("index.json"),
            serde_json::json!({
                "active_seq": 1,
                "versions": [{
                    "seq": 1,
                    "sha256": sha,
                    "author_id": ADMIN_ID,
                    "created_at": 1000,
                    "summary": "bad",
                    "filename": bad
                }],
                "events": []
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            load_active_verified(&root),
            Err(ConstitutionLoadError::HashMismatch),
            "filename={bad}"
        );
    }

    // H1: prepend_to_first_system_if_absent prepends once and does not duplicate on Core hand-off.
    let verified = VerifiedConstitution {
        seq: 1,
        sha256: sha,
        content: "Rule 1".to_owned(),
    };
    let mut msgs = vec![
        chat_prepare::js::message("system", "Tier 2 rules".to_owned()),
        chat_prepare::js::message("user", "hi".to_owned()),
    ];
    prepend_to_first_system_if_absent(&mut msgs, &verified);
    let once = msgs[0].get("content").as_str().unwrap().to_owned();
    assert!(once.starts_with("Core Constitution (Tier 1, v1, sha256:"));
    assert!(once.ends_with("Tier 2 rules"));
    prepend_to_first_system_if_absent(&mut msgs, &verified);
    assert_eq!(msgs[0].get("content").as_str().unwrap(), once, "must not duplicate");
}

#[tokio::test]
async fn duplicate_if_match_headers_rejected_with_400() {
    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    let front = start_front(tmp.path()).await;

    let (st, _, b) = send_with_headers(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        &[("If-Match", "\"1\""), ("If-Match", "\"1\"")],
        Some(r#"{"content":"x"}"#),
    )
    .await;
    assert_eq!(st, 400, "{b}");
}

#[tokio::test]
async fn core_handoff_chat_turn_prepends_tier1_ahead_of_tier2_without_duplicating() {
    use chat_turn::js;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::{Request, Response};
    use js_json::{wtf16, JValue};

    const FIXTURE: &str = include_str!("../../../crates/chat-turn/tests/fixtures/node-turns.v1.json");
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases").clone() else {
        panic!("no cases");
    };
    let case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .expect("plain case")
        .clone();
    let JValue::Arr(raw) = case.get("handoff").get("raw").clone() else {
        panic!("no hand-off");
    };
    let mut lines: Vec<String> = raw
        .iter()
        .map(|l| {
            let sse = l.as_str().unwrap();
            let json = sse
                .strip_prefix("data: ")
                .and_then(|t| t.strip_suffix("\n\n"))
                .unwrap();
            format!("{json}\n")
        })
        .collect();
    let mut prepared = wtf16::parse(lines.pop().unwrap().trim_end()).unwrap();

    // Synthetic inference engine capturing the exact request body sent by chat_native::drive.
    let captured: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let cap_c = captured.clone();
    let engine_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_addr = engine_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = engine_listener.accept().await {
            let cap_c = cap_c.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let cap_c = cap_c.clone();
                    async move {
                        let path = req.uri().path().to_owned();
                        let bytes = req.into_body().collect().await.unwrap().to_bytes();
                        if path == "/models" || path == "/v1/models" {
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .header("content-type", "application/json")
                                    .body(Full::new(bytes::Bytes::from(
                                        r#"{"object":"list","data":[{"id":"qa-model","status":{"value":"loaded","args":[]}}]}"#,
                                    )))
                                    .unwrap(),
                            );
                        }
                        if path == "/props" {
                            return Ok(Response::builder()
                                .header("content-type", "application/json")
                                .body(Full::new(bytes::Bytes::from(
                                    r#"{"n_ctx":16384,"default_generation_settings":{"n_ctx":16384},"total_slots":2,"build_info":"qa-stub"}"#,
                                )))
                                .unwrap());
                        }
                        if path.ends_with("/chat/completions") {
                            let val: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                            cap_c.lock().unwrap().push(val);
                            let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                            return Ok(Response::builder()
                                .header("content-type", "text/event-stream")
                                .body(Full::new(bytes::Bytes::from(sse)))
                                .unwrap());
                        }
                        Ok(Response::builder()
                            .status(404)
                            .body(Full::new(bytes::Bytes::new()))
                            .unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    // Point the recorded Core prepared frame at our capturing engine, with Tier 2 system content
    // and NO Tier 1 header yet (simulating a deferred turn where Core omitted Tier 1).
    let eng_url = format!("http://{engine_addr}/v1/chat/completions");
    js::set(&mut prepared, "upstreamUrl", js::s(&eng_url));
    let mut prov = prepared.get("provider").clone();
    js::set(&mut prov, "localEngine", JValue::Bool(true));
    js::set(&mut prepared, "provider", prov);
    js::set(&mut prepared, "tools", JValue::Arr(Vec::new()));
    #[allow(clippy::cast_precision_loss)]
    js::set(&mut prepared, "startedAt", js::n(noevia_server::identity::now_ms() as f64));
    let mut chat = prepared.get("chat").clone();
    let mut title = chat.get("title").clone();
    js::set(&mut title, "enabled", JValue::Bool(false));
    js::set(&mut chat, "title", title);
    js::set(&mut prepared, "chat", chat);
    js::set(&mut prepared, "titleEnabled", JValue::Bool(false));
    js::set(
        &mut prepared,
        "messages",
        JValue::Arr(vec![
            chat_prepare::js::message("system", "Tier 2 personal note".to_owned()),
            chat_prepare::js::message("user", "hi".to_owned()),
        ]),
    );
    let mut core_lines = lines;
    core_lines.push(format!("{}\n", js::stringify(&prepared)));
    let core_ndjson = std::sync::Arc::new(core_lines.concat());

    // Synthetic Core upstream supporting /internal/chat/gate (204) and /internal/chat/turn hand-off.
    let core_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = core_listener.accept().await {
            let core_ndjson = core_ndjson.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let core_ndjson = core_ndjson.clone();
                    async move {
                        let method = req.method().as_str().to_owned();
                        let path = req.uri().path().to_owned();
                        if let Some(rest) = path.strip_prefix("/internal/inference-admission/lease/") {
                            if method == "PUT" {
                                let body = serde_json::json!({
                                    "lease": rest,
                                    "ttlMs": 30000,
                                    "headers": { "x-noevia-lease": "qalease1" }
                                })
                                .to_string();
                                return Ok::<_, std::convert::Infallible>(
                                    Response::builder()
                                        .status(201)
                                        .header("content-type", "application/json")
                                        .body(Full::new(bytes::Bytes::from(body)))
                                        .unwrap(),
                                );
                            }
                            return Ok(Response::builder()
                                .status(if rest.ends_with("/renew") { 200 } else { 204 })
                                .body(Full::new(bytes::Bytes::new()))
                                .unwrap());
                        }
                        if path == "/internal/chat/gate" {
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(204)
                                    .body(Full::new(bytes::Bytes::new()))
                                    .unwrap(),
                            );
                        }
                        if path == "/internal/chat/turn" {
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "application/x-ndjson")
                                .body(Full::new(bytes::Bytes::from(core_ndjson.as_str().to_owned())))
                                .unwrap());
                        }
                        if path == "/internal/chat/native/health" {
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(bytes::Bytes::from(
                                    r#"{"ok":true,"body":{"all_models_loaded":[{"model_name":"qa-model","loaded":true,"recipe_options":{"ctx_size":16384}}]}}"#,
                                )))
                                .unwrap());
                        }
                        if path == "/internal/chat/native/tools-allowed" {
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(bytes::Bytes::from(r#"{"allowed":true}"#)))
                                .unwrap());
                        }
                        if path == "/internal/chat/skills/scrub" {
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(bytes::Bytes::from(r#"{"changed":[],"removed":[]}"#)))
                                .unwrap());
                        }
                        if path == "/internal/chat/native/busy" {
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(bytes::Bytes::from(r#"{"busy":false}"#)))
                                .unwrap());
                        }
                        Ok(Response::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(Full::new(bytes::Bytes::from("{}")))
                            .unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    seed(tmp.path());
    server_projects::store::ensure_user_dir(tmp.path(), ADMIN_ID).unwrap();
    let _ = engine_admission::authority::global().node_session("qa-constitution-handoff", 1);
    let dir_s = tmp.path().to_string_lossy().to_string();
    let cfg = Config::from_lookup(|k| match k {
        "NOEVIA_LEGACY_UPSTREAM" => Some(format!("http://{core_addr}")),
        "UI_PORT" => Some("1".to_string()),
        "UI_DATA_DIR" => Some(dir_s.clone()),
        "NOEVIA_START_ID" => Some("0123456789abcdef0123456789abcdef".to_string()),
        "NOEVIA_PROJECT_STORE_TOKEN" => Some("0123456789abcdef0123456789abcdef".to_string()),
        "NOEVIA_CHAT_EXECUTOR" => Some("native".to_string()),
        "INFERENCE_BASE_URL" => Some(format!("http://{engine_addr}")),
        _ => None,
    })
    .unwrap();
    let app = App::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = serve(listener, app, Limits::default(), std::future::pending()).await;
    });

    // Save active Tier 1 constitution.
    let rule = "Rule 1: Always enforce Tier 1 on Core hand-off.";
    let (st, wb) = send(
        front,
        "PUT",
        "/api/admin/constitution",
        Some(COOKIE_ADMIN),
        None,
        Some(&serde_json::json!({"content": rule, "summary": "init", "expectedActiveSeq": null}).to_string()),
    )
    .await;
    assert_eq!(st, 200, "{wb}");
    let sha = json_of(&wb)["sha256"].as_str().unwrap().to_owned();

    // Send POST /api/chat with NOEVIA_RUST_CHAT_PREPARE=0 (default) -> Core hand-off -> chat_native::drive.
    let (st, resp_body) = send(
        front,
        "POST",
        "/api/chat",
        Some(COOKIE_ADMIN),
        None,
        Some(r#"{"message":"hi","history":[]}"#),
    )
    .await;
    assert_eq!(st, 200, "{resp_body}");

    let calls = captured.lock().unwrap();
    assert_eq!(calls.len(), 1, "engine should receive exactly one call: {resp_body}");
    let sys = calls[0]["messages"][0]["content"].as_str().unwrap();
    assert!(sys.starts_with(&format!("Core Constitution (Tier 1, v1, sha256:{sha}")), "{sys}");
    let i1 = sys.find(rule).unwrap();
    let i2 = sys.find("Tier 2 personal note").unwrap();
    assert!(i1 < i2, "Tier 1 must precede Tier 2 on Core hand-off: {sys}");
    assert_eq!(sys.matches("Core Constitution (Tier 1, v1,").count(), 1, "must not duplicate Tier 1");
}
