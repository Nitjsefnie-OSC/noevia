//! sbstndalton/noevia#2262 `rust-model-state-reads`: GET inference-budget and GET installed through the whole front,
//! with a synthetic Node answering the loopback facts call and a synthetic router. No engine, no model loads.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use base64::Engine as _;
use noevia_server::{
    config::Config,
    serve::{serve, Limits},
    App,
};
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const A: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const ADMIN: &str = "Cookie: cowork_session=admin-token; cowork_csrf=csrf\r\n";
const MEMBER: &str = "Cookie: cowork_session=member-token; cowork_csrf=csrf\r\n";
const DEVICE: &str = "nva_synthetic-device-token-0001";
const CASES: &str = include_str!("../fixtures/model-sizing/cases.json");
const SECRET: &str = "synthetic-store-token-0123456789abcdef";
const MTP_REASON: &str = "MTP head presence is unverified: the model manager does not report native MTP for this installation. Check the exact download files; a missing label is not proof that the head is absent.";

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn call(addr: SocketAddr, method: &str, path: &str, headers: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{headers}Content-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), s.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    (
        h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        h.to_ascii_lowercase(),
        b.to_string(),
    )
}

fn seed(dir: &Path, row: Option<&str>) -> Connection {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, role, token) in [(A, "admin", "admin-token"), (B, "member", "member-token")] {
        db.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic',?2,'x',?1,1,1)", (uid, role)).unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO device_grants VALUES('g-1',?1,'Mac',?2,?2,?3,'ip','ua')",
        (A, now, now + 86_400_000),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'g-1','access',?2,?3,NULL,NULL)",
        (hex(DEVICE), now, now + 3_600_000),
    )
    .unwrap();
    if let Some(v) = row {
        db.execute(
            "INSERT INTO settings(key,value) VALUES('inference:memory-budget',?1)",
            [v],
        )
        .unwrap();
    }
    db
}

#[derive(Clone)]
struct Stub {
    answer: Arc<Mutex<(u16, String)>>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Stub {
    fn set(&self, status: u16, text: String) {
        *self.answer.lock().unwrap() = (status, text);
    }
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

/// One-shot HTTP/1.1 stub. `route(head+body, default)` picks the reply.
async fn stub(
    first: (u16, String),
    route: impl Fn(&str, &(u16, String)) -> (u16, String) + Send + Sync + 'static,
) -> (u16, Stub) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let s = Stub {
        answer: Arc::new(Mutex::new(first)),
        seen: Arc::new(Mutex::new(Vec::new())),
    };
    let shared = s.clone();
    let route = Arc::new(route);
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let (shared, route) = (shared.clone(), Arc::clone(&route));
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let request = loop {
                    let Ok(n) = c.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let t = String::from_utf8_lossy(&buf).into_owned();
                    if let Some((h, b)) = t.split_once("\r\n\r\n") {
                        let want = h
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .map(|v| v.parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if b.len() >= want {
                            break t;
                        }
                    }
                };
                shared.seen.lock().unwrap().push(request.clone());
                let current = shared.answer.lock().unwrap().clone();
                let (code, text) = route(&request, &current);
                let out = format!("HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
                let _ = c.write_all(out.as_bytes()).await;
            });
        }
    });
    (port, s)
}

/// A synthetic Node: `/internal/models/facts` by `want`, needing the secret; anything else is a proxied request.
/// `answer` is the budget figure; `installed` the installed facts.
async fn node(installed: Value) -> (u16, Stub) {
    let budget = (
        200,
        r#"{"budgetGib":6,"source":"deployment","defaultGib":6,"minGib":2,"maxGib":60,"hostRamGib":64,"limited":false}"#.to_owned(),
    );
    stub(budget, move |req, current| {
        if !req.starts_with("POST /internal/models/facts ") {
            return (200, r#"{"proxied":true}"#.to_owned());
        }
        if !req
            .to_ascii_lowercase()
            .contains(&format!("x-noevia-store-token: {SECRET}"))
        {
            return (404, r#"{"error":"Not found"}"#.to_owned());
        }
        if req.contains(r#""want":"installed""#) {
            return (200, installed.to_string());
        }
        (current.0, format!(r#"{{"budget":{}}}"#, current.1))
    })
    .await
}

async fn router(text: Value) -> (u16, Stub) {
    stub((200, text.to_string()), |req, current| {
        if req.starts_with("GET /models ") {
            current.clone()
        } else {
            (404, "{}".to_owned())
        }
    })
    .await
}

async fn front(dir: &Path, node_port: u16, engine: Option<u16>) -> SocketAddr {
    front_with(dir, node_port, engine, &[]).await
}

async fn front_with(
    dir: &Path,
    node_port: u16,
    engine: Option<u16>,
    extra: &[(&str, &str)],
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let meminfo = dir.join("meminfo");
    std::fs::write(&meminfo, "MemTotal:       67108864 kB\n").unwrap();
    let mut env: HashMap<String, String> = [
        (
            "NOEVIA_LEGACY_UPSTREAM",
            format!("http://127.0.0.1:{node_port}"),
        ),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("TRUST_PROXY", "true".to_owned()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "1".to_owned()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        ("NOEVIA_TEST_MEMINFO_PATH", meminfo.display().to_string()),
        ("NOEVIA_PROJECT_STORE_TOKEN", SECRET.to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    if let Some(port) = engine {
        for (k, v) in [
            ("MODEL_MANAGER_KIND", "llamacpp".to_owned()),
            ("MODEL_MANAGER_BASE_URL", format!("http://127.0.0.1:{port}")),
            (
                "LLAMACPP_PRESET_PATH",
                dir.join("models.ini").display().to_string(),
            ),
            (
                "LLAMACPP_MODELS_PATH",
                dir.join("models").display().to_string(),
            ),
        ] {
            env.insert(k.to_owned(), v);
        }
    }
    for (k, v) in extra {
        env.insert((*k).to_owned(), (*v).to_owned());
    }
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    tokio::spawn(serve(
        listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));
    addr
}

/// The recorded fixture's `good.gguf` (a sparse 4.5 GiB file) and a models.ini naming it.
fn lay(dir: &Path) {
    let cases: Value = serde_json::from_str(CASES).unwrap();
    let f = cases["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "models/good.gguf")
        .unwrap();
    let file = dir.join("models/good.gguf");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        base64::engine::general_purpose::STANDARD
            .decode(f["b64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_len(f["size"].as_u64().unwrap())
        .unwrap();
    std::fs::write(
        dir.join("models.ini"),
        "version = 1\n[good]\nmodel = /models/good.gguf\nctx-size = 16384\n[gone]\nmodel = /models/gone.gguf\n",
    )
    .unwrap();
    // The system-one rows are marked by their role (owner order 2026-12-01), never by name or
    // path: one with the persisted legacy role value, one with the role name.
    std::fs::write(
        dir.join("models.roles.json"),
        r#"{"laya_multilingual_f16":"laya","syn-path-only-laya":"system-routing"}"#,
    )
    .unwrap();
}

fn listing() -> Value {
    json!({"data":[
        {"id":"good","source":"preset","can_remove":true,"status":{"value":"loaded","args":["--model","/models/good.gguf"]},"meta":{"n_ctx_train":32768},"architecture":{"input_modalities":["text","image"]}},
        {"id":"good-long","source":"preset","status":{"value":"unloaded","args":["--model","/models/good.gguf"]}},
        {"id":"gone","source":"preset","status":{"value":"unloaded","failed":true,"args":["--model","/models/gone.gguf"]}},
        {"id":"laya_multilingual_f16","source":"preset","status":{"value":"unloaded"}},
        {"id":"syn-path-only-laya","source":"preset","status":{"value":"unloaded","args":["--model","/models/laya_multilingual_f16.gguf"]}},
        {"id":"syn-embed","source":"preset","status":{"value":"unloaded","args":["--embedding"]}},
        {"id":"syn-sleeper","source":"cache","can_remove":true,"status":{"value":"sleeping"},"meta":{"size":3400000000.0}},
        {"id":"0123456789abcdef0123456789abcdef","status":{"value":"loaded"}},
        {"id":17,"status":{"value":"unloaded"}},
    ]})
}

fn installed_facts() -> Value {
    json!({
        "sidecarNames":["syn-embed"],
        "sidecarLoaded":["syn-embed"],
        "scan":[{"modelId":"good","sections":["good","good-long"],"bytes":4831838208u64,"shape":{"arch":"llama"}}],
    })
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn the_budget_is_the_figure_node_enforces_not_the_settings_row() {
    let d = tempfile::tempdir().unwrap();
    lay(d.path());
    // The row says 50: a boot read that failed left Node on the deployment's 6, and that is what limits loads.
    let _db = seed(d.path(), Some(r#"{"budgetGib":50}"#));
    let (np, n) = node(installed_facts()).await;
    let (ep, _e) = router(listing()).await;
    // Node enforces the figure only while Node owns the budget writes: pin the explicit rollback.
    let addr = front_with(
        d.path(),
        np,
        Some(ep),
        &[("NOEVIA_RUST_MODEL_WRITES", "node")],
    )
    .await;
    let (status, head, body) = call(addr, "GET", "/api/models/inference-budget", ADMIN).await;
    assert_eq!(status, 200, "{body}");
    assert!(head.contains("cache-control: no-store"));
    let v = parse(&body);
    assert_eq!(
        (v["budgetGib"].as_f64(), v["source"].as_str()),
        (Some(6.0), Some("deployment"))
    );
    assert!(v.get("estimateError").is_none());
    // Node's key order: the budget's own keys, then the rows.
    assert!(body.starts_with(r#"{"budgetGib":6,"source":"deployment","defaultGib":6,"minGib":2,"maxGib":60,"hostRamGib":64,"limited":false,"models":["#), "{body}");
    let rows = v["models"].as_array().unwrap();
    let names: Vec<_> = rows.iter().map(|r| r["model"].as_str().unwrap()).collect();
    assert!(
        !names.contains(&"gone"),
        "#1708: a missing file is not in the table: {names:?}"
    );
    assert!(
        names.contains(&"syn-sleeper") && names.contains(&"good-long"),
        "{names:?}"
    );
    let good = rows.iter().find(|r| r["model"] == "good").unwrap();
    assert_eq!(good["labels"], json!(["vision"]));
    assert_eq!(good["loaded"], true);
    assert_eq!(good["sleeping"], false);
    let total = good["estimate"]["totalGib"].as_f64().unwrap();
    assert!(total > 4.5, "{total}");
    assert_eq!(good["fits"], json!(total <= 6.0));
    let sleeper = rows.iter().find(|r| r["model"] == "syn-sleeper").unwrap();
    assert_eq!(
        (&sleeper["loaded"], &sleeper["sleeping"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(
        (&sleeper["estimate"], &sleeper["fits"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(
        rows.iter()
            .find(|r| r["model"] == "laya_multilingual_f16")
            .unwrap()["system"],
        true
    );

    // A PUT goes through Node and lands in its figure: the very next GET has it, against the same row and the fit moves.
    n.set(200, json!({"budgetGib":60,"source":"admin","defaultGib":6,"minGib":2,"maxGib":60,"hostRamGib":64,"limited":false}).to_string());
    let (_, _, body) = call(addr, "GET", "/api/models/inference-budget", ADMIN).await;
    let v = parse(&body);
    assert_eq!(
        (v["budgetGib"].as_f64(), v["source"].as_str()),
        (Some(60.0), Some("admin"))
    );
    assert_eq!(
        v["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["model"] == "good")
            .unwrap()["fits"],
        true
    );
    // A browser's write (noevia-rs#679: a forwarded cookie write needs an Origin or a same-origin
    // Sec-Fetch-Site).
    let browser_write = format!("{ADMIN}Sec-Fetch-Site: same-origin\r\n");
    let (_, _, body) = call(addr, "PUT", "/api/models/inference-budget", &browser_write).await;
    assert_eq!(
        parse(&body),
        json!({"proxied":true}),
        "the PUT stays Node's"
    );
    assert!(n
        .seen()
        .iter()
        .any(|r| r.starts_with("PUT /api/models/inference-budget ")));
}

#[tokio::test]
async fn denied_callers_never_reach_node_or_the_engine() {
    let d = tempfile::tempdir().unwrap();
    lay(d.path());
    let _db = seed(d.path(), None);
    let (np, n) = node(installed_facts()).await;
    let (ep, e) = router(listing()).await;
    let addr = front(d.path(), np, Some(ep)).await;
    let device = format!("Authorization: Bearer {DEVICE}\r\n");
    for (headers, want) in [("", 401), (MEMBER, 403), (device.as_str(), 403)] {
        let (status, _, body) = call(addr, "GET", "/api/models/inference-budget", headers).await;
        assert_eq!(status, want, "{headers:?} {body}");
        if want == 403 {
            assert_eq!(
                parse(&body),
                json!({"error":"Administrator required for shared model profiles"})
            );
        }
    }
    let (status, _, _) = call(addr, "GET", "/api/models/installed", "").await;
    assert_eq!(status, 401);
    assert!(n.seen().is_empty(), "{:?}", n.seen());
    assert!(e.seen().is_empty());
    // A member reads the installed list, as the chat needs it.
    let (status, _, body) = call(addr, "GET", "/api/models/installed", MEMBER).await;
    assert_eq!(status, 200, "{body}");
}

#[tokio::test]
async fn the_installed_list_is_nodes_row_for_row() {
    let d = tempfile::tempdir().unwrap();
    lay(d.path());
    let _db = seed(d.path(), None);
    let (np, n) = node(installed_facts()).await;
    let (ep, e) = router(listing()).await;
    let addr = front(d.path(), np, Some(ep)).await;
    let (status, head, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(status, 200, "{body}");
    assert!(head.contains("cache-control: no-store"));
    let mtp = json!({"supported":false,"enabled":false,"reason":MTP_REASON});
    let row = |extra: Value| {
        let mut base = json!({"sizeGB":null,"shape":null,"loaded":false,"labels":[],"system":false,"mtp":mtp,"maxContext":null,"suggested":false,"status":"unloaded","failed":false,"missingFile":false,"servedElsewhere":false,"canDelete":false,"sidecarProtected":false,"source":"preset","kind":"chat","chatCapable":true,"servable":true,"loadProblem":null});
        for (k, v) in extra.as_object().unwrap() {
            base[k] = v.clone();
        }
        base
    };
    assert_eq!(
        parse(&body),
        json!([
            row(
                json!({"longVariant":"good-long","longLoaded":false,"name":"good","sizeGB":4.8,"shape":{"arch":"llama"},"loaded":true,"labels":["vision"],"maxContext":32768,"status":"loaded","canDelete":true,"kind":"vision"})
            ),
            row(
                json!({"name":"gone","status":"missing","failed":true,"missingFile":true,"servable":false})
            ),
            row(
                json!({"name":"laya_multilingual_f16","system":true,"status":"served-elsewhere","servedElsewhere":true,"kind":"system","chatCapable":false,"servable":false})
            ),
            // #2267: a neutral id is the system model through its role (its path decides nothing).
            row(
                json!({"name":"syn-path-only-laya","system":true,"status":"served-elsewhere","servedElsewhere":true,"kind":"system","chatCapable":false,"servable":false})
            ),
            row(
                json!({"name":"syn-embed","loaded":true,"labels":["embeddings"],"status":"loaded","sidecarProtected":true,"kind":"embedding","chatCapable":false,"servable":false})
            ),
            row(
                json!({"name":"syn-sleeper","sizeGB":3.4,"loaded":true,"status":"sleeping","canDelete":true,"source":"cache"})
            ),
        ])
    );
    // Node's wire order, which the corpus and the web client's rows follow.
    assert!(
        body.starts_with(
            r#"[{"longVariant":"good-long","longLoaded":false,"name":"good","sizeGB":4.8,"shape":"#
        ),
        "{body}"
    );
    // Looped Depth: one listing, then one read-only `/props` look at each loaded chat model (the engine here
    // advertises nothing: the rows above carry no `loopAdapter`).
    let seen = e.seen();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert!(seen[0].starts_with("GET /models "), "{seen:?}");
    let mut props: Vec<&str> = seen[1..]
        .iter()
        .map(|r| r.lines().next().unwrap())
        .collect();
    props.sort_unstable();
    assert_eq!(
        props,
        [
            "GET /props?model=good&autoload=false HTTP/1.1",
            "GET /props?model=syn-sleeper&autoload=false HTTP/1.1"
        ]
    );
    let asked = n.seen();
    assert_eq!(asked.len(), 1);
    let sent = parse(asked[0].split_once("\r\n\r\n").unwrap().1);
    assert_eq!(sent["want"], "installed");
    assert_eq!(sent["scan"], true);
    assert_eq!(
        sent["firstLoaded"], "good",
        "Node's remembered model keeps its source"
    );
    assert_eq!(sent["ids"][0], "good");
    // Another method is the residual fallback's: Node's former 405, never proxied.
    let csrf = format!("{ADMIN}Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n");
    let (status, _, body) = call(addr, "POST", "/api/models/installed", &csrf).await;
    assert_eq!(
        (status, parse(&body)),
        (405, json!({"error":"Method not allowed"}))
    );
}

/// noevia-web#228: `chatCapable` and `servable` come from architecture, labels and flags, never
/// from a name. Every name below is misleading on purpose.
#[tokio::test]
async fn rows_say_whether_they_can_chat_and_be_served_by_architecture_and_flags_not_names() {
    let d = tempfile::tempdir().unwrap();
    lay(d.path());
    let _db = seed(d.path(), None);
    let scan = |id: &str, arch: &str| json!({"modelId":id,"sections":[id],"bytes":1000000000u64,"shape":{"arch":arch}});
    let facts = json!({
        "sidecarNames":["reserved-chat-llama"],
        "sidecarLoaded":[],
        "scan":[
            scan("my-best-chat-model","dflash"),
            scan("chat-assistant-pro","controlvector"),
            scan("chat-pro-embedder","nomic-bert"),
            scan("plain-llm","llama"),
            scan("reranker-chat-lover","llama"),
            scan("embedder-lover-chat","qwen3"),
            scan("dflash-fan-chat","llama"),
            scan("looks-fine-chat","llama"),
            scan("reserved-chat-llama","llama"),
            scan("laya_multilingual_f16","llama"),
        ],
    });
    let listing = json!({"data":[
        {"id":"my-best-chat-model","source":"preset","status":{"value":"unloaded"}},
        {"id":"chat-assistant-pro","source":"preset","status":{"value":"unloaded"}},
        {"id":"chat-pro-embedder","source":"preset","status":{"value":"unloaded"}},
        {"id":"plain-llm","source":"preset","status":{"value":"unloaded","args":["--embedding"]}},
        {"id":"reranker-chat-lover","source":"preset","status":{"value":"unloaded","args":["--rerank"]}},
        {"id":"embedder-lover-chat","source":"preset","status":{"value":"unloaded"}},
        {"id":"dflash-fan-chat","source":"preset","status":{"value":"unloaded"}},
        {"id":"vanished-chat-model","source":"preset","status":{"value":"unloaded"}},
        {"id":"looks-fine-chat","source":"preset","status":{"value":"unloaded","failed":true}},
        {"id":"reserved-chat-llama","source":"preset","status":{"value":"unloaded"}},
        {"id":"laya_multilingual_f16","source":"preset","status":{"value":"unloaded"}},
    ]});
    let (np, _n) = node(facts).await;
    let (ep, _e) = router(listing).await;
    let addr = front(d.path(), np, Some(ep)).await;
    let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(status, 200, "{body}");
    let v = parse(&body);
    let flags = |n: &str| {
        let r = v
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == n)
            .unwrap();
        (r["chatCapable"].clone(), r["servable"].clone())
    };
    let (yes, no) = (json!(true), json!(false));
    // Draft, control-vector and encoder architectures cannot chat; their files are present.
    assert_eq!(flags("my-best-chat-model"), (no.clone(), yes.clone()));
    assert_eq!(flags("chat-assistant-pro"), (no.clone(), yes.clone()));
    assert_eq!(flags("chat-pro-embedder"), (no.clone(), yes.clone()));
    // Embedding and reranking by their labels, whatever the name or architecture.
    assert_eq!(flags("plain-llm"), (no.clone(), yes.clone()));
    assert_eq!(flags("reranker-chat-lover"), (no.clone(), yes.clone()));
    // Names that contain embed or dflash but a chat architecture are ordinary chat models.
    assert_eq!(flags("embedder-lover-chat"), (yes.clone(), yes.clone()));
    assert_eq!(flags("dflash-fan-chat"), (yes.clone(), yes.clone()));
    // Chat architecture but no file, a failed load, or reserved by a service: not servable.
    assert_eq!(flags("vanished-chat-model"), (yes.clone(), no.clone()));
    assert_eq!(flags("looks-fine-chat"), (yes.clone(), no.clone()));
    assert_eq!(flags("reserved-chat-llama"), (yes, no.clone()));
    // The decision/system model is neither.
    assert_eq!(flags("laya_multilingual_f16"), (no.clone(), no));
}

#[tokio::test]
async fn without_a_scan_nothing_reads_as_missing_and_laya_is_still_elsewhere() {
    let d = tempfile::tempdir().unwrap();
    lay(d.path());
    let _db = seed(d.path(), None);
    let (np, _n) = node(json!({"sidecarNames":["syn-embed"],"sidecarLoaded":[],"scan":null})).await;
    let (ep, _e) = router(listing()).await;
    let addr = front(d.path(), np, Some(ep)).await;
    let (_, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    let v = parse(&body);
    let by = |n: &str| {
        v.as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(
        (
            by("gone")["missingFile"].clone(),
            by("gone")["status"].clone(),
            by("gone")["failed"].clone()
        ),
        (json!(false), json!("unloaded"), json!(true))
    );
    assert_eq!(by("laya_multilingual_f16")["status"], "served-elsewhere");
    assert_eq!(
        (
            by("syn-embed")["loaded"].clone(),
            by("syn-embed")["status"].clone()
        ),
        (json!(false), json!("unloaded"))
    );
}

#[tokio::test]
async fn an_engine_that_is_down_is_nodes_answer_on_both_reads() {
    let d = tempfile::tempdir().unwrap();
    lay(d.path());
    let _db = seed(d.path(), None);
    let (np, n) = node(installed_facts()).await;
    // Nothing listens on port 9.
    let addr = front(d.path(), np, Some(9)).await;
    let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(
        (status, parse(&body)),
        (502, json!({"error":"Could not list installed models."}))
    );
    let (status, _, body) = call(addr, "GET", "/api/models/inference-budget", ADMIN).await;
    assert_eq!(status, 200);
    let v = parse(&body);
    assert_eq!(
        (v["budgetGib"].as_f64(), &v["models"], &v["estimateError"]),
        (Some(6.0), &Value::Null, &json!("engine"))
    );

    // A router that answers something else than a listing, or an error.
    let d = tempfile::tempdir().unwrap();
    lay(d.path());
    let _db = seed(d.path(), None);
    let (ep, e) = router(json!({"data":"nope"})).await;
    let addr = front(d.path(), np, Some(ep)).await;
    let (status, _, _) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(status, 502);
    e.set(500, "{}".to_owned());
    let (status, _, _) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(status, 502);
    let (_, _, body) = call(addr, "GET", "/api/models/inference-budget", ADMIN).await;
    assert_eq!(parse(&body)["estimateError"], "engine");
    drop(n);
}

#[tokio::test]
async fn no_answer_from_node_is_a_503_never_a_guess() {
    let d = tempfile::tempdir().unwrap();
    lay(d.path());
    let _db = seed(d.path(), Some(r#"{"budgetGib":50}"#));
    let (ep, _e) = router(listing()).await;
    // Nothing listens on port 9: no Node.
    let addr = front(d.path(), 9, Some(ep)).await;
    for path in ["/api/models/inference-budget", "/api/models/installed"] {
        let (status, _, body) = call(addr, "GET", path, ADMIN).await;
        assert_eq!(status, 503, "{path} {body}");
        assert!(!body.contains("50"), "{body}");
    }
    // Node faulting behind the bridge, or answering nonsense, is the same.
    let (np, n) = node(installed_facts()).await;
    let addr = front(d.path(), np, Some(ep)).await;
    n.set(503, "null".to_owned());
    let (status, _, _) = call(addr, "GET", "/api/models/inference-budget", ADMIN).await;
    assert_eq!(status, 503);
    n.set(200, r#"{"budgetGib":"six"}"#.to_owned());
    let (status, _, _) = call(addr, "GET", "/api/models/inference-budget", ADMIN).await;
    assert_eq!(status, 503);
}

#[tokio::test]
async fn with_no_model_manager_the_answers_are_nodes_recorded_ones() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path(), None);
    let (np, _n) = node(installed_facts()).await;
    let addr = front(d.path(), np, None).await;
    // Corpus 000140.
    let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(
        (status, body.as_str()),
        (502, r#"{"error":"Could not list installed models."}"#)
    );
    // Corpus 000139's shape: the figure and no rows, with no estimate error.
    let (status, _, body) = call(addr, "GET", "/api/models/inference-budget", ADMIN).await;
    assert_eq!(status, 200);
    let v = parse(&body);
    assert_eq!(v["models"], Value::Null);
    assert!(v.get("estimateError").is_none());
}

// ── noevia#3551: a model whose projector does not fit its text model is not servable ──────────────

mod gg {
    fn s(t: &str) -> Vec<u8> {
        let mut o = (t.len() as u64).to_le_bytes().to_vec();
        o.extend_from_slice(t.as_bytes());
        o
    }
    fn kv_str(k: &str, v: &str) -> Vec<u8> {
        let mut o = s(k);
        o.extend(8u32.to_le_bytes());
        o.extend(s(v));
        o
    }
    fn kv_u32(k: &str, v: u32) -> Vec<u8> {
        let mut o = s(k);
        o.extend(4u32.to_le_bytes());
        o.extend(v.to_le_bytes());
        o
    }
    fn file(kvs: &[Vec<u8>], infos: &[Vec<u8>]) -> Vec<u8> {
        let mut o = b"GGUF".to_vec();
        o.extend(3u32.to_le_bytes());
        o.extend((infos.len() as u64).to_le_bytes());
        o.extend((kvs.len() as u64).to_le_bytes());
        kvs.iter().for_each(|k| o.extend(k));
        infos.iter().for_each(|i| o.extend(i));
        o
    }
    /// A text model of `embd` values per token.
    pub fn text(embd: u32) -> Vec<u8> {
        file(
            &[
                kv_str("general.architecture", "qwen35"),
                kv_u32("qwen35.embedding_length", embd),
            ],
            &[],
        )
    }
    fn info(name: &str, dims: &[u64]) -> Vec<u8> {
        let mut o = s(name);
        o.extend((dims.len() as u32).to_le_bytes());
        for d in dims {
            o.extend(d.to_le_bytes());
        }
        o.extend(0u32.to_le_bytes());
        o.extend(0u64.to_le_bytes());
        o
    }
    /// A Qwen3-VL projector producing `out` values per token, laid out as the real files on MODELHOST are:
    /// `mm.0.*` and `mm.2.*` (no `mm.1.*`) and a 27-element bool array of deepstack flags, all false.
    pub fn projector(out: u64) -> Vec<u8> {
        let mut flags = s("clip.vision.is_deepstack_layers");
        flags.extend(9u32.to_le_bytes());
        flags.extend(7u32.to_le_bytes());
        flags.extend(27u64.to_le_bytes());
        flags.extend([0u8; 27]);
        file(
            &[
                kv_str("general.architecture", "clip"),
                kv_str("clip.projector_type", "qwen3vl_merger"),
                kv_u32("clip.vision.projection_dim", out as u32),
                flags,
            ],
            &[
                info("mm.0.weight", &[4608, 4608]),
                info("mm.0.bias", &[4608]),
                info("mm.2.weight", &[4608, out]),
                info("mm.2.bias", &[out]),
            ],
        )
    }
}

fn projector_scan(ids: &[&str]) -> Value {
    json!({
        "sidecarNames": [],
        "sidecarLoaded": [],
        "scan": ids.iter().map(|id| json!({"modelId":id,"sections":[id],"bytes":1000000000u64,"shape":{"arch":"qwen35"}})).collect::<Vec<_>>(),
    })
}

fn flags3551(v: &Value, name: &str) -> (Value, Value) {
    let r = v
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap();
    (r["servable"].clone(), r["loadProblem"].clone())
}

#[tokio::test]
async fn a_model_whose_projector_does_not_fit_is_hidden_until_its_preset_is_fixed() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path(), None);
    let models = d.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("t.gguf"), gg::text(2560)).unwrap();
    std::fs::write(models.join("bad.gguf"), gg::projector(2048)).unwrap();
    std::fs::write(models.join("good.gguf"), gg::projector(2560)).unwrap();
    let ini = |vis_mmproj: &str| {
        format!(
            "version = 1\n[vis]\nmodel = /models/t.gguf\nmmproj = {vis_mmproj}\n[vis-ok]\nmodel = /models/t.gguf\nmmproj = /models/good.gguf\n[vis-lib]\nmodel = /models/t.gguf\nmmproj = /library/held-models/x.gguf\n[plain]\nmodel = /models/t.gguf\n"
        )
    };
    std::fs::write(d.path().join("models.ini"), ini("/models/bad.gguf")).unwrap();
    // The router never reports a failure: it has not tried, or it forgot after a restart.
    let listing = json!({"data":[
        {"id":"vis","source":"preset","status":{"value":"unloaded"}},
        {"id":"vis-ok","source":"preset","status":{"value":"unloaded"}},
        {"id":"vis-lib","source":"preset","status":{"value":"unloaded"}},
        {"id":"plain","source":"preset","status":{"value":"unloaded"}},
    ]});
    let (np, _n) = node(projector_scan(&["vis", "vis-ok", "vis-lib", "plain"])).await;
    let (ep, _e) = router(listing).await;
    let addr = front(d.path(), np, Some(ep)).await;
    let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(status, 200, "{body}");
    let v = parse(&body);
    let (yes, no, none) = (json!(true), json!(false), Value::Null);
    assert_eq!(flags3551(&v, "vis"), (no, json!("projector_mismatch")));
    // chatCapable is unchanged by the projector.
    let vis = v
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "vis")
        .unwrap();
    assert_eq!(vis["chatCapable"], yes);
    // A fitting projector, no projector, and a projector the front cannot see (/library) stay offered.
    assert_eq!(flags3551(&v, "vis-ok"), (yes.clone(), none.clone()));
    assert_eq!(flags3551(&v, "plain"), (yes.clone(), none.clone()));
    assert_eq!(flags3551(&v, "vis-lib"), (yes.clone(), none));
    // The list left its answer for chat routing (a lookup, no file read).
    assert!(noevia_server::model_files_fit_testing::cached_mismatch(
        "vis"
    ));
    assert!(!noevia_server::model_files_fit_testing::cached_mismatch(
        "vis-ok"
    ));
    // The manual load of the mismatched model is refused before the engine is touched.
    let (status, body) = post_json(addr, "/api/models/load", r#"{"name":"vis"}"#).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("projector"), "{body}");
    // Someone fixes models.ini: the same model comes back on its own, no restart.
    std::fs::write(d.path().join("models.ini"), ini("/models/good.gguf")).unwrap();
    let (_, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(flags3551(&parse(&body), "vis"), (yes, Value::Null));
    assert!(!noevia_server::model_files_fit_testing::cached_mismatch(
        "vis"
    ));
    // Removing the projector line altogether clears a cached mismatch too.
    std::fs::write(d.path().join("models.ini"), ini("/models/bad.gguf")).unwrap();
    let _ = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert!(noevia_server::model_files_fit_testing::cached_mismatch(
        "vis"
    ));
    std::fs::write(
        d.path().join("models.ini"),
        "version = 1\n[vis]\nmodel = /models/t.gguf\n",
    )
    .unwrap();
    let _ = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert!(!noevia_server::model_files_fit_testing::cached_mismatch(
        "vis"
    ));
}

async fn post_json(addr: SocketAddr, path: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{ADMIN}Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), s.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    (
        h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        b.to_string(),
    )
}

/// Evidence aid, not a gate (noevia#3551 list-request time): `FIT_BENCH_DIR=<dir>` holds `pairs.txt`
/// (`label|text|projector`) and the header copies under `models/`. Times `GET /api/models/installed`
/// with one preset row per pair: the first request, warm ones, and the first after models.ini changed.
/// `cargo test -p noevia-server --test model_state_reads fit_bench -- --ignored --nocapture`.
#[tokio::test]
#[ignore]
async fn fit_bench() {
    let Ok(src) = std::env::var("FIT_BENCH_DIR") else {
        return;
    };
    let pairs = std::fs::read_to_string(format!("{src}/pairs.txt")).unwrap();
    let rows: Vec<(String, String, String)> = pairs
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| {
            let mut c = l.split('|');
            let (_, t, p) = (c.next().unwrap(), c.next().unwrap(), c.next().unwrap());
            (format!("row{i}"), t.to_owned(), p.to_owned())
        })
        .collect();
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path(), None);
    let ini = |extra: &str| {
        let mut s = String::from("version = 1\n");
        for (name, t, p) in &rows {
            s.push_str(&format!(
                "[{name}]\nmodel = /models/{}\nmmproj = /models/{}\n",
                t.trim_start_matches("models/"),
                p.trim_start_matches("models/")
            ));
        }
        s.push_str(extra);
        s
    };
    std::fs::write(d.path().join("models.ini"), ini("")).unwrap();
    let ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let listing = json!({"data": ids.iter().map(|id| json!({"id":id,"source":"preset","status":{"value":"unloaded"}})).collect::<Vec<_>>()});
    let (np, _n) = node(projector_scan(&ids)).await;
    let (ep, _e) = router(listing).await;
    let models = format!("{src}/models");
    let addr = front_with(d.path(), np, Some(ep), &[("LLAMACPP_MODELS_PATH", &models)]).await;
    let timed = |label: &'static str| async move {
        let t = std::time::Instant::now();
        let (status, _, _) = call(addr, "GET", "/api/models/installed", ADMIN).await;
        assert_eq!(status, 200);
        println!("BENCH {label}: {:?}", t.elapsed());
    };
    timed("first request (cold)").await;
    for _ in 0..3 {
        timed("warm request").await;
    }
    std::fs::write(d.path().join("models.ini"), ini("; edited\n")).unwrap();
    timed("first request after models.ini changed").await;
    timed("warm request").await;
}

// ── sbstndalton/noevia#3516: roles, labels and the first-loaded pick come from metadata ───────

/// A minimal GGUF v3 header (string and u32 metadata, no tensors). Synthetic.
fn gguf_3516(strings: &[(&str, &str)], ints: &[(&str, u32)]) -> Vec<u8> {
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(((strings.len() + ints.len()) as u64).to_le_bytes());
    let key = |out: &mut Vec<u8>, k: &str| {
        out.extend((k.len() as u64).to_le_bytes());
        out.extend(k.as_bytes());
    };
    for (k, v) in strings {
        key(&mut out, k);
        out.extend(8u32.to_le_bytes());
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    for (k, v) in ints {
        key(&mut out, k);
        out.extend(4u32.to_le_bytes());
        out.extend(v.to_le_bytes());
    }
    out
}

fn row_3516<'a>(list: &'a Value, name: &str) -> &'a Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap()
}

/// The router lists, loaded and first, an embedding model started WITHOUT any embedding flag (its
/// GGUF header pools vectors, and it carries a projector so the router reports image input), then
/// the embedding service's assigned model (a plain header, no flag), then a model whose name holds
/// "embed" but whose header is a text generator. The installed list's first-loaded pick (sent to
/// Core as `firstLoaded` and adopted as the default model) is that last one, and the labels and
/// kinds come from the metadata, never from the names.
#[tokio::test]
async fn the_first_loaded_pick_and_labels_come_from_metadata_not_flags_or_names() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path(), None);
    let models = d.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(
        models.join("v.gguf"),
        gguf_3516(
            &[("general.architecture", "synpool")],
            &[("synpool.pooling_type", 1)],
        ),
    )
    .unwrap();
    let text = gguf_3516(&[("general.architecture", "syn-text")], &[]);
    std::fs::write(models.join("a.gguf"), &text).unwrap();
    std::fs::write(models.join("c.gguf"), &text).unwrap();
    std::fs::write(d.path().join("models.ini"), "version = 1\n").unwrap();
    let listing = json!({"data":[
        {"id":"syn-vectors","source":"cache","status":{"value":"loaded","args":["--model","/models/v.gguf","--mmproj","/models/mm.gguf"]},"architecture":{"input_modalities":["text","image"]}},
        {"id":"syn-assigned","source":"cache","status":{"value":"loaded","args":["--model","/models/a.gguf"]}},
        {"id":"syn-embed-chat","source":"cache","status":{"value":"loaded","args":["--model","/models/c.gguf"]},"architecture":{"input_modalities":["text","image"]}},
    ]});
    let (np, n) = node(json!({"sidecarNames":[],"sidecarLoaded":[],"scan":null})).await;
    let (ep, _e) = router(listing).await;
    let addr = front_with(
        d.path(),
        np,
        Some(ep),
        &[("EMBEDDING_MODEL", "syn-assigned")],
    )
    .await;
    let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
    assert_eq!(status, 200, "{body}");
    let asked = n.seen();
    assert_eq!(asked.len(), 1);
    let sent = parse(asked[0].split_once("\r\n\r\n").unwrap().1);
    assert_eq!(sent["firstLoaded"], "syn-embed-chat", "{sent}");
    let list = parse(&body);
    let vectors = row_3516(&list, "syn-vectors");
    assert_eq!(vectors["kind"], "embedding", "{vectors}");
    assert_eq!(vectors["labels"], json!(["embeddings"]), "no vision on it");
    assert_eq!(vectors["chatCapable"], false);
    let assigned = row_3516(&list, "syn-assigned");
    assert_eq!(assigned["kind"], "embedding", "{assigned}");
    assert_eq!(assigned["labels"], json!(["embeddings"]));
    assert_eq!(assigned["chatCapable"], false);
    let chat = row_3516(&list, "syn-embed-chat");
    assert_eq!(chat["kind"], "vision", "{chat}");
    assert_eq!(chat["labels"], json!(["vision"]));
    assert_eq!(chat["chatCapable"], true);
}

/// sbstndalton/noevia#3560 F3: rows flagged `system: true` by `models.roles.json` (both
/// `system-routing` and legacy `laya`) are never sent as `firstLoaded` or adopted. An unassigned
/// model with a former routing name is NOT `system: true` and may be picked as `firstLoaded`.
#[tokio::test]
async fn a_system_role_row_is_never_sent_as_first_loaded_or_adopted() {
    let roles = r#"{"syn-sys":"system-routing","syn-legacy":"laya"}"#;
    // Case A: system rows loaded before an unassigned model.
    {
        let d = tempfile::tempdir().unwrap();
        let _db = seed(d.path(), None);
        std::fs::write(d.path().join("models.ini"), "version = 1\n").unwrap();
        std::fs::write(d.path().join("models.roles.json"), roles).unwrap();
        let listing = json!({"data":[
            {"id":"syn-sys","source":"cache","status":{"value":"loaded","args":[]}},
            {"id":"syn-legacy","source":"cache","status":{"value":"loaded","args":[]}},
            {"id":"laya_unassigned","source":"cache","status":{"value":"loaded","args":[]}},
        ]});
        let (np, n) = node(json!({"sidecarNames":[],"sidecarLoaded":[],"scan":null})).await;
        let (ep, _e) = router(listing).await;
        let addr = front_with(d.path(), np, Some(ep), &[]).await;
        let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
        assert_eq!(status, 200, "{body}");
        let sent = parse(n.seen()[0].split_once("\r\n\r\n").unwrap().1);
        assert_eq!(sent["firstLoaded"], "laya_unassigned", "{sent}");
        let list = parse(&body);
        for id in ["syn-sys", "syn-legacy"] {
            let row = row_3516(&list, id);
            assert_eq!(row["system"], true, "{row}");
            assert_eq!(row["kind"], "system", "{row}");
            assert_eq!(row["chatCapable"], false, "{row}");
        }
        let plain = row_3516(&list, "laya_unassigned");
        assert_eq!(plain["system"], false, "{plain}");
        assert_eq!(plain["kind"], "chat", "{plain}");
        assert_eq!(plain["chatCapable"], true, "{plain}");
    }
    // Case B: only system rows loaded -> no firstLoaded is sent.
    {
        let d = tempfile::tempdir().unwrap();
        let _db = seed(d.path(), None);
        std::fs::write(d.path().join("models.ini"), "version = 1\n").unwrap();
        std::fs::write(d.path().join("models.roles.json"), roles).unwrap();
        let listing = json!({"data":[
            {"id":"syn-sys","source":"cache","status":{"value":"loaded","args":[]}},
            {"id":"syn-legacy","source":"cache","status":{"value":"loaded","args":[]}},
        ]});
        let (np, n) = node(json!({"sidecarNames":[],"sidecarLoaded":[],"scan":null})).await;
        let (ep, _e) = router(listing).await;
        let addr = front_with(d.path(), np, Some(ep), &[]).await;
        let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
        assert_eq!(status, 200, "{body}");
        let sent = parse(n.seen()[0].split_once("\r\n\r\n").unwrap().1);
        assert!(
            sent.get("firstLoaded").is_none(),
            "system rows must not be sent as firstLoaded: {sent}"
        );
    }
}

/// Looped Depth: the installed list shows `loopAdapter: {available, maxDepth, defaultDepth}` on a loaded chat model whose
/// engine advertises it on `/props`, and nowhere else; a malformed or off advertisement and an unreachable `/props` leave
/// the list as it was (never an error).
#[tokio::test]
async fn a_loaded_model_shows_the_loop_adapter_its_engine_advertises_and_nothing_else_changes() {
    let facts = installed_facts();
    let run = |props: Option<(u16, String)>| {
        let facts = facts.clone();
        async move {
            let d = tempfile::tempdir().unwrap();
            lay(d.path());
            let _db = seed(d.path(), None);
            let (np, _n) = node(facts).await;
            let (ep, _e) = stub((200, listing().to_string()), move |req, current| {
                if req.starts_with("GET /models ") {
                    current.clone()
                } else if req.starts_with("GET /props?model=") {
                    props.clone().unwrap_or((404, "{}".to_owned()))
                } else {
                    (404, "{}".to_owned())
                }
            })
            .await;
            let addr = front(d.path(), np, Some(ep)).await;
            let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
            assert_eq!(status, 200, "{body}");
            parse(&body)
        }
    };
    // The engine's own shape (llama-strata-sycl `/props`); the brief's `available` / `default_depth` shape is read the
    // same way (loop_adapter.rs unit tests).
    let advertised = r#"{"loop_adapter":{"loaded":true,"enabled":false,"depth":1,"max_depth":3,"cd_omega":0.0,"default_cd_omega":0.0,"has_dflash_bridges":false}}"#;
    let list = run(Some((200, advertised.to_owned()))).await;
    let rows = list.as_array().unwrap();
    let with: Vec<&str> = rows
        .iter()
        .filter(|r| r.get("loopAdapter").is_some())
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    // The loaded chat models only: not the unloaded rows, not the embedding sidecar.
    assert_eq!(with, ["good", "syn-sleeper"]);
    assert_eq!(
        row_3516(&list, "good")["loopAdapter"],
        json!({"available":true,"maxDepth":3,"defaultDepth":1})
    );
    // Every other key of every row is what it was without the feature.
    let plain = run(None).await;
    let strip = |l: &Value| {
        let mut l = l.clone();
        for r in l.as_array_mut().unwrap() {
            r.as_object_mut().unwrap().remove("loopAdapter");
        }
        l
    };
    assert_eq!(strip(&list), plain);
    assert!(plain
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r.get("loopAdapter").is_none()));
    for props in [
        (200, r#"{"chat_template":"x"}"#.to_owned()),
        (
            200,
            r#"{"loop_adapter":{"available":false,"max_depth":3}}"#.to_owned(),
        ),
        (
            200,
            r#"{"loop_adapter":{"loaded":false,"enabled":false,"depth":1,"max_depth":1}}"#
                .to_owned(),
        ),
        (
            200,
            r#"{"loop_adapter":{"available":true,"max_depth":"3"}}"#.to_owned(),
        ),
        (200, r#"{"loop_adapter":{"available":true}}"#.to_owned()),
        (200, "not json".to_owned()),
        (500, "{}".to_owned()),
    ] {
        assert_eq!(run(Some(props.clone())).await, plain, "{props:?}");
    }
}

/// Owner order 2026-12-01: the installed list's `system` flag (pickers, Load/Unload, auto-tune) is
/// the role in models.roles.json alone. Without a roles file the same rows are ordinary models,
/// whatever their names or `--model` paths; any row can be the system-one row through its role.
#[tokio::test]
async fn the_installed_list_marks_system_rows_by_role_only() {
    for (roles, want_named, want_path, want_good) in [
        (
            Some(r#"{"laya_multilingual_f16":"laya","syn-path-only-laya":"system-routing"}"#),
            true,
            true,
            false,
        ),
        (Some(r#"{"good":"system-routing"}"#), false, false, true),
        (None, false, false, false),
    ] {
        let d = tempfile::tempdir().unwrap();
        lay(d.path());
        match roles {
            Some(text) => std::fs::write(d.path().join("models.roles.json"), text).unwrap(),
            None => std::fs::remove_file(d.path().join("models.roles.json")).unwrap(),
        }
        let _db = seed(d.path(), None);
        let (np, _n) = node(installed_facts()).await;
        let (ep, _e) = router(listing()).await;
        let addr = front(d.path(), np, Some(ep)).await;
        let (status, _, body) = call(addr, "GET", "/api/models/installed", ADMIN).await;
        assert_eq!(status, 200, "{body}");
        let v = parse(&body);
        let system = |n: &str| {
            v.as_array()
                .unwrap()
                .iter()
                .find(|r| r["name"] == n)
                .map(|r| r["system"].clone())
                .unwrap()
        };
        assert_eq!(
            system("laya_multilingual_f16"),
            json!(want_named),
            "{roles:?}"
        );
        assert_eq!(system("syn-path-only-laya"), json!(want_path), "{roles:?}");
        assert_eq!(system("good"), json!(want_good), "{roles:?}");
    }
}
