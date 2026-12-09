//! The automatic memory budget through the real front (`NOEVIA_RUST_BUDGET_AUTO`): switch OFF
//! (unset, `0`, `off`) keeps today's bytes and never asks the machine; SHADOW exposes the Auto
//! figure beside the enforced one; ON enforces Auto, an administrator's number wins, and
//! `{"mode":"auto"}` hands the figure back. The engine machine is a stub model manager that
//! requires the loader token on `GET /api/v1/host`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use noevia_server::{
    config::Config,
    serve::{serve, Limits},
    App,
};
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

const A: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const ADMIN: &str = "Cookie: cowork_session=admin-token; cowork_csrf=csrf\r\n";
const MEMBER: &str = "Cookie: cowork_session=member-token; cowork_csrf=csrf\r\n";
const SECRET: &str = "synthetic-store-token-0123456789abcdef";
const LOADER_TOKEN: &str = "synthetic-loader-token-0123456789";
const BUDGET: &str = "/api/models/inference-budget";

fn hex(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

fn seed(dir: &Path) -> Connection {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, role, token) in [(A, "admin", "admin-token"), (B, "member", "member-token")] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'QA',?2,'x',?1,?3,?3)",
            (uid, role, now),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
    }
    db
}

async fn http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie_hdr: &str,
    with_csrf: bool,
    body: &str,
) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let csrf = if with_csrf {
        format!("Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n")
    } else {
        String::new()
    };
    let ct = if body.is_empty() {
        String::new()
    } else {
        "Content-Type: application/json\r\n".to_owned()
    };
    let raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{cookie_hdr}{csrf}{ct}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    (
        h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        h.to_ascii_lowercase(),
        b.to_owned(),
    )
}

async fn spawn_stub(
    route: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
) -> (
    u16,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<String>>>,
    oneshot::Sender<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (hits_c, seen_c, route) = (Arc::clone(&hits), Arc::clone(&seen), Arc::new(route));
    let (tx, mut rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accepted = listener.accept() => {
                    let Ok((mut c, _)) = accepted else { break };
                    let (hits_c, seen_c, route) = (Arc::clone(&hits_c), Arc::clone(&seen_c), Arc::clone(&route));
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 8192];
                        let request = loop {
                            let Ok(n) = c.read(&mut chunk).await else { return };
                            if n == 0 { return; }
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
                                    break t;
                                }
                            }
                        };
                        hits_c.fetch_add(1, Ordering::SeqCst);
                        let first_line = request.lines().next().unwrap_or("").to_owned();
                        seen_c.lock().unwrap().push(first_line);
                        let (code, body) = route(&request);
                        let out = format!(
                            "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = c.write_all(out.as_bytes()).await;
                    });
                }
            }
        }
    });
    (port, hits, seen, tx)
}

async fn spawn_node_off() -> (
    u16,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<String>>>,
    oneshot::Sender<()>,
) {
    spawn_stub(|_| {
        (
            503,
            r#"{"error":"QA rehearsal: Node is off","code":"QA_NODE_OFF"}"#.to_owned(),
        )
    })
    .await
}

async fn spawn_front(
    dir: &Path,
    node_port: u16,
    extra: &[(&str, String)],
) -> (SocketAddr, oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env: HashMap<String, String> = [
        (
            "NOEVIA_LEGACY_UPSTREAM",
            format!("http://127.0.0.1:{node_port}"),
        ),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        ("NOEVIA_PROJECT_STORE_TOKEN", SECRET.to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for (k, v) in extra {
        env.insert((*k).to_owned(), v.clone());
    }
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let (tx, rx) = oneshot::channel();
    let task = tokio::spawn(serve(listener, app, Limits::default(), async {
        let _ = rx.await;
    }));
    (addr, tx, task)
}

#[derive(Clone, Copy, PartialEq)]
enum Loader {
    /// Answers the host (with the token).
    Up,
    /// Answers 500.
    Down,
    /// Answers, but its Docker reads failed: GPUs and RAM only, no `docker_read`.
    DockerUnread,
}

/// MODELHOST as measured 2026-12-01 (the model manager's `GET /api/v1/host`).
fn ms02_host(loader: Loader) -> String {
    let mut body = json!({
        "current": {"ts": 1.0, "cpu_pct": 1.0, "mem_used_gb": 17.5, "mem_total_gb": 61.5, "mem_available_gb": 44.0},
        "history": [],
        "gpus": [
            {"id": "card0", "pci": "0000:04:00.0", "vram_total_mib": 16303, "source": "env"},
            {"id": "card1", "pci": "0000:08:00.0", "vram_total_mib": 16303, "source": "env"}
        ],
        "docker_read": true,
        "engine_mem_limit_gb": 40.0,
        "other_services_gb": 10.5
    });
    if loader == Loader::DockerUnread {
        let o = body.as_object_mut().unwrap();
        o.remove("docker_read");
        o.remove("engine_mem_limit_gb");
        o.remove("other_services_gb");
    }
    body.to_string()
}

struct Machine {
    db: Connection,
    addr: SocketAddr,
    host_hits: Arc<AtomicUsize>,
    loader_port: u16,
    stop: Vec<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

/// One front over a stub engine machine (see [`Loader`]).
async fn machine(auto: Option<&str>, loader: Loader) -> Machine {
    let (engine_port, _, _, stop_engine) = spawn_stub(|req| {
        if req.starts_with("GET /models ") {
            (200, r#"{"data":[]}"#.to_owned())
        } else {
            (404, "{}".to_owned())
        }
    })
    .await;
    let (loader_port, host_hits, _, stop_loader) = spawn_stub(move |req| {
        if !req.starts_with("GET /api/v1/host ") {
            return (404, "{}".to_owned());
        }
        let has_token = req
            .to_ascii_lowercase()
            .contains(&format!("x-model-loader-token: {LOADER_TOKEN}"));
        match (loader, has_token) {
            (Loader::Down, _) => (500, "{}".to_owned()),
            (_, true) => (200, ms02_host(loader)),
            (_, false) => (401, r#"{"detail":"unauthorized"}"#.to_owned()),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    let (node_port, _, _, stop_node) = spawn_node_off().await;
    let mut extra = vec![
        ("NOEVIA_RUST_INFERENCE_BUDGET", "1".to_owned()),
        ("INFERENCE_MEMORY_BUDGET_GIB", "10".to_owned()),
        ("MODEL_MANAGER_KIND", "llamacpp".to_owned()),
        (
            "MODEL_MANAGER_BASE_URL",
            format!("http://127.0.0.1:{engine_port}"),
        ),
        (
            "MODEL_LOADER_URL",
            format!("http://127.0.0.1:{loader_port}"),
        ),
        ("MODEL_LOADER_TOKEN", LOADER_TOKEN.to_owned()),
    ];
    if let Some(v) = auto {
        extra.push(("NOEVIA_RUST_BUDGET_AUTO", v.to_owned()));
    }
    let (addr, stop_front, task) = spawn_front(dir.path(), node_port, &extra).await;
    Machine {
        db,
        addr,
        host_hits,
        loader_port,
        stop: vec![stop_engine, stop_loader, stop_node, stop_front],
        task,
        _dir: dir,
    }
}

impl Machine {
    async fn get(&self) -> Value {
        let (st, hdrs, body) = http_call(self.addr, "GET", BUDGET, ADMIN, false, "").await;
        assert_eq!(st, 200, "{body}");
        assert!(hdrs.contains("cache-control: no-store"), "{hdrs}");
        serde_json::from_str(&body).unwrap()
    }
    async fn put(&self, body: &str) -> (u16, Value) {
        let (st, _, text) = http_call(self.addr, "PUT", BUDGET, ADMIN, true, body).await;
        (st, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    fn row(&self) -> Option<String> {
        self.db
            .query_row(
                "SELECT value FROM settings WHERE key='inference:memory-budget'",
                [],
                |r| r.get(0),
            )
            .ok()
    }
    async fn stop(self) {
        for tx in self.stop {
            let _ = tx.send(());
        }
        let _ = self.task.await;
    }
}

const OLD_FIELDS: [&str; 7] = [
    "budgetGib",
    "source",
    "defaultGib",
    "minGib",
    "maxGib",
    "hostRamGib",
    "limited",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn off_keeps_todays_answer_and_never_asks_the_machine() {
    for auto in [None, Some("0"), Some("off")] {
        let m = machine(auto, Loader::Up).await;
        let got = m.get().await;
        let keys: Vec<&str> = got
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for k in OLD_FIELDS {
            assert!(keys.contains(&k), "{auto:?}: {k} in {keys:?}");
        }
        for k in ["mode", "auto", "aboveMachine"] {
            assert!(
                !keys.contains(&k),
                "{auto:?}: {k} must not appear: {keys:?}"
            );
        }
        assert_eq!(
            (got["budgetGib"].as_f64(), got["source"].as_str()),
            (Some(10.0), Some("deployment"))
        );
        // `{"mode":"auto"}` is refused as ever; an admin number answers as before.
        let (st, body) = m.put(r#"{"mode":"auto"}"#).await;
        assert_eq!(st, 400, "{body}");
        let (st, body) = m.put(r#"{"budgetGib":24}"#).await;
        assert_eq!(st, 200);
        assert!(
            body.get("mode").is_none() && body.get("auto").is_none(),
            "{body}"
        );
        assert_eq!(
            m.host_hits.load(Ordering::SeqCst),
            0,
            "{auto:?}: the machine is never asked"
        );
        // Control: the counter is real, a direct ask of the stub is counted.
        let direct = format!("127.0.0.1:{}", m.loader_port).parse().unwrap();
        let (st, _, _) = http_call(direct, "GET", "/api/v1/host", "", false, "").await;
        assert_eq!(st, 401);
        assert_eq!(
            m.host_hits.load(Ordering::SeqCst),
            1,
            "{auto:?}: the counter counts"
        );
        m.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shadow_shows_the_auto_figure_and_enforces_nothing() {
    let m = machine(Some("shadow"), Loader::Up).await;
    let got = m.get().await;
    // Enforced: the deployment's 10, as today.
    assert_eq!(
        (got["budgetGib"].as_f64(), got["source"].as_str()),
        (Some(10.0), Some("deployment"))
    );
    assert_eq!(got["mode"], "deployment");
    // Exposed: what Auto would be.
    assert_eq!(got["auto"]["gib"].as_f64(), Some(69.8));
    assert_eq!(got["auto"]["vramGib"].as_f64(), Some(29.8));
    assert_eq!(got["auto"]["vramTotalGib"].as_f64(), Some(31.8));
    assert_eq!(got["auto"]["gpuReserveGib"].as_f64(), Some(1.0));
    assert_eq!(got["auto"]["engineLimitGib"].as_f64(), Some(40.0));
    assert_eq!(got["auto"]["otherServicesGib"].as_f64(), Some(10.5));
    assert_eq!(got["auto"]["machine"], "local");
    assert_eq!(got["auto"]["gpus"].as_array().unwrap().len(), 2);
    assert_eq!(got["aboveMachine"], false);
    // The machine was asked with the loader token (a stub without it answers 401 and there is no Auto).
    assert_eq!(m.host_hits.load(Ordering::SeqCst), 1);
    // `{"mode":"auto"}` is not taken at shadow; a number is saved, and wins, with Auto beside it.
    let (st, body) = m.put(r#"{"mode":"auto"}"#).await;
    assert_eq!(st, 400, "{body}");
    let (st, body) = m.put(r#"{"budgetGib":24}"#).await;
    assert_eq!(st, 200);
    assert_eq!(
        (body["mode"].as_str(), body["aboveMachine"].as_bool()),
        (Some("admin"), Some(false))
    );
    assert_eq!(body["auto"]["gib"].as_f64(), Some(69.8));
    let got = m.get().await;
    assert_eq!(
        (got["budgetGib"].as_f64(), got["source"].as_str()),
        (Some(24.0), Some("admin"))
    );
    assert_eq!(m.row().as_deref(), Some(r#"{"budgetGib":24}"#));
    m.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_enforces_auto_an_admin_number_wins_and_automatic_hands_it_back() {
    let m = machine(Some("1"), Loader::Up).await;
    // Not an administrator: refused before any figure, and the machine is not asked for it.
    let (st, _, _) = http_call(m.addr, "GET", BUDGET, MEMBER, false, "").await;
    assert_eq!(st, 403);
    let (st, _, _) = http_call(m.addr, "PUT", BUDGET, MEMBER, true, r#"{"mode":"auto"}"#).await;
    assert_eq!(st, 403, "a member cannot hand the figure to Automatic");
    let (st, _, _) = http_call(m.addr, "PUT", BUDGET, ADMIN, false, r#"{"mode":"auto"}"#).await;
    assert_eq!(st, 403, "no CSRF token, no change");
    assert_eq!(m.row(), None);
    assert_eq!(m.host_hits.load(Ordering::SeqCst), 0);
    // No row: Auto is enforced.
    let got = m.get().await;
    assert_eq!(got["budgetGib"].as_f64(), Some(69.8));
    assert_eq!(
        (got["mode"].as_str(), got["source"].as_str()),
        (Some("auto"), Some("deployment"))
    );
    assert_eq!(got["auto"]["gib"].as_f64(), Some(69.8));
    // An administrator's number wins, even above the machine.
    let (st, body) = m.put(r#"{"budgetGib":120}"#).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        (body["mode"].as_str(), body["aboveMachine"].as_bool()),
        (Some("admin"), Some(true))
    );
    let got = m.get().await;
    assert_eq!(
        (
            got["budgetGib"].as_f64(),
            got["source"].as_str(),
            got["mode"].as_str()
        ),
        (Some(120.0), Some("admin"), Some("admin"))
    );
    assert_eq!(got["aboveMachine"], true);
    assert_eq!(m.row().as_deref(), Some(r#"{"budgetGib":120}"#));
    // Automatic hands the figure back; the row keeps the last good Auto figure as a number.
    let (st, body) = m.put(r#"{"mode":"auto"}"#).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        (
            body["budgetGib"].as_f64(),
            body["mode"].as_str(),
            body["source"].as_str()
        ),
        (Some(69.8), Some("auto"), Some("deployment"))
    );
    assert_eq!(
        m.row().as_deref(),
        Some(r#"{"mode":"auto","budgetGib":69.8}"#)
    );
    let got = m.get().await;
    assert_eq!(
        (got["budgetGib"].as_f64(), got["mode"].as_str()),
        (Some(69.8), Some("auto"))
    );
    // The save is audited as an Automatic save.
    let detail: String = m
        .db
        .query_row(
            "SELECT detail FROM audit_events WHERE action='inference.budget' ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(detail, r#"{"mode":"auto","budgetGib":69.8}"#);
    // A number below zero or a mixed request is not Automatic.
    let (st, _) = m.put(r#"{"mode":"auto","budgetGib":0}"#).await;
    assert_eq!(st, 400);
    // One reading serves all of these (a minute's cache).
    assert_eq!(m.host_hits.load(Ordering::SeqCst), 1);
    m.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_never_goes_infinite_when_the_machine_is_unreadable() {
    let m = machine(Some("1"), Loader::Down).await;
    let got = m.get().await;
    // Never read: the deployment's figure (10), not the web host's RAM and not unlimited.
    assert_eq!(
        (got["budgetGib"].as_f64(), got["mode"].as_str()),
        (Some(10.0), Some("deployment"))
    );
    assert!(got["auto"].is_null());
    // An Automatic row with a last good figure keeps it.
    let (st, _) = m.put(r#"{"mode":"auto"}"#).await;
    assert_eq!(st, 200);
    assert_eq!(
        m.row().as_deref(),
        Some(r#"{"mode":"auto","budgetGib":10}"#)
    );
    m.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_switch_refuses_startup_without_echoing_it() {
    let dir = tempfile::tempdir().unwrap();
    let env: HashMap<String, String> = [
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_owned()),
        ("UI_DATA_DIR", dir.path().display().to_string()),
        ("NOEVIA_RUST_INFERENCE_BUDGET", "1".to_owned()),
        ("NOEVIA_RUST_BUDGET_AUTO", "secret-val".to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    let err = Config::from_lookup(|k| env.get(k).cloned()).err().unwrap();
    let text = err.to_string();
    assert!(text.contains("NOEVIA_RUST_BUDGET_AUTO"), "{text}");
    assert!(!text.contains("secret-val"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_with_docker_unread_is_not_auto_and_never_the_raw_sum() {
    let m = machine(Some("1"), Loader::DockerUnread).await;
    let got = m.get().await;
    // GPUs and RAM were reported, Docker was not: 85.3 would be 13.5 GiB past the engine's limit.
    assert_eq!(
        (got["budgetGib"].as_f64(), got["mode"].as_str()),
        (Some(10.0), Some("deployment"))
    );
    assert!(got["auto"].is_null());
    m.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_keeps_the_automatic_row_current_without_an_audit_record() {
    let m = machine(Some("1"), Loader::Up).await;
    // The row an administrator's "Automatic" saved some time ago (an older Auto figure).
    m.db.execute(
        "INSERT INTO settings(key,value) VALUES('inference:memory-budget', ?1)",
        [r#"{"mode":"auto","budgetGib":60}"#],
    )
    .unwrap();
    let audits = |m: &Machine| -> i64 {
        m.db.query_row(
            "SELECT COUNT(*) FROM audit_events WHERE action='inference.budget'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let before = audits(&m);
    let got = m.get().await;
    assert_eq!(got["budgetGib"].as_f64(), Some(69.8));
    // Core reads the row on every use: it now says 69.8, and nothing was audited.
    assert_eq!(
        m.row().as_deref(),
        Some(r#"{"mode":"auto","budgetGib":69.8}"#)
    );
    assert_eq!(audits(&m), before);
    m.stop().await;
    // An admin number is never rewritten, and at shadow nothing is.
    for (auto, row) in [
        ("1", r#"{"budgetGib":60}"#),
        ("shadow", r#"{"mode":"auto","budgetGib":60}"#),
    ] {
        let m = machine(Some(auto), Loader::Up).await;
        m.db.execute(
            "INSERT INTO settings(key,value) VALUES('inference:memory-budget', ?1)",
            [row],
        )
        .unwrap();
        m.get().await;
        assert_eq!(m.row().as_deref(), Some(row), "{auto}");
        m.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn choosing_automatic_with_the_machine_unreadable_keeps_the_enforced_figure() {
    // The deployment's figure is 10; an administrator enforces 4 today. Automatic must not raise
    // the budget to the deployment's figure while the machine cannot be read (noevia#3504).
    let m = machine(Some("1"), Loader::Down).await;
    let (st, _) = m.put(r#"{"budgetGib":4}"#).await;
    assert_eq!(st, 200);
    let (st, body) = m.put(r#"{"mode":"auto"}"#).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["budgetGib"].as_f64(), Some(4.0));
    assert_eq!(m.row().as_deref(), Some(r#"{"mode":"auto","budgetGib":4}"#));
    assert_eq!(m.get().await["budgetGib"].as_f64(), Some(4.0));
    m.stop().await;
}
