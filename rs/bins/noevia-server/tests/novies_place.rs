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
    CSP_META, CSP_SNAPSHOT, HSTS, MAX_SNAPSHOT_BYTES, PERMISSIONS_POLICY,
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
const MEMBER: &str = "00000000-0000-4000-8000-0000000000c3";

const COOKIE_OWNER: &str = "cowork_session=qa-np-owner; cowork_csrf=csrf";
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
}

#[tokio::test]
async fn auth_matrix_methods_traversal_headers_and_diary_taint() {
    let data = tempfile::tempdir().unwrap();
    let snap = tempfile::tempdir().unwrap();
    // Seed owner as Diary-tainted to confirm zero-egress Novie's Place stays readable.
    seed(data.path(), true);

    let safe_snapshot = r#"<!doctype html><html lang="en"><head><title>Novie's Place</title><style>body{margin:0;background:#f7f5f0;color:#222} @import "https://evil.test/x.css";</style></head><body><main class="shore"><p>Quiet morning.</p><script>alert(1)</script><img src="https://evil.test/p.png"></main></body></html>"#;
    std::fs::write(snap.path().join("snapshot.html"), safe_snapshot).unwrap();
    std::fs::write(
        snap.path().join("meta.json"),
        json!({
            "generated_at": "2026-12-21T12:00:00Z",
            "caption": "Morning walk - clear tide",
            "object_count": 5,
            "cap": 60
        })
        .to_string(),
    )
    .unwrap();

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

    // 8. Oversize snapshot transitions to calm invalid state (no leak)
    std::fs::write(
        snap.path().join("snapshot.html"),
        vec![b'a'; MAX_SNAPSHOT_BYTES + 1],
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
    std::fs::remove_file(snap.path().join("snapshot.html")).unwrap();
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
    std::fs::write(
        snap.path().join("snapshot.html"),
        "<!doctype html><html><body><p>Hello</p></body></html>",
    )
    .unwrap();

    let (addr, _tx) = boot(data.path(), Some(snap.path())).await;

    // GET /api/features reports workspaceNoviesPlace=true for admin browser session.
    let f = send(addr, "GET", "/api/features", &[("Cookie", COOKIE_OWNER)]).await;
    assert_eq!(f.status, 200, "GET /api/features body: {}", f.body);
    assert_eq!(f.json()["flags"]["workspaceNoviesPlace"], json!(true));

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
