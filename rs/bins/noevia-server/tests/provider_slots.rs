//! 9-slot PR1: `/api/providers/slots`, `/api/providers/slots/{slot}` and `/api/providers/slots/status`
//! over HTTP: the aiProviders gate (404 for every method, signed-out included), auth and methods,
//! read-time seeding from `auto-roles.json`, the member redaction, CAS writes (one of two racing
//! writers gets 409), reads that never write, resets, the size cap, a damaged file and the
//! `aiSlots` flag. The validation table itself is crates/provider-slots/tests/contract.rs.
//! noevia-rs#884: single-slot resets run the table rules and clashes from the defaults are read
//! problems (R1), the generation never goes back (R2), CSRF, `Sec-Fetch-Site`, device tokens and
//! the trailing slash (R3, R9), the private-provider policy (R4), auth before 405 (R5), a
//! generation at the top of its range (R6) and the sweep of orphaned staged files (R7).
//! noevia-rs#892: legacy private bindings belong to the row's owner (R2), private bindings are
//! redacted for everyone else (R3), `providerOwner` is never a body field (R4), only aged staged
//! files are swept (R5) and the top generation is `generation_exhausted` (R6).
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
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const A: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const ADMIN: &str = "cowork_session=admin-token; cowork_csrf=csrf";
const MEMBER: &str = "cowork_session=member-token; cowork_csrf=csrf";
const KEY: [u8; 32] = [7; 32];
const SLOTS: &str = "/api/providers/slots";
const STATUS: &str = "/api/providers/slots/status";
const FILE: &str = "provider-slots.json";

static ENV: Once = Once::new();

fn env_once() {
    ENV.call_once(|| {
        std::env::set_var("DEFAULT_PROVIDER_LABEL", "Synthetic engine");
        std::env::set_var("INFERENCE_BASE_URL", "http://127.0.0.1:9");
        std::env::set_var("INFERENCE_API_KEY", "sk-default-secret-0000");
        std::env::set_var("MODEL_MANAGER_KIND", "llamacpp");
    });
}

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An administrator (A, the instance owner) with Fast/Smart/Code roles and a member (B).
fn seed(dir: &Path) {
    std::fs::write(dir.join("secrets.key"), KEY).unwrap();
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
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
    std::fs::write(
        dir.join("users").join(A).join("auto-roles.json"),
        r#"{"fast":"model-a","smart":"model-b","code":"model-c"}"#,
    )
    .unwrap();
}

fn env_map(
    dir: &Path,
    addr: std::net::SocketAddr,
    ai_providers: bool,
    ai_slots: bool,
) -> HashMap<&'static str, String> {
    HashMap::from([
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
            "NOEVIA_FEATURE_AI_SLOTS",
            if ai_slots { "1" } else { "0" }.to_string(),
        ),
    ])
}

struct Front {
    addr: std::net::SocketAddr,
    dir: PathBuf,
}

async fn front(dir: &Path, ai_providers: bool, ai_slots: bool) -> Front {
    front_with(dir, ai_providers, ai_slots, &[]).await
}

/// [`front`] with extra environment entries.
async fn front_with(
    dir: &Path,
    ai_providers: bool,
    ai_slots: bool,
    extra: &[(&'static str, &str)],
) -> Front {
    env_once();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env = env_map(dir, addr, ai_providers, ai_slots);
    for (k, v) in extra {
        env.insert(k, (*v).to_string());
    }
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

struct Answer {
    status: u16,
    head: String,
    body: Value,
}

async fn send(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
) -> Answer {
    let csrf = if method == "GET" {
        String::new()
    } else {
        format!("Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n")
    };
    let raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{csrf}\r\n{body}",
        body.len()
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes)).await;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    Answer {
        status: h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        head: h.to_ascii_lowercase(),
        body: serde_json::from_str(b).unwrap_or(Value::Null),
    }
}

async fn get(f: &Front, path: &str, cookie: &str) -> Answer {
    send(f.addr, "GET", path, cookie, "").await
}

async fn put(f: &Front, path: &str, body: Value) -> Answer {
    send(f.addr, "PUT", path, ADMIN, &body.to_string()).await
}

async fn delete(f: &Front, path: &str) -> Answer {
    send(f.addr, "DELETE", path, ADMIN, "").await
}

fn row<'a>(body: &'a Value, slot: &str) -> &'a Value {
    body["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["slot"] == slot)
        .unwrap()
}

fn file_of(f: &Front) -> PathBuf {
    f.dir.join(FILE)
}

#[tokio::test]
async fn flag_off_is_404_for_every_method_signed_out_included() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), false, false).await;
    for path in [
        SLOTS,
        STATUS,
        "/api/providers/slots/fast_worker",
        "/api/providers/slots/bogus",
    ] {
        for method in ["GET", "PUT", "DELETE", "POST", "PATCH"] {
            for cookie in [ADMIN, MEMBER, ""] {
                let a = send(f.addr, method, path, cookie, "{}").await;
                assert_eq!(a.status, 404, "{method} {path} [{cookie}]");
                assert_eq!(a.body, json!({"error": "not found"}), "{method} {path}");
            }
        }
    }
    assert!(!file_of(&f).exists());
    let features = get(&f, "/api/features", ADMIN).await;
    assert_eq!(features.status, 200);
    assert_ne!(features.body["flags"]["aiSlots"], true);
}

#[tokio::test]
async fn the_ai_slots_flag_is_published_and_needs_ai_providers() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, true).await;
    for cookie in [ADMIN, MEMBER] {
        let features = get(&f, "/api/features", cookie).await;
        assert_eq!(features.body["flags"]["aiSlots"], true, "{}", features.body);
    }
    assert_eq!(get(&f, SLOTS, ADMIN).await.body["routingActive"], true);
    let dir2 = tempfile::tempdir().unwrap();
    seed(dir2.path());
    let off = front(dir2.path(), true, false).await;
    assert_ne!(
        get(&off, "/api/features", MEMBER).await.body["flags"]["aiSlots"],
        true
    );
    assert_eq!(get(&off, SLOTS, ADMIN).await.body["routingActive"], false);
    let addr: std::net::SocketAddr = "127.0.0.1:1".parse().unwrap();
    let env = env_map(dir.path(), addr, false, true);
    let refused = Config::from_lookup(|k| env.get(k).cloned()).err().unwrap();
    assert!(refused.contains("NOEVIA_FEATURE_AI_SLOTS"), "{refused}");
}

#[tokio::test]
async fn the_ai_pane_flag_is_published_default_off_and_only_with_ai_providers() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let on = front_with(dir.path(), true, false, &[("NOEVIA_FEATURE_AI_PANE", "1")]).await;
    for cookie in [ADMIN, MEMBER] {
        let features = get(&on, "/api/features", cookie).await;
        assert_eq!(features.body["flags"]["aiPane"], true, "{}", features.body);
    }
    let dir2 = tempfile::tempdir().unwrap();
    seed(dir2.path());
    let off = front(dir2.path(), true, false).await;
    assert_ne!(
        get(&off, "/api/features", MEMBER).await.body["flags"]["aiPane"],
        true
    );
    let addr: std::net::SocketAddr = "127.0.0.1:1".parse().unwrap();
    let mut env = env_map(dir.path(), addr, false, false);
    env.insert("NOEVIA_FEATURE_AI_PANE", "1".to_string());
    // Without aiProviders the front still starts (a rollback must not be an outage); the flag publishes off.
    assert!(Config::from_lookup(|k| env.get(k).cloned()).is_ok());
    let dir3 = tempfile::tempdir().unwrap();
    seed(dir3.path());
    let alone = front_with(
        dir3.path(),
        false,
        false,
        &[("NOEVIA_FEATURE_AI_PANE", "1")],
    )
    .await;
    assert_ne!(
        get(&alone, "/api/features", ADMIN).await.body["flags"]["aiPane"],
        true
    );
    env.insert("NOEVIA_FEATURE_AI_PANE", "maybe".to_string());
    let bad = Config::from_lookup(|k| env.get(k).cloned()).err().unwrap();
    assert!(bad.contains("NOEVIA_FEATURE_AI_PANE"), "{bad}");
}

#[tokio::test]
async fn the_memory_settings_flag_is_published_default_off() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let on = front_with(
        dir.path(),
        false,
        false,
        &[("NOEVIA_FEATURE_MEMORY_SETTINGS", "1")],
    )
    .await;
    for cookie in [ADMIN, MEMBER] {
        let features = get(&on, "/api/features", cookie).await;
        assert_eq!(
            features.body["flags"]["memorySettings"], true,
            "{}",
            features.body
        );
    }
    let dir2 = tempfile::tempdir().unwrap();
    seed(dir2.path());
    let off = front(dir2.path(), false, false).await;
    assert_ne!(
        get(&off, "/api/features", MEMBER).await.body["flags"]["memorySettings"],
        true
    );
    let addr: std::net::SocketAddr = "127.0.0.1:1".parse().unwrap();
    let mut env = env_map(dir.path(), addr, false, false);
    assert!(Config::from_lookup(|k| env.get(k).cloned()).is_ok());
    env.insert("NOEVIA_FEATURE_MEMORY_SETTINGS", "maybe".to_string());
    let bad = Config::from_lookup(|k| env.get(k).cloned()).err().unwrap();
    assert!(bad.contains("NOEVIA_FEATURE_MEMORY_SETTINGS"), "{bad}");
}

#[tokio::test]
async fn auth_and_methods() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    assert_eq!(get(&f, SLOTS, "").await.status, 401);
    assert_eq!(get(&f, STATUS, "").await.status, 401);
    // R5: a wrong method authenticates first.
    for (method, path) in [
        ("POST", SLOTS),
        ("PATCH", SLOTS),
        ("GET", "/api/providers/slots/fast_worker"),
        ("POST", "/api/providers/slots/fast_worker"),
        ("PUT", STATUS),
        ("DELETE", STATUS),
    ] {
        let a = send(f.addr, method, path, "", "{}").await;
        assert_eq!(a.status, 401, "signed-out {method} {path}");
        assert!(!a.head.contains("allow:"), "{method} {path}: {}", a.head);
    }
    for (method, path, allow) in [
        ("POST", SLOTS, "get, put, delete"),
        ("PATCH", SLOTS, "get, put, delete"),
        ("GET", "/api/providers/slots/fast_worker", "put, delete"),
        ("POST", "/api/providers/slots/fast_worker", "put, delete"),
        ("PUT", STATUS, "get"),
        ("DELETE", STATUS, "get"),
    ] {
        let a = send(f.addr, method, path, ADMIN, "{}").await;
        assert_eq!(a.status, 405, "{method} {path}");
        assert!(
            a.head.contains(&format!("allow: {allow}")),
            "{method} {path}: {}",
            a.head
        );
    }
    for (method, path) in [
        ("PUT", SLOTS),
        ("DELETE", "/api/providers/slots?generation=0&confirm=all"),
        ("PUT", "/api/providers/slots/fast_worker"),
        ("DELETE", "/api/providers/slots/fast_worker?generation=0"),
    ] {
        let a = send(
            f.addr,
            method,
            path,
            MEMBER,
            r#"{"generation":0,"slots":{}}"#,
        )
        .await;
        assert_eq!(a.status, 403, "{method} {path}");
        assert_eq!(a.body, json!({"error": "administrator required"}));
    }
    assert_eq!(get(&f, "/api/providers/slots/a/b", ADMIN).await.status, 404);
    // `slots` never reaches the provider registry's edit or remove.
    let providers = get(&f, "/api/providers", ADMIN).await;
    assert!(providers.body["providers"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["id"] != "slots"));
    assert!(!file_of(&f).exists());
}

#[tokio::test]
async fn admin_read_is_seeded_from_auto_roles_and_lists_nine_rows() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let a = get(&f, SLOTS, ADMIN).await;
    assert_eq!(a.status, 200);
    assert_eq!(a.body["generation"], 0);
    assert_eq!(a.body["routingActive"], false);
    let names: Vec<&str> = a.body["slots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["slot"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "system_one",
            "retrieval",
            "fast_worker",
            "code_rag",
            "creative",
            "sota_local",
            "image_gen",
            "design_3d",
            "cloud_frontier"
        ]
    );
    for (slot, source, model) in [
        ("fast_worker", "seeded", json!("model-a")),
        ("sota_local", "seeded", json!("model-b")),
        ("code_rag", "seeded", json!("model-c")),
        ("creative", "unset", Value::Null),
        ("system_one", "unset", Value::Null),
        ("retrieval", "unset", Value::Null),
        ("cloud_frontier", "unset", Value::Null),
    ] {
        let r = row(&a.body, slot);
        assert_eq!(r["source"], source, "{slot}");
        assert_eq!(r["modelId"], model, "{slot}");
    }
    let fw = row(&a.body, "fast_worker");
    assert_eq!(fw["providerId"], "default");
    assert_eq!(fw["driver"], "noevia-engine");
    assert_eq!(fw["enabled"], true);
    // The catalogue was never polled: unknown, not missing.
    assert_eq!(fw["modelKnown"], Value::Null);
    assert_eq!(fw["problems"], json!([]));
    assert_eq!(fw["policy"]["devicePin"], "gpu1");
    assert_eq!(fw["policy"]["residency"], "resident");
    assert_eq!(
        row(&a.body, "sota_local")["policy"]["plannerDelegateSlot"],
        "fast_worker"
    );
}

#[tokio::test]
async fn member_redaction_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    // A private (administrator-only) row on creative: its model is hidden from members.
    let created = send(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"Private box","baseUrl":"http://127.0.0.1:9/v1","driver":"openai-compatible"}"#,
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let private_id = created.body["id"].as_str().unwrap().to_owned();
    let w = put(
        &f,
        SLOTS,
        json!({"generation": 0, "slots": {"creative": {"providerId": private_id, "modelId": "model-p"}}}),
    )
    .await;
    assert_eq!(w.status, 200, "{}", w.body);
    let m = get(&f, SLOTS, MEMBER).await;
    assert_eq!(m.status, 200);
    let engine = json!({"kind": "local", "label": "Noevia engine"});
    let unset = |slot: &str, residency: &str| json!({"slot": slot, "enabled": false, "answeredBy": null, "modelId": null, "residency": residency});
    assert_eq!(
        m.body,
        json!({"slots": [
            unset("system_one", "resident"),
            unset("retrieval", "resident"),
            {"slot": "fast_worker", "enabled": true, "answeredBy": engine, "modelId": "model-a", "residency": "resident"},
            {"slot": "code_rag", "enabled": true, "answeredBy": engine, "modelId": "model-c", "residency": "resident"},
            // R4: the administrator's private row serves the administrator only.
            {"slot": "creative", "enabled": true, "answeredBy": null, "modelId": null, "residency": "on_demand"},
            {"slot": "sota_local", "enabled": true, "answeredBy": engine, "modelId": "model-b", "residency": "on_demand"},
            unset("image_gen", "job_only"),
            unset("design_3d", "job_only"),
            unset("cloud_frontier", "on_demand"),
        ]})
    );
    let text = m.body.to_string();
    for hidden in [
        "providerId",
        "policy",
        "problems",
        "generation",
        "devicePin",
        "prov-",
        "OpenAI-compatible",
        A,
    ] {
        assert!(!text.contains(hidden), "member view leaks {hidden}");
    }
    let s = get(&f, STATUS, MEMBER).await;
    assert_eq!(s.status, 200);
    assert_eq!(s.body.as_object().unwrap().len(), 1);
    for r in s.body["slots"].as_array().unwrap() {
        let keys: Vec<&String> = r.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["slot", "state"]);
    }
}

#[tokio::test]
async fn writes_are_cas_and_resets_return_to_the_seed() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let a = put(
        &f,
        SLOTS,
        json!({"generation": 0, "slots": {"code_rag": {"policy": {"maxSwapWaitMs": 5000}}}}),
    )
    .await;
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(a.body["generation"], 1);
    assert_eq!(row(&a.body, "code_rag")["source"], "stored");
    assert_eq!(row(&a.body, "code_rag")["policy"]["maxSwapWaitMs"], 5000);
    let stored: Value = serde_json::from_slice(&std::fs::read(file_of(&f)).unwrap()).unwrap();
    assert_eq!(stored["version"], 1);
    assert_eq!(stored["generation"], 1);
    assert_eq!(stored["updatedBy"], A);
    assert_eq!(stored["slots"].as_object().unwrap().len(), 1);

    let stale = put(&f, SLOTS, json!({"generation": 0, "slots": {}})).await;
    assert_eq!(stale.status, 409);
    assert_eq!(
        stale.body,
        json!({"error": "slots changed", "code": "stale_generation", "generation": 1})
    );
    let missing = put(&f, SLOTS, json!({"slots": {}})).await;
    assert_eq!(
        (missing.status, &missing.body["code"]),
        (400, &json!("generation_required"))
    );

    let one = put(
        &f,
        "/api/providers/slots/fast_worker",
        json!({"generation": 1, "enabled": false}),
    )
    .await;
    assert_eq!(one.status, 200, "{}", one.body);
    assert_eq!(one.body["generation"], 2);
    assert_eq!(row(&one.body, "fast_worker")["enabled"], false);

    let no_gen = delete(&f, "/api/providers/slots/fast_worker").await;
    assert_eq!(
        (no_gen.status, &no_gen.body["code"]),
        (400, &json!("generation_required"))
    );
    let reset = delete(&f, "/api/providers/slots/fast_worker?generation=2").await;
    assert_eq!(reset.status, 200, "{}", reset.body);
    assert_eq!(reset.body["generation"], 3);
    assert_eq!(row(&reset.body, "fast_worker")["source"], "seeded");
    assert_eq!(row(&reset.body, "fast_worker")["enabled"], true);
    let stale_reset = delete(&f, "/api/providers/slots/fast_worker?generation=2").await;
    assert_eq!(stale_reset.status, 409);

    let unconfirmed = delete(&f, "/api/providers/slots?generation=3").await;
    assert_eq!(
        (unconfirmed.status, &unconfirmed.body["code"]),
        (400, &json!("confirm_required"))
    );
    assert!(file_of(&f).exists());
    let all = delete(&f, "/api/providers/slots?generation=3&confirm=all").await;
    assert_eq!(all.status, 200, "{}", all.body);
    assert_eq!(row(&all.body, "code_rag")["source"], "seeded");
    // R2: reset-all stores an empty set at the next generation; it never goes back.
    assert_eq!(all.body["generation"], 4);
    let stored: Value = serde_json::from_slice(&std::fs::read(file_of(&f)).unwrap()).unwrap();
    assert_eq!(stored["generation"], 4);
    assert_eq!(stored["slots"], json!({}));
    // A client still holding the generation from before the first write gets a conflict.
    for generation in [0, 3] {
        let stale = put(
            &f,
            SLOTS,
            json!({"generation": generation, "slots": {"creative": {"policy": {"minComplexityThreshold": 1}}}}),
        )
        .await;
        assert_eq!(stale.status, 409, "generation {generation}: {}", stale.body);
        assert_eq!(stale.body["generation"], 4);
    }
    let again = delete(&f, "/api/providers/slots?generation=0&confirm=all").await;
    assert_eq!(again.status, 409);
    let next = put(&f, SLOTS, json!({"generation": 4, "slots": {}})).await;
    assert_eq!((next.status, &next.body["generation"]), (200, &json!(5)));
}

#[tokio::test]
async fn two_racing_writers_one_gets_409() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    for round in 0..5u64 {
        let body_a = json!({"generation": round, "slots": {"creative": {"policy": {"minComplexityThreshold": 10}}}});
        let body_b = json!({"generation": round, "slots": {"creative": {"policy": {"minComplexityThreshold": 20}}}});
        let (a, b) = tokio::join!(put(&f, SLOTS, body_a), put(&f, SLOTS, body_b));
        let mut statuses = [a.status, b.status];
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 409], "round {round}");
        let loser = if a.status == 409 { &a } else { &b };
        assert_eq!(loser.body["code"], "stale_generation");
        assert_eq!(loser.body["generation"], round + 1);
        let winner = if a.status == 200 { &a } else { &b };
        let now = get(&f, SLOTS, ADMIN).await;
        assert_eq!(now.body["generation"], round + 1);
        assert_eq!(
            row(&now.body, "creative")["policy"]["minComplexityThreshold"],
            row(&winner.body, "creative")["policy"]["minComplexityThreshold"]
        );
    }
    // No staged file is left behind.
    let leftovers: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(FILE) && n != FILE)
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn reads_never_write() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let roles = dir.path().join("users").join(A).join("auto-roles.json");
    let roles_before = std::fs::metadata(&roles).unwrap().modified().unwrap();
    // Absent file: every read answers from the seed and nothing is created.
    for cookie in [ADMIN, MEMBER] {
        assert_eq!(get(&f, SLOTS, cookie).await.status, 200);
        assert_eq!(get(&f, STATUS, cookie).await.status, 200);
    }
    assert!(!file_of(&f).exists());
    let w = put(
        &f,
        SLOTS,
        json!({"generation": 0, "slots": {"creative": {"policy": {"minComplexityThreshold": 50}}}}),
    )
    .await;
    assert_eq!(w.status, 200);
    let before = std::fs::metadata(file_of(&f)).unwrap().modified().unwrap();
    let bytes = std::fs::read(file_of(&f)).unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    for cookie in [ADMIN, MEMBER] {
        assert_eq!(get(&f, SLOTS, cookie).await.status, 200);
        assert_eq!(get(&f, STATUS, cookie).await.status, 200);
    }
    assert_eq!(
        std::fs::metadata(file_of(&f)).unwrap().modified().unwrap(),
        before
    );
    assert_eq!(std::fs::read(file_of(&f)).unwrap(), bytes);
    assert_eq!(
        std::fs::metadata(&roles).unwrap().modified().unwrap(),
        roles_before
    );
    // A refused write writes nothing either.
    let refused = put(
        &f,
        SLOTS,
        json!({"generation": 1, "slots": {"fast_worker": {"policy": {"devicePin": "npu"}}}}),
    )
    .await;
    assert_eq!(refused.status, 400);
    assert_eq!(
        std::fs::metadata(file_of(&f)).unwrap().modified().unwrap(),
        before
    );
}

#[tokio::test]
async fn refusals_over_http() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let cases = [
        (
            SLOTS,
            json!({"generation": 0, "slots": {"bogus": {}}}),
            "unknown_slot",
            "",
        ),
        (
            "/api/providers/slots/bogus",
            json!({"generation": 0}),
            "unknown_slot",
            "",
        ),
        (
            SLOTS,
            json!({"generation": 0, "slots": {"fast_worker": {"providerId": "prov-nope", "modelId": "model-a"}}}),
            "unknown_provider",
            "providerId",
        ),
        (
            "/api/providers/slots/code_rag",
            json!({"generation": 0, "policy": {"devicePin": "gpu1"}}),
            "device_conflict",
            "policy.devicePin",
        ),
        (
            "/api/providers/slots/creative",
            json!({"generation": 0, "policy": {"idleTtlSeconds": 5}}),
            "ttl_range",
            "policy.idleTtlSeconds",
        ),
        (
            "/api/providers/slots/fast_worker",
            json!({"generation": 0, "policy": {"residency": "job_only"}}),
            "residency_not_allowed",
            "policy.residency",
        ),
    ];
    for (path, body, code, field) in cases {
        let a = put(&f, path, body.clone()).await;
        assert_eq!(a.status, 400, "{path} {body}");
        assert_eq!(a.body["code"], code, "{path} {body}");
        if !field.is_empty() {
            assert_eq!(a.body["field"], field, "{path} {body}");
        }
    }
    let invalid = send(f.addr, "PUT", SLOTS, ADMIN, "{not json").await;
    assert_eq!(
        (invalid.status, &invalid.body["code"]),
        (400, &json!("invalid_body"))
    );
    let big = format!(
        r#"{{"generation":0,"slots":{{}},"pad":"{}"}}"#,
        "x".repeat(70 * 1024)
    );
    let too_large = send(f.addr, "PUT", SLOTS, ADMIN, &big).await;
    assert_eq!(too_large.status, 413);
    assert_eq!(too_large.body["code"], "body_too_large");
    assert!(!file_of(&f).exists(), "a refusal wrote the file");
}

#[tokio::test]
async fn a_damaged_file_is_never_overwritten_except_by_a_confirmed_reset() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    std::fs::write(file_of(&f), b"{ damaged").unwrap();
    let r = get(&f, SLOTS, ADMIN).await;
    assert_eq!((r.status, &r.body["code"]), (500, &json!("slots_damaged")));
    let w = put(&f, SLOTS, json!({"generation": 0, "slots": {}})).await;
    assert_eq!((w.status, &w.body["code"]), (500, &json!("slots_damaged")));
    assert_eq!(std::fs::read(file_of(&f)).unwrap(), b"{ damaged");
    let reset = delete(&f, "/api/providers/slots?generation=0&confirm=all").await;
    assert_eq!(reset.status, 200, "{}", reset.body);
    // R2: the damaged file is replaced by an empty set at the next generation.
    assert_eq!(reset.body["generation"], 1);
    let stored: Value = serde_json::from_slice(&std::fs::read(file_of(&f)).unwrap()).unwrap();
    assert_eq!(
        (&stored["generation"], &stored["slots"]),
        (&json!(1), &json!({}))
    );
    // A damaged file that still shows its generation keeps counting from it.
    std::fs::write(
        file_of(&f),
        br#"{"version":1,"generation":41,"slots":{"fast_worker":{"policy":{"residency":7}}}}"#,
    )
    .unwrap();
    let r = get(&f, SLOTS, ADMIN).await;
    assert_eq!((r.status, &r.body["code"]), (500, &json!("slots_damaged")));
    let reset = delete(&f, "/api/providers/slots?generation=0&confirm=all").await;
    assert_eq!(reset.status, 200, "{}", reset.body);
    assert_eq!(reset.body["generation"], 42);
}

#[tokio::test]
async fn status_reports_configured_state_without_probing() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let s = get(&f, STATUS, ADMIN).await;
    assert_eq!(s.status, 200);
    assert!(s.body["checkedAt"].as_u64().unwrap() > 0);
    // No engine facts read in this process: no devices, nothing marked unavailable for a lane.
    assert_eq!(s.body["devices"], json!([]));
    let state = |slot: &str| row(&s.body, slot)["state"].as_str().unwrap().to_owned();
    assert_eq!(state("fast_worker"), "resident");
    assert_eq!(state("sota_local"), "idle_unloaded");
    assert_eq!(state("creative"), "unset");
    assert_eq!(row(&s.body, "code_rag")["lane"], "gpu0");
    assert_eq!(row(&s.body, "code_rag")["busyWith"], Value::Null);
}

// ---------------------------------------------------------------------------------------------
// noevia-rs#884.

const ADMIN_C: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
const ADMIN2: &str = "cowork_session=admin2-token; cowork_csrf=csrf";

/// A second administrator (C), not the instance owner.
fn seed_second_admin(dir: &Path) {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let now = noevia_server::identity::now_ms();
    db.execute(
        "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic',?2,'x',?1,2,2)",
        (ADMIN_C, "admin"),
    )
    .unwrap();
    db.execute(
        "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
        (
            hex("admin2-token"),
            ADMIN_C,
            hex("csrf"),
            now,
            now + 86_400_000,
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("users").join(ADMIN_C)).unwrap();
}

/// A native-client access token (`nva_…`) for `user`, as device-auth.cjs stores one.
fn device_token(dir: &Path, user: &str, n: u8) -> String {
    let token = format!("nva_synthetic-provider-slots-device-000{n}");
    let grant = format!("g-slots-{n}");
    let c = Connection::open(dir.join("cowork.db")).unwrap();
    let now = noevia_server::identity::now_ms();
    c.execute(
        "INSERT INTO device_grants VALUES(?4,?3,'Synthetic client',?1,?1,?2,'ip','ua')",
        (now, now + 86_400_000, user, &grant),
    )
    .unwrap();
    c.execute(
        "INSERT INTO device_tokens VALUES(?1,?4,'access',?2,?3,NULL,NULL)",
        (
            server_auth::js::digest(&token),
            now,
            now + 3_600_000,
            &grant,
        ),
    )
    .unwrap();
    token
}

/// One request with exactly `headers` (nothing added).
async fn raw(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &str,
    body: &str,
) -> Answer {
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes)).await;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    Answer {
        status: h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        head: h.to_ascii_lowercase(),
        body: serde_json::from_str(b).unwrap_or(Value::Null),
    }
}

const WRITES: [(&str, &str, &str); 4] = [
    ("PUT", SLOTS, r#"{"generation":0,"slots":{}}"#),
    (
        "PUT",
        "/api/providers/slots/creative",
        r#"{"generation":0}"#,
    ),
    ("DELETE", "/api/providers/slots/creative?generation=0", ""),
    (
        "DELETE",
        "/api/providers/slots?generation=0&confirm=all",
        "",
    ),
];

/// R1: resetting one slot runs the whole-table rules a PUT runs. A reset that would put two
/// resident slots on one card, or close an overflow loop, is refused and writes nothing.
#[tokio::test]
async fn r1_a_single_slot_reset_runs_the_table_rules() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let swapped = put(
        &f,
        SLOTS,
        json!({"generation": 0, "slots": {
            "fast_worker": {"policy": {"devicePin": "gpu0"}},
            "code_rag": {"policy": {"devicePin": "gpu1"}},
        }}),
    )
    .await;
    assert_eq!(swapped.status, 200, "{}", swapped.body);
    let bytes = std::fs::read(file_of(&f)).unwrap();
    // fast_worker's seed is gpu1, where code_rag now is.
    let clash = delete(&f, "/api/providers/slots/fast_worker?generation=1").await;
    assert_eq!(clash.status, 400, "{}", clash.body);
    assert_eq!(
        clash.body,
        json!({"error": "another resident slot is pinned to this lane", "code": "device_conflict", "slot": "fast_worker", "field": "policy.devicePin"})
    );
    assert_eq!(std::fs::read(file_of(&f)).unwrap(), bytes);

    let dir2 = tempfile::tempdir().unwrap();
    seed(dir2.path());
    let g = front(dir2.path(), true, false).await;
    let order = put(
        &g,
        SLOTS,
        json!({"generation": 0, "slots": {
            "fast_worker": {"policy": {"overflowOrder": ["code_rag"]}},
            "code_rag": {"policy": {"overflowOrder": []}},
        }}),
    )
    .await;
    assert_eq!(order.status, 200, "{}", order.body);
    let bytes = std::fs::read(file_of(&g)).unwrap();
    // code_rag's seed overflows to fast_worker, which overflows to code_rag.
    let cycle = delete(&g, "/api/providers/slots/code_rag?generation=1").await;
    assert_eq!(cycle.status, 400, "{}", cycle.body);
    assert_eq!(cycle.body["code"], "overflow_invalid");
    assert_eq!(cycle.body["field"], "policy.overflowOrder");
    assert_eq!(std::fs::read(file_of(&g)).unwrap(), bytes);
    // A reset that leaves the table valid still works.
    let ok = delete(&g, "/api/providers/slots/fast_worker?generation=1").await;
    assert_eq!((ok.status, &ok.body["generation"]), (200, &json!(2)));
}

/// R1: a clash that comes from the default-model settings, with no slot write, is a read problem.
#[tokio::test]
async fn r1_a_clash_from_the_defaults_is_reported_on_read() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let roles = dir.path().join("users").join(A).join("auto-roles.json");
    std::fs::write(&roles, r#"{"smart":"model-b","code":"model-c"}"#).unwrap();
    let f = front(dir.path(), true, false).await;
    // No fast role: fast_worker is unset, so code_rag may take gpu1.
    let moved = put(
        &f,
        "/api/providers/slots/code_rag",
        json!({"generation": 0, "policy": {"devicePin": "gpu1"}}),
    )
    .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    assert_eq!(row(&moved.body, "code_rag")["problems"], json!([]));
    // The fast role appears in the defaults: fast_worker is seeded onto gpu1 as well.
    std::fs::write(
        &roles,
        r#"{"fast":"model-a","smart":"model-b","code":"model-c"}"#,
    )
    .unwrap();
    let bytes = std::fs::read(file_of(&f)).unwrap();
    let a = get(&f, SLOTS, ADMIN).await;
    assert_eq!(a.status, 200);
    assert_eq!(row(&a.body, "fast_worker")["source"], "seeded");
    assert_eq!(
        row(&a.body, "fast_worker")["problems"],
        json!(["device_conflict"])
    );
    assert_eq!(
        row(&a.body, "code_rag")["problems"],
        json!(["device_conflict"])
    );
    let s = get(&f, STATUS, ADMIN).await;
    assert_eq!(row(&s.body, "fast_worker")["state"], "unavailable");
    assert_eq!(row(&s.body, "code_rag")["state"], "unavailable");
    // Reads still never write.
    assert_eq!(std::fs::read(file_of(&f)).unwrap(), bytes);
}

/// R3: the slots writes need the CSRF token, and a cookie session with no Origin is refused when
/// `Sec-Fetch-Site` says cross-site.
#[tokio::test]
async fn r3_csrf_and_cross_site_writes_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let origin = format!("Origin: http://{}\r\n", f.addr);
    for (method, path, body) in WRITES {
        for (label, headers) in [
            ("no token", format!("Cookie: {ADMIN}\r\n{origin}")),
            (
                "wrong token",
                format!("Cookie: {ADMIN}\r\n{origin}X-CSRF-Token: nope\r\n"),
            ),
        ] {
            let a = raw(f.addr, method, path, &headers, body).await;
            assert_eq!(a.status, 403, "{label} {method} {path}");
            assert_eq!(
                a.body,
                json!({"error": "invalid CSRF token"}),
                "{label} {method} {path}"
            );
        }
        let cross = raw(
            f.addr,
            method,
            path,
            &format!("Cookie: {ADMIN}\r\nX-CSRF-Token: csrf\r\nSec-Fetch-Site: cross-site\r\n"),
            body,
        )
        .await;
        assert_eq!(
            cross.status, 403,
            "cross-site {method} {path}: {}",
            cross.body
        );
        // The same request from this origin is accepted (the refusals above were the headers).
        let same = raw(
            f.addr,
            method,
            path,
            &format!("Cookie: {ADMIN}\r\nX-CSRF-Token: csrf\r\nSec-Fetch-Site: same-origin\r\n"),
            body,
        )
        .await;
        assert_ne!(
            same.status, 403,
            "same-origin {method} {path}: {}",
            same.body
        );
        if std::fs::metadata(file_of(&f)).is_ok() {
            std::fs::remove_file(file_of(&f)).unwrap();
        }
    }
}

/// R3: a native-client (device) token never reaches the slots, for reads or writes, whatever the
/// account's role: identity.rs gives every device token the member role.
#[tokio::test]
async fn r3_device_tokens_are_refused_for_reads_and_writes() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    // Native-client (device) tokens exist only with this feature, which needs TRUST_PROXY.
    let f = front_with(
        dir.path(),
        true,
        false,
        &[
            ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "true"),
            ("TRUST_PROXY", "true"),
        ],
    )
    .await;
    let origin = format!("Origin: http://{}\r\n", f.addr);
    for (who, token) in [
        ("admin", device_token(dir.path(), A, 1)),
        ("member", device_token(dir.path(), B, 2)),
    ] {
        let bearer = format!("Authorization: Bearer {token}\r\n");
        // `browser_session_required` (not 401) shows the token itself was accepted.
        let reads = [("GET", SLOTS, ""), ("GET", STATUS, "")];
        for (method, path, body) in reads.into_iter().chain(WRITES) {
            let a = raw(f.addr, method, path, &format!("{bearer}{origin}"), body).await;
            assert_eq!(a.status, 403, "{who} device {method} {path}: {}", a.body);
            assert_eq!(
                a.body["code"], "browser_session_required",
                "{who} {method} {path}"
            );
            assert!(a.body.get("slots").is_none());
        }
    }
    assert!(!file_of(&f).exists());
}

/// R3/R9: the trailing-slash path is not a slot route and never writes.
#[tokio::test]
async fn r9_the_trailing_slash_path_is_not_a_slot_route() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let path = "/api/providers/slots/";
    for (method, body) in [
        ("GET", ""),
        ("PUT", r#"{"generation":0,"slots":{}}"#),
        ("DELETE", ""),
        ("POST", "{}"),
    ] {
        let a = send(f.addr, method, path, ADMIN, body).await;
        assert_eq!(a.status, 404, "{method} {path}: {}", a.body);
        assert_eq!(a.body, json!({"error": "not found"}), "{method}");
        let q = send(
            f.addr,
            method,
            "/api/providers/slots/?generation=0&confirm=all",
            ADMIN,
            body,
        )
        .await;
        assert_eq!(q.status, 404, "{method} with query");
    }
    assert!(!file_of(&f).exists());
}

/// #3977: the account's own (private) ChatGPT sign-in row is never bound to a slot or named in an overflow by `PUT`,
/// whatever the web client hides: a personal subscription serves only the turns its owner starts.
#[tokio::test]
async fn a_private_sign_in_row_can_never_serve_a_slot_or_an_overflow() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let user_dir = dir.path().join("users").join(A);
    std::fs::create_dir_all(&user_dir).unwrap();
    std::fs::write(
        user_dir.join("providers.json"),
        r#"{"providers":[{"id":"chatgpt-oauth","kind":"chatgpt-oauth","label":"ChatGPT","shared":false,"external":true,"apiKey":""}]}"#,
    )
    .unwrap();
    let f = front(dir.path(), true, false).await;
    for slot in ["cloud_frontier", "creative"] {
        let w = put(
            &f,
            SLOTS,
            json!({"generation": 0, "slots": {slot: {"providerId": "chatgpt-oauth", "modelId": "gpt-x"}}}),
        )
        .await;
        assert_eq!(w.status, 400, "{slot}: {}", w.body);
        assert_eq!(w.body["code"], "unknown_provider", "{slot}: {}", w.body);
    }
    let w = put(
        &f,
        SLOTS,
        json!({"generation": 0, "slots": {"creative": {"policy": {"overflowOrder": ["cloud:chatgpt-oauth"]}}}}),
    )
    .await;
    assert_eq!(w.status, 400, "{}", w.body);
    assert_eq!(w.body["code"], "overflow_invalid", "{}", w.body);
    assert!(!file_of(&f).exists(), "nothing was written");
}

/// #3977, after the upgrade: a slot binding to a sign-in row stored before the rule (here made by rewriting a real
/// binding's provider id in the file) is ignored: the views read it as a missing provider, nothing fails, and saving
/// another slot still works.
#[tokio::test]
async fn a_stored_binding_to_a_sign_in_row_is_ignored_and_blocks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let created = send(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"Private box","baseUrl":"http://127.0.0.1:9/v1","driver":"openai-compatible"}"#,
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let private_id = created.body["id"].as_str().unwrap().to_owned();
    let w = put(
        &f,
        SLOTS,
        json!({"generation": 0, "slots": {"creative": {"providerId": private_id, "modelId": "model-p"}}}),
    )
    .await;
    assert_eq!(w.status, 200, "{}", w.body);
    // The account's ChatGPT sign-in row, and the stored binding turned into one to it (as an older server wrote it).
    let providers = dir.path().join("users").join(A).join("providers.json");
    let mut rows: Value = serde_json::from_slice(&std::fs::read(&providers).unwrap()).unwrap();
    rows["providers"].as_array_mut().unwrap().push(
        json!({"id":"chatgpt-oauth","kind":"chatgpt-oauth","label":"ChatGPT","shared":false,"external":true,"apiKey":""}),
    );
    std::fs::write(&providers, rows.to_string()).unwrap();
    let text = std::fs::read_to_string(file_of(&f)).unwrap();
    assert!(text.contains(&private_id));
    // ... and a `cloud:` overflow entry naming the sign-in row, as an older server could store it.
    let mut file: Value =
        serde_json::from_str(&text.replace(&private_id, "chatgpt-oauth")).unwrap();
    file["slots"]["creative"]["policy"]["overflowOrder"] = json!(["cloud:chatgpt-oauth"]);
    std::fs::write(file_of(&f), serde_json::to_vec(&file).unwrap()).unwrap();
    let view = get(&f, SLOTS, ADMIN).await;
    assert_eq!(view.status, 200, "{}", view.body);
    assert_eq!(
        row(&view.body, "creative")["problems"],
        json!(["provider_missing", "overflow_unavailable"])
    );
    let status = get(&f, STATUS, ADMIN).await;
    assert_eq!(status.status, 200, "{}", status.body);
    assert_eq!(row(&status.body, "creative")["state"], "unavailable");
    // Saving another slot is not blocked by the ignored binding.
    let generation = view.body["generation"].as_u64().unwrap();
    let other = send(
        f.addr,
        "PUT",
        "/api/providers/slots/fast_worker",
        ADMIN,
        &json!({"generation": generation, "policy": {"minComplexityThreshold": 3}}).to_string(),
    )
    .await;
    assert_eq!(other.status, 200, "{}", other.body);
}

/// R4: a slot bound to an administrator's private row serves that administrator only. Another
/// administrator binding it is refused exactly like an id that does not exist.
#[tokio::test]
async fn r4_a_private_provider_serves_only_its_owner() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    seed_second_admin(dir.path());
    let f = front(dir.path(), true, false).await;
    let created = send(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"Private box","baseUrl":"http://127.0.0.1:9/v1","driver":"openai-compatible"}"#,
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let private_id = created.body["id"].as_str().unwrap().to_owned();
    // The other administrator cannot bind it; the refusal is the one a missing id gets.
    let bind = |id: &str| json!({"generation": 0, "slots": {"creative": {"providerId": id, "modelId": "model-p"}}});
    let theirs = send(f.addr, "PUT", SLOTS, ADMIN2, &bind(&private_id).to_string()).await;
    let missing = send(
        f.addr,
        "PUT",
        SLOTS,
        ADMIN2,
        &bind("prov-0-nope00").to_string(),
    )
    .await;
    assert_eq!(theirs.status, 400, "{}", theirs.body);
    assert_eq!(theirs.body, missing.body);
    assert_eq!(theirs.body["code"], "unknown_provider");
    assert!(!file_of(&f).exists());
    // The owner binds it.
    let w = put(&f, SLOTS, bind(&private_id)).await;
    assert_eq!(w.status, 200, "{}", w.body);
    let stored: Value = serde_json::from_slice(&std::fs::read(file_of(&f)).unwrap()).unwrap();
    assert_eq!(stored["slots"]["creative"]["providerOwner"], A);
    let mine = get(&f, SLOTS, ADMIN).await;
    assert_eq!(row(&mine.body, "creative")["problems"], json!([]));
    assert_eq!(row(&mine.body, "creative")["driver"], "openai-compatible");
    // The other administrator: the slot reads as a missing provider; its edits are refused alike.
    let other = get(&f, SLOTS, ADMIN2).await;
    assert_eq!(
        row(&other.body, "creative")["problems"],
        json!(["provider_missing"])
    );
    assert_eq!(row(&other.body, "creative")["driver"], Value::Null);
    assert_eq!(row(&other.body, "creative")["modelKnown"], Value::Null);
    // #892 R3: nor its provider or model.
    assert_eq!(row(&other.body, "creative")["providerId"], Value::Null);
    assert_eq!(row(&other.body, "creative")["modelId"], Value::Null);
    assert!(!other.body.to_string().contains(&private_id));
    let edit = send(
        f.addr,
        "PUT",
        "/api/providers/slots/creative",
        ADMIN2,
        &json!({"generation": 1, "policy": {"minComplexityThreshold": 5}}).to_string(),
    )
    .await;
    assert_eq!(edit.body, missing.body, "{}", edit.body);
    let status = get(&f, STATUS, ADMIN2).await;
    assert_eq!(row(&status.body, "creative")["state"], "unavailable");
    // A member: not available to them, and nothing about the row.
    let m = get(&f, SLOTS, MEMBER).await;
    assert_eq!(row(&m.body, "creative")["answeredBy"], Value::Null);
    assert_eq!(row(&m.body, "creative")["modelId"], Value::Null);
    let text = m.body.to_string();
    assert!(
        !text.contains(&private_id)
            && !text.contains("Private box")
            && !text.contains("OpenAI-compatible")
    );
    let ms = get(&f, STATUS, MEMBER).await;
    assert_eq!(row(&ms.body, "creative")["state"], "unavailable");
}

/// R6: a generation at the top of its range is refused as damaged, never wrapped.
#[tokio::test]
async fn r6_a_generation_at_the_top_of_its_range_is_never_wrapped() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let top = u64::MAX;
    let text = format!(r#"{{"version":1,"generation":{top},"slots":{{}}}}"#);
    std::fs::write(file_of(&f), &text).unwrap();
    assert_eq!(get(&f, SLOTS, ADMIN).await.body["generation"], top);
    for (path, body) in [
        (SLOTS.to_string(), json!({"generation": top, "slots": {}})),
        (
            "/api/providers/slots/creative".to_string(),
            json!({"generation": top}),
        ),
    ] {
        let w = put(&f, &path, body).await;
        assert_eq!(
            (w.status, &w.body["code"]),
            (500, &json!("generation_exhausted")),
            "{path}"
        );
    }
    for path in [
        format!("/api/providers/slots/creative?generation={top}"),
        format!("/api/providers/slots?generation={top}&confirm=all"),
    ] {
        let d = delete(&f, &path).await;
        assert_eq!(
            (d.status, &d.body["code"]),
            (500, &json!("generation_exhausted")),
            "{path}"
        );
    }
    assert_eq!(std::fs::read_to_string(file_of(&f)).unwrap(), text);
    // #892 R6: a confirmed reset-all of a damaged file that still shows the top generation is
    // refused the same way (the manual recovery is in the provider-slots crate docs).
    let damaged = format!(r#"{{"version":1,"generation":{top},"slots":{{"creative":7}}}}"#);
    std::fs::write(file_of(&f), &damaged).unwrap();
    let r = get(&f, SLOTS, ADMIN).await;
    assert_eq!((r.status, &r.body["code"]), (500, &json!("slots_damaged")));
    let d = delete(&f, "/api/providers/slots?generation=0&confirm=all").await;
    assert_eq!(
        (d.status, &d.body["code"]),
        (500, &json!("generation_exhausted"))
    );
    assert_eq!(std::fs::read_to_string(file_of(&f)).unwrap(), damaged);
}

/// R7: the next write sweeps staged files a crashed process left, by their exact name only.
#[tokio::test]
async fn r7_orphaned_staged_files_are_swept_by_exact_name() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let orphans = [
        "provider-slots.json.4294967295.0.tmp",
        "provider-slots.json.12.345.tmp",
    ];
    let keep = [
        "provider-slots.json.bak",
        "provider-slots.json.12.x.tmp",
        "provider-slots.json..0.tmp",
        "provider-slots.json.12.0.tmp.keep",
        "provider-slots.jsonx.12.0.tmp",
        "other.json.12.0.tmp",
    ];
    for name in orphans.iter().chain(keep.iter()) {
        std::fs::write(dir.path().join(name), b"x").unwrap();
        age(&dir.path().join(name), 120);
    }
    // Reads never sweep.
    assert_eq!(get(&f, SLOTS, ADMIN).await.status, 200);
    assert!(orphans.iter().all(|n| dir.path().join(n).exists()));
    let w = put(&f, SLOTS, json!({"generation": 0, "slots": {}})).await;
    assert_eq!(w.status, 200, "{}", w.body);
    for name in orphans {
        assert!(!dir.path().join(name).exists(), "{name} was not swept");
    }
    for name in keep {
        assert!(dir.path().join(name).exists(), "{name} was removed");
    }
}

// ---------------------------------------------------------------------------------------------
// noevia-rs#892.

/// Sets `path`'s modification time `secs` seconds into the past.
fn age(path: &Path, secs: u64) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

/// The administrator's private provider row, created through the registry.
async fn private_row(f: &Front) -> String {
    let created = send(
        f.addr,
        "POST",
        "/api/providers",
        ADMIN,
        r#"{"label":"Private box","baseUrl":"http://127.0.0.1:9/v1","driver":"openai-compatible"}"#,
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    created.body["id"].as_str().unwrap().to_owned()
}

fn stored(f: &Front) -> Value {
    serde_json::from_slice(&std::fs::read(file_of(f)).unwrap()).unwrap()
}

/// R2: a slot bound to a private row before the owner was recorded is its row owner's: they see
/// it normally and their next write records them; another administrator and a member still get
/// the missing view, and their writes record nobody.
#[tokio::test]
async fn r2_a_legacy_private_binding_belongs_to_the_rows_owner() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    seed_second_admin(dir.path());
    let f = front(dir.path(), true, false).await;
    let private_id = private_row(&f).await;
    let w = put(
        &f,
        SLOTS,
        json!({"generation": 0, "slots": {"creative": {"providerId": private_id, "modelId": "model-p"}}}),
    )
    .await;
    assert_eq!(w.status, 200, "{}", w.body);
    // The file as #890 wrote it: no owner on the binding.
    let mut doc = stored(&f);
    doc["slots"]["creative"]
        .as_object_mut()
        .unwrap()
        .remove("providerOwner")
        .unwrap();
    std::fs::write(file_of(&f), doc.to_string()).unwrap();

    let mine = get(&f, SLOTS, ADMIN).await;
    let c = row(&mine.body, "creative");
    assert_eq!(c["problems"], json!([]), "{c}");
    assert_eq!(c["providerId"], json!(private_id));
    assert_eq!(c["modelId"], "model-p");
    assert_eq!(c["driver"], "openai-compatible");
    let other = get(&f, SLOTS, ADMIN2).await;
    let c = row(&other.body, "creative");
    assert_eq!(c["problems"], json!(["provider_missing"]));
    assert_eq!(
        (&c["providerId"], &c["modelId"]),
        (&Value::Null, &Value::Null)
    );
    let m = get(&f, SLOTS, MEMBER).await;
    assert_eq!(row(&m.body, "creative")["answeredBy"], Value::Null);
    assert!(!m.body.to_string().contains(&private_id));
    assert_eq!(
        row(&get(&f, STATUS, MEMBER).await.body, "creative")["state"],
        "unavailable"
    );

    // Another administrator's write leaves the binding unowned.
    let edit = |g: u64| json!({"generation": g, "policy": {"minComplexityThreshold": 5}});
    let theirs = send(
        f.addr,
        "PUT",
        "/api/providers/slots/sota_local",
        ADMIN2,
        &edit(1).to_string(),
    )
    .await;
    assert_eq!(theirs.status, 200, "{}", theirs.body);
    assert!(stored(&f)["slots"]["creative"]
        .get("providerOwner")
        .is_none());
    // The owner's next write, to another slot, records them.
    let ours = put(&f, "/api/providers/slots/sota_local", edit(2)).await;
    assert_eq!(ours.status, 200, "{}", ours.body);
    assert_eq!(stored(&f)["slots"]["creative"]["providerOwner"], A);
    assert_eq!(row(&ours.body, "creative")["problems"], json!([]));
    // From now on it is an ordinary owned binding: still missing for the other administrator.
    let other = get(&f, SLOTS, ADMIN2).await;
    assert_eq!(
        row(&other.body, "creative")["problems"],
        json!(["provider_missing"])
    );
}

/// R2: a single-slot reset by the owner records them on the legacy binding too.
#[tokio::test]
async fn r2_a_reset_by_the_owner_records_them() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let private_id = private_row(&f).await;
    let w = put(
        &f,
        SLOTS,
        json!({"generation": 0, "slots": {
            "creative": {"providerId": private_id, "modelId": "model-p"},
            "sota_local": {"policy": {"minComplexityThreshold": 5}},
        }}),
    )
    .await;
    assert_eq!(w.status, 200, "{}", w.body);
    let mut doc = stored(&f);
    doc["slots"]["creative"]
        .as_object_mut()
        .unwrap()
        .remove("providerOwner")
        .unwrap();
    std::fs::write(file_of(&f), doc.to_string()).unwrap();
    let r = delete(&f, "/api/providers/slots/sota_local?generation=1").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(stored(&f)["slots"]["creative"]["providerOwner"], A);
}

/// R4: `providerOwner` in a request body is refused on both PUT routes and writes nothing.
#[tokio::test]
async fn r4_provider_owner_in_a_body_is_refused_on_both_puts() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let binding = json!({"providerId": "default", "modelId": "model-a", "providerOwner": A});
    let mut single = binding.clone();
    single["generation"] = json!(0);
    for (path, body) in [
        (
            SLOTS,
            json!({"generation": 0, "slots": {"creative": binding}}),
        ),
        ("/api/providers/slots/creative", single),
    ] {
        let a = put(&f, path, body).await;
        assert_eq!(a.status, 400, "{path}: {}", a.body);
        assert_eq!(a.body["code"], "invalid_body", "{path}");
    }
    assert!(!file_of(&f).exists(), "a refusal wrote the file");
}

/// R5: another process's staged file is swept only once it is over a minute old, so two
/// processes sharing a data directory never delete each other's in-flight file.
#[tokio::test]
async fn r5_only_aged_staged_files_of_another_process_are_swept() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let f = front(dir.path(), true, false).await;
    let fresh = dir.path().join("provider-slots.json.4294967295.7.tmp");
    let recent = dir.path().join("provider-slots.json.4294967295.8.tmp");
    let aged = dir.path().join("provider-slots.json.4294967295.9.tmp");
    for p in [&fresh, &recent, &aged] {
        std::fs::write(p, b"x").unwrap();
    }
    age(&recent, 30);
    age(&aged, 120);
    let w = put(&f, SLOTS, json!({"generation": 0, "slots": {}})).await;
    assert_eq!(w.status, 200, "{}", w.body);
    assert!(fresh.exists(), "a fresh staged file was swept");
    assert!(recent.exists(), "a 30 s old staged file was swept");
    assert!(!aged.exists(), "an aged staged file was kept");
}

/// #4022: the `cliSignIn` operator switch is published in `/api/features` (the web client shows the subscription
/// sign-in rows only then), for every account, default off; a bad value refuses to start.
#[tokio::test]
async fn the_cli_sign_in_flag_is_published_default_off() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let on = front_with(
        dir.path(),
        false,
        false,
        &[("NOEVIA_FEATURE_CLI_SIGN_IN", "1")],
    )
    .await;
    for cookie in [ADMIN, MEMBER] {
        let features = get(&on, "/api/features", cookie).await;
        assert_eq!(
            features.body["flags"]["cliSignIn"], true,
            "{}",
            features.body
        );
    }
    let dir2 = tempfile::tempdir().unwrap();
    seed(dir2.path());
    let off = front(dir2.path(), false, false).await;
    assert_ne!(
        get(&off, "/api/features", MEMBER).await.body["flags"]["cliSignIn"],
        true
    );
    let addr: std::net::SocketAddr = "127.0.0.1:1".parse().unwrap();
    let mut env = env_map(dir.path(), addr, false, false);
    env.insert("NOEVIA_FEATURE_CLI_SIGN_IN", "maybe".to_string());
    let bad = Config::from_lookup(|k| env.get(k).cloned()).err().unwrap();
    assert!(bad.contains("NOEVIA_FEATURE_CLI_SIGN_IN"), "{bad}");
}
