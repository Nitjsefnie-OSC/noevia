//! Integration tests for S2a: provider drivers, driver/machineId row fields,
//! status poller/endpoint, SSRF enforcement through shared probe, and aiProviders flag gate.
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

fn env_once() {
    ENV.call_once(|| {
        std::env::set_var("DEFAULT_PROVIDER_LABEL", "Synthetic engine");
        std::env::set_var("INFERENCE_BASE_URL", "http://127.0.0.1:9");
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
    app: Arc<App>,
    addr: std::net::SocketAddr,
    dir: std::path::PathBuf,
}

async fn front(dir: &std::path::Path, ai_providers: bool, chatgpt_oauth: bool) -> Front {
    front_env(dir, ai_providers, chatgpt_oauth, &[]).await
}

/// [`front`] with more settings (`extra`).
async fn front_env(
    dir: &std::path::Path,
    ai_providers: bool,
    chatgpt_oauth: bool,
    extra: &[(&'static str, &str)],
) -> Front {
    env_once();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", dir.display().to_string()),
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
    env.extend(extra.iter().map(|(k, v)| (*k, (*v).to_string())));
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
    let kept = Arc::clone(&app);
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    Front {
        app: kept,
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

#[tokio::test]
async fn drivers_list_shape_and_auth() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;

    let (st, feat) = call(f.addr, "GET", "/api/features", ADMIN, "").await;
    assert_eq!(st, 200);
    assert_eq!(feat["flags"]["aiProviders"], true);

    let (st, _) = call(f.addr, "GET", "/api/providers/drivers", "", "").await;
    assert_eq!(st, 401);

    let (st, _) = call(f.addr, "POST", "/api/providers/drivers", MEMBER, "{}").await;
    assert_eq!(st, 405);

    let (st, body) = call(f.addr, "GET", "/api/providers/drivers", MEMBER, "").await;
    assert_eq!(st, 200);
    let drivers = body["drivers"].as_array().unwrap();
    let ids: Vec<&str> = drivers.iter().map(|d| d["id"].as_str().unwrap()).collect();
    for expected in [
        "noevia-engine",
        "chatgpt",
        "anthropic",
        "openai",
        "gemini",
        "openrouter",
        "openai-compatible",
        "unsloth-studio",
        "ollama",
        "lm-studio",
        "vllm",
    ] {
        assert!(ids.contains(&expected), "missing driver {expected}");
    }

    let featured_count = drivers.iter().filter(|d| d["featured"] == true).count();
    assert_eq!(featured_count, 7);

    let unsloth = drivers
        .iter()
        .find(|d| d["id"] == "unsloth-studio")
        .unwrap();
    assert_eq!(unsloth["featured"], false);
    assert_eq!(unsloth["defaultPort"], 8888);
    assert_eq!(unsloth["keyRequired"], false);

    let ollama = drivers.iter().find(|d| d["id"] == "ollama").unwrap();
    assert_eq!(ollama["defaultPort"], 11434);
    let lms = drivers.iter().find(|d| d["id"] == "lm-studio").unwrap();
    assert_eq!(lms["defaultPort"], 1234);
    let vllm = drivers.iter().find(|d| d["id"] == "vllm").unwrap();
    assert_eq!(vllm["defaultPort"], 8000);

    let openai = drivers.iter().find(|d| d["id"] == "openai").unwrap();
    assert_eq!(openai["keyRequired"], true);
    assert_eq!(openai["defaultBaseUrl"], "https://api.openai.com/v1");
    let fields = openai["fields"].as_array().unwrap();
    assert!(fields
        .iter()
        .any(|f| f["key"] == "apiKey" && f["kind"] == "secret" && f["required"] == true));
}

#[tokio::test]
async fn post_and_put_validate_driver_and_machine_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    db.execute(
        "INSERT OR REPLACE INTO settings(key, value) VALUES('inference:machines', ?1)",
        [r#"{"version":1,"machines":[{"id":"gpu-box-1","name":"MODELHOST","address":"http://10.0.0.2:18080"}],"assignments":{}}"#],
    )
    .unwrap();
    let f = front(dir.path(), true, false).await;

    // Unknown driver -> 400
    let (st, err) = call(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"Bad","baseUrl":"http://127.0.0.1:9/v1","driver":"no-such-driver"}"#,
    )
    .await;
    assert_eq!(st, 400);
    assert_eq!(err["error"], "unknown driver");

    // Unknown machineId -> 400
    let (st, err) = call(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"BadM","baseUrl":"http://127.0.0.1:9/v1","driver":"vllm","machineId":"missing-box"}"#,
    )
    .await;
    assert_eq!(st, 400);
    assert_eq!(err["error"], "unknown machineId");

    // Valid driver + added machineId -> 200
    let (st, created) = call(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"Local vLLM","baseUrl":"http://10.0.0.2:8000/v1","driver":"vllm","machineId":"gpu-box-1"}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(created["driver"], "vllm");
    assert_eq!(created["machineId"], "gpu-box-1");
    let pid = created["id"].as_str().unwrap().to_owned();

    // Cloud driver without machineId -> defaults to "web"
    let (st, cloud) = call(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"OpenAI","baseUrl":"https://api.openai.com/v1","driver":"openai","apiKey":"sk-test-1234567890"}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(cloud["driver"], "openai");
    assert_eq!(cloud["machineId"], "web");

    // PUT invalid driver -> 400
    let (st, _) = call(
        f.addr,
        "PUT",
        &format!("/api/providers/{pid}"),
        ADMIN,
        r#"{"driver":"bogus"}"#,
    )
    .await;
    assert_eq!(st, 400);

    // PUT invalid machineId -> 400
    let (st, _) = call(
        f.addr,
        "PUT",
        &format!("/api/providers/{pid}"),
        ADMIN,
        r#"{"machineId":"bogus"}"#,
    )
    .await;
    assert_eq!(st, 400);

    // PUT valid driver + machineId -> 200
    let (st, updated) = call(
        f.addr,
        "PUT",
        &format!("/api/providers/{pid}"),
        ADMIN,
        r#"{"driver":"ollama","machineId":"web"}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(updated["driver"], "ollama");
    assert_eq!(updated["machineId"], "web");
}

#[tokio::test]
async fn legacy_row_round_trip_and_inferred_driver() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let shared_file = dir.path().join("shared-providers.json");
    let shared_before = r#"{"providers":[{"id":"legacy-shared","label":"Legacy Shared","baseUrl":"http://127.0.0.1:9/v1","apiKey":"","shared":true}]}"#;
    std::fs::write(&shared_file, shared_before).unwrap();

    let user_file = dir.path().join("users").join(A).join("providers.json");
    let user_before = r#"{"providers":[{"id":"chatgpt","kind":"chatgpt-oauth","label":"ChatGPT","baseUrl":"https://chatgpt.com/backend-api/codex","apiKey":"","external":true},{"id":"legacy-priv","label":"Legacy Priv","baseUrl":"http://127.0.0.1:9/v1","apiKey":""}]}"#;
    std::fs::write(&user_file, user_before).unwrap();

    let f = front(dir.path(), true, true).await;

    let (st, body) = call(f.addr, "GET", "/api/providers", ADMIN, "").await;
    assert_eq!(st, 200);
    let rows = body["providers"].as_array().unwrap();

    let def = rows.iter().find(|r| r["isDefault"] == true).unwrap();
    assert_eq!(def["driver"], "noevia-engine");
    assert_eq!(def["machineId"], "engine");

    let cg = rows.iter().find(|r| r["id"] == "chatgpt").unwrap();
    assert_eq!(cg["driver"], "chatgpt");
    assert_eq!(cg["machineId"], "web");

    let sh = rows.iter().find(|r| r["id"] == "legacy-shared").unwrap();
    assert_eq!(sh["driver"], "openai-compatible");
    assert!(sh["machineId"].is_null());

    let pr = rows.iter().find(|r| r["id"] == "legacy-priv").unwrap();
    assert_eq!(pr["driver"], "openai-compatible");
    assert!(pr["machineId"].is_null());

    // Files on disk must NOT be rewritten on read.
    assert_eq!(
        std::fs::read_to_string(&shared_file).unwrap(),
        shared_before
    );
    assert_eq!(std::fs::read_to_string(&user_file).unwrap(), user_before);

    // Editing another field preserves round-trip without error.
    let (st, edited) = call(
        f.addr,
        "PUT",
        "/api/providers/legacy-priv",
        ADMIN,
        r#"{"label":"Legacy Priv Renamed"}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(edited["label"], "Legacy Priv Renamed");
    assert_eq!(edited["driver"], "openai-compatible");
}

#[tokio::test]
async fn status_reports_ready_401_and_unreachable_and_model_kind() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());

    let (ready_addr, _) = spawn_mock_http(
        200,
        "",
        r#"{"version":"2.4.0","data":[{"id":"m-chat"},{"id":"m-emb","object":"embedding"}]}"#
            .to_owned(),
    )
    .await;
    let (unauth_addr, _) = spawn_mock_http(401, "", r#"{"error":"unauthorized"}"#.to_owned()).await;
    // Ephemeral port that is immediately closed -> unreachable.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);

    std::fs::write(
        dir.path().join("shared-providers.json"),
        serde_json::json!({
            "providers": [
                { "id": "p-ready", "label": "Ready", "baseUrl": format!("http://{ready_addr}/v1"), "apiKey": "", "shared": true },
                { "id": "p-401", "label": "Unauth", "baseUrl": format!("http://{unauth_addr}/v1"), "apiKey": "", "shared": true },
                { "id": "p-dead", "label": "Dead", "baseUrl": format!("http://{dead_addr}/v1"), "apiKey": "", "shared": true }
            ]
        })
        .to_string(),
    )
    .unwrap();

    // Admin private provider should NOT be visible to member B.
    std::fs::write(
        dir.path().join("users").join(A).join("providers.json"),
        serde_json::json!({
            "providers": [
                { "id": "admin-only", "label": "AdminOnly", "baseUrl": format!("http://{ready_addr}/v1"), "apiKey": "" }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let f = front(dir.path(), true, false).await;
    let (st, body) = call(f.addr, "GET", "/api/providers/status", MEMBER, "").await;
    assert_eq!(st, 200);
    let list = body["providers"].as_array().unwrap();
    assert!(list.iter().all(|p| p["id"] != "admin-only"));

    let ready = list.iter().find(|p| p["id"] == "p-ready").unwrap();
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["version"], "2.4.0");
    assert!(ready["checkedAt"].as_u64().unwrap() > 0);
    let models = ready["models"].as_array().unwrap();
    assert_eq!(models[0]["id"], "m-chat");
    assert_eq!(models[0]["kind"], "chat");
    assert_eq!(models[1]["id"], "m-emb");
    assert_eq!(models[1]["kind"], "embedding");

    let unauth = list.iter().find(|p| p["id"] == "p-401").unwrap();
    assert_eq!(unauth["status"], "error");
    assert_eq!(unauth["error"], "provider returned 401");

    let dead = list.iter().find(|p| p["id"] == "p-dead").unwrap();
    assert_eq!(dead["status"], "error");
    assert!(dead["error"].as_str().is_some());
}

#[tokio::test]
async fn ssrf_rules_hold_through_shared_probe() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());

    let (redir_addr, _) =
        spawn_mock_http(302, "Location: http://127.0.0.1:9/\r\n", String::new()).await;
    let (disallowed_addr, disallowed_hits) =
        spawn_mock_http(200, "", r#"{"data":[{"id":"secret"}]}"#.to_owned()).await;

    std::fs::write(
        dir.path().join("shared-providers.json"),
        serde_json::json!({
            "providers": [
                { "id": "p-redir", "label": "Redir", "baseUrl": format!("http://{redir_addr}/v1"), "apiKey": "", "shared": true }
            ]
        })
        .to_string(),
    )
    .unwrap();
    // Member-owned row pointing at a non-allowed origin.
    std::fs::write(
        dir.path().join("users").join(B).join("providers.json"),
        serde_json::json!({
            "providers": [
                { "id": "m-ssrf", "label": "Disallowed", "baseUrl": format!("http://{disallowed_addr}/v1"), "apiKey": "" }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let f = front(dir.path(), true, false).await;

    // 1. POST /api/providers/test refuses redirect (admin).
    let (st, _) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        ADMIN,
        &serde_json::json!({ "baseUrl": format!("http://{redir_addr}/v1") }).to_string(),
    )
    .await;
    assert_eq!(st, 502);

    // 2. POST /api/providers/test refuses an address a member does not own (noevia-rs#934).
    let (st, _) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        MEMBER,
        &serde_json::json!({ "baseUrl": format!("http://{disallowed_addr}/v1") }).to_string(),
    )
    .await;
    assert_eq!(st, 403);
    assert_eq!(disallowed_hits.load(Ordering::SeqCst), 0);

    // 3. GET /api/providers/status enforces both redirect refusal and member-origin rule.
    let (st, body) = call(f.addr, "GET", "/api/providers/status", MEMBER, "").await;
    assert_eq!(st, 200);
    let list = body["providers"].as_array().unwrap();
    let redir = list.iter().find(|p| p["id"] == "p-redir").unwrap();
    assert_eq!(redir["status"], "error");
    let ssrf = list.iter().find(|p| p["id"] == "m-ssrf").unwrap();
    assert_eq!(ssrf["status"], "error");
    assert_eq!(disallowed_hits.load(Ordering::SeqCst), 0);
}

/// The page words what an account sees of a chat by `signInHistory`: told only while turns on a sign-in can carry it.
#[tokio::test]
async fn the_page_is_told_whether_earlier_messages_go_along() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    for (turns, history, told) in [("1", "1", true), ("1", "0", false), ("0", "1", false)] {
        let env: [(&'static str, &str); 3] = [
            ("NOEVIA_FEATURE_CLI_SIGN_IN", "1"),
            ("NOEVIA_FEATURE_CLI_TURNS", turns),
            ("NOEVIA_FEATURE_SIGN_IN_HISTORY", history),
        ];
        let f = front_env(dir.path(), true, false, &env).await;
        let (st, feat) = call(f.addr, "GET", "/api/features", MEMBER, "").await;
        assert_eq!(st, 200);
        assert_eq!(
            feat["flags"]
                .get("signInHistory")
                .is_some_and(|v| v == true),
            told,
            "turns {turns}, history {history}"
        );
    }
}

#[tokio::test]
async fn flag_off_preserves_old_responses() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), false, false).await;

    let (st, feat) = call(f.addr, "GET", "/api/features", ADMIN, "").await;
    assert_eq!(st, 200);
    assert!(feat["flags"].get("aiProviders").is_none());

    let (st, _) = call(f.addr, "GET", "/api/providers/drivers", ADMIN, "").await;
    assert_eq!(st, 404);

    let (st, _) = call(f.addr, "GET", "/api/providers/status", ADMIN, "").await;
    assert_eq!(st, 404);

    let (st, created) = call(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"Compat","baseUrl":"http://127.0.0.1:9/v1","driver":"ollama","machineId":"web"}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert!(created.get("driver").is_none());
    assert!(created.get("machineId").is_none());

    let (st, listed) = call(f.addr, "GET", "/api/providers", ADMIN, "").await;
    assert_eq!(st, 200);
    for row in listed["providers"].as_array().unwrap() {
        assert!(row.get("driver").is_none());
        assert!(row.get("machineId").is_none());
    }
}

/// noevia#4074: a ChatGPT sign-in is pickable in the status only for its owner's browser, as in the listing.
#[tokio::test]
async fn a_chatgpt_sign_in_is_marked_in_the_status_only_for_a_browser() {
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    db.execute(
        "INSERT INTO chatgpt_oauth_tokens(user_id,data_enc,state,updated_at) VALUES(?1,'synthetic','connected',1)",
        [B],
    )
    .unwrap();
    std::fs::write(
        dir.path().join("users").join(B).join("providers.json"),
        r#"{"providers":[{"id":"chatgpt","kind":"chatgpt-oauth","label":"ChatGPT","baseUrl":"https://chatgpt.com/backend-api/codex","apiKey":"","external":true}]}"#,
    )
    .unwrap();
    let per_chat: [(&'static str, &str); 1] = [("NOEVIA_FEATURE_PER_CHAT_MODEL", "1")];
    let on = front_env(dir.path(), true, true, &per_chat).await;
    for browser in [true, false] {
        let status = noevia_server::provider_status::status_for_caller(
            &on.app,
            on.dir.clone(),
            B,
            false,
            browser,
        )
        .await;
        let text = js_json::stringify(&status).unwrap();
        assert!(
            text.contains(r#""id":"chatgpt""#) && text.contains(r#""status":"ready""#),
            "{text}"
        );
        assert_eq!(text.contains("provider:chatgpt"), browser, "{text}");
    }
}

/// noevia#4074: `chatSource` and `pickable` mark what a chat may pick: provider rows other than the engine's
/// that are turned on, and their chat models that can be sent. Only with `perChatModel` on.
#[tokio::test]
async fn the_rows_and_chat_models_a_chat_may_pick_are_marked() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let (ready_addr, _) = spawn_mock_http(
        200,
        "",
        r#"{"data":[{"id":"vendor/m-chat"},{"id":"m-emb","object":"embedding"},{"id":"not a pick"},{"id":"m-broken","status":{"failed":true,"exit_code":1}}]}"#
            .to_owned(),
    )
    .await;
    let base = format!("http://{ready_addr}/v1");
    std::fs::write(
        dir.path().join("shared-providers.json"),
        serde_json::json!({ "providers": [
            { "id": "p-ready", "label": "Ready", "baseUrl": base, "apiKey": "", "shared": true },
            { "id": "p-off", "label": "Off", "baseUrl": base, "apiKey": "", "shared": true, "enabled": false },
        ]})
        .to_string(),
    )
    .unwrap();

    let by_id = |list: &serde_json::Value, id: &str| -> serde_json::Value {
        list["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap_or_else(|| panic!("{id}: {list}"))
            .clone()
    };
    let per_chat: [(&'static str, &str); 1] = [("NOEVIA_FEATURE_PER_CHAT_MODEL", "1")];
    let on = front_env(dir.path(), true, false, &per_chat).await;
    let (st, rows) = call(on.addr, "GET", "/api/providers", MEMBER, "").await;
    assert_eq!(st, 200, "{rows}");
    assert_eq!(
        by_id(&rows, "p-ready")["chatSource"],
        "provider:p-ready",
        "{rows}"
    );
    assert!(by_id(&rows, "p-off").get("chatSource").is_none(), "{rows}");
    assert!(
        by_id(&rows, "default").get("chatSource").is_none(),
        "{rows}"
    );

    // The first read probes, the second answers from the cache: the same marks both times.
    for _ in 0..2 {
        let (st, status) = call(on.addr, "GET", "/api/providers/status", MEMBER, "").await;
        assert_eq!(st, 200, "{status}");
        let models = by_id(&status, "p-ready")["models"].clone();
        assert_eq!(models[0]["id"], "vendor/m-chat", "{status}");
        assert_eq!(models[0]["pickable"], true, "{status}");
        assert_eq!(
            by_id(&status, "p-ready")["chatSource"],
            "provider:p-ready",
            "{status}"
        );
        assert!(models[1].get("pickable").is_none(), "an embedder: {status}");
        assert!(models[2].get("pickable").is_none(), "not a pick: {status}");
        assert_eq!(
            (&models[3]["kind"], &models[3]["failed"]),
            (&"chat".into(), &true.into()),
            "{status}"
        );
        assert!(
            models[3].get("pickable").is_none(),
            "failed to load: {status}"
        );
        assert!(
            !by_id(&status, "default").to_string().contains("chatSource"),
            "{status}"
        );
        assert!(!by_id(&status, "p-off").to_string().contains("chatSource"));
    }

    let off = front(dir.path(), true, false).await;
    for path in ["/api/providers", "/api/providers/status"] {
        let (st, body) = call(off.addr, "GET", path, MEMBER, "").await;
        assert_eq!(st, 200, "{body}");
        let text = body.to_string();
        assert!(
            !text.contains("chatSource") && !text.contains("pickable"),
            "{path}: {body}"
        );
    }
}
