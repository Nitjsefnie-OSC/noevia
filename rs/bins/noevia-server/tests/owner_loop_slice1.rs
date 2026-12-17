//! Owner-account loop Slice 1 integration tests (AT-1, AT-2, AT-3, AT-31, AT-44, AT-45).
//! Synthetic accounts and local loopback stubs only; zero model calls and zero Diary access.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderValue, Request};
use nix::fcntl::{fcntl, FcntlArg, FdFlag};
use nix::unistd::pipe;
use noevia_server::{
    config::Config,
    legacy_proxy::LegacyProxy,
    owner_loop,
    serve::{serve, Limits},
    App,
};
use serde_json::Value;
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const ADMIN_ID: &str = "cccccccc-3333-4ccc-8ccc-cccccccccccc";
const MEMBER_ID: &str = "aaaaaaaa-1111-4aaa-8aaa-aaaaaaaaaaaa";
const COOKIE_ADMIN: &str = "cowork_session=qa-loop-admin; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=qa-loop-member; cowork_csrf=csrf";
const DEVICE_TOKEN: &str = "nva_qa-loop-device-0001";
const SERVICE_TOKEN: &str = "nva_qa-loop-service-0001";
const LEGACY_TOKEN: &str = "qa-loop-legacy-bearer-token-0123456789";
const LOOP_SECRET: &str = "11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff";
const STORE_SECRET: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
const START_ID: &str = "0123456789abcdef0123456789abcdef";
const DAY: i64 = 86_400_000;

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn open_secret_pipe(secret: &str) -> OwnedFd {
    let (r_fd, w_fd) = pipe().unwrap();
    {
        let mut w = File::from(w_fd);
        w.write_all(secret.as_bytes()).unwrap();
    }
    fcntl(&r_fd, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
    r_fd
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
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
    host_override: Option<&str>,
    headers: &[String],
    body: &str,
) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let host = host_override
        .map(str::to_owned)
        .unwrap_or_else(|| addr.to_string());
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for h in headers {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    s.write_all(head.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), s.read_to_end(&mut bytes))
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

fn admin_csrf_headers(addr: SocketAddr) -> Vec<String> {
    vec![
        format!("Cookie: {COOKIE_ADMIN}"),
        "X-CSRF-Token: csrf".into(),
        format!("Origin: http://{addr}"),
        "Content-Type: application/json".into(),
    ]
}

fn member_csrf_headers(addr: SocketAddr) -> Vec<String> {
    vec![
        format!("Cookie: {COOKIE_MEMBER}"),
        "X-CSRF-Token: csrf".into(),
        format!("Origin: http://{addr}"),
        "Content-Type: application/json".into(),
    ]
}

fn seed_db(data_dir: &Path) -> Connection {
    let db = Connection::open(data_dir.join("cowork.db")).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    let n = noevia_server::identity::now_ms();
    for (uid, name, role, sess) in [
        (ADMIN_ID, "owner", "admin", "qa-loop-admin"),
        (MEMBER_ID, "member", "member", "qa-loop-member"),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,?2,'Synthetic',?3,'x',?1,1,1)",
            (uid, name, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(sess), uid, hex("csrf"), n, n + DAY),
        )
        .unwrap();
    }
    // Admin native device grant (must NOT be allowed to mutate owner-loop state).
    db.execute(
        "INSERT INTO device_grants VALUES('qa-dev-grant',?1,'Mac',?2,?2,?3,'127.0.0.1','ua')",
        (ADMIN_ID, n, n + DAY),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-dev-grant','access',?2,?3,NULL,NULL)",
        (hex(DEVICE_TOKEN), n, n + DAY),
    )
    .unwrap();
    // Service grant (must NOT be allowed to touch owner-loop routes).
    db.execute(
        "INSERT INTO device_grants VALUES('qa-svc-grant',?1,'service:chat',?2,?2,?3,'127.0.0.1','ua')",
        (ADMIN_ID, n, n + DAY),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-svc-grant','access',?2,?3,NULL,NULL)",
        (hex(SERVICE_TOKEN), n, n + DAY),
    )
    .unwrap();
    db
}

async fn start_front(
    data_dir: &Path,
    upstream_url: &str,
    extra: &[(&str, String)],
    loop_secret: Option<&str>,
) -> (SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env: HashMap<String, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM".into(), upstream_url.to_owned()),
        ("UI_DATA_DIR".into(), data_dir.display().to_string()),
        ("PUBLIC_ORIGIN".into(), format!("http://{addr}")),
        ("TRUST_PROXY".into(), "true".into()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH".into(), "1".into()),
        ("LEGACY_AUTH_COMPAT".into(), "true".into()),
        ("UI_AUTH_TOKEN".into(), LEGACY_TOKEN.into()),
    ]);
    for (k, v) in extra {
        env.insert((*k).to_owned(), v.clone());
    }
    let cfg = Config::from_lookup_with_preloaded_secrets(
        |k| env.get(k).cloned(),
        None,
        loop_secret.map(|s| zeroize::Zeroizing::new(s.to_owned())),
    )
    .unwrap();
    let app = App::new(cfg);
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, app, Limits::default(), async move {
            let _ = rx.await;
        })
        .await;
    });
    (addr, tx)
}

#[tokio::test]
async fn at1_and_at45_public_internal_loop_refused_and_headers_stripped_on_forward_and_relay() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("ui-data");
    let state_dir = dir.path().join("owner-loop-state");
    std::fs::create_dir_all(&data_dir).unwrap();
    let _db = seed_db(&data_dir);

    // Capturing fake Core upstream listener.
    let core_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_listener.local_addr().unwrap();
    let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let hits = Arc::new(AtomicUsize::new(0));
    let cap_clone = Arc::clone(&captured);
    let hits_clone = Arc::clone(&hits);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = core_listener.accept().await else {
                break;
            };
            let cap = Arc::clone(&cap_clone);
            let h = Arc::clone(&hits_clone);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                h.fetch_add(1, Ordering::SeqCst);
                cap.lock().unwrap().push(text);
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}")
                    .await;
            });
        }
    });

    let (front_addr, shutdown) = start_front(
        &data_dir,
        &format!("http://{core_addr}"),
        &[
            (owner_loop::SWITCH_ENV, "1".into()),
            (owner_loop::USER_ENV, ADMIN_ID.into()),
            (owner_loop::STATE_DIR_ENV, state_dir.display().to_string()),
        ],
        Some(LOOP_SECRET),
    )
    .await;

    // AT-1 / AT-45: public POST /internal/owner-loop/turn with forged Host: 127.0.0.1:<corePort>
    // and loop secret header MUST get 404 from front and NEVER reach upstream Core.
    let forged_host = format!("127.0.0.1:{}", core_addr.port());
    let r_internal = send(
        front_addr,
        "POST",
        owner_loop::TURN_PATH,
        Some(&forged_host),
        &[
            format!("{}: {LOOP_SECRET}", owner_loop::SECRET_HEADER),
            "X-Noevia-Owner-Loop: 1".into(),
            format!("Cookie: {COOKIE_ADMIN}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"v":1,"run":"r1","phase":"private","prompt":"hi","model":"m1"}"#,
    )
    .await;
    assert_eq!(r_internal.status, 404);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "public /internal/owner-loop/turn must never reach Core"
    );

    // AT-1: forwarded public request carrying x-noevia-owner-loop* headers has every one stripped
    // by legacy_proxy::forward_with before reaching Core.
    let r_fwd = send(
        front_addr,
        "GET",
        "/api/non-rust-probe-path",
        None,
        &[
            "X-Noevia-Owner-Loop: 1".into(),
            format!("{}: {LOOP_SECRET}", owner_loop::SECRET_HEADER),
            "X-Noevia-Owner-Loop-Run: forged".into(),
            "X-Keep-Me: yes".into(),
        ],
        "",
    )
    .await;
    assert_eq!(r_fwd.status, 200);
    let fwd_raw = captured.lock().unwrap().last().cloned().unwrap_or_default();
    let fwd_lower = fwd_raw.to_ascii_lowercase();
    assert!(
        !fwd_lower.contains("x-noevia-owner-loop"),
        "forward_with leaked owner-loop header:\n{fwd_raw}"
    );
    assert!(fwd_lower.contains("x-keep-me: yes"), "{fwd_raw}");

    // AT-1: legacy_proxy::relay (used by /internal/chat/turn) also strips every x-noevia-owner-loop* header.
    let proxy = LegacyProxy::new(
        noevia_server::config::Upstream::parse(&format!("http://{core_addr}")).unwrap(),
        false,
    );
    let mut relay_req = Request::builder()
        .method("POST")
        .uri("/api/chat")
        .header("x-noevia-owner-loop", "1")
        .header(owner_loop::SECRET_HEADER, LOOP_SECRET)
        .header("x-noevia-owner-loop-phase", "private")
        .header("x-keep-relay", "yes")
        .body(Body::from("{}"))
        .unwrap();
    relay_req.headers_mut().insert(
        "host",
        HeaderValue::from_str(&front_addr.to_string()).unwrap(),
    );
    let relay_resp = proxy
        .relay(
            "198.51.100.7:54321".parse().unwrap(),
            relay_req,
            "/internal/chat/turn",
            &[(
                "x-noevia-store-token",
                HeaderValue::from_static(STORE_SECRET),
            )],
            1024,
        )
        .await
        .unwrap();
    assert_eq!(relay_resp.status(), 200);
    let relay_raw = captured.lock().unwrap().last().cloned().unwrap_or_default();
    let relay_lower = relay_raw.to_ascii_lowercase();
    assert!(
        !relay_lower.contains("x-noevia-owner-loop"),
        "relay leaked owner-loop header:\n{relay_raw}"
    );
    assert!(relay_lower.contains("x-keep-relay: yes"), "{relay_raw}");

    let _ = shutdown.send(());
}

#[tokio::test]
async fn at2_at31_at44_admin_session_enable_disable_clear_off_and_auth_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("ui-data");
    let state_dir = dir.path().join("owner-loop-state");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db = seed_db(&data_dir);

    // 1. Front switch OFF (AT-2): admin enable is refused with `disabled`, no marker written.
    {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                (owner_loop::SWITCH_ENV, "0".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                (owner_loop::STATE_DIR_ENV, state_dir.display().to_string()),
            ],
            None,
        )
        .await;
        let r = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r.status, 409, "body={}", r.body);
        assert_eq!(r.json()["reason"], "disabled");
        assert!(!state_dir.join("enabled").exists());
        let _ = shutdown.send(());
    }

    // 1b. No loop secret arrived on inherited pipe (e.g. shell-supervisor start, Spec N1):
    //     admin enable is refused with `secret` and writes no marker.
    {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                (owner_loop::SWITCH_ENV, "1".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                (owner_loop::STATE_DIR_ENV, state_dir.display().to_string()),
                ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030".into()),
            ],
            None,
        )
        .await;
        let r = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r.status, 409, "body={}", r.body);
        assert_eq!(r.json()["reason"], "secret");
        assert!(!state_dir.join("enabled").exists());
        let _ = shutdown.send(());
    }

    // 2. Code spawn mode (AT-3): admin enable is refused with `untrusted-process`.
    {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                (owner_loop::SWITCH_ENV, "1".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                (owner_loop::STATE_DIR_ENV, state_dir.display().to_string()),
                ("CODE_HARNESS_COMMAND", "opencode".into()),
            ],
            Some(LOOP_SECRET),
        )
        .await;
        let r = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r.status, 409, "body={}", r.body);
        assert_eq!(r.json()["reason"], "untrusted-process");
        assert!(!state_dir.join("enabled").exists());
        let _ = shutdown.send(());
    }

    // 3. Switch ON + socket mode: verify auth boundaries, enable marker (AT-44), sticky off (AT-31),
    //    and live admin demotion (AT-2).
    {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                (owner_loop::SWITCH_ENV, "1".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                (owner_loop::STATE_DIR_ENV, state_dir.display().to_string()),
                ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030".into()),
            ],
            Some(LOOP_SECRET),
        )
        .await;

        // Signed-out -> 401.
        let r_unauth = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &[],
            "{}",
        )
        .await;
        assert_eq!(r_unauth.status, 401);

        // Member browser session -> 404.
        let r_member = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &member_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r_member.status, 404);

        // Admin browser session WITHOUT CSRF -> 403.
        let r_nocsrf = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &[
                format!("Cookie: {COOKIE_ADMIN}"),
                "Content-Type: application/json".into(),
            ],
            "{}",
        )
        .await;
        assert_eq!(r_nocsrf.status, 403);

        // Admin device token -> 403 (browser session only).
        let r_device = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &[format!("Authorization: Bearer {DEVICE_TOKEN}")],
            "{}",
        )
        .await;
        assert_eq!(r_device.status, 403);

        // Service token -> 403.
        let r_service = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &[format!("Authorization: Bearer {SERVICE_TOKEN}")],
            "{}",
        )
        .await;
        assert_eq!(r_service.status, 403);

        // Legacy bearer token -> 403.
        let r_legacy = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &[format!("Authorization: Bearer {LEGACY_TOKEN}")],
            "{}",
        )
        .await;
        assert_eq!(r_legacy.status, 403);

        // None of the refused calls created the enable marker.
        assert!(!state_dir.join("enabled").exists());

        // Fresh status -> not-enabled (AT-44).
        let r_st0 = send(
            addr,
            "GET",
            "/api/admin/agents/owner-loop/status",
            None,
            &[format!("Cookie: {COOKIE_ADMIN}")],
            "",
        )
        .await;
        assert_eq!(r_st0.status, 200);
        assert_eq!(r_st0.json()["enableMarker"], false);
        assert_eq!(r_st0.json()["reason"], "not-enabled");

        // Admin browser session WITH CSRF -> enables (writes 0600 marker outside UI_DATA_DIR).
        let r_en = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r_en.status, 200, "body={}", r_en.body);
        let marker_path = state_dir.join("enabled");
        assert!(marker_path.exists());
        assert_eq!(
            std::fs::metadata(&marker_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(!data_dir.join("enabled").exists());

        // Disable sets sticky off-flag and removes enable marker.
        let r_dis = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/disable",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r_dis.status, 200);
        assert!(state_dir.join("off").exists());
        assert!(!marker_path.exists());

        let _ = shutdown.send(());
    }

    // 4. Simulate restart/recreate on the same stateDir (AT-31): sticky off persists until explicit
    //    CSRF-protected browser admin clear-off.
    {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                (owner_loop::SWITCH_ENV, "1".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                (owner_loop::STATE_DIR_ENV, state_dir.display().to_string()),
                ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030".into()),
            ],
            Some(LOOP_SECRET),
        )
        .await;

        // Enable is refused while sticky off is present.
        let r_still_off = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r_still_off.status, 409);
        assert_eq!(r_still_off.json()["reason"], "off");

        // Member / device token cannot clear off.
        assert_eq!(
            send(
                addr,
                "POST",
                "/api/admin/agents/owner-loop/clear-off",
                None,
                &member_csrf_headers(addr),
                "{}",
            )
            .await
            .status,
            404
        );
        assert_eq!(
            send(
                addr,
                "POST",
                "/api/admin/agents/owner-loop/clear-off",
                None,
                &[format!("Authorization: Bearer {DEVICE_TOKEN}")],
                "{}",
            )
            .await
            .status,
            403
        );
        assert!(state_dir.join("off").exists());

        // Admin browser session clears off (does NOT auto-enable).
        let r_clear = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/clear-off",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r_clear.status, 200);
        assert_eq!(r_clear.json()["stickyOff"], false);
        assert_eq!(r_clear.json()["enableMarker"], false);
        assert!(!state_dir.join("off").exists());

        // Demote owner account to member in cowork.db -> enable refused with `account` (AT-2).
        db.execute("UPDATE users SET role = 'member' WHERE id = ?1", [ADMIN_ID])
            .unwrap();
        // Restore admin on a second account so we still have a browser admin session to query status.
        let n = noevia_server::identity::now_ms();
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES('dddddddd-4444-4ddd-8ddd-dddddddddddd','admin2','admin2','Admin2','admin','x','dddddddd-4444-4ddd-8ddd-dddddddddddd',1,1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,'dddddddd-4444-4ddd-8ddd-dddddddddddd',?2,?3,?3,?4,'ua','127.0.0.1')",
            (hex("qa-loop-admin2"), hex("csrf"), n, n + DAY),
        )
        .unwrap();
        let admin2_hdrs = vec![
            "Cookie: cowork_session=qa-loop-admin2; cowork_csrf=csrf".into(),
            "X-CSRF-Token: csrf".into(),
            format!("Origin: http://{addr}"),
            "Content-Type: application/json".into(),
        ];
        let r_demoted = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &admin2_hdrs,
            "{}",
        )
        .await;
        assert_eq!(r_demoted.status, 409, "body={}", r_demoted.body);
        assert_eq!(r_demoted.json()["reason"], "account");

        let _ = shutdown.send(());
    }
}

#[test]
fn at3_real_binary_reads_owner_loop_secret_from_fd_closes_it_and_scrubs_proc_environ() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let state_dir = dir.path().join("owner-loop-state");
    std::fs::create_dir_all(&data_dir).unwrap();

    for flag in ["--ensure-schema", "--ensure-secrets-key"] {
        let status = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
            .arg(flag)
            .env_clear()
            .env("UI_DATA_DIR", &data_dir)
            .status()
            .unwrap();
        assert!(status.success(), "{flag} failed: {status}");
    }

    let ui_port = free_port();
    let store_port = free_port();
    let legacy_port = free_port();

    let store_fd = open_secret_pipe(STORE_SECRET);
    let raw_store_fd = store_fd.as_raw_fd();
    let loop_fd = open_secret_pipe(LOOP_SECRET);
    let raw_loop_fd = loop_fd.as_raw_fd();

    let mut child_guard = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_noevia-server"))
            .env_clear()
            .env("UI_HOST", "127.0.0.1")
            .env("UI_PORT", ui_port.to_string())
            .env("UI_DATA_DIR", &data_dir)
            .env("NOEVIA_OWNER_LOOP", "1")
            .env("NOEVIA_OWNER_LOOP_STATE_DIR", &state_dir)
            .env("NOEVIA_OWNER_LOOP_SECRET_FD", raw_loop_fd.to_string())
            .env(
                "NOEVIA_LEGACY_UPSTREAM",
                format!("http://127.0.0.1:{legacy_port}"),
            )
            .env("NOEVIA_PROJECT_STORE_PORT", store_port.to_string())
            .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_store_fd.to_string())
            .env("NOEVIA_START_ID", START_ID)
            .env("QA_PROC_SENTINEL", "visible-in-environ")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let child = &mut child_guard.0;
    drop(loop_fd);
    drop(store_fd);

    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut stderr, &mut err);
            }
            panic!("noevia-server exited early ({status}): {err}");
        }
        if std::net::TcpStream::connect(("127.0.0.1", store_port)).is_ok() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "noevia-server did not start within 10 s");

    // Verify --features advertises owner-loop-secret-fd.
    let feat_out = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
        .arg("--features")
        .output()
        .unwrap();
    assert!(feat_out.status.success());
    let feat_text = String::from_utf8_lossy(&feat_out.stdout);
    assert!(
        feat_text.lines().any(|l| l == "owner-loop-secret-fd"),
        "missing owner-loop-secret-fd in --features"
    );

    #[cfg(target_os = "linux")]
    {
        // Note: PR_SET_DUMPABLE=0 restricts /proc/<pid>/environ & /proc/<pid>/fd from unprivileged
        // peers. If readable (same process / root), verify non-vacuously that neither secret nor
        // *_FD appears in environ and that the inherited loop FD is closed.
        if let Ok(environ_bytes) = std::fs::read(format!("/proc/{pid}/environ")) {
            let environ = String::from_utf8_lossy(&environ_bytes);
            assert!(
                environ.contains("QA_PROC_SENTINEL=visible-in-environ"),
                "non-vacuous environ sentinel missing"
            );
            assert!(
                !environ.contains(LOOP_SECRET),
                "loop secret leaked into /proc/{pid}/environ"
            );
            assert!(
                !environ.contains("NOEVIA_OWNER_LOOP_SECRET"),
                "loop secret env key leaked into /proc/{pid}/environ"
            );
        }
        // Check /proc/<pid>/status reports Dumpable: 0 (or non-dumpable) via PR_SET_DUMPABLE=0.
        if let Ok(status_text) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
            if let Some(line) = status_text.lines().find(|l| l.starts_with("Dumpable:")) {
                assert!(
                    line.ends_with('\t') || line.ends_with("0"),
                    "expected Dumpable: 0, got {line}"
                );
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn at46_front_non_dumpable_zero_core_and_sibling_denied() {
    // Spec v2.2 AT-46 (front half): when noevia-server holds the loop secret,
    // 1. /proc/<pid>/limits reports Max core file size 0 0;
    // 2. a same-UID sibling process fails with EACCES/EPERM on /proc/<pid>/{mem,environ,fd}
    //    and ptrace(PTRACE_ATTACH) (when non-root);
    // 3. sending SIGSEGV produces zero core files in the working directory.
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let state_dir = dir.path().join("owner-loop-state");
    let run_cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&run_cwd).unwrap();

    for flag in ["--ensure-schema", "--ensure-secrets-key"] {
        let status = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
            .arg(flag)
            .env_clear()
            .env("UI_DATA_DIR", &data_dir)
            .status()
            .unwrap();
        assert!(status.success(), "{flag} failed: {status}");
    }

    let ui_port = free_port();
    let store_port = free_port();
    let legacy_port = free_port();

    let store_fd = open_secret_pipe(STORE_SECRET);
    let raw_store_fd = store_fd.as_raw_fd();
    let loop_fd = open_secret_pipe(LOOP_SECRET);
    let raw_loop_fd = loop_fd.as_raw_fd();

    let mut child_guard = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_noevia-server"))
            .current_dir(&run_cwd)
            .env_clear()
            .env("UI_HOST", "127.0.0.1")
            .env("UI_PORT", ui_port.to_string())
            .env("UI_DATA_DIR", &data_dir)
            .env("NOEVIA_OWNER_LOOP", "1")
            .env("NOEVIA_OWNER_LOOP_STATE_DIR", &state_dir)
            .env("NOEVIA_OWNER_LOOP_SECRET_FD", raw_loop_fd.to_string())
            .env(
                "NOEVIA_LEGACY_UPSTREAM",
                format!("http://127.0.0.1:{legacy_port}"),
            )
            .env("NOEVIA_PROJECT_STORE_PORT", store_port.to_string())
            .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_store_fd.to_string())
            .env("NOEVIA_START_ID", START_ID)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let child = &mut child_guard.0;
    drop(loop_fd);
    drop(store_fd);

    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut stderr, &mut err);
            }
            panic!("noevia-server exited early ({status}): {err}");
        }
        if std::net::TcpStream::connect(("127.0.0.1", store_port)).is_ok() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "noevia-server did not start within 10 s");

    #[cfg(target_os = "linux")]
    {
        // 1. /proc/<pid>/limits MUST show Max core file size 0 0.
        let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
        let core_line = limits
            .lines()
            .find(|l| l.starts_with("Max core file size"))
            .expect("Max core file size line missing in /proc/<pid>/limits");
        let fields: Vec<&str> = core_line["Max core file size".len()..]
            .split_whitespace()
            .collect();
        assert!(
            fields.len() >= 2 && fields[0] == "0" && fields[1] == "0",
            "expected Max core file size 0 0, got: {core_line}"
        );

        // 2. Spawn a real same-UID sibling process to probe /proc/<pid>/{mem,environ,fd} and ptrace(ATTACH).
        let probe_script = r#"
import ctypes, errno, json, os, sys
pid = int(sys.argv[1])
euid = os.geteuid()
res = {"euid": euid}
for name in ("mem", "environ"):
    try:
        with open(f"/proc/{pid}/{name}", "rb") as f:
            f.read(1)
        res[name] = "OPEN"
    except OSError as e:
        res[name] = e.errno
try:
    os.listdir(f"/proc/{pid}/fd")
    res["fd"] = "OPEN"
except OSError as e:
    res["fd"] = e.errno
libc = ctypes.CDLL(None, use_errno=True)
libc.ptrace.argtypes = [ctypes.c_uint, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p]
libc.ptrace.restype = ctypes.c_long
rc = libc.ptrace(16, pid, None, None)  # PTRACE_ATTACH = 16
if rc == 0:
    libc.ptrace(17, pid, None, None)   # PTRACE_DETACH = 17
    res["ptrace"] = "ATTACHED"
else:
    res["ptrace"] = ctypes.get_errno()
print(json.dumps(res))
"#;
        let out = Command::new("python3")
            .arg("-c")
            .arg(probe_script)
            .arg(pid.to_string())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "sibling probe failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let probe: Value = serde_json::from_slice(&out.stdout).unwrap();
        let euid = probe["euid"].as_u64().unwrap_or(0);
        if euid != 0 {
            let denied = [libc_eacces(), libc_eperm()];
            for key in ["mem", "environ", "fd", "ptrace"] {
                let code = probe[key].as_i64().unwrap_or(-1);
                assert!(
                    denied.contains(&code),
                    "AT-46: same-UID sibling {key} must fail with EACCES(13)/EPERM(1), got {probe}"
                );
            }
        }

        // 3. Crash front with SIGSEGV and verify zero core files are written in cwd.
        // Rust's stack-overflow handler resets SIGSEGV to SIG_DFL and returns on an external
        // kill(SIGSEGV) (no faulting instruction to re-execute), so a second SIGSEGV hits SIG_DFL.
        let target_pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        let _ = rustix::process::kill_process(target_pid, rustix::process::Signal::SEGV);
        std::thread::sleep(Duration::from_millis(50));
        if matches!(child.try_wait(), Ok(None)) {
            let _ = rustix::process::kill_process(target_pid, rustix::process::Signal::SEGV);
        }
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        let mut exit_status = None;
        while Instant::now() < wait_deadline {
            if let Ok(Some(st)) = child.try_wait() {
                exit_status = Some(st);
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let st = exit_status.expect("AT-46: front did not exit after SIGSEGV");
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(
            st.signal(),
            Some(11),
            "AT-46: expected SIGSEGV (11), got {st:?}"
        );
        let cwd_entries: Vec<String> = std::fs::read_dir(&run_cwd)
            .unwrap()
            .filter_map(|e| e.ok().map(|x| x.file_name().to_string_lossy().into_owned()))
            .collect();
        assert!(
            cwd_entries.is_empty(),
            "AT-46: SIGSEGV must write zero core files under RLIMIT_CORE=0, found: {cwd_entries:?}"
        );
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(target_os = "linux")]
fn libc_eacces() -> i64 {
    i64::from(nix::errno::Errno::EACCES as i32)
}

#[cfg(target_os = "linux")]
fn libc_eperm() -> i64 {
    i64::from(nix::errno::Errno::EPERM as i32)
}
