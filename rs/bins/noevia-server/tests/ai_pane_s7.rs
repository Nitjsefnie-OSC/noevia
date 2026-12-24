//! Plan 2026-12-02 §7 items 1-5 (the AI pane's backend asks, web #309): the provider accent
//! (noevia-rs#949), model load state, the version advisory (absent: no source), the members'
//! machine names, and per-model hide/favourite. Synthetic data and loopback mocks only.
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
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const A: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const ADMIN: &str = "cowork_session=admin-token; cowork_csrf=csrf";
const MEMBER: &str = "cowork_session=member-token; cowork_csrf=csrf";
const KEY: [u8; 32] = [7; 32];

static ENV: Once = Once::new();

/// The default (engine) row's upstream for the whole test binary: a loopback mock on its own
/// thread (each test has its own runtime) answering every request with [`ENGINE_LISTING`].
fn engine_mock() -> std::net::SocketAddr {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ENGINE_LISTING}",
                    ENGINE_LISTING.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            });
        }
    });
    addr
}

fn env_once() {
    ENV.call_once(|| {
        std::env::set_var("DEFAULT_PROVIDER_LABEL", "Synthetic engine");
        std::env::set_var("INFERENCE_BASE_URL", format!("http://{}/v1", engine_mock()));
        std::env::set_var("INFERENCE_API_KEY", "sk-default-secret-0000");
        std::env::set_var("MODEL_MANAGER_KIND", "llamacpp");
        std::env::set_var("MEMBER_OUTBOUND_ORIGINS", "https://approved.example.com");
    });
}

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn seed(dir: &std::path::Path) -> Connection {
    std::fs::write(dir.join("secrets.key"), KEY).unwrap();
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chatgpt_oauth_tokens(user_id TEXT PRIMARY KEY, data_enc TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'connected', updated_at INTEGER NOT NULL)",
    )
    .unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, role, t) in [(A, "admin", "admin-token"), (B, "member", "member-token")] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic',?2,'x',?1,1,1)",
            (uid, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(t), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("users").join(uid)).unwrap();
    }
    db
}

struct Front {
    addr: std::net::SocketAddr,
    dir: std::path::PathBuf,
}

async fn front(dir: &std::path::Path, ai_providers: bool, chatgpt_oauth: bool) -> Front {
    env_once();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let env = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("NOEVIA_WEB_NAME", "synthetic-web".to_string()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        (
            "NOEVIA_START_ID",
            "0123456789abcdef0123456789abcdef".to_string(),
        ),
        (
            "NOEVIA_PROJECT_STORE_TOKEN",
            "synthetic-store-token".to_string(),
        ),
        (
            "NOEVIA_FEATURE_AI_PROVIDERS",
            if ai_providers { "1" } else { "0" }.to_string(),
        ),
        (
            "NOEVIA_FEATURE_CHATGPT_OAUTH",
            if chatgpt_oauth { "1" } else { "0" }.to_string(),
        ),
    ]);
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    {
        use server_account::feature_context::{
            source_fingerprint, startup, BootFacts, BrowserFact, Cancellation, ChoiceReason,
            ContextSource, Control, Registration, Reply, Snapshot, Uuid,
        };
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
            env: server_features::Feature::ALL.map(|f| {
                env.get(server_features::spec(f).env)
                    .and_then(|v| server_features::parse_env(Some(v)).ok().flatten())
            }),
            restart: [false, false],
            browser: BrowserFact::Available,
            code: false,
            trust_proxy: false,
        };
        let cancel = Cancellation::default();
        let control = Control {
            request: Uuid::new_v4(),
            deadline: std::time::Instant::now() + Duration::from_secs(5),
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
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    Front {
        addr,
        dir: dir.to_path_buf(),
    }
}

fn request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
) -> String {
    let csrf = if method == "GET" {
        String::new()
    } else {
        format!("Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n")
    };
    format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{csrf}\r\n{body}",
        body.len()
    )
}

async fn call(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
) -> (u16, serde_json::Value) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(request(addr, method, path, cookie, body).as_bytes())
        .await
        .unwrap();
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes)).await;
    let text = String::from_utf8(bytes).unwrap();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    let status = h.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        status,
        serde_json::from_str(b).unwrap_or(serde_json::Value::Null),
    )
}

async fn spawn_mock_http(
    status: u16,
    extra_headers: &'static str,
    body: String,
) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (addr, hits)
}

const ANON: &str = "";

fn write_rows(
    dir: &std::path::Path,
    shared: serde_json::Value,
    admin: serde_json::Value,
    member: serde_json::Value,
) {
    std::fs::write(
        dir.join("shared-providers.json"),
        serde_json::json!({ "providers": shared }).to_string(),
    )
    .unwrap();
    for (uid, rows) in [(A, admin), (B, member)] {
        std::fs::write(
            dir.join("users").join(uid).join("providers.json"),
            serde_json::json!({ "providers": rows }).to_string(),
        )
        .unwrap();
    }
}

fn file_rows(path: &std::path::Path) -> Vec<serde_json::Value> {
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    doc["providers"].as_array().unwrap().clone()
}

fn row<'a>(rows: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    rows["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("no row {id} in {rows}"))
}

/// Item 1 (noevia-rs#949): the accent on editable rows, its values, and who may set it.
#[tokio::test]
async fn accent_color_is_stored_validated_and_shown_on_editable_rows_only() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    write_rows(
        dir.path(),
        serde_json::json!([{ "id": "s1", "label": "Shared", "baseUrl": "http://127.0.0.1:9/v1", "apiKey": "", "shared": true }]),
        serde_json::json!([{ "id": "a1", "label": "Admin own", "baseUrl": "http://127.0.0.1:9/v1", "apiKey": "" }]),
        serde_json::json!([{ "id": "m1", "label": "Member own", "baseUrl": "https://approved.example.com/v1", "apiKey": "" }]),
    );
    let f = front(dir.path(), true, false).await;

    // Shapes: null when unset on rows the caller may edit; absent on the default row and on a
    // shared row for a member.
    let (st, admin_list) = call(f.addr, "GET", "/api/providers", ADMIN, "").await;
    assert_eq!(st, 200);
    assert!(row(&admin_list, "s1")["accentColor"].is_null());
    assert!(row(&admin_list, "s1").get("accentColor").is_some());
    assert!(row(&admin_list, "a1").get("accentColor").is_some());
    let default = admin_list["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["isDefault"] == true)
        .unwrap();
    assert!(default.get("accentColor").is_none(), "{default}");
    let (st, member_list) = call(f.addr, "GET", "/api/providers", MEMBER, "").await;
    assert_eq!(st, 200);
    assert!(row(&member_list, "s1").get("accentColor").is_none());
    assert!(row(&member_list, "m1").get("accentColor").is_some());
    assert!(row(&member_list, "m1")["accentColor"].is_null());

    // Auth matrix on a shared row: anon 401, member 403, admin 200.
    let (st, _) = call(
        f.addr,
        "PUT",
        "/api/providers/s1",
        ANON,
        r#"{"accentColor":"ink"}"#,
    )
    .await;
    assert_eq!(st, 401);
    let (st, _) = call(
        f.addr,
        "PUT",
        "/api/providers/s1",
        MEMBER,
        r#"{"accentColor":"ink"}"#,
    )
    .await;
    assert_eq!(st, 403);
    let (st, edited) = call(
        f.addr,
        "PUT",
        "/api/providers/s1",
        ADMIN,
        r#"{"accentColor":"ink"}"#,
    )
    .await;
    assert_eq!(st, 200, "{edited}");
    assert_eq!(edited["accentColor"], "ink");
    let shared_file = dir.path().join("shared-providers.json");
    assert_eq!(file_rows(&shared_file)[0]["accentColor"], "ink");
    let (_, again) = call(f.addr, "GET", "/api/providers", ADMIN, "").await;
    assert_eq!(row(&again, "s1")["accentColor"], "ink");
    // Another edit that leaves the accent out keeps it.
    let (st, kept) = call(
        f.addr,
        "PUT",
        "/api/providers/s1",
        ADMIN,
        r#"{"label":"Shared 2"}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(kept["accentColor"], "ink");

    // Anything outside brand | ink | grey | null is 400, and nothing changes.
    for bad in [
        r#""success""#,
        r#""warning""#,
        r#""danger""#,
        r#""muted""#,
        r#""Brand""#,
        "5",
        "true",
        r#"{}"#,
        r#""""#,
    ] {
        let (st, err) = call(
            f.addr,
            "PUT",
            "/api/providers/s1",
            ADMIN,
            &format!(r#"{{"accentColor":{bad}}}"#),
        )
        .await;
        assert_eq!(st, 400, "{bad}");
        assert_eq!(
            err["error"],
            "accentColor must be one of brand, ink, grey, or null"
        );
    }
    assert_eq!(file_rows(&shared_file)[0]["accentColor"], "ink");

    // A member's own row is the member's; null clears it from the file.
    for value in ["brand", "grey"] {
        let (st, mine) = call(
            f.addr,
            "PUT",
            "/api/providers/m1",
            MEMBER,
            &format!(r#"{{"accentColor":"{value}"}}"#),
        )
        .await;
        assert_eq!(st, 200, "{mine}");
        assert_eq!(mine["accentColor"], value);
    }
    let (st, cleared) = call(
        f.addr,
        "PUT",
        "/api/providers/m1",
        MEMBER,
        r#"{"accentColor":null}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert!(cleared["accentColor"].is_null());
    let member_file = dir.path().join("users").join(B).join("providers.json");
    assert!(file_rows(&member_file)[0].get("accentColor").is_none());
    // The default row stays uneditable.
    let (st, _) = call(
        f.addr,
        "PUT",
        "/api/providers/default",
        ADMIN,
        r#"{"accentColor":"ink"}"#,
    )
    .await;
    assert_eq!(st, 400);
}

/// Item 1 behind its flag: with `aiProviders` off nothing about accents appears or is stored.
#[tokio::test]
async fn accent_color_is_absent_with_the_flag_off() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    write_rows(
        dir.path(),
        serde_json::json!([]),
        serde_json::json!([{ "id": "a1", "label": "Admin own", "baseUrl": "http://127.0.0.1:9/v1", "apiKey": "" }]),
        serde_json::json!([]),
    );
    let f = front(dir.path(), false, false).await;
    let (st, listed) = call(f.addr, "GET", "/api/providers", ADMIN, "").await;
    assert_eq!(st, 200);
    assert!(row(&listed, "a1").get("accentColor").is_none());
    let (st, edited) = call(
        f.addr,
        "PUT",
        "/api/providers/a1",
        ADMIN,
        r#"{"accentColor":"ink"}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert!(edited.get("accentColor").is_none());
    let file = dir.path().join("users").join(A).join("providers.json");
    assert!(file_rows(&file)[0].get("accentColor").is_none());
}

const ENGINE_LISTING: &str = r#"{"version":"b7000","data":[
  {"id":"ok-model","status":{"value":"loaded"}},
  {"id":"bad-model","status":{"value":"unloaded","failed":true,"exit_code":1}},
  {"id":"odd-model","status":{"value":"unloaded","failed":true}},
  {"id":"org/model:Q4","status":{"value":"unloaded","failed":false,"exit_code":0}}
]}"#;

/// Items 2 and 3: the engine's load failures on the status models, readable by members, and no
/// version advisory (the server has no source for one).
#[tokio::test]
async fn status_models_carry_load_failures_and_no_advisory() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let (mock, _) = spawn_mock_http(200, "", ENGINE_LISTING.to_owned()).await;
    write_rows(
        dir.path(),
        serde_json::json!([{ "id": "s1", "label": "LAN engine", "baseUrl": format!("http://{mock}/v1"), "apiKey": "", "shared": true }]),
        serde_json::json!([]),
        serde_json::json!([]),
    );
    let f = front(dir.path(), true, false).await;
    let (st, _) = call(f.addr, "GET", "/api/providers/status", ANON, "").await;
    assert_eq!(st, 401);
    let (st, body) = call(f.addr, "GET", "/api/providers/status", MEMBER, "").await;
    assert_eq!(st, 200, "{body}");
    let entry = row(&body, "s1");
    assert_eq!(entry["status"], "ready");
    let models = entry["models"].as_array().unwrap();
    let model = |id: &str| models.iter().find(|m| m["id"] == id).unwrap();
    assert!(model("ok-model").get("failed").is_none());
    assert!(model("ok-model").get("failedReason").is_none());
    assert_eq!(model("bad-model")["failed"], true);
    assert_eq!(
        model("bad-model")["failedReason"],
        "The engine stopped while loading it (exit code 1)."
    );
    assert_eq!(model("odd-model")["failed"], true);
    assert_eq!(
        model("odd-model")["failedReason"],
        "The engine could not load it."
    );
    assert!(model("org/model:Q4").get("failed").is_none());
    // Item 3: no entry carries an advisory.
    for p in body["providers"].as_array().unwrap() {
        assert!(p.get("versionAdvisory").is_none(), "{p}");
    }
}

/// Item 4: names and roles for any signed-in account, never an address.
#[tokio::test]
async fn ai_machines_lists_names_only_for_signed_in_accounts() {
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    db.execute(
        "INSERT OR REPLACE INTO settings(key, value) VALUES('inference:machines', ?1)",
        [r#"{"version":1,"machines":[{"id":"modelhost","name":"MODELHOST","address":"http://10.250.0.133:18000"},{"id":"box","name":"10.0.0.9","address":"http://10.0.0.9:8080"},{"id":"n1","name":"apphost.lan","address":"http://10.0.0.21"},{"id":"n2","name":"10.69.133","address":"http://10.0.0.22"},{"id":"n3","name":"167772161","address":"http://10.0.0.23"},{"id":"n4","name":"10.0.0.1.","address":"http://10.0.0.24"},{"id":"n5","name":"fe80::1%eth0","address":"http://10.0.0.25"},{"id":"10.0.0.26","name":"Spare","address":"http://10.0.0.26"},{"id":"fe80::2%eth1","name":"Other","address":"http://10.0.0.27"}],"assignments":{}}"#],
    )
    .unwrap();
    let f = front(dir.path(), true, false).await;
    let (st, _) = call(f.addr, "GET", "/api/ai/machines", ANON, "").await;
    assert_eq!(st, 401);
    for who in [MEMBER, ADMIN] {
        let (st, body) = call(f.addr, "GET", "/api/ai/machines", who, "").await;
        assert_eq!(st, 200, "{body}");
        let text = body.to_string();
        for leak in [
            "10.250.0.133",
            "10.0.0.9",
            "10.0.0.",
            "apphost",
            ".lan",
            "10.69.133",
            "167772161",
            "fe80",
            "eth0",
            "eth1",
            "%",
            "127.0.0.1",
            "18000",
            "address",
            "baseUrl",
            "url",
            "http",
        ] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
        let machines = body["machines"].as_array().unwrap();
        for m in machines {
            let mut keys: Vec<&str> = m.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, ["id", "name", "roles"], "{m}");
            for role in m["roles"].as_array().unwrap() {
                assert!(role == "web" || role == "engine", "{m}");
            }
        }
        assert_eq!(
            body,
            serde_json::json!({"machines": [
                {"id": "web", "name": "synthetic-web", "roles": ["web"]},
                {"id": "engine", "name": "Engine", "roles": ["engine"]},
                {"id": "modelhost", "name": "MODELHOST", "roles": ["engine"]},
                {"id": "box", "name": "Machine", "roles": ["engine"]},
                {"id": "n1", "name": "Machine", "roles": ["engine"]},
                {"id": "n2", "name": "Machine", "roles": ["engine"]},
                {"id": "n3", "name": "Machine", "roles": ["engine"]},
                {"id": "n4", "name": "Machine", "roles": ["engine"]},
                {"id": "n5", "name": "Machine", "roles": ["engine"]},
                {"id": machines[9]["id"], "name": "Spare", "roles": ["engine"]},
                {"id": machines[10]["id"], "name": "Other", "roles": ["engine"]}
            ]})
        );
        // An id that reads as an address is listed as an opaque, stable id.
        for m in &machines[9..] {
            let id = m["id"].as_str().unwrap();
            assert!(id.starts_with("m-") && id.len() == 14, "{m}");
        }
        let (_, again) = call(f.addr, "GET", "/api/ai/machines", who, "").await;
        assert_eq!(again, body, "stable ids");
    }
    let (st, _) = call(f.addr, "POST", "/api/ai/machines", MEMBER, "{}").await;
    assert_eq!(st, 405);

    let off_dir = tempfile::tempdir().unwrap();
    seed(off_dir.path());
    let off = front(off_dir.path(), false, false).await;
    let (st, _) = call(off.addr, "GET", "/api/ai/machines", MEMBER, "").await;
    assert_eq!(st, 404);
    // Review round 2: the session gate comes before the flag, so a signed-out caller cannot tell
    // whether the flag is on (401 either way).
    let (st, _) = call(off.addr, "GET", "/api/ai/machines", ANON, "").await;
    assert_eq!(st, 401);
}

/// Review round 2: a provider row's `machineId` is shown through the same opaque mapping as
/// `/api/ai/machines`, and either form is accepted back and stored as the registry's own id.
#[tokio::test]
async fn provider_machine_ids_use_the_members_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    db.execute(
        "INSERT OR REPLACE INTO settings(key, value) VALUES('inference:machines', ?1)",
        [r#"{"version":1,"machines":[{"id":"10.0.0.26","name":"Spare","address":"http://10.0.0.26"}],"assignments":{}}"#],
    )
    .unwrap();
    write_rows(
        dir.path(),
        serde_json::json!([{ "id": "s1", "label": "LAN engine", "baseUrl": "http://10.0.0.26:8080/v1", "apiKey": "", "shared": true, "machineId": "10.0.0.26" }]),
        serde_json::json!([]),
        serde_json::json!([]),
    );
    let f = front(dir.path(), true, false).await;
    let (st, machines) = call(f.addr, "GET", "/api/ai/machines", MEMBER, "").await;
    assert_eq!(st, 200);
    let opaque = machines["machines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "Spare")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(opaque.starts_with("m-"), "{opaque}");
    for who in [MEMBER, ADMIN] {
        let (st, list) = call(f.addr, "GET", "/api/providers", who, "").await;
        assert_eq!(st, 200, "{list}");
        assert_eq!(row(&list, "s1")["machineId"], opaque.as_str(), "{list}");
    }
    // The opaque id is accepted back, and the row keeps the registry's id.
    let (st, edited) = call(
        f.addr,
        "PUT",
        "/api/providers/s1",
        ADMIN,
        &serde_json::json!({ "machineId": opaque }).to_string(),
    )
    .await;
    assert_eq!(st, 200, "{edited}");
    let stored = &file_rows(&dir.path().join("shared-providers.json"))[0];
    assert_eq!(stored["machineId"], "10.0.0.26");
    // So it is for a new row, whichever of the two ids it was asked with: the answer shows the opaque one.
    for asked in [opaque.as_str(), "10.0.0.26"] {
        let body = serde_json::json!({ "label": "Own engine", "baseUrl": "https://approved.example.com/v1", "driver": "openai-compatible", "machineId": asked });
        let (st, made) = call(f.addr, "POST", "/api/providers", MEMBER, &body.to_string()).await;
        assert_eq!(st, 200, "{made}");
        assert_eq!(made["machineId"], opaque.as_str(), "{made}");
        assert!(!made.to_string().contains("10.0.0.26"), "{made}");
        let own = file_rows(&dir.path().join("users").join(B).join("providers.json"));
        assert_eq!(own.last().unwrap()["machineId"], "10.0.0.26");
    }
    let (st, _) = call(
        f.addr,
        "PUT",
        "/api/providers/s1",
        ADMIN,
        r#"{"machineId":"m-000000000000"}"#,
    )
    .await;
    assert_eq!(st, 400);
}

fn prefs_file(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(path).unwrap()).unwrap()
        ["providers"]
        .clone()
}

/// Item 5: hide and favourite per model, its auth matrix, model ids with `/` and `:`, and the
/// choices surviving a restart. Review round 2: they live in their own files, never in the provider
/// files that hold the keys.
#[tokio::test]
async fn model_choices_round_trip_and_persist() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let (mock, _) = spawn_mock_http(200, "", ENGINE_LISTING.to_owned()).await;
    // `modelPrefs` on a row (only an unreleased build of this branch wrote it) is ignored.
    write_rows(
        dir.path(),
        serde_json::json!([{ "id": "s1", "label": "LAN engine", "baseUrl": format!("http://{mock}/v1"), "apiKey": "", "shared": true, "modelPrefs": {"ok-model": {"hidden": true}} }]),
        serde_json::json!([]),
        serde_json::json!([{ "id": "m1", "label": "Member own", "baseUrl": "https://approved.example.com/v1", "apiKey": "" }]),
    );
    let shared_file = dir.path().join("shared-providers.json");
    let member_file = dir.path().join("users").join(B).join("providers.json");
    let shared_prefs = dir.path().join("shared-provider-model-prefs.json");
    let member_prefs = dir
        .path()
        .join("users")
        .join(B)
        .join("provider-model-prefs.json");
    let shared_before = std::fs::read(&shared_file).unwrap();
    let member_before = std::fs::read(&member_file).unwrap();
    let encoded = "/api/providers/s1/models/org%2Fmodel%3AQ4";
    {
        let f = front(dir.path(), true, false).await;
        // Auth matrix: anon 401, a member on a shared row 403, an administrator 200.
        let (st, _) = call(f.addr, "PUT", encoded, ANON, r#"{"hidden":true}"#).await;
        assert_eq!(st, 401);
        let (st, err) = call(f.addr, "PUT", encoded, MEMBER, r#"{"hidden":true}"#).await;
        assert_eq!(st, 403, "{err}");
        assert!(!shared_prefs.exists(), "a refusal writes nothing");
        let (st, set) = call(f.addr, "PUT", encoded, ADMIN, r#"{"hidden":true}"#).await;
        assert_eq!(st, 200, "{set}");
        assert_eq!(
            set,
            serde_json::json!({"id": "org/model:Q4", "hidden": true, "favourite": false})
        );
        // A field left out keeps its value.
        let (st, set) = call(f.addr, "PUT", encoded, ADMIN, r#"{"favourite":true}"#).await;
        assert_eq!(st, 200);
        assert_eq!(
            set,
            serde_json::json!({"id": "org/model:Q4", "hidden": true, "favourite": true})
        );
        // A raw `:` in the segment is the same kind of id.
        let (st, set) = call(
            f.addr,
            "PUT",
            "/api/providers/s1/models/ok-model:latest",
            ADMIN,
            r#"{"favourite":true}"#,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(set["id"], "ok-model:latest");
        let (st, set) = call(
            f.addr,
            "PUT",
            "/api/providers/s1/models/bad-model",
            ADMIN,
            r#"{"hidden":true}"#,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(
            set,
            serde_json::json!({"id": "bad-model", "hidden": true, "favourite": false})
        );

        // Bodies and ids that are refused, with nothing written.
        let before = std::fs::read_to_string(&shared_prefs).unwrap();
        for (body, status) in [
            (r#"{"hidden":"yes"}"#, 400),
            (r#"{"favourite":1}"#, 400),
            ("[]", 400),
            ("nope", 400),
        ] {
            let (st, _) = call(f.addr, "PUT", encoded, ADMIN, body).await;
            assert_eq!(st, status, "{body}");
        }
        for path in [
            "/api/providers/s1/models/bad%ZZ",
            "/api/providers/s1/models/ctl%0A",
            // Review round 2: names a plain JS object would take for its own.
            "/api/providers/s1/models/__proto__",
            "/api/providers/s1/models/constructor",
            "/api/providers/s1/models/prototype",
            "/api/providers/s1/models/%5F%5Fproto%5F%5F",
            // The `lemonade` alias keeps its refusal.
            "/api/providers/lemonade/models/x",
        ] {
            let (st, _) = call(f.addr, "PUT", path, ADMIN, r#"{"hidden":true}"#).await;
            assert_eq!(st, 400, "{path}");
        }
        let (st, _) = call(
            f.addr,
            "PUT",
            "/api/providers/nope/models/x",
            ADMIN,
            r#"{"hidden":true}"#,
        )
        .await;
        assert_eq!(st, 404);
        // An administrator does not see a member's private row: 404.
        let (st, _) = call(
            f.addr,
            "PUT",
            "/api/providers/m1/models/x",
            ADMIN,
            r#"{"hidden":true}"#,
        )
        .await;
        assert_eq!(st, 404);
        let (st, _) = call(f.addr, "GET", encoded, ADMIN, "").await;
        assert_eq!(st, 405);
        // A raw `/` in the model id makes another path, which is not this route.
        let (st, _) = call(
            f.addr,
            "PUT",
            "/api/providers/s1/models/org/model",
            ADMIN,
            r#"{"hidden":true}"#,
        )
        .await;
        assert_ne!(st, 200);
        assert_eq!(std::fs::read_to_string(&shared_prefs).unwrap(), before);

        // The member's own private row is the member's, kept in the member's own prefs file.
        let (st, mine) = call(
            f.addr,
            "PUT",
            "/api/providers/m1/models/qa-cloud-chat",
            MEMBER,
            r#"{"favourite":true}"#,
        )
        .await;
        assert_eq!(st, 200, "{mine}");
        assert_eq!(
            mine,
            serde_json::json!({"id": "qa-cloud-chat", "hidden": false, "favourite": true})
        );
        assert_eq!(
            prefs_file(&member_prefs)["m1"]["qa-cloud-chat"],
            serde_json::json!({"favourite": true})
        );

        // Clearing both drops the model from the map.
        let (st, _) = call(
            f.addr,
            "PUT",
            "/api/providers/s1/models/bad-model",
            ADMIN,
            r#"{"hidden":false,"favourite":false}"#,
        )
        .await;
        assert_eq!(st, 200);
    }
    // The key files were never written: byte for byte as they were, with no `modelPrefs` added.
    assert_eq!(std::fs::read(&shared_file).unwrap(), shared_before);
    assert_eq!(std::fs::read(&member_file).unwrap(), member_before);
    assert!(file_rows(&member_file)[0].get("modelPrefs").is_none());
    assert!(!dir
        .path()
        .join("users")
        .join(A)
        .join("provider-model-prefs.json")
        .exists());
    // The shared choices, in their own file keyed by provider id then model id.
    let stored = prefs_file(&shared_prefs);
    assert_eq!(
        stored["s1"]["org/model:Q4"],
        serde_json::json!({"hidden": true, "favourite": true})
    );
    assert_eq!(
        stored["s1"]["ok-model:latest"],
        serde_json::json!({"favourite": true})
    );
    assert!(stored["s1"].get("bad-model").is_none());
    let text = std::fs::read_to_string(&shared_prefs).unwrap();
    assert!(
        !text.contains("apiKey") && !text.contains("baseUrl"),
        "{text}"
    );

    // A fresh server (a restart) reads them back onto the status models, for members too.
    let f = front(dir.path(), true, false).await;
    let (st, body) = call(f.addr, "GET", "/api/providers/status", MEMBER, "").await;
    assert_eq!(st, 200);
    let models = row(&body, "s1")["models"].as_array().unwrap().clone();
    let model = |id: &str| models.iter().find(|m| m["id"] == id).unwrap().clone();
    assert_eq!(model("org/model:Q4")["hidden"], true);
    assert_eq!(model("org/model:Q4")["favourite"], true);
    // The row's own (ignored) `modelPrefs` does not show.
    assert_eq!(model("ok-model")["hidden"], false);
    assert_eq!(model("ok-model")["favourite"], false);
    assert_eq!(model("bad-model")["hidden"], false);
    assert_eq!(model("bad-model")["failed"], true);

    // Removing a provider removes its choices, in the file they are in, and only its own.
    let (st, _) = call(
        f.addr,
        "PUT",
        "/api/providers/default/models/kept",
        ADMIN,
        r#"{"hidden":true}"#,
    )
    .await;
    assert_eq!(st, 200);
    let (st, _) = call(f.addr, "DELETE", "/api/providers/m1", MEMBER, "").await;
    assert_eq!(st, 200);
    assert!(prefs_file(&member_prefs).get("m1").is_none());
    assert!(prefs_file(&shared_prefs).get("s1").is_some());
    let (st, _) = call(f.addr, "DELETE", "/api/providers/s1", ADMIN, "").await;
    assert_eq!(st, 200);
    let left = prefs_file(&shared_prefs);
    assert!(left.get("s1").is_none(), "{left}");
    assert_eq!(left["default"]["kept"]["hidden"], true, "{left}");

    // With the flag off the route is 404 for every signed-in account.
    let off_dir = tempfile::tempdir().unwrap();
    seed(off_dir.path());
    let off = front(off_dir.path(), false, false).await;
    let (st, _) = call(off.addr, "PUT", encoded, ADMIN, r#"{"hidden":true}"#).await;
    assert_eq!(st, 404);
    // The session gate still comes first, as Node answered this path shape.
    let (st, _) = call(off.addr, "PUT", encoded, ANON, r#"{"hidden":true}"#).await;
    assert_eq!(st, 401);
}

/// noevia-rs#960: the default (engine) row's choices, kept in the shared prefs file under the
/// default row's id; administrators only, shown on `/api/providers/status`, kept across a restart.
/// Its other edits keep their refusals.
#[tokio::test]
async fn default_row_model_choices_are_kept_for_administrators() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    write_rows(
        dir.path(),
        serde_json::json!([]),
        serde_json::json!([]),
        serde_json::json!([]),
    );
    let shared_prefs = dir.path().join("shared-provider-model-prefs.json");
    {
        let f = front(dir.path(), true, false).await;
        let (st, _) = call(
            f.addr,
            "PUT",
            "/api/providers/default/models/ok-model",
            ANON,
            r#"{"hidden":true}"#,
        )
        .await;
        assert_eq!(st, 401);
        let (st, err) = call(
            f.addr,
            "PUT",
            "/api/providers/default/models/ok-model",
            MEMBER,
            r#"{"hidden":true}"#,
        )
        .await;
        assert_eq!(st, 403, "{err}");
        assert!(!shared_prefs.exists(), "a refusal writes nothing");
        let (st, set) = call(
            f.addr,
            "PUT",
            "/api/providers/default/models/ok-model",
            ADMIN,
            r#"{"hidden":true}"#,
        )
        .await;
        assert_eq!(st, 200, "{set}");
        assert_eq!(
            set,
            serde_json::json!({"id": "ok-model", "hidden": true, "favourite": false})
        );
        let (st, set) = call(
            f.addr,
            "PUT",
            "/api/providers/default/models/org%2Fmodel%3AQ4",
            ADMIN,
            r#"{"favourite":true}"#,
        )
        .await;
        assert_eq!(st, 200, "{set}");
        // Status shows them at once, for members too.
        for who in [MEMBER, ADMIN] {
            let (st, body) = call(f.addr, "GET", "/api/providers/status", who, "").await;
            assert_eq!(st, 200, "{body}");
            let models = row(&body, "default")["models"].as_array().unwrap().clone();
            let model = |id: &str| models.iter().find(|m| m["id"] == id).unwrap().clone();
            assert_eq!(model("ok-model")["hidden"], true, "{body}");
            assert_eq!(model("ok-model")["favourite"], false);
            assert_eq!(model("org/model:Q4")["favourite"], true);
            assert_eq!(model("bad-model")["hidden"], false);
        }
        // The default row's other edits keep their refusal.
        let (st, _) = call(
            f.addr,
            "PUT",
            "/api/providers/default",
            ADMIN,
            r#"{"accentColor":"ink"}"#,
        )
        .await;
        assert_eq!(st, 400);
    }
    assert_eq!(
        prefs_file(&shared_prefs)["default"]["ok-model"],
        serde_json::json!({"hidden": true})
    );
    assert!(
        !dir.path().join("shared-providers.json").exists() || {
            let rows = file_rows(&dir.path().join("shared-providers.json"));
            rows.is_empty()
        }
    );
    // A fresh server reads them back.
    let f = front(dir.path(), true, false).await;
    let (st, body) = call(f.addr, "GET", "/api/providers/status", MEMBER, "").await;
    assert_eq!(st, 200);
    let models = row(&body, "default")["models"].as_array().unwrap().clone();
    let model = |id: &str| models.iter().find(|m| m["id"] == id).unwrap().clone();
    assert_eq!(model("ok-model")["hidden"], true);
    assert_eq!(model("org/model:Q4")["favourite"], true);
}
