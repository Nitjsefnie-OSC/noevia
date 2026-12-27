//! End-to-end HTTP integration & security tests for "Novie's Place" (`/app/novies-place/`).
//!
//! Synthetic fixtures only — never reads or writes any real Diary or personal snapshot data.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use noevia_server::config::Config;
use noevia_server::novies_place_routes::{
    CSP_META, CSP_SNAPSHOT, HSTS, MAX_FILE_BYTES, PERMISSIONS_POLICY,
};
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
use tokio::sync::oneshot;

const OWNER_A: &str = "00000000-0000-4000-8000-0000000000a1";
const OTHER_ADMIN: &str = "00000000-0000-4000-8000-0000000000b2";
const MEMBER: &str = "00000000-0000-4000-8000-0000000000c3";

const COOKIE_OWNER: &str = "cowork_session=qa-np-owner; cowork_csrf=csrf";
const COOKIE_OTHER_ADMIN: &str = "cowork_session=qa-np-other-admin; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=qa-np-member; cowork_csrf=csrf";
const SERVICE_TOKEN: &str = "nvs_qa-np-service-inference";
const DEVICE_TOKEN: &str = "nva_qa-np-device-owner";
const LEGACY_TOKEN: &str = "qa-np-legacy-admin-token-0123456789";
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

struct Reply {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

impl Reply {
    fn hdr(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

async fn send_raw(addr: SocketAddr, raw: &[u8]) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(raw).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    Reply {
        status,
        headers,
        body: body.to_owned(),
    }
}

async fn send(addr: SocketAddr, method: &str, target: &str, headers: &[(&str, &str)]) -> Reply {
    let mut raw = format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (k, v) in headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    raw.push_str("\r\n");
    send_raw(addr, raw.as_bytes()).await
}

fn seed(dir: &Path, taint_owner: bool) {
    std::fs::write(dir.join("secrets.key"), [0x42u8; 32]).unwrap();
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
    for (id, role, tok) in [
        (OWNER_A, "admin", "qa-np-owner"),
        (OTHER_ADMIN, "admin", "qa-np-other-admin"),
        (MEMBER, "member", "qa-np-member"),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic',?2,'x',?1,1,1)",
            (id, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (sha256_hex(tok), id, sha256_hex("csrf"), n, n + DAY_MS),
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO device_grants VALUES('qa-np-dev',?1,'Phone',?2,?2,?3,'127.0.0.1','ua')",
        (OWNER_A, n, n + DAY_MS),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-np-dev','access',?2,?3,NULL,NULL)",
        (sha256_hex(DEVICE_TOKEN), n, n + DAY_MS),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_grants VALUES('qa-np-svc',?1,'service:hermes:inference',?2,?2,?3,'127.0.0.1','svc')",
        (OWNER_A, n, n + DAY_MS),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-np-svc','access',?2,?3,NULL,NULL)",
        (sha256_hex(SERVICE_TOKEN), n, n + DAY_MS),
    )
    .unwrap();

    if taint_owner {
        let udir = dir.join("users").join(OWNER_A);
        std::fs::create_dir_all(&udir).unwrap();
        std::fs::write(
            udir.join("hermes-diary-tainted.json"),
            serde_json::to_string(&json!({
                "version": 3,
                "taint": {
                    "tainted": true,
                    "firstTaintedAtMs": n - 60_000,
                    "lastReadAtMs": n - 60_000,
                    "minClearAtMs": n + DAY_MS,
                    "lastGrantId": "grant-synth",
                    "lastTokenId": "tok-synth",
                    "clearedAtMs": null
                }
            }))
            .unwrap(),
        )
        .unwrap();
    }
}

/// What `deploy/novies-place/receive.sh` leaves behind.
fn push(dir: &Path, envelope: Value) {
    std::fs::write(dir.join("snapshot.json"), envelope.to_string()).unwrap();
}

async fn boot(data_dir: &Path, snap_dir: Option<&Path>) -> (SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env: HashMap<String, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM".into(), "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR".into(), data_dir.display().to_string()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH".into(), "true".into()),
        ("LEGACY_AUTH_COMPAT".into(), "true".into()),
        ("UI_AUTH_TOKEN".into(), LEGACY_TOKEN.into()),
        ("PUBLIC_ORIGIN".into(), format!("http://{addr}")),
        (
            "NOEVIA_START_ID".into(),
            "11111111111111111111111111111111".into(),
        ),
        ("NOEVIA_HERMES_DIARY_BRIDGE".into(), "1".into()),
        ("NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK".into(), "1".into()),
        ("NOEVIA_HERMES_DIARY_ALLOWED_IPS".into(), "127.0.0.1".into()),
    ]);
    if let Some(d) = snap_dir {
        env.insert("NOEVIA_WORKSPACE_NOVIE_PLACE".into(), "1".into());
        env.insert(
            "NOEVIA_WORKSPACE_NOVIE_PLACE_DIR".into(),
            d.display().to_string(),
        );
        // Novie's screen (novie_screen.rs) is on too, for OWNER_A: its flag is checked beside the others.
        let password = data_dir.join("screen-password");
        std::fs::write(&password, "testpass").unwrap();
        std::fs::set_permissions(
            &password,
            std::os::unix::fs::PermissionsExt::from_mode(0o400),
        )
        .unwrap();
        env.extend([
            ("NOEVIA_NOVIE_SCREEN".into(), "1".into()),
            ("NOEVIA_NOVIE_SCREEN_ACCOUNT".into(), OWNER_A.into()),
            ("NOEVIA_NOVIE_SCREEN_TARGET".into(), "127.0.0.1:9".into()),
            ("NOEVIA_NOVIE_SCREEN_CERT_SHA256".into(), "ab".repeat(32)),
            ("NOEVIA_NOVIE_SCREEN_HAND_PORT".into(), "10".into()),
            (
                "NOEVIA_NOVIE_SCREEN_PASSWORD_FILE".into(),
                password.display().to_string(),
            ),
        ]);
        // So is her tab (novie_tab.rs).
        let secret = |name: &str, text: &str| {
            let file = data_dir.join(name);
            std::fs::write(&file, text).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o400);
            std::fs::set_permissions(&file, mode).unwrap();
            file.display().to_string()
        };
        let host = format!("novie-door ssh-ed25519 {}", "MadeUp".repeat(11));
        env.extend([
            ("NOEVIA_NOVIE_TAB".into(), "1".into()),
            ("NOEVIA_NOVIE_TAB_ACCOUNT".into(), OWNER_A.into()),
            ("NOEVIA_NOVIE_TAB_DOOR".into(), "novie@127.0.0.1:9".into()),
            (
                "NOEVIA_NOVIE_TAB_KEY_FILE".into(),
                secret("door-key", "-----BEGIN OPENSSH PRIVATE KEY-----"),
            ),
            (
                "NOEVIA_NOVIE_TAB_HOST_KEY_FILE".into(),
                secret("door-host", &host),
            ),
            // And speaking into its box (novie_tab/hear.rs).
            ("NOEVIA_NOVIE_HEAR".into(), "1".into()),
            (
                "NOEVIA_NOVIE_HEAR_AT".into(),
                "novie-hear@127.0.0.1:9".into(),
            ),
            (
                "NOEVIA_NOVIE_HEAR_KEY_FILE".into(),
                secret("ear-key", "-----BEGIN OPENSSH PRIVATE KEY-----"),
            ),
            (
                "NOEVIA_NOVIE_HEAR_HOST_KEY_FILE".into(),
                secret("ear-host", &host.replace("novie-door", "novie-hear")),
            ),
        ]);
    }
    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let app = noevia_server::App::new(config);
    // Register native feature context so GET /api/features answers 200 instead of 503.
    {
        use server_account::feature_context::{
            source_fingerprint, startup, BootFacts, BrowserFact, Cancellation, ChoiceReason,
            ContextSource, Control, Registration, Reply, Snapshot, Uuid,
        };
        use std::time::Instant;
        let layer = app.feature_context.clone().unwrap();
        let controller = layer.controller();
        let writer = app.writes.writer().unwrap();
        let initial_snapshot = writer
            .read(|r| {
                Ok(Snapshot {
                    decision: source_fingerprint(r, ContextSource::Decision)?,
                    machines: source_fingerprint(r, ContextSource::InferenceMachines)?,
                    choice: Some(ChoiceReason::Unconfigured),
                    system_one_unconfigured: true,
                })
            })
            .unwrap();
        let facts = BootFacts {
            env: app.config.feature_context_env,
            restart: [false, false],
            browser: BrowserFact::Available,
            code: false,
            trust_proxy: false,
        };
        let cancel = Cancellation::default();
        let control = Control {
            request: Uuid::new_v4(),
            deadline: Instant::now() + Duration::from_secs(5),
            cancelled: cancel.signal(),
        };
        let reg = Registration {
            boot: Uuid::new_v4(),
            session: Uuid::new_v4(),
            facts: facts.clone(),
            snapshot: initial_snapshot,
        };
        assert!(matches!(
            controller
                .register(&writer, &control, reg, |tx| {
                    startup::initialize(tx, &facts, 1_700_000_000_000)
                })
                .unwrap(),
            Reply::Ready(_)
        ));
    }
    let router = noevia_server::router(Arc::clone(&app));
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<noevia_server::serve::Conn>(),
        )
        .with_graceful_shutdown(async {
            let _ = rx.await;
        })
        .await;
    });
    (addr, tx)
}

#[tokio::test]
async fn flag_off_returns_404_and_omits_feature_flag() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path(), false);
    let (addr, _tx) = boot(data.path(), None).await;

    let r = send(
        addr,
        "GET",
        "/app/novies-place/",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_ne!(r.hdr("x-noevia-workspace"), Some("novies-place"));
    assert!(r.status == 404 || r.status == 502, "got {}", r.status);

    let f = send(addr, "GET", "/api/features", &[("Cookie", COOKIE_OWNER)]).await;
    assert_eq!(
        f.status, 200,
        "GET /api/features must not silently skip: {}",
        f.body
    );
    let v = f.json();
    assert_ne!(v["flags"]["workspaceNoviesPlace"], json!(true));
    assert!(!f.body.to_lowercase().contains("noviecomputer"));
}

#[tokio::test]
async fn auth_matrix_methods_traversal_headers_and_diary_taint() {
    let data = tempfile::tempdir().unwrap();
    let snap = tempfile::tempdir().unwrap();
    // Seed owner as Diary-tainted to confirm zero-egress Novie's Place stays readable.
    seed(data.path(), true);

    let safe_snapshot = r#"<!doctype html><html lang="en"><head><title>Novie's Place</title><style>body{margin:0;background:#f7f5f0;color:#222} @import "https://evil.test/x.css";</style></head><body><main class="shore"><p>Quiet morning.</p><script>alert(1)</script><img src="https://evil.test/p.png"></main></body></html>"#;
    push(
        snap.path(),
        json!({
            "snapshot_html": safe_snapshot,
            "generated_at": "2026-12-21T12:00:00Z",
            "caption": "Morning walk - clear tide",
            "object_count": 5,
            "cap": 60
        }),
    );

    let (addr, _tx) = boot(data.path(), Some(snap.path())).await;

    // 1. Auth matrix
    assert_eq!(
        send(addr, "GET", "/app/novies-place/", &[]).await.status,
        401
    );
    assert_eq!(
        send(
            addr,
            "GET",
            "/app/novies-place/",
            &[("Cookie", COOKIE_MEMBER)]
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send(
            addr,
            "GET",
            "/app/novies-place/",
            &[("Authorization", &format!("Bearer {LEGACY_TOKEN}"))]
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send(
            addr,
            "GET",
            "/app/novies-place/",
            &[("Authorization", &format!("Bearer {SERVICE_TOKEN}"))]
        )
        .await
        .status,
        403
    );
    let dev_status = send(
        addr,
        "GET",
        "/app/novies-place/",
        &[("Authorization", &format!("Bearer {DEVICE_TOKEN}"))],
    )
    .await
    .status;
    assert!(
        dev_status == 401 || dev_status == 403,
        "device token got {dev_status}"
    );
    assert_eq!(
        send(
            addr,
            "GET",
            "/app/novies-place/",
            &[("Cookie", COOKIE_OWNER), ("Sec-Fetch-Site", "cross-site")]
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send(
            addr,
            "GET",
            "/app/novies-place/",
            &[("Cookie", COOKIE_OWNER), ("Sec-Fetch-Site", "same-site")]
        )
        .await
        .status,
        403
    );

    // 2. Owner session succeeds EVEN while Diary-tainted
    let ok = send(
        addr,
        "GET",
        "/app/novies-place/",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.hdr("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(ok.hdr("content-security-policy"), Some(CSP_SNAPSHOT));
    // Spelled out: comparing with the constant alone would not notice a weaker constant.
    assert_eq!(
        ok.hdr("content-security-policy"),
        Some("sandbox; default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'")
    );
    assert_eq!(ok.hdr("x-frame-options"), Some("SAMEORIGIN"));
    assert_eq!(ok.hdr("x-content-type-options"), Some("nosniff"));
    assert_eq!(ok.hdr("referrer-policy"), Some("no-referrer"));
    assert_eq!(ok.hdr("cross-origin-resource-policy"), Some("same-origin"));
    assert_eq!(ok.hdr("cross-origin-opener-policy"), Some("same-origin"));
    assert_eq!(ok.hdr("permissions-policy"), Some(PERMISSIONS_POLICY));
    assert_eq!(ok.hdr("strict-transport-security"), Some(HSTS));
    assert_eq!(ok.hdr("cache-control"), Some("no-store, private"));
    assert_eq!(ok.hdr("vary"), Some("Cookie"));
    assert_eq!(ok.hdr("x-noevia-workspace"), Some("novies-place"));
    assert!(matches!(
        ok.hdr("x-noevia-snapshot-state"),
        Some("ok") | Some("stale")
    ));
    assert!(ok.body.contains("Quiet morning."));
    assert!(!ok.body.contains("<script"));
    assert!(!ok.body.contains("<img"));
    assert!(!ok.body.contains("@import"));
    assert!(!ok.body.contains("evil.test"));

    // 3. HEAD returns exact headers + Content-Length and empty body
    let head = send(
        addr,
        "HEAD",
        "/app/novies-place/",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(
        head.hdr("content-length"),
        Some(ok.body.len().to_string().as_str())
    );
    assert_eq!(head.hdr("content-security-policy"), Some(CSP_SNAPSHOT));

    // 4. Meta endpoint + exact headers
    let meta = send(
        addr,
        "GET",
        "/app/novies-place/meta",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_eq!(meta.status, 200);
    assert_eq!(
        meta.hdr("content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(meta.hdr("content-security-policy"), Some(CSP_META));
    assert_eq!(meta.hdr("x-frame-options"), Some("DENY"));
    assert_eq!(meta.hdr("cache-control"), Some("no-store, private"));
    assert_eq!(meta.hdr("vary"), Some("Cookie"));
    assert_eq!(meta.hdr("x-noevia-workspace"), Some("novies-place"));
    let mj = meta.json();
    assert_eq!(mj["caption"], json!("Morning walk - clear tide"));
    assert_eq!(mj["objectCount"], json!(5));
    assert_eq!(mj["cap"], json!(60));
    assert_eq!(mj["parts"], json!(1));
    assert_eq!(mj["covered"], json!(0));
    assert_eq!(mj["hiddenBytes"], json!("alert(1)".len()));
    assert_eq!(mj["stylesDropped"], json!(1));
    assert_eq!(mj["snapshot"].as_str().map(str::len), Some(16));

    // 5. Trailing-slash redirect & unknown subpath
    let redir = send(
        addr,
        "GET",
        "/app/novies-place",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_eq!(redir.status, 308);
    assert_eq!(redir.hdr("location"), Some("/app/novies-place/"));
    let extra_status = send(
        addr,
        "GET",
        "/app/novies-place/extra",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await
    .status;
    assert!(
        extra_status == 403 || extra_status == 404,
        "extra got {extra_status}"
    );

    // 6. Disallowed methods -> forged POST fails CSRF (403); CSRF-valid mutations and OPTIONS return 405 + Allow: GET, HEAD
    let forged = send(
        addr,
        "POST",
        "/app/novies-place/",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_eq!(forged.status, 403, "forged POST refused by CSRF gate");
    let origin = format!("http://{addr}");
    for m in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"] {
        let r = send(
            addr,
            m,
            "/app/novies-place/",
            &[
                ("Cookie", COOKIE_OWNER),
                ("Origin", &origin),
                ("X-CSRF-Token", "csrf"),
            ],
        )
        .await;
        assert_eq!(r.status, 405, "method {m}");
        assert_eq!(r.hdr("allow"), Some("GET, HEAD"));
    }

    // 7. Path traversal & encoding tricks -> refused (403 from R9 canonical gate while tainted, 400 from handler)
    for bad in [
        "/app/novies-place/../x",
        "/app/novies-place/%2e%2e/x",
        "/app/novies-place/%2E%2E/x",
        "/app/novies-place/%2f",
        "/app/novies-place/%5c",
        "/app/novies-place/a\\b",
        "/app/x/../novies-place/",
    ] {
        let r = send(addr, "GET", bad, &[("Cookie", COOKIE_OWNER)]).await;
        assert!(
            r.status == 400 || r.status == 403,
            "path {bad} got {}",
            r.status
        );
    }

    // 8. A file over the disk limit transitions to calm invalid state (no leak)
    std::fs::write(
        snap.path().join("snapshot.json"),
        vec![b'a'; MAX_FILE_BYTES + 1],
    )
    .unwrap();
    let inv = send(
        addr,
        "GET",
        "/app/novies-place/",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_eq!(inv.status, 200);
    assert_eq!(inv.hdr("x-noevia-snapshot-state"), Some("invalid"));
    assert!(inv.body.contains("could not be shown safely"));
    let inv_meta = send(
        addr,
        "GET",
        "/app/novies-place/meta",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_eq!(inv_meta.json()["state"], json!("invalid"));

    // 9. Missing snapshot -> calm missing state
    std::fs::remove_file(snap.path().join("snapshot.json")).unwrap();
    let miss = send(
        addr,
        "GET",
        "/app/novies-place/",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_eq!(miss.status, 200);
    assert_eq!(miss.hdr("x-noevia-snapshot-state"), Some("missing"));
    assert!(miss.body.contains("No snapshot yet"));

    // 10. Sibling prefix path must NOT be owned by novies_place_routes (kills M05).
    let sib = send(
        addr,
        "GET",
        "/app/novies-place2",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_ne!(sib.hdr("x-noevia-workspace"), Some("novies-place"));
    assert!(
        sib.status == 403 || sib.status == 404,
        "sibling got {}",
        sib.status
    );
}

#[tokio::test]
async fn untainted_whatwg_path_normalization_and_sibling_prefix() {
    let data = tempfile::tempdir().unwrap();
    let snap = tempfile::tempdir().unwrap();
    seed(data.path(), false);
    push(snap.path(), json!({"snapshot_html": "<p>Hello</p>"}));

    let (addr, _tx) = boot(data.path(), Some(snap.path())).await;

    // GET /api/features reports workspaceNoviesPlace=true for admin browser session.
    let f = send(addr, "GET", "/api/features", &[("Cookie", COOKIE_OWNER)]).await;
    assert_eq!(f.status, 200, "GET /api/features body: {}", f.body);
    assert_eq!(f.json()["flags"]["workspaceNoviesPlace"], json!(true));
    // Her computer's screen and her tab are for one account. Nobody else finds as much as the word in the answer.
    assert_eq!(f.json()["flags"]["workspaceNovieComputer"], json!(true));
    assert_eq!(f.json()["flags"]["novieTab"], json!(true));
    assert_eq!(f.json()["flags"]["novieHears"], json!(true));
    assert_eq!(f.json()["flags"]["workspaceNovieHand"], json!(true));
    let bearer = format!("Bearer {DEVICE_TOKEN}");
    for (name, value) in [
        ("Cookie", COOKIE_OTHER_ADMIN),
        ("Cookie", COOKIE_MEMBER),
        ("Authorization", bearer.as_str()),
    ] {
        let f = send(addr, "GET", "/api/features", &[(name, value)]).await;
        // This front has no answer for a device here; the others get the ordinary list.
        assert!(f.status == 200 || name == "Authorization", "{}", f.body);
        let said = f.body.to_lowercase();
        for word in ["noviecomputer", "noviehand", "novietab", "noviehears"] {
            assert!(!said.contains(word), "{value}: {word}");
        }
    }

    // Direct WHATWG mismatch without forbidden characters returns 400 from novies_place_routes
    // (kills M11_path_skip_whatwg).
    for bad in [
        "/app/novies-place/./",
        "/app/novies-place/.",
        "/app/novies-place/../x",
        "/app/novies-place/%2e%2e/x",
        "/app/novies-place/%2f",
        "/app/novies-place/%5c",
        "/app/novies-place/a\\b",
        "/app/x/../novies-place/",
    ] {
        let r = send(addr, "GET", bad, &[("Cookie", COOKIE_OWNER)]).await;
        assert_eq!(
            r.status, 400,
            "untainted path {bad} got {} body={}",
            r.status, r.body
        );
    }

    // Sibling prefix path must NOT be routed to novies_place_routes (kills M05).
    let sib = send(
        addr,
        "GET",
        "/app/novies-place2",
        &[("Cookie", COOKIE_OWNER)],
    )
    .await;
    assert_ne!(sib.hdr("x-noevia-workspace"), Some("novies-place"));
    assert_ne!(sib.status, 200);
}

/// "Never refuse, show in parts", over HTTP, while the owner is Diary-tainted.
#[tokio::test]
async fn parts_and_covered_text_over_http() {
    let data = tempfile::tempdir().unwrap();
    let snap = tempfile::tempdir().unwrap();
    seed(data.path(), true);
    let key = format!("nvs_{}", "0123456789abcdef".repeat(4));
    let words: String = (0..20_000).map(|i| format!("<p>tide{i} </p>")).collect();
    push(
        snap.path(),
        json!({"snapshot_html": format!("<h4>My key {key}</h4>{words}"), "caption": format!("key {key}")}),
    );
    let (addr, _tx) = boot(data.path(), Some(snap.path())).await;
    let get = |target: String| async move {
        send(addr, "GET", &target, &[("Cookie", COOKIE_OWNER)]).await
    };

    let meta = get("/app/novies-place/meta".into()).await.json();
    let parts = meta["parts"].as_u64().unwrap();
    assert!(parts > 5, "{meta}");
    assert_eq!(meta["covered"], json!(2));
    assert_eq!(meta["state"], json!("ok"));
    assert!(!meta.to_string().contains(&key));

    let first = get("/app/novies-place/".into()).await;
    assert!(first.body.contains("tide0 ") && !first.body.contains("tide19999 "));
    // Every value answers with a page under the same rules.
    for (query, same_as_first) in [
        ("parts=0", true),
        ("parts=-1", true),
        ("parts=abc", true),
        ("parts=1", true),
        ("parts=2", false),
        ("parts=999999", false),
    ] {
        let r = get(format!("/app/novies-place/?{query}")).await;
        assert_eq!(r.status, 200, "{query}");
        assert_eq!(r.hdr("content-security-policy"), Some(CSP_SNAPSHOT));
        assert_eq!(r.hdr("x-noevia-snapshot-state"), Some("ok"));
        assert_eq!(r.hdr("cache-control"), Some("no-store, private"));
        assert_eq!(r.body == first.body, same_as_first, "{query}");
        assert!(!r.body.contains(&key), "{query}: covered text was sent");
    }
    let second = get("/app/novies-place/?parts=2".into()).await;
    assert!(second.body.contains("<span id=\"part-2\"></span>"));
    let all = get("/app/novies-place/?parts=999999".into()).await;
    assert!((0..20_000).all(|i| all.body.contains(&format!("tide{i} "))));

    // Covered text comes only on request, and only for the owner's own session.
    let id = meta["snapshot"].as_str().unwrap();
    let shown = &format!("/app/novies-place/?parts=1&show={id}");
    let shown_meta = &format!("/app/novies-place/meta?show={id}");
    assert!(get(shown.clone()).await.body.contains(&key));
    for other in ["covered", "", "1", "0000000000000000"] {
        let r = get(format!("/app/novies-place/?show={other}")).await;
        assert!(!r.body.contains(&key), "{other}");
    }
    let meta = get(shown_meta.clone()).await;
    assert_eq!(meta.json()["caption"], json!(format!("key {key}")));
    let cross = [("Cookie", COOKIE_OWNER), ("Sec-Fetch-Site", "cross-site")];
    let bearer = format!("Bearer {SERVICE_TOKEN}");
    let refused: [(&[(&str, &str)], u16); 4] = [
        (&[], 401),
        (&[("Cookie", COOKIE_MEMBER)], 403),
        (&cross, 403),
        (&[("Authorization", &bearer)], 403),
    ];
    for target in [shown, shown_meta, "/app/novies-place/?parts=2"] {
        for (headers, status) in refused {
            let r = send(addr, "GET", target, headers).await;
            assert_eq!(r.status, status, "{target}");
            assert!(
                !r.body.contains(&key) && !r.body.contains("tide"),
                "{target}"
            );
        }
    }
    let head = send(addr, "HEAD", shown, &[("Cookie", COOKIE_OWNER)]).await;
    assert_eq!((head.status, head.body.as_str()), (200, ""));
}
