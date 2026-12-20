//! noevia-rs#934 and #935 through the real front: the shared provider probe's address policy
//! (`POST /api/providers/test`, the status poller, `POST /api/providers/discover`) and what
//! `GET /api/providers` and `GET /api/providers/status` show to a member.
//!
//! No test reaches the network: names resolve through the resolver seam
//! (`provider_routes::hooks::DISCOVER_RESOLVER`), every stub listens on 127.0.0.1:0, and every
//! name used here has a 64-character first label, which no resolver will send as a query (a DNS
//! label is at most 63), so a build without the seam fails the lookup locally instead.
//! Synthetic accounts, keys and addresses only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    dead_code
)]

use noevia_server::{
    config::Config,
    provider_routes,
    serve::{serve, Limits},
    App,
};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const ADMIN: &str = "cowork_session=admin-token; cowork_csrf=csrf";
const MEMBER: &str = "cowork_session=member-token; cowork_csrf=csrf";
const KEY: [u8; 32] = [7; 32];
const NOT_ALLOWED: &str = "This address cannot be checked from the server: only loopback, private network and registered machine addresses, or a saved provider's own address.";

/// `<64 x c>.invalid`: never sent to a resolver (see the module docs).
fn name(c: char) -> String {
    format!("{}.invalid", c.to_string().repeat(64))
}

/// One stub for the whole binary on 127.0.0.1:0, on its own thread (it outlives each test's
/// runtime): a model list for every request, its hits and the Host headers it saw. Its origin is
/// the one origin members may connect to (MEMBER_OUTBOUND_ORIGINS, read per request).
struct Stub {
    addr: std::net::SocketAddr,
    hits: AtomicUsize,
    /// Every request's head, lower-cased.
    seen: Mutex<Vec<String>>,
}

fn stub() -> &'static Stub {
    static STUB: OnceLock<&'static Stub> = OnceLock::new();
    STUB.get_or_init(|| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stub: &'static Stub = Box::leak(Box::new(Stub {
            addr: listener.local_addr().unwrap(),
            hits: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
        }));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                stub.hits.fetch_add(1, Ordering::SeqCst);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                stub.seen.lock().unwrap().push(req);
                let body = r#"{"data":[{"id":"stub-model"}]}"#;
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        stub
    })
}

static ENV: Once = Once::new();

fn env_once() {
    ENV.call_once(|| {
        std::env::set_var("DEFAULT_PROVIDER_LABEL", "Synthetic engine");
        std::env::set_var("INFERENCE_BASE_URL", "http://127.0.0.1:9");
        std::env::set_var("INFERENCE_API_KEY", "sk-default-secret-0000");
        std::env::set_var("MODEL_MANAGER_KIND", "llamacpp");
        std::env::set_var(
            "MEMBER_OUTBOUND_ORIGINS",
            format!("http://127.0.0.1:{}", stub().addr.port()),
        );
    });
}

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn seal(plain: &str, n: u8) -> String {
    secret_envelope::seal(&KEY, &[n; 12], plain.as_bytes(), None).unwrap()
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
}

async fn front(dir: &std::path::Path) -> Front {
    env_once();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let env = HashMap::from([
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
        ("NOEVIA_FEATURE_AI_PROVIDERS", "1".to_string()),
        ("NOEVIA_FEATURE_CHATGPT_OAUTH", "0".to_string()),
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
    Front { addr }
}

async fn call(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
) -> (u16, serde_json::Value) {
    let csrf = if method == "GET" {
        String::new()
    } else {
        format!("Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n")
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{csrf}\r\n{body}",
        body.len()
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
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

/// A one-off stub on 127.0.0.1:0 answering `status` with `headers` and `body`, and its hits.
async fn one_stub(
    status: &'static str,
    headers: String,
    body: &'static str,
) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let headers = headers.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (addr, hits)
}

fn resolve(dir: &std::path::Path, answers: Vec<(String, Vec<IpAddr>)>) {
    provider_routes::hooks::DISCOVER_RESOLVER
        .lock()
        .unwrap()
        .push((dir.to_path_buf(), answers));
}

fn test_body(base: &str) -> String {
    serde_json::json!({ "baseUrl": base }).to_string()
}

const METADATA: IpAddr = IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254));
/// TEST-NET-3: a public address that is never connected to here.
const PUBLIC: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));

// ---------------------------------------------------------------------------------------------
// #934 gate tests.

#[tokio::test]
async fn gate_934_a_name_resolving_to_cloud_metadata_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let meta = name('m');
    let mixed = name('x');
    resolve(
        d.path(),
        vec![
            (meta.clone(), vec![METADATA]),
            // One refused address among allowed ones refuses the name.
            (
                mixed.clone(),
                vec![IpAddr::V4(Ipv4Addr::LOCALHOST), METADATA],
            ),
        ],
    );
    let f = front(d.path()).await;
    let (status, body) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        ADMIN,
        &test_body(&format!("http://{meta}/v1")),
    )
    .await;
    assert_eq!(
        (status, &body["error"]),
        (400, &serde_json::json!(NOT_ALLOWED)),
        "{body}"
    );
    let (status, body) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        ADMIN,
        &test_body(&format!("http://{mixed}:{}/v1", stub().addr.port())),
    )
    .await;
    assert_eq!(
        (status, &body["error"]),
        (400, &serde_json::json!(NOT_ALLOWED)),
        "{body}"
    );
}

#[tokio::test]
async fn gate_934_a_public_ip_is_refused_for_a_non_owned_target() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let public = name('p');
    resolve(d.path(), vec![(public.clone(), vec![PUBLIC])]);
    let f = front(d.path()).await;
    let (status, body) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        ADMIN,
        &test_body(&format!("http://{public}/v1")),
    )
    .await;
    assert_eq!(
        (status, &body["error"]),
        (400, &serde_json::json!(NOT_ALLOWED)),
        "{body}"
    );
}

#[tokio::test]
async fn gate_934_a_member_testing_an_address_it_does_not_own_gets_403() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f = front(d.path()).await;
    let base = format!("http://{}/v1", stub().addr);
    std::fs::write(
        d.path().join("shared-providers.json"),
        serde_json::json!({"providers":[{"id":"team","label":"Team","baseUrl":base,"apiKey":"","shared":true}]}).to_string(),
    )
    .unwrap();
    std::fs::write(
        d.path().join("users").join(B).join("providers.json"),
        serde_json::json!({"providers":[{"id":"mine","label":"Mine","baseUrl":base,"apiKey":seal("sk-member-own-4321", 3)}]}).to_string(),
    )
    .unwrap();
    // The stub is shared by the tests running alongside: a refused request is told by its key.
    const MARK: &str = "sk-refused-marker-9934";
    // A typed address, even the one origin members are approved for, is not a row it owns.
    let typed = serde_json::json!({ "baseUrl": base, "apiKey": MARK }).to_string();
    let (status, body) = call(f.addr, "POST", "/api/providers/test", MEMBER, &typed).await;
    assert_eq!(
        (status, &body["error"]),
        (403, &serde_json::json!("administrator required")),
        "{body}"
    );
    // Nor is a shared row, named or not.
    let shared =
        serde_json::json!({ "baseUrl": base, "providerId": "team", "apiKey": MARK }).to_string();
    let (status, _) = call(f.addr, "POST", "/api/providers/test", MEMBER, &shared).await;
    assert_eq!(status, 403);
    // Nor an own row's id with another address.
    let moved = serde_json::json!({ "baseUrl": "http://127.0.0.1:9/v1", "providerId": "mine", "apiKey": MARK }).to_string();
    let (status, _) = call(f.addr, "POST", "/api/providers/test", MEMBER, &moved).await;
    assert_eq!(status, 403);
    assert!(
        !stub().seen.lock().unwrap().iter().any(|r| r.contains(MARK)),
        "a refused target is never contacted"
    );
    // Its own private row at its stored address: probed.
    let own = serde_json::json!({ "baseUrl": base, "providerId": "mine" }).to_string();
    let (status, body) = call(f.addr, "POST", "/api/providers/test", MEMBER, &own).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["models"], serde_json::json!(["stub-model"]));
    assert!(stub()
        .seen
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.contains("authorization: bearer sk-member-own-4321")));
}

// ---------------------------------------------------------------------------------------------
// #934: more of the policy.

#[tokio::test]
async fn a_name_is_resolved_once_and_the_connection_goes_to_the_checked_address() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let rebind = name('r');
    // The first lookup answers loopback, any later one the metadata address.
    resolve(
        d.path(),
        vec![
            (rebind.clone(), vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            (rebind.clone(), vec![METADATA]),
        ],
    );
    let f = front(d.path()).await;
    let port = stub().addr.port();
    let (status, body) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        ADMIN,
        &test_body(&format!("http://{rebind}:{port}/v1")),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["models"], serde_json::json!(["stub-model"]));
    // Exactly one lookup was made: the second answer is still waiting.
    let left = provider_routes::hooks::DISCOVER_RESOLVER
        .lock()
        .unwrap()
        .iter()
        .find(|(dir, _)| dir == d.path())
        .map(|(_, e)| e.iter().filter(|(h, _)| *h == rebind).count());
    assert_eq!(left, Some(1));
    // The request went to the checked address under its own name.
    let host = format!("host: {rebind}:{port}");
    assert!(stub()
        .seen
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.contains(&host)));
}

#[tokio::test]
async fn a_redirect_is_never_followed() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let (target, target_hits) = one_stub("200 OK", String::new(), r#"{"data":[{"id":"x"}]}"#).await;
    let (redirect, redirect_hits) = one_stub(
        "302 Found",
        format!("Location: http://{target}/v1/models\r\n"),
        "",
    )
    .await;
    let f = front(d.path()).await;
    let (status, body) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        ADMIN,
        &test_body(&format!("http://{redirect}/v1")),
    )
    .await;
    assert_eq!(
        (status, &body["error"]),
        (502, &serde_json::json!("fetch failed"))
    );
    assert_eq!(redirect_hits.load(Ordering::SeqCst), 1);
    assert_eq!(target_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_status_poller_refuses_a_stored_row_whose_name_resolves_to_cloud_metadata() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let meta = name('s');
    resolve(d.path(), vec![(meta.clone(), vec![METADATA])]);
    std::fs::write(
        d.path().join("shared-providers.json"),
        serde_json::json!({"providers":[{"id":"meta","label":"Meta","baseUrl":format!("http://{meta}/v1"),"apiKey":"","shared":true}]}).to_string(),
    )
    .unwrap();
    let f = front(d.path()).await;
    let (status, body) = call(f.addr, "GET", "/api/providers/status", ADMIN, "").await;
    assert_eq!(status, 200, "{body}");
    let row = body["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "meta")
        .unwrap()
        .clone();
    assert_eq!(row["status"], "error", "{row}");
    assert_eq!(row["reason"], "not_allowed", "{row}");
}

#[tokio::test]
async fn discover_skips_a_registered_machine_that_resolves_to_link_local() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let ll = name('l');
    // Loopback first: a build that allowed link-local would connect to the stub, never elsewhere.
    resolve(
        d.path(),
        vec![(
            ll.clone(),
            vec![
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1)),
            ],
        )],
    );
    db.execute(
        "INSERT INTO settings(key, value) VALUES('inference:machines', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [serde_json::json!({"version":1,"machines":[
            {"id":"m-ll","name":"Link local","address":format!("http://{ll}")}
        ],"assignments":{}})
        .to_string()],
    )
    .unwrap();
    provider_routes::hooks::DISCOVER_PORTS
        .lock()
        .unwrap()
        .push((d.path().to_path_buf(), vec![("ollama", stub().addr.port())]));
    let f = front(d.path()).await;
    let (status, body) = call(f.addr, "POST", "/api/providers/discover", ADMIN, "{}").await;
    assert_eq!(status, 200, "{body}");
    // The engine's own loopback address is a registered machine too and may answer; the machine
    // whose name also resolves to link-local never does.
    assert!(
        body.as_array()
            .unwrap()
            .iter()
            .all(|e| e["machineId"] != "m-ll"),
        "{body}"
    );
}

// ---------------------------------------------------------------------------------------------
// #935: no address or masked key for a row a member does not own.

const ADDRESS_FIELDS: [&str; 4] = ["baseUrl", "apiKeyMasked", "address", "url"];

fn rows_written(d: &std::path::Path) {
    std::fs::write(
        d.join("shared-providers.json"),
        serde_json::json!({"providers":[
            {"id":"team","label":"Team","baseUrl":"http://127.0.0.1:7/v1","apiKey":seal("sk-shared-aaaa1111", 1),"shared":true}
        ]})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        d.join("users").join(B).join("providers.json"),
        serde_json::json!({"providers":[
            {"id":"theirs","label":"Theirs","baseUrl":"http://127.0.0.1:6/v1","apiKey":seal("sk-member-bbbb2222", 2)}
        ]})
        .to_string(),
    )
    .unwrap();
}

fn listed<'a>(list: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    list["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap_or_else(|| panic!("{id} not in {list}"))
}

#[tokio::test]
async fn gate_935_a_member_reading_a_shared_row_gets_no_address_fields() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    rows_written(d.path());
    let f = front(d.path()).await;
    let (status, list) = call(f.addr, "GET", "/api/providers", MEMBER, "").await;
    assert_eq!(status, 200, "{list}");
    for id in ["team", "default"] {
        let row = listed(&list, id);
        for field in ADDRESS_FIELDS {
            assert!(row.get(field).is_none(), "{field} in {row}");
        }
        assert!(row["label"].is_string(), "{row}");
    }
    let text = list.to_string();
    assert!(
        !text.contains("127.0.0.1:7") && !text.contains("127.0.0.1:9"),
        "{text}"
    );
    assert!(!text.contains("1111") && !text.contains("0000"), "{text}");
    let (status, live) = call(f.addr, "GET", "/api/providers/status", MEMBER, "").await;
    assert_eq!(status, 200, "{live}");
    for row in live["providers"].as_array().unwrap() {
        for field in ADDRESS_FIELDS {
            assert!(row.get(field).is_none(), "{field} in {row}");
        }
    }
    assert!(!live.to_string().contains("127.0.0.1:7"), "{live}");
}

#[tokio::test]
async fn gate_935_an_admin_still_gets_every_address_and_masked_key() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    rows_written(d.path());
    let f = front(d.path()).await;
    let (status, list) = call(f.addr, "GET", "/api/providers", ADMIN, "").await;
    assert_eq!(status, 200, "{list}");
    let team = listed(&list, "team");
    assert_eq!(team["baseUrl"], "http://127.0.0.1:7/v1", "{team}");
    assert_eq!(team["apiKeyMasked"], "…1111", "{team}");
    let default = listed(&list, "default");
    assert_eq!(default["baseUrl"], "http://127.0.0.1:9", "{default}");
    assert_eq!(default["apiKeyMasked"], "…0000", "{default}");
}

#[tokio::test]
async fn gate_935_the_owner_of_a_private_row_still_sees_it_in_full() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    rows_written(d.path());
    let f = front(d.path()).await;
    let (status, list) = call(f.addr, "GET", "/api/providers", MEMBER, "").await;
    assert_eq!(status, 200, "{list}");
    let theirs = listed(&list, "theirs");
    assert_eq!(theirs["baseUrl"], "http://127.0.0.1:6/v1", "{theirs}");
    assert_eq!(theirs["apiKeyMasked"], "…2222", "{theirs}");
}

#[tokio::test]
async fn anthropic_test_route_validates_kind_url_and_blocks_private_or_metadata_dns() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f = front(d.path()).await;
    let secret = "sk-ant-never-leak-5678";

    // Unknown kind / chatgpt-oauth / non-string kind -> 400.
    for body in [
        serde_json::json!({"baseUrl":"https://api.anthropic.com/v1","kind":"bogus","apiKey":secret}),
        serde_json::json!({"baseUrl":"https://api.anthropic.com/v1","kind":"chatgpt-oauth","apiKey":secret}),
        serde_json::json!({"baseUrl":"https://api.anthropic.com/v1","kind":99,"apiKey":secret}),
    ] {
        let (st, resp) = call(
            f.addr,
            "POST",
            "/api/providers/test",
            ADMIN,
            &body.to_string(),
        )
        .await;
        assert_eq!(st, 400, "{body}: {resp}");
        assert!(!resp.to_string().contains(secret));
    }

    // Mismatched host, plaintext HTTP downgrade, or query string -> 400 before any network call.
    for body in [
        serde_json::json!({"baseUrl":"https://evil.example/v1","kind":"anthropic","apiKey":secret}),
        serde_json::json!({"baseUrl":"http://api.anthropic.com/v1","kind":"anthropic","apiKey":secret}),
        serde_json::json!({"baseUrl":"http://api.anthropic.com/v1","apiKey":secret}),
        serde_json::json!({"baseUrl":"https://api.anthropic.com/v1/?api_key=leak","apiKey":secret}),
        serde_json::json!({"baseUrl":"https://api.anthropic.com:8443/v1","apiKey":secret}),
        serde_json::json!({"baseUrl":"https://api.anthropic.com./v1","apiKey":secret}),
        serde_json::json!({"baseUrl":"https://api.anthropic.com/arbitrary/path","apiKey":secret}),
        serde_json::json!({"baseUrl":"https://api.anthropic.com/v1#frag","apiKey":secret}),
        serde_json::json!({"baseUrl":"https://user:pw@api.anthropic.com/v1","apiKey":secret}),
    ] {
        let (st, resp) = call(
            f.addr,
            "POST",
            "/api/providers/test",
            ADMIN,
            &body.to_string(),
        )
        .await;
        assert_eq!(st, 400, "{body}: {resp}");
        assert!(!resp.to_string().contains(secret));
    }

    // Non-admin member cannot probe an unowned Anthropic endpoint (#934).
    let (st, resp) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        MEMBER,
        &serde_json::json!({"kind":"anthropic","apiKey":secret}).to_string(),
    )
    .await;
    assert_eq!(st, 403, "{resp}");
    assert!(!resp.to_string().contains(secret));

    // Even if DNS for api.anthropic.com resolves to loopback or cloud metadata, Scope::AnthropicApi refuses it.
    for spoof in [
        "127.0.0.1",
        "169.254.169.254", // host-hygiene: allow link-local-ula -- standard IMDS SSRF test vector
    ] {
        resolve(
            d.path(),
            vec![("api.anthropic.com".into(), vec![spoof.parse().unwrap()])],
        );
        let (st, resp) = call(
            f.addr,
            "POST",
            "/api/providers/test",
            ADMIN,
            &serde_json::json!({"kind":"anthropic","apiKey":secret}).to_string(),
        )
        .await;
        assert_eq!(st, 400, "{spoof}: {resp}");
        assert!(!resp.to_string().contains(secret));
    }
}

#[tokio::test]
async fn stored_anthropic_rows_enforce_anthropic_scope_and_never_downgrade_to_bearer() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f = front(d.path()).await;
    let secret = "sk-ant-stored-never-downgrade-4321";
    let port = stub().addr.port();

    // Shared Anthropic row: non-admin member probing with its providerId must get 403 (#934).
    std::fs::write(
        d.path().join("shared-providers.json"),
        serde_json::json!({"providers":[
            {"id":"shared-ant","kind":"anthropic","label":"Shared Ant","baseUrl":"https://api.anthropic.com/v1","apiKey":seal(secret, 1),"shared":true}
        ]})
        .to_string(),
    )
    .unwrap();
    let (st, resp) = call(
        f.addr,
        "POST",
        "/api/providers/test",
        MEMBER,
        &serde_json::json!({"providerId":"shared-ant","baseUrl":"https://api.anthropic.com/v1"})
            .to_string(),
    )
    .await;
    assert_eq!(st, 403, "{resp}");
    assert!(!resp.to_string().contains(secret));

    // Legacy/hand-edited stored Anthropic rows on private file:
    // - valid canonical HTTPS URL hitting spoofed loopback/private/IMDS DNS must be refused (Scope::AnthropicApi)
    // - http://, :8443, trailing dot, and non-/v1 path must be refused without Bearer fallback.
    std::fs::write(
        d.path().join("users").join(A).join("providers.json"),
        serde_json::json!({"providers":[
            {"id":"ant-ok","kind":"anthropic","label":"Ant","baseUrl":"https://api.anthropic.com/v1","apiKey":seal(secret, 2),"shared":false},
            {"id":"ant-http","kind":"anthropic","label":"AntHttp","baseUrl":format!("http://api.anthropic.com:{port}/v1"),"apiKey":seal(secret, 3),"shared":false},
            {"id":"ant-http80","kind":"anthropic","label":"AntHttp80","baseUrl":"http://api.anthropic.com/v1","apiKey":seal(secret, 4),"shared":false},
            {"id":"ant-8443","kind":"anthropic","label":"Ant8443","baseUrl":"https://api.anthropic.com:8443/v1","apiKey":seal(secret, 5),"shared":false},
            {"id":"ant-path","kind":"anthropic","label":"AntPath","baseUrl":"https://api.anthropic.com/other/path","apiKey":seal(secret, 6),"shared":false},
            {"id":"ant-dot","kind":"anthropic","label":"AntDot","baseUrl":"https://api.anthropic.com./v1","apiKey":seal(secret, 7),"shared":false}
        ]})
        .to_string(),
    )
    .unwrap();

    for spoof in [
        "127.0.0.1",
        "10.0.0.1",        // host-hygiene: allow private-ipv4 -- RFC 1918 SSRF test vector
        "169.254.169.254", // host-hygiene: allow link-local-ula -- standard IMDS SSRF test vector
    ] {
        resolve(
            d.path(),
            vec![("api.anthropic.com".into(), vec![spoof.parse().unwrap()])],
        );
        let (st, resp) = call(f.addr, "GET", "/api/providers/ant-ok/models", ADMIN, "").await;
        assert_eq!(st, 400, "ant-ok spoof={spoof}: {resp}");
        assert!(!resp.to_string().contains(secret));
    }

    // Even when api.anthropic.com resolves to 127.0.0.1 (our stub server), none of the non-canonical
    // rows may fall back to Bearer or connect to the stub.
    resolve(
        d.path(),
        vec![(
            "api.anthropic.com".into(),
            vec!["127.0.0.1".parse().unwrap()],
        )],
    );
    for id in ["ant-http", "ant-http80", "ant-8443", "ant-path", "ant-dot"] {
        let (st, resp) = call(
            f.addr,
            "GET",
            &format!("/api/providers/{id}/models"),
            ADMIN,
            "",
        )
        .await;
        assert_eq!(st, 400, "{id}: {resp}");
        assert!(!resp.to_string().contains(secret));
    }
    let seen = stub().seen.lock().unwrap();
    assert!(
        !seen
            .iter()
            .any(|r| r.contains(secret) || r.contains("api.anthropic.com")),
        "stub server must not receive any Anthropic probe: {seen:?}"
    );
}
