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
        // Slice 3a: the loop refuses to enable without the backup window's zone (an `extra` can override).
        ("NOEVIA_BACKUP_WINDOW_TZ".into(), "America/New_York".into()),
    ]);
    for (k, v) in extra {
        env.insert((*k).to_owned(), v.clone());
    }
    let cfg = Config::from_lookup_with_preloaded_secrets(
        |k| env.get(k).cloned(),
        None,
        loop_secret.map(|s| Arc::new(owner_loop::parse_signing_key_hex(s).unwrap())),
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
            format!("{}: {LOOP_SECRET}", owner_loop::CAP_HEADER),
            "X-Noevia-Owner-Loop: 1".into(),
            format!("Cookie: {COOKIE_ADMIN}"),
            "Content-Type: application/json".into(),
        ],
        r#"{"v":1,"run":"r1","phase":"private","prompt":"hi","model":"m1"}"#,
    )
    .await;
    assert_eq!(r_internal.status, 404);
    // F7: path variants (trailing slash, dot-segments, double-slash, percent-encoded) are all
    // refused 404 at the public listener and never reach upstream Core.
    for variant in [
        "/internal/owner-loop/turn/",
        "/internal/owner-loop/../owner-loop/turn",
        "//internal/owner-loop/turn",
        "/internal/%6Fwner-loop/turn",
        "/internal%2Fowner-loop/turn",
        "/internal/owner-loop/%74urn",
    ] {
        let r_var = send(
            front_addr,
            "POST",
            variant,
            Some(&forged_host),
            &[
                format!("{}: {LOOP_SECRET}", owner_loop::CAP_HEADER),
                "X-Noevia-Owner-Loop: 1".into(),
            ],
            r#"{"v":1,"run":"r1","phase":"private","prompt":"hi","model":"m1"}"#,
        )
        .await;
        assert_eq!(r_var.status, 404, "variant {variant} must be 404");
    }
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "public /internal/owner-loop/turn and variants must never reach Core"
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
            format!("{}: {LOOP_SECRET}", owner_loop::CAP_HEADER),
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
        .header(owner_loop::CAP_HEADER, LOOP_SECRET)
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

    // 1a. F1: NOEVIA_OWNER_LOOP=1 with NOEVIA_OWNER_LOOP_STATE_DIR unset has NO default -> `config`.
    {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                (owner_loop::SWITCH_ENV, "1".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030".into()),
            ],
            Some(LOOP_SECRET),
        )
        .await;
        let r_st = send(
            addr,
            "GET",
            "/api/admin/agents/owner-loop/status",
            None,
            &[format!("Cookie: {COOKIE_ADMIN}")],
            "",
        )
        .await;
        assert_eq!(r_st.status, 200);
        assert_eq!(r_st.json()["stateDirConfigured"], false);
        assert_eq!(r_st.json()["reason"], "config");

        let r_en = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r_en.status, 409, "body={}", r_en.body);
        assert_eq!(r_en.json()["reason"], "config");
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
        // F6: unified JSON off-file format shared with Core.
        let off_json: Value =
            serde_json::from_str(&std::fs::read_to_string(state_dir.join("off")).unwrap()).unwrap();
        assert_eq!(off_json["v"], 1);
        assert_eq!(off_json["reason"], "off");
        assert!(off_json["at"].is_i64());

        let _ = shutdown.send(());
    }

    // 4. Simulate restart on the same volume path (AT-31; real container recreate = L0 deploy check): sticky off persists until explicit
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

        // F6: arbitrary free text written to `off` maps to closed enum "off" on /status (never echoed).
        std::fs::write(state_dir.join("off"), "free text do not echo\n").unwrap();
        let r_free = send(
            addr,
            "GET",
            "/api/admin/agents/owner-loop/status",
            None,
            &[format!("Cookie: {COOKIE_ADMIN}")],
            "",
        )
        .await;
        assert_eq!(r_free.status, 200);
        assert_eq!(r_free.json()["stickyOff"], true);
        assert_eq!(r_free.json()["stickyOffReason"], "off");

        // F6: Core-written JSON `{"v":1,"reason":"account","at":...}` maps to enum "account".
        std::fs::write(
            state_dir.join("off"),
            r#"{"v":1,"reason":"account","at":1700000000000}"#,
        )
        .unwrap();
        let r_core_off = send(
            addr,
            "GET",
            "/api/admin/agents/owner-loop/status",
            None,
            &[format!("Cookie: {COOKIE_ADMIN}")],
            "",
        )
        .await;
        assert_eq!(r_core_off.status, 200);
        assert_eq!(r_core_off.json()["stickyOffReason"], "account");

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

#[tokio::test]
async fn f3_admin_stop_writes_off_only_when_loop_switch_on() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("ui-data");
    let state_dir_off = dir.path().join("state-when-loop-off");
    let state_dir_on = dir.path().join("state-when-loop-on");
    std::fs::create_dir_all(&data_dir).unwrap();
    let _db = seed_db(&data_dir);

    // 1. Default-off (NOEVIA_OWNER_LOOP=0): POST /api/admin/agents/stop succeeds with unchanged
    //    response and MUST NOT create state_dir or write `off`.
    {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                ("NOEVIA_AGENTS_FEED", "1".into()),
                (owner_loop::SWITCH_ENV, "0".into()),
                (
                    owner_loop::STATE_DIR_ENV,
                    state_dir_off.display().to_string(),
                ),
            ],
            None,
        )
        .await;
        let r = send(
            addr,
            "POST",
            "/api/admin/agents/stop",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r.status, 200, "body={}", r.body);
        assert_eq!(r.json()["ok"], true);
        assert_eq!(r.json()["cancelled"], 0);
        assert!(
            !state_dir_off.exists(),
            "admin stop with NOEVIA_OWNER_LOOP=0 must not create state dir"
        );
        let _ = shutdown.send(());
    }

    // 2. With NOEVIA_OWNER_LOOP=1: POST /api/admin/agents/stop keeps identical response AND sets
    //    sticky `off` in unified JSON format, blocking subsequent POST .../owner-loop/enable.
    {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                ("NOEVIA_AGENTS_FEED", "1".into()),
                (owner_loop::SWITCH_ENV, "1".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                (
                    owner_loop::STATE_DIR_ENV,
                    state_dir_on.display().to_string(),
                ),
                ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030".into()),
            ],
            Some(LOOP_SECRET),
        )
        .await;
        let r_stop = send(
            addr,
            "POST",
            "/api/admin/agents/stop",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r_stop.status, 200, "body={}", r_stop.body);
        assert_eq!(r_stop.json()["ok"], true);
        assert_eq!(r_stop.json()["cancelled"], 0);
        let off_path = state_dir_on.join("off");
        assert!(
            off_path.exists(),
            "admin stop with NOEVIA_OWNER_LOOP=1 must write off"
        );
        let off_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&off_path).unwrap()).unwrap();
        assert_eq!(off_json["v"], 1);
        assert_eq!(off_json["reason"], "off");

        let r_en = send(
            addr,
            "POST",
            "/api/admin/agents/owner-loop/enable",
            None,
            &admin_csrf_headers(addr),
            "{}",
        )
        .await;
        assert_eq!(r_en.status, 409);
        assert_eq!(r_en.json()["reason"], "off");

        // F1 / AT-31: wiping the state volume leaves the loop refused as `not-enabled` (never armed).
        std::fs::remove_dir_all(&state_dir_on).unwrap();
        std::fs::create_dir_all(&state_dir_on).unwrap();
        let r_wiped = send(
            addr,
            "GET",
            "/api/admin/agents/owner-loop/status",
            None,
            &[format!("Cookie: {COOKIE_ADMIN}")],
            "",
        )
        .await;
        assert_eq!(r_wiped.status, 200);
        assert_eq!(r_wiped.json()["enableMarker"], false);
        assert_eq!(r_wiped.json()["ready"], false);
        assert_eq!(r_wiped.json()["reason"], "not-enabled");

        let _ = shutdown.send(());
    }
}

#[cfg(target_os = "linux")]
fn proc_status_field(pid: &str, field: &str) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix(field))
        .map(|v| v.trim().to_owned())
}

#[test]
fn at3_real_binary_reads_owner_loop_secret_from_fd_closes_it_and_scrubs_proc_environ() {
    // Part 1 (F2): non-vacuous proof from INSIDE the real hardened binary that both inherited FDs
    // are closed (`EBADF`/absent from /proc/self/fd), env keys removed, RLIMIT_CORE=0/0, and
    // PR_GET_DUMPABLE=0 — works identically in every CI profile (non-root, Docker root, bare root).
    {
        let store_fd = open_secret_pipe(STORE_SECRET);
        let raw_store_fd = store_fd.as_raw_fd();
        let loop_fd = open_secret_pipe(LOOP_SECRET);
        let raw_loop_fd = loop_fd.as_raw_fd();

        let out = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
            .arg("--check-secret-handoff")
            .env_clear()
            .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_store_fd.to_string())
            .env("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", raw_loop_fd.to_string())
            .output()
            .unwrap();
        drop(loop_fd);
        drop(store_fd);

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "check failed: stdout={stdout} stderr={stderr}"
        );
        assert!(stdout.contains("rlimit_core=0/0\n"), "{stdout}");
        #[cfg(target_os = "linux")]
        assert!(stdout.contains("dumpable=0\n"), "{stdout}");
        assert!(stdout.contains("store_loaded=1\n"), "{stdout}");
        assert!(stdout.contains("store_fd_closed=1\n"), "{stdout}");
        assert!(stdout.contains("store_env_scrubbed=1\n"), "{stdout}");
        assert!(stdout.contains("loop_loaded=1\n"), "{stdout}");
        assert!(stdout.contains("loop_fd_closed=1\n"), "{stdout}");
        assert!(stdout.contains("loop_env_scrubbed=1\n"), "{stdout}");
        assert!(!stdout.contains(LOOP_SECRET) && !stderr.contains(LOOP_SECRET));
        assert!(!stdout.contains(STORE_SECRET) && !stderr.contains(STORE_SECRET));
    }

    // Part 1b (B1): setting NOEVIA_OWNER_LOOP_SECRET or NOEVIA_OWNER_LOOP_SECRET_FILE refuses
    // (loop_loaded=0), closes the inherited FD, scrubs env, and logs ONLY reason=secret.
    for (bad_k, bad_v) in [
        ("NOEVIA_OWNER_LOOP_SIGNING_KEY", LOOP_SECRET),
        (
            "NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE",
            "/tmp/forbidden-loop-signing-file",
        ),
        ("NOEVIA_OWNER_LOOP_VERIFY_KEY", LOOP_SECRET),
        ("NOEVIA_OWNER_LOOP_SECRET", LOOP_SECRET),
        (
            "NOEVIA_OWNER_LOOP_SECRET_FILE",
            "/tmp/forbidden-loop-secret-file",
        ),
    ] {
        let store_fd = open_secret_pipe(STORE_SECRET);
        let raw_store_fd = store_fd.as_raw_fd();
        let loop_fd = open_secret_pipe(LOOP_SECRET);
        let raw_loop_fd = loop_fd.as_raw_fd();

        let out = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
            .arg("--check-secret-handoff")
            .env_clear()
            .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_store_fd.to_string())
            .env("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", raw_loop_fd.to_string())
            .env(bad_k, bad_v)
            .output()
            .unwrap();
        drop(loop_fd);
        drop(store_fd);

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "B1 check failed for {bad_k}: {stderr}"
        );
        assert!(
            stdout.contains(
                "loop_loaded=0
"
            ),
            "B1 {bad_k}: {stdout}"
        );
        assert!(
            stdout.contains(
                "loop_fd_closed=1
"
            ),
            "B1 {bad_k}: {stdout}"
        );
        assert!(
            stdout.contains(
                "loop_env_scrubbed=1
"
            ),
            "B1 {bad_k}: {stdout}"
        );
        assert!(
            stderr.contains("reason=secret"),
            "B1 {bad_k} stderr: {stderr}"
        );
        assert!(
            !stderr.contains(bad_v) && !stdout.contains(bad_v),
            "B1 {bad_k} leaked value"
        );
    }

    // Part 1c (Spec v2.5 C5): non-pipe loop secret FDs (regular file, Unix socket, char device/tty)
    // MUST be refused by the real binary with loop_loaded=0, loop_fd_closed=1, loop_env_scrubbed=1,
    // and stderr containing reason=secret without leaking secret bytes.
    {
        use std::os::unix::net::UnixStream;
        let c5_dir = tempfile::tempdir().unwrap();
        let reg_path = c5_dir.path().join("reg-loop-secret");
        std::fs::write(&reg_path, LOOP_SECRET).unwrap();

        let reg_fd: OwnedFd = File::open(&reg_path).unwrap().into();
        fcntl(&reg_fd, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();

        let (s1, mut s2) = UnixStream::pair().unwrap();
        s2.write_all(LOOP_SECRET.as_bytes()).unwrap();
        drop(s2);
        let sock_fd: OwnedFd = s1.into();
        fcntl(&sock_fd, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();

        let null_fd: OwnedFd = File::open("/dev/null").unwrap().into();
        fcntl(&null_fd, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();

        for (kind, bad_fd) in [
            ("regular_file", reg_fd),
            ("unix_socket", sock_fd),
            ("char_device_tty", null_fd),
        ] {
            let store_fd = open_secret_pipe(STORE_SECRET);
            let raw_store_fd = store_fd.as_raw_fd();
            let raw_bad_fd = bad_fd.as_raw_fd();

            let out = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
                .arg("--check-secret-handoff")
                .env_clear()
                .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_store_fd.to_string())
                .env("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", raw_bad_fd.to_string())
                .output()
                .unwrap();
            drop(bad_fd);
            drop(store_fd);

            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "C5 {kind} check failed: {stderr}");
            assert!(stdout.contains("loop_loaded=0\n"), "C5 {kind}: {stdout}");
            assert!(stdout.contains("loop_fd_closed=1\n"), "C5 {kind}: {stdout}");
            assert!(
                stdout.contains("loop_env_scrubbed=1\n"),
                "C5 {kind}: {stdout}"
            );
            assert!(
                stderr.contains("reason=secret"),
                "C5 {kind} stderr: {stderr}"
            );
            assert!(
                !stdout.contains(LOOP_SECRET) && !stderr.contains(LOOP_SECRET),
                "C5 {kind} leaked loop secret"
            );
        }
    }

    // Part 2: full live server boot + --features + non-vacuous /proc verification.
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
            .env("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", raw_loop_fd.to_string())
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

    let feat_out = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
        .arg("--features")
        .output()
        .unwrap();
    assert!(feat_out.status.success());
    let feat_text = String::from_utf8_lossy(&feat_out.stdout);
    assert!(
        feat_text.lines().any(|l| l == "owner-loop-cap-ed25519-v1"),
        "missing owner-loop-cap-ed25519-v1 in --features"
    );

    #[cfg(target_os = "linux")]
    {
        let cap_eff = proc_status_field("self", "CapEff:").unwrap_or_else(|| "unknown".into());
        // Note: PR_GET_DUMPABLE=0 is proven in Part 1 via --check-secret-handoff (`dumpable=0`)
        // and below via PermissionDenied on /proc/<pid>/environ (Linux /proc/<pid>/status has no
        // Dumpable: line).
        // Non-vacuous /proc/<pid>/environ assertion (F2):
        // - If readable (e.g. root with CAP_SYS_PTRACE), sentinel MUST be present and the secret
        //   VALUE MUST NOT appear (key NOEVIA_OWNER_LOOP_SECRET_FD=<n> is expected in startup env).
        // - If unreadable, error MUST be PermissionDenied (proving PR_SET_DUMPABLE=0 blocked read).
        match std::fs::read(format!("/proc/{pid}/environ")) {
            Ok(environ_bytes) => {
                let environ = String::from_utf8_lossy(&environ_bytes);
                assert!(
                    environ.contains("QA_PROC_SENTINEL=visible-in-environ"),
                    "non-vacuous environ sentinel missing (CapEff={cap_eff})"
                );
                assert!(
                    !environ.contains(LOOP_SECRET),
                    "loop secret VALUE leaked into /proc/{pid}/environ"
                );
                assert!(
                    !environ.contains(STORE_SECRET),
                    "store secret VALUE leaked into /proc/{pid}/environ"
                );
            }
            Err(e) => {
                assert_eq!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied,
                    "expected EACCES/EPERM reading non-dumpable /proc/{pid}/environ, got {e} (CapEff={cap_eff})"
                );
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn at46_front_non_dumpable_zero_core_and_sibling_denied() {
    // Spec v2.2 / v2.3 AT-46 (front half, F2 non-vacuous):
    // 1. /proc/<pid>/limits reports Max core file size 0 0;
    // 2. a same-UID non-root sibling process ALWAYS runs (dropping to UID 65534 if the test runner
    //    is root, never silently skipping!) and fails with EACCES/EPERM on
    //    /proc/<pid>/{mem,environ,fd} and ptrace(PTRACE_ATTACH), recording euid & CapEff;
    // 3. crashing with SIGSEGV terminates with signal 11 and produces zero core files in cwd.
    #[cfg(not(target_os = "linux"))]
    {
        return;
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::process::{CommandExt, ExitStatusExt};

        let runner_uid = std::fs::metadata("/proc/self").unwrap().uid();
        let runner_cap = proc_status_field("self", "CapEff:").unwrap_or_else(|| "unknown".into());
        let drop_uid: Option<u32> = (runner_uid == 0).then_some(65534);

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let state_dir = dir.path().join("owner-loop-state");
        let run_cwd = dir.path().join("cwd");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::create_dir_all(&run_cwd).unwrap();
        if drop_uid.is_some() {
            // Allow dropped non-root UID 65534 to traverse tempdir and create cowork.db/secrets.key.
            for p in [dir.path(), &data_dir, &state_dir, &run_cwd] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o777)).unwrap();
            }
        }

        for flag in ["--ensure-schema", "--ensure-secrets-key"] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_noevia-server"));
            cmd.arg(flag).env_clear().env("UI_DATA_DIR", &data_dir);
            if let Some(u) = drop_uid {
                cmd.uid(u).gid(u);
            }
            let status = cmd.status().unwrap();
            assert!(status.success(), "{flag} failed: {status}");
        }

        let ui_port = free_port();
        let store_port = free_port();
        let legacy_port = free_port();

        let store_fd = open_secret_pipe(STORE_SECRET);
        let raw_store_fd = store_fd.as_raw_fd();
        let loop_fd = open_secret_pipe(LOOP_SECRET);
        let raw_loop_fd = loop_fd.as_raw_fd();

        let mut server_cmd = Command::new(env!("CARGO_BIN_EXE_noevia-server"));
        server_cmd
            .current_dir(&run_cwd)
            .env_clear()
            .env("UI_HOST", "127.0.0.1")
            .env("UI_PORT", ui_port.to_string())
            .env("UI_DATA_DIR", &data_dir)
            .env("NOEVIA_OWNER_LOOP", "1")
            .env("NOEVIA_OWNER_LOOP_STATE_DIR", &state_dir)
            .env("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", raw_loop_fd.to_string())
            .env(
                "NOEVIA_LEGACY_UPSTREAM",
                format!("http://127.0.0.1:{legacy_port}"),
            )
            .env("NOEVIA_PROJECT_STORE_PORT", store_port.to_string())
            .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_store_fd.to_string())
            .env("NOEVIA_START_ID", START_ID)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if let Some(u) = drop_uid {
            server_cmd.uid(u).gid(u);
        }

        let mut child_guard = ChildGuard(server_cmd.spawn().unwrap());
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

        // 2. Spawn a real same-UID non-root sibling process to probe /proc/<pid>/{mem,environ,fd}
        //    and ptrace(PTRACE_ATTACH). Never skipped (even on root runners via drop_uid).
        let probe_script = r#"
import ctypes, json, os, sys
pid = int(sys.argv[1])
cap_eff = "unknown"
try:
    with open("/proc/self/status", "r") as f:
        for line in f:
            if line.startswith("CapEff:"):
                cap_eff = line.split(":", 1)[1].strip()
                break
except OSError:
    pass
res = {"euid": os.geteuid(), "cap_eff": cap_eff}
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
        let mut probe_cmd = Command::new("python3");
        probe_cmd.arg("-c").arg(probe_script).arg(pid.to_string());
        if let Some(u) = drop_uid {
            probe_cmd.uid(u).gid(u);
        }
        let out = probe_cmd.output().unwrap();
        assert!(
            out.status.success(),
            "sibling probe failed (runner_uid={runner_uid} runner_cap={runner_cap}): {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let probe: Value = serde_json::from_slice(&out.stdout).unwrap();
        let probe_euid = probe["euid"].as_u64().unwrap();
        let probe_cap = probe["cap_eff"].as_str().unwrap_or("unknown");
        assert_ne!(
            probe_euid, 0,
            "AT-46 sibling probe must run as non-root UID (got euid=0, cap_eff={probe_cap})"
        );
        let denied = [
            i64::from(nix::errno::Errno::EACCES as i32),
            i64::from(nix::errno::Errno::EPERM as i32),
        ];
        for key in ["mem", "environ", "fd", "ptrace"] {
            let code = probe[key].as_i64().unwrap_or(-1);
            assert!(
                denied.contains(&code),
                "AT-46: same-UID sibling {key} must fail with EACCES(13)/EPERM(1) (probe_euid={probe_euid}, probe_cap={probe_cap}, runner_uid={runner_uid}, runner_cap={runner_cap}), got {probe}"
            );
        }

        // 3. Crash front with SIGSEGV and verify signal 11 + zero core files written in cwd.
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
}

// ---- Slice 3a: the backup zone gate, and the slice-1 follow-ups --------------------------------------------

async fn status_of(addr: SocketAddr) -> Value {
    let r = send(
        addr,
        "GET",
        "/api/admin/agents/owner-loop/status",
        None,
        &[format!("Cookie: {COOKIE_ADMIN}")],
        "",
    )
    .await;
    assert_eq!(r.status, 200, "body={}", r.body);
    r.json()
}

async fn post_admin(addr: SocketAddr, action: &str) -> Reply {
    send(
        addr,
        "POST",
        &format!("/api/admin/agents/owner-loop/{action}"),
        None,
        &admin_csrf_headers(addr),
        "{}",
    )
    .await
}

#[tokio::test]
async fn s3a_backup_zone_unset_or_invalid_refuses_enable_with_config_and_a_zone_enables() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("ui-data");
    let state_dir = dir.path().join("owner-loop-state");
    std::fs::create_dir_all(&data_dir).unwrap();
    let _db = seed_db(&data_dir);
    // "" is how this harness spells unset (the helper pre-fills a valid zone); an unset key is the same
    // read: no default, never UTC.
    for bad in ["", "   ", "Mars/Olympus", "+05:00", "EST5EDT5"] {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                (owner_loop::SWITCH_ENV, "1".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                (owner_loop::STATE_DIR_ENV, state_dir.display().to_string()),
                ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030".into()),
                ("NOEVIA_BACKUP_WINDOW_TZ", bad.into()),
            ],
            Some(LOOP_SECRET),
        )
        .await;
        let st = status_of(addr).await;
        assert_eq!(st["backupZoneConfigured"], false, "zone {bad:?}");
        assert_eq!(st["ready"], false);
        assert_eq!(st["reason"], "config", "zone {bad:?}");
        let r = post_admin(addr, "enable").await;
        assert_eq!(r.status, 409, "zone {bad:?} body={}", r.body);
        assert_eq!(r.json()["reason"], "config");
        assert!(
            !state_dir.join("enabled").exists(),
            "zone {bad:?} wrote a marker"
        );
        let _ = shutdown.send(());
    }
    for good in ["America/New_York", "Europe/London", "UTC"] {
        let (addr, shutdown) = start_front(
            &data_dir,
            "http://127.0.0.1:9",
            &[
                (owner_loop::SWITCH_ENV, "1".into()),
                (owner_loop::USER_ENV, ADMIN_ID.into()),
                (owner_loop::STATE_DIR_ENV, state_dir.display().to_string()),
                ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030".into()),
                ("NOEVIA_BACKUP_WINDOW_TZ", good.into()),
            ],
            Some(LOOP_SECRET),
        )
        .await;
        assert_eq!(status_of(addr).await["backupZoneConfigured"], true);
        let r = post_admin(addr, "enable").await;
        assert_eq!(r.status, 200, "zone {good} body={}", r.body);
        assert!(state_dir.join("enabled").exists());
        let _ = post_admin(addr, "disable").await;
        let _ = post_admin(addr, "clear-off").await;
        let _ = std::fs::remove_file(state_dir.join("enabled"));
        let _ = shutdown.send(());
    }
}

#[tokio::test]
async fn s3a_status_sticky_off_is_null_without_a_state_dir() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("ui-data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let _db = seed_db(&data_dir);
    let (addr, shutdown) = start_front(
        &data_dir,
        "http://127.0.0.1:9",
        &[
            (owner_loop::SWITCH_ENV, "1".into()),
            (owner_loop::USER_ENV, ADMIN_ID.into()),
            ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030".into()),
        ],
        Some(LOOP_SECRET),
    )
    .await;
    let st = status_of(addr).await;
    assert_eq!(st["stateDirConfigured"], false);
    assert!(
        st["stickyOff"].is_null(),
        "no state dir: stickyOff is null, got {}",
        st["stickyOff"]
    );
    assert!(st["stickyOffReason"].is_null());
    assert_eq!(st["reason"], "config");
    let _ = shutdown.send(());
}

#[tokio::test]
async fn s3a_a_fifo_at_the_off_marker_is_off_and_never_read_or_blocked_on() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("ui-data");
    let state_dir = dir.path().join("owner-loop-state");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let _db = seed_db(&data_dir);
    let made = Command::new("mkfifo")
        .arg(state_dir.join("off"))
        .status()
        .unwrap();
    assert!(made.success());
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
    let st = tokio::time::timeout(Duration::from_secs(10), status_of(addr))
        .await
        .expect("a FIFO at the off marker must not block the status route");
    assert_eq!(st["stickyOff"], true);
    assert_eq!(st["reason"], "off");
    let r = tokio::time::timeout(Duration::from_secs(10), post_admin(addr, "enable"))
        .await
        .expect("a FIFO at the off marker must not block enable");
    assert_eq!(r.status, 409, "body={}", r.body);
    assert_eq!(r.json()["reason"], "off");
    assert!(!state_dir.join("enabled").exists());
    let _ = shutdown.send(());
}

#[tokio::test]
async fn s3a_disable_and_clear_off_write_nothing_when_the_loop_switch_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("ui-data");
    let state_dir = dir.path().join("owner-loop-state");
    std::fs::create_dir_all(&data_dir).unwrap();
    let _db = seed_db(&data_dir);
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
    for action in ["disable", "clear-off", "enable"] {
        let r = post_admin(addr, action).await;
        assert_eq!(r.status, 409, "{action} body={}", r.body);
        assert_eq!(r.json()["reason"], "disabled", "{action}");
        assert!(
            !state_dir.exists(),
            "{action} with NOEVIA_OWNER_LOOP=0 created the state dir"
        );
    }
    let _ = shutdown.send(());
}

#[test]
fn cross_lang_rust_minted_ed25519_capability_verified_by_node_core() {
    let node_ok = Command::new("node")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !node_ok {
        assert!(
            std::env::var_os("CI").is_none(),
            "cross-language vector test requires node on PATH under CI"
        );
        return;
    }

    let sk = Arc::new(owner_loop::parse_signing_key_hex(LOOP_SECRET).unwrap());
    let vk_hex: String = sk
        .verifying_key()
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let settings = owner_loop::Settings::from_lookup(
        &|k| match k {
            "NOEVIA_OWNER_LOOP" => Some("1".into()),
            _ => None,
        },
        Some(sk),
    )
    .unwrap();
    let body =
        br#"{"v":1,"run":"xlang-1","phase":"private","prompt":"hello world","model":"local-m1"}"#;
    let now_ms: u64 = 1_766_000_000_000;
    let cap = settings
        .mint_turn_capability(START_ID, body, now_ms)
        .unwrap();

    let ol_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../core/server/owner-loop.cjs")
        .canonicalize()
        .unwrap();
    let script = r#"
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const [olPath, vkHex, startId, bodyStr, capHeader, nowMsStr] = process.argv.slice(1);
const nowMs = Number(nowMsStr);
const ol = require(olPath);
const verifyKey = ol.parseVerifyKeyHex(vkHex);
assert.ok(verifyKey, "Rust-derived verifying key must pass Node boot check");

const base = fs.mkdtempSync(path.join(os.tmpdir(), "noevia-xlang-"));
const stateDir = path.join(base, "state");
const dataDir = path.join(base, "data");
fs.mkdirSync(stateDir, { recursive: true, mode: 0o700 });
fs.mkdirSync(dataDir, { recursive: true });
fs.writeFileSync(path.join(stateDir, "enabled"), JSON.stringify({ v: 1, enabledAt: 1, enabledBy: "u-owner" }) + "\n", { mode: 0o600 });
fs.chmodSync(path.join(stateDir, "enabled"), 0o600);

const handler = ol.createOwnerLoopRoute({
  verifyKey,
  startId,
  env: {
    NOEVIA_OWNER_LOOP: "1",
    NOEVIA_OWNER_LOOP_USER: "u-owner",
    NOEVIA_OWNER_LOOP_STATE_DIR: stateDir,
    CODE_HARNESS_ENDPOINT: "code-sandbox:8030",
  },
  dataDir,
  authService: { db: { prepare: () => ({ get: () => ({ id: "u-owner", role: "admin", disabled_at: null }) }) } },
  now: () => nowMs + 1000,
});
(async () => {
  const srv = http.createServer(async (req, res) => { await handler(req, res); });
  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  const { port } = srv.address();
  const post = (b) => new Promise((resolve, reject) => {
    const req = http.request({
      host: "127.0.0.1", port, method: "POST", path: ol.PATH,
      headers: { Host: `127.0.0.1:${port}`, "Content-Type": "application/json", "Content-Length": Buffer.byteLength(b), [ol.CAP_HEADER]: capHeader },
    }, (res) => {
      let d = "";
      res.on("data", (c) => d += c);
      res.on("end", () => resolve({ status: res.statusCode, json: JSON.parse(d) }));
    });
    req.on("error", reject);
    req.end(b);
  });
  const ok = await post(bodyStr);
  assert.equal(ok.status, 501, `expected 501, got ${JSON.stringify(ok)}`);
  assert.equal(ok.json.reason, "not-implemented");
  const rep = await post(bodyStr);
  assert.equal(rep.status, 403);
  assert.equal(rep.json.reason, "secret");
  assert.equal(ol.checkStickyOff(stateDir).reason, "secret");
  srv.close();
  fs.rmSync(base, { recursive: true, force: true });
})().catch((e) => { console.error(e); fs.rmSync(base, { recursive: true, force: true }); process.exit(1); });
"#;
    let out = Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(&ol_path)
        .arg(&vk_hex)
        .arg(START_ID)
        .arg(std::str::from_utf8(body).unwrap())
        .arg(&cap)
        .arg(now_ms.to_string())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cross-lang verification failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
