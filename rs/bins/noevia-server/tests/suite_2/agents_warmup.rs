//! noevia#4085 through the real HTTP front: a run a person with the Load button's permission started
//! loads a chat model (the account's default) with `POST /models/load` on a stub router and then runs on
//! it. A member's run and a service token's run never load. No live model server is reached.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use crate::agents_feed::{call, seed_database, start, COOKIE_A, COOKIE_ADMIN, ON, QA_A, QA_ADMIN};
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use std::{
    net::SocketAddr,
    path::Path,
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[derive(Default)]
struct Router {
    loads: Mutex<Vec<String>>,
    /// A chat loads `qa-other` while the next load queues at the gate.
    chat_arrives: std::sync::atomic::AtomicBool,
    chat_loading: std::sync::atomic::AtomicBool,
}

async fn stub() -> (u16, Arc<Router>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = Arc::new(Router::default());
    let shared = Arc::clone(&router);
    tokio::spawn(async move {
        loop {
            let Ok((mut c, _)) = listener.accept().await else {
                break;
            };
            let router = Arc::clone(&shared);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let (head, body) = loop {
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
                                    .map(|v| v.parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if b.len() >= want {
                            break (h.to_owned(), b.to_owned());
                        }
                    }
                };
                let (code, answer) = answer(&router, &head, &body);
                let out = format!(
                    "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = c.write_all(out.as_bytes()).await;
            });
        }
    });
    (port, router)
}

fn answer(router: &Router, head: &str, body: &str) -> (u16, String) {
    let first = head.lines().next().unwrap_or_default();
    if first.starts_with("GET /models ") {
        let loads = router.loads.lock().unwrap().clone();
        let rows: Vec<Value> = ["qa-other", "qa-default"]
            .iter()
            .map(|m| {
                let state = if loads.iter().any(|l| l == m) {
                    "loaded"
                } else if *m == "qa-other" && router.chat_loading.load(Ordering::SeqCst) {
                    "loading"
                } else {
                    "unloaded"
                };
                json!({"id": m, "source": "preset", "status": {"value": state, "args": []},
                       "architecture": {"input_modalities": ["text"]}})
            })
            .collect();
        return (200, json!({"data": rows}).to_string());
    }
    // No gate here (404), but this is where a load would queue at one.
    if first.starts_with("POST /gate/v1/leases") {
        if router.chat_arrives.load(Ordering::SeqCst) {
            router.chat_loading.store(true, Ordering::SeqCst);
        }
        return (404, "{}".to_owned());
    }
    if first.starts_with("POST /models/load ") {
        let model = serde_json::from_str::<Value>(body).unwrap()["model"]
            .as_str()
            .unwrap()
            .to_owned();
        router.loads.lock().unwrap().push(model);
        return (200, json!({"success": true}).to_string());
    }
    if first.starts_with("POST /v1/chat/completions") {
        let content = r#"{"title":"QA morning","points":["Nothing urgent."]}"#;
        return (
            200,
            json!({"model": "qa-default",
                   "choices": [{"message": {"role": "assistant", "content": content}}],
                   "usage": {"prompt_tokens": 1, "completion_tokens": 1}})
            .to_string(),
        );
    }
    (404, "{}".to_owned())
}

struct Rig {
    addr: SocketAddr,
    router: Arc<Router>,
    _stop: tokio::sync::oneshot::Sender<()>,
    dir: tempfile::TempDir,
}

/// A front with a llama.cpp router stub, agents on for the administrator and the member, and a default
/// model named by both accounts.
async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    seed_database(dir.path());
    for user in [QA_A, QA_ADMIN] {
        let at = server_projects::store::user_dir(dir.path(), user).unwrap();
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("auto-roles.json"), r#"{"smart":"qa-default"}"#).unwrap();
    }
    let models: &Path = &dir.path().join("models");
    std::fs::create_dir_all(models).unwrap();
    std::fs::write(
        dir.path().join("models.ini"),
        "[qa-default]\n\n[qa-other]\n",
    )
    .unwrap();
    let (port, router) = stub().await;
    let base = format!("http://127.0.0.1:{port}");
    let ini = dir.path().join("models.ini").display().to_string();
    let models = models.display().to_string();
    let (addr, stop) = start(
        dir.path(),
        &[
            ON,
            ("MODEL_MANAGER_KIND", "llamacpp"),
            ("MODEL_MANAGER_BASE_URL", &base),
            ("LLAMACPP_PRESET_PATH", &ini),
            ("LLAMACPP_MODELS_PATH", &models),
            ("NOEVIA_RUST_INFERENCE_BUDGET", "1"),
            ("NOEVIA_RUST_LOAD_REFUSAL", "rust"),
            ("NOEVIA_RUST_MODEL_FACTS", "1"),
            ("INFERENCE_MEMORY_BUDGET_GIB", "100000"),
            ("INFERENCE_RAM_CHECK", "off"),
        ],
    )
    .await;
    let (s, v) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        &json!({"enabled": true, "allowedUsers": [QA_A, QA_ADMIN]}).to_string(),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    Rig {
        addr,
        router,
        _stop: stop,
        dir,
    }
}

/// One POST with a bearer token and no cookie; the raw reply.
async fn bearer_post(addr: SocketAddr, token: &str, path: &str, body: &str) -> String {
    let mut c = TcpStream::connect(addr).await.unwrap();
    c.write_all(
        format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut reply = String::new();
    c.read_to_string(&mut reply).await.unwrap();
    reply
}

fn runs(rig: &Rig, user: &str) -> Vec<server_agents::Run> {
    let store = server_agents::Store::open(rig.dir.path()).unwrap();
    store.runs(user, None, None, 10).unwrap()
}

/// `(trigger, state, reason)` of the only run of `user`.
fn run_of(rig: &Rig, user: &str) -> (String, String, Option<String>) {
    let run = runs(rig, user).remove(0);
    (run.trigger, run.state, run.reason)
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = std::time::Instant::now();
    while !f() {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn an_administrators_run_loads_the_default_model_and_runs_on_it() {
    let rig = rig().await;
    let (s, v) = call(
        rig.addr,
        "POST",
        "/api/agents/runs",
        COOKIE_ADMIN,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    until("done", || run_of(&rig, QA_ADMIN).1 == "done").await;
    assert_eq!(*rig.router.loads.lock().unwrap(), ["qa-default"]);
}

#[tokio::test]
async fn a_members_run_never_loads_a_model() {
    let rig = rig().await;
    let (s, v) = call(
        rig.addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    until("waiting", || {
        run_of(&rig, QA_A).2.as_deref() == Some("no-model")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(rig.router.loads.lock().unwrap().is_empty());
    assert_eq!(run_of(&rig, QA_A).1, "queued");
}

#[tokio::test]
async fn a_service_tokens_run_never_loads_a_model() {
    let rig = rig().await;
    let (s, v) = call(
        rig.addr,
        "POST",
        "/api/admin/service-tokens",
        COOKIE_ADMIN,
        &json!({"label": "n8n", "scopes": ["agent"]}).to_string(),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    let token = v["token"].as_str().unwrap();
    // A reply in the feed is outside the token's scope, so it starts nothing.
    let reply = bearer_post(rig.addr, token, "/api/agents/feed/reply", r#"{"text":"check the disks"}"#).await;
    assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
    assert!(runs(&rig, QA_ADMIN).is_empty());
    let reply = bearer_post(rig.addr, token, "/api/agents/runs", r#"{"kind":"brief"}"#).await;
    assert!(reply.starts_with("HTTP/1.1 202"), "{reply}");
    until("waiting", || {
        run_of(&rig, QA_ADMIN).2.as_deref() == Some("no-model")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(rig.router.loads.lock().unwrap().is_empty());
    let (trigger, state, _) = run_of(&rig, QA_ADMIN);
    assert_eq!((trigger.as_str(), state.as_str()), ("service", "queued"));
}

/// An access token (`nva_…`) of the administrator's, as device-auth.cjs stores one.
fn device_token(rig: &Rig) -> &'static str {
    const TOKEN: &str = "nva_synthetic-warmup-device-0001";
    let c = Connection::open(server_store::db_path(rig.dir.path())).unwrap();
    let now = noevia_server::identity::now_ms();
    c.execute(
        "INSERT INTO device_grants VALUES('g-warm',?3,'Synthetic client',?1,?1,?2,'ip','ua')",
        (now, now + 86_400_000, QA_ADMIN),
    )
    .unwrap();
    c.execute(
        "INSERT INTO device_tokens VALUES(?1,'g-warm','access',?2,?3,NULL,NULL)",
        (server_auth::js::digest(TOKEN), now, now + 3_600_000),
    )
    .unwrap();
    TOKEN
}

/// `/api/models/load` refuses an administrator's device token, so a run it starts loads nothing either.
#[tokio::test]
async fn an_administrators_device_token_never_loads_a_model() {
    for (path, body) in [
        ("/api/agents/runs", r#"{"kind":"brief"}"#),
        ("/api/agents/feed/reply", r#"{"text":"check the disks"}"#),
    ] {
        let rig = rig().await;
        let token = device_token(&rig);
        let reply = bearer_post(rig.addr, token, path, body).await;
        assert!(reply.starts_with("HTTP/1.1 20"), "{path}: {reply}");
        until("waiting", || {
            runs(&rig, QA_ADMIN)
                .first()
                .is_some_and(|r| r.reason.as_deref() == Some("no-model"))
        })
        .await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(rig.router.loads.lock().unwrap().is_empty(), "{path}");
        let (trigger, state, _) = run_of(&rig, QA_ADMIN);
        assert_eq!((trigger.as_str(), state.as_str()), ("device", "queued"));
    }
}

/// The wait at the gate is where a chat gets there first: the router is then not asked to load over it.
#[tokio::test]
async fn a_model_a_chat_loads_while_the_warm_up_queues_is_left_alone() {
    let rig = rig().await;
    rig.router.chat_arrives.store(true, Ordering::SeqCst);
    let (s, v) = call(
        rig.addr,
        "POST",
        "/api/agents/runs",
        COOKIE_ADMIN,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    until("queued at the gate", || {
        rig.router.chat_loading.load(Ordering::SeqCst)
    })
    .await;
    until("waiting", || {
        run_of(&rig, QA_ADMIN).2.as_deref() == Some("no-model")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(rig.router.loads.lock().unwrap().is_empty());
    assert_eq!(run_of(&rig, QA_ADMIN).1, "queued");
}
