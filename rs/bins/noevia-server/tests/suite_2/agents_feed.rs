//! Agents S1 (agents-backend PLAN.md section 5) through the real HTTP front. With NOEVIA_AGENTS_FEED=1
//! the front answers /api/agents/* and /api/admin/agents* from UI_DATA_DIR/agents.db; unset, empty or
//! `0` those paths go to Node like any path nobody names (any other value refuses startup) and no
//! agents file is created. A dead legacy upstream makes every proxied request answer 502, which is how
//! "went to Node" is seen here. No engine is configured: a brief run waits for a model and never
//! reaches one. Synthetic QA accounts only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use noevia_server::{
    App,
    config::Config,
    serve::{Limits, serve},
};
use serde_json::{Value, json};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

pub(crate) const QA_A: &str = "aaaaaaaa-1111-4aaa-8aaa-aaaaaaaaaaaa";
pub(crate) const QA_B: &str = "bbbbbbbb-2222-4bbb-8bbb-bbbbbbbbbbbb";
pub(crate) const QA_ADMIN: &str = "cccccccc-3333-4ccc-8ccc-cccccccccccc";
pub(crate) const COOKIE_A: &str = "cowork_session=qa-token-a; cowork_csrf=csrf";
pub(crate) const COOKIE_B: &str = "cowork_session=qa-token-b; cowork_csrf=csrf";
pub(crate) const COOKIE_ADMIN: &str = "cowork_session=qa-token-admin; cowork_csrf=csrf";
pub(crate) const ON: (&str, &str) = ("NOEVIA_AGENTS_FEED", "1");

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One request; `csrf` false leaves the X-CSRF-Token header out.
pub(crate) async fn send(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    cookie: &str,
    body: &str,
    csrf: bool,
) -> (u16, String) {
    let (status, _headers, body) = send_full(addr, method, target, cookie, body, csrf).await;
    (status, body)
}

/// `send`, with the response's headers too (lower-cased names, sorted, without the volatile `date`).
async fn send_full(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    cookie: &str,
    body: &str,
    csrf: bool,
) -> (u16, Vec<String>, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let token = if csrf { "X-CSRF-Token: csrf\r\n" } else { "" };
    s.write_all(
        format!(
            "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nCookie: {cookie}\r\n{token}Origin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        s.read_to_end(&mut bytes),
    )
    .await
    .unwrap()
    .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    let mut headers: Vec<String> = h
        .lines()
        .skip(1)
        .map(str::to_lowercase)
        .filter(|l| !l.starts_with("date:"))
        .collect();
    headers.sort();
    (
        h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        headers,
        b.to_string(),
    )
}

pub(crate) async fn call(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    cookie: &str,
    body: &str,
) -> (u16, Value) {
    let (status, text) = send(addr, method, target, cookie, body, true).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

pub(crate) fn seed_database(dir: &Path) {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let now = noevia_server::identity::now_ms();
    for (user, token, role) in [
        (QA_A, "qa-token-a", "member"),
        (QA_B, "qa-token-b", "member"),
        (QA_ADMIN, "qa-token-admin", "admin"),
    ] {
        db.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic QA',?2,'x',?1,1,1)", [user, role]).unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), user, hex("csrf"), now, now + 86400000),
        )
        .unwrap();
    }
}

pub(crate) async fn start(dir: &Path, extra: &[(&str, &str)]) -> (std::net::SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("TRUST_PROXY", "true".into()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "1".into()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        // No engine: a dead loopback port, never a live one.
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".into()),
    ]);
    for (k, v) in extra {
        env.insert(k, (*v).to_string());
    }
    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let app = App::new(config);
    let (stop, rx) = oneshot::channel();
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        async {
            let _ = rx.await;
        },
    ));
    (addr, stop)
}

const PATHS: &[(&str, &str)] = &[
    ("GET", "/api/agents/feed"),
    ("GET", "/api/agents/summary"),
    ("GET", "/api/agents/runs"),
    ("POST", "/api/agents/runs"),
    ("GET", "/api/agents/runs/0123456789abcdef0123456789abcdef"),
    (
        "POST",
        "/api/agents/runs/0123456789abcdef0123456789abcdef/cancel",
    ),
    (
        "POST",
        "/api/agents/runs/0123456789abcdef0123456789abcdef/archive",
    ),
    (
        "POST",
        "/api/agents/feed/0123456789abcdef0123456789abcdef/read",
    ),
    (
        "POST",
        "/api/agents/feed/0123456789abcdef0123456789abcdef/dismiss",
    ),
    ("GET", "/api/agents/settings"),
    ("PUT", "/api/agents/settings"),
    ("POST", "/api/agents/stop"),
    ("GET", "/api/agents/audit"),
    ("GET", "/api/admin/agents"),
    ("PUT", "/api/admin/agents"),
    ("POST", "/api/admin/agents/stop"),
];

/// Allows A (and only A) as the administrator would.
pub(crate) async fn allow_a(addr: std::net::SocketAddr) {
    let (s, v) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        &json!({"enabled": true, "allowedUsers": [QA_A]}).to_string(),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v,
        json!({"enabled": true, "taskToolsEnabled": true, "maxConcurrentRuns": 1, "globalTokenCapPerDay": 300000, "allowedUsers": [QA_A]})
    );
}

#[tokio::test]
async fn switch_off_every_agents_path_is_nodes_as_any_unlisted_one_and_nothing_is_created() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    for extra in [
        &[][..],
        &[("NOEVIA_AGENTS_FEED", "0")][..],
        &[("NOEVIA_AGENTS_FEED", "")][..],
    ] {
        let (addr, stop) = start(d.path(), extra).await;
        for cookie in [COOKIE_A, COOKIE_ADMIN, ""] {
            for (method, path) in PATHS {
                let unlisted = send_full(
                    addr,
                    method,
                    "/api/qa-nobody-names-this",
                    cookie,
                    "{}",
                    true,
                )
                .await;
                // Status, every header and the body: the same as a path nobody names.
                assert_eq!(
                    send_full(addr, method, path, cookie, "{}", true).await,
                    unlisted,
                    "{method} {path}"
                );
                assert_eq!(unlisted.0, 502);
            }
        }
        let _ = stop.send(());
    }
    assert!(!d.path().join("agents.db").exists(), "off: no agents store");
    assert!(!d.path().join("agents-runner.lock").exists());
}

#[test]
fn any_other_switch_value_refuses_startup_without_echoing_it() {
    for bad in ["true", "yes", "2", " 1", "qa-secret-value"] {
        let env: HashMap<&str, String> = HashMap::from([
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
            ("UI_DATA_DIR", "/tmp".to_string()),
            ("NOEVIA_AGENTS_FEED", bad.to_string()),
        ]);
        let err = Config::from_lookup(|k| env.get(k).cloned()).unwrap_err();
        assert!(err.contains("NOEVIA_AGENTS_FEED"), "{err}");
        assert!(!err.contains("qa-secret-value"), "{err}");
    }
}

#[tokio::test]
async fn on_signed_out_is_401_and_a_not_allowed_account_sees_404_everywhere() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    for (method, path) in PATHS {
        assert_eq!(
            send(addr, method, path, "", "{}", true).await.0,
            401,
            "{method} {path}"
        );
    }
    // Default: off for everybody, so every member route is 404 (v2 keeps its Preview labels).
    for (method, path) in PATHS.iter().filter(|(_, p)| p.starts_with("/api/agents")) {
        let (s, v) = call(addr, method, path, COOKIE_A, "{}").await;
        assert_eq!(
            (s, v),
            (404, json!({"error": "not found"})),
            "{method} {path}"
        );
    }
    // Admin routes are administrators' only.
    for (method, path) in PATHS.iter().filter(|(_, p)| p.starts_with("/api/admin")) {
        assert_eq!(
            call(addr, method, path, COOKIE_A, "{}").await.0,
            404,
            "{method} {path}"
        );
    }
    allow_a(addr).await;
    assert_eq!(
        call(addr, "GET", "/api/agents/feed", COOKIE_A, "").await.0,
        200
    );
    assert_eq!(
        call(addr, "GET", "/api/agents/feed", COOKIE_B, "").await.0,
        404,
        "B was not allowed"
    );
    let _ = stop.send(());
}

#[tokio::test]
async fn writes_need_the_csrf_token() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    for (method, path) in PATHS.iter().filter(|(m, _)| *m != "GET") {
        let cookie = if path.starts_with("/api/admin") {
            COOKIE_ADMIN
        } else {
            COOKIE_A
        };
        let (s, body) = send(addr, method, path, cookie, "{}", false).await;
        assert_eq!(s, 403, "{method} {path}: {body}");
        assert!(body.contains("invalid CSRF token"), "{body}");
    }
    // Nothing was changed by the refused writes.
    let (_, v) = call(addr, "GET", "/api/agents/settings", COOKIE_A, "").await;
    assert_eq!(v["paused"], false);
    let _ = stop.send(());
}

#[tokio::test]
async fn feed_items_and_runs_are_per_user_and_others_ids_are_404() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    let (s, _) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        &json!({"enabled": true, "allowedUsers": [QA_A, QA_B]}).to_string(),
    )
    .await;
    assert_eq!(s, 200);
    // Synthetic feed rows, written straight into the store the front uses.
    let store = server_agents::Store::open(d.path()).unwrap();
    let now = noevia_server::identity::now_ms();
    let a_item = store
        .add_feed(
            QA_A,
            server_agents::NewFeed {
                run_id: None,
                kind: "briefing",
                channel: "brief",
                title: "QA brief for A",
                body: &json!({"points": ["Synthetic point A"], "links": [], "source": "facts"}),
            },
            now,
        )
        .unwrap();
    let b_item = store
        .add_feed(
            QA_B,
            server_agents::NewFeed {
                run_id: None,
                kind: "update",
                channel: "brief",
                title: "QA update for B",
                body: &json!({"body": "Synthetic B"}),
            },
            now,
        )
        .unwrap();
    let (s, v) = call(addr, "GET", "/api/agents/feed", COOKIE_A, "").await;
    assert_eq!(s, 200);
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], a_item.as_str());
    assert_eq!(items[0]["kind"], "briefing");
    assert_eq!(items[0]["points"], json!(["Synthetic point A"]));
    assert_eq!(items[0]["createdAt"], now);
    assert_eq!(items[0]["readAt"], Value::Null);
    // B's item through A's session: 404, and B's item is untouched.
    for action in ["read", "dismiss"] {
        let (s, v) = call(
            addr,
            "POST",
            &format!("/api/agents/feed/{b_item}/{action}"),
            COOKIE_A,
            "{}",
        )
        .await;
        assert_eq!((s, v), (404, json!({"error": "not found"})));
    }
    let (_, v) = call(addr, "GET", "/api/agents/feed", COOKIE_B, "").await;
    assert_eq!(v["items"][0]["readAt"], Value::Null);
    assert_eq!(
        call(
            addr,
            "POST",
            &format!("/api/agents/feed/{a_item}/read"),
            COOKIE_A,
            "{}"
        )
        .await,
        (200, json!({"ok": true}))
    );
    let (_, v) = call(addr, "GET", "/api/agents/summary", COOKIE_A, "").await;
    assert_eq!(v["unread"], 0);
    assert_eq!(v["agent"]["name"], "Noevia agent");
    // A run of A is invisible to B.
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    let run = v["runId"].as_str().unwrap().to_owned();
    assert_eq!(
        call(
            addr,
            "GET",
            &format!("/api/agents/runs/{run}"),
            COOKIE_B,
            ""
        )
        .await
        .0,
        404
    );
    assert_eq!(
        call(
            addr,
            "POST",
            &format!("/api/agents/runs/{run}/cancel"),
            COOKIE_B,
            "{}"
        )
        .await
        .0,
        404
    );
    assert_eq!(
        call(
            addr,
            "POST",
            &format!("/api/agents/runs/{run}/archive"),
            COOKIE_B,
            "{}"
        )
        .await
        .0,
        404
    );
    assert!(
        call(addr, "GET", "/api/agents/runs", COOKIE_B, "").await.1["runs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        call(addr, "GET", "/api/agents/audit", COOKIE_B, "").await.1["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // B's run ask: A's run only waits for a model (no router here), so it does not hold the
    // deployment's one run slot and B's run takes it; A's run ends `superseded`. (Until A's run has
    // looked for a model it is still queued without a reason and holds the slot: ask again.)
    let mut asked = (0, Value::Null);
    for _ in 0..250 {
        asked = call(
            addr,
            "POST",
            "/api/agents/runs",
            COOKIE_B,
            r#"{"kind":"brief"}"#,
        )
        .await;
        if asked.0 != 409 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(asked.0, 202, "{}", asked.1);
    let b_run = asked.1["runId"].as_str().unwrap().to_owned();
    let (_, a_after) = call(
        addr,
        "GET",
        &format!("/api/agents/runs/{run}"),
        COOKIE_A,
        "",
    )
    .await;
    assert_eq!(a_after["state"], "cancelled");
    assert_eq!(a_after["errorCode"], "superseded");
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/runs/{b_run}/cancel"),
        COOKIE_B,
        "{}",
    )
    .await;
    assert_eq!(s, 200);
    let (s, v) = call(
        addr,
        "POST",
        &format!("/api/agents/runs/{run}/cancel"),
        COOKIE_A,
        "{}",
    )
    .await;
    assert_eq!((s, v), (200, json!({"state": "cancelled"})));
    let _ = stop.send(());
}

#[tokio::test]
async fn run_brief_now_waits_without_a_model_shows_its_steps_and_the_kill_switch_stops_it() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    assert_eq!(
        call(
            addr,
            "POST",
            "/api/agents/runs",
            COOKIE_A,
            r#"{"routineId":"x"}"#
        )
        .await
        .1["code"],
        "routines_unavailable"
    );
    assert_eq!(
        call(
            addr,
            "POST",
            "/api/agents/runs",
            COOKIE_A,
            r#"{"kind":"other"}"#
        )
        .await
        .0,
        400
    );
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(s, 202);
    let run = v["runId"].as_str().unwrap().to_owned();
    let mut detail = Value::Null;
    for _ in 0..200 {
        detail = call(
            addr,
            "GET",
            &format!("/api/agents/runs/{run}"),
            COOKIE_A,
            "",
        )
        .await
        .1;
        if detail["reason"] == "no-model" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(detail["state"], "queued");
    assert_eq!(detail["reason"], "no-model", "{detail}");
    assert_eq!(
        detail["model"],
        Value::Null,
        "no engine: nothing named, nothing loaded"
    );
    let steps: Vec<(String, String)> = detail["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap().into(),
                s["state"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(steps[0], ("budgets".into(), "done".into()));
    assert_eq!(steps[1], ("wait".into(), "running".into()));
    assert_eq!(steps[2].1, "pending");
    let step_evs = detail["stepEvents"]
        .as_array()
        .expect("GET /api/agents/runs/{id} must include stepEvents");
    assert!(step_evs.iter().any(|e| e["event"] == "step.started"
        && e["step"] == "budgets"
        && e["at"].as_i64().is_some_and(|t| t > 0)));
    assert!(step_evs
        .iter()
        .any(|e| e["event"] == "step.finished" && e["step"] == "budgets" && e["ok"] == true));
    assert!(step_evs.iter().any(|e| e["event"] == "step.started"
        && e["step"] == "wait"
        && e["at"].as_i64().is_some_and(|t| t > 0)));
    assert_eq!(
        call(
            addr,
            "GET",
            &format!("/api/agents/runs/{run}"),
            COOKIE_B,
            ""
        )
        .await
        .0,
        404
    );
    let (_, list) = call(addr, "GET", "/api/agents/runs", COOKIE_A, "").await;
    assert_eq!(list["runs"][0]["id"], run.as_str());
    assert_eq!(list["runs"][0]["bucket"], "active");
    // A queued run cannot be archived.
    assert_eq!(
        call(
            addr,
            "POST",
            &format!("/api/agents/runs/{run}/archive"),
            COOKIE_A,
            "{}"
        )
        .await
        .0,
        409
    );
    // The kill switch: paused, the run cancelled, audited.
    let (s, v) = call(addr, "POST", "/api/agents/stop", COOKIE_A, "{}").await;
    assert_eq!(
        (s, v),
        (200, json!({"ok": true, "paused": true, "cancelled": 1}))
    );
    let detail = call(
        addr,
        "GET",
        &format!("/api/agents/runs/{run}"),
        COOKIE_A,
        "",
    )
    .await
    .1;
    assert_eq!(detail["state"], "cancelled");
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!((s, v["code"].clone()), (409, json!("paused")));
    let audit = call(addr, "GET", "/api/agents/audit", COOKIE_A, "").await.1;
    let actions: Vec<&str> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert!(
        actions.contains(&"stop")
            && actions.contains(&"run.cancel")
            && actions.contains(&"run.start"),
        "{actions:?}"
    );
    // Archive once ended; then it leaves the default list.
    assert_eq!(
        call(
            addr,
            "POST",
            &format!("/api/agents/runs/{run}/archive"),
            COOKIE_A,
            "{}"
        )
        .await,
        (200, json!({"ok": true, "archived": true}))
    );
    assert!(
        call(addr, "GET", "/api/agents/runs", COOKIE_A, "").await.1["runs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        call(addr, "GET", "/api/agents/runs?archived=1", COOKIE_A, "")
            .await
            .1["runs"][0]["archived"],
        true
    );
    // Unpause through the settings; Full auto is not available in S1.
    let (s, v) = call(
        addr,
        "PUT",
        "/api/agents/settings",
        COOKIE_A,
        r#"{"paused":false,"dailyTokenCap":1000}"#,
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(
        (v["paused"].clone(), v["dailyTokenCap"].clone()),
        (json!(false), json!(1000))
    );
    assert_eq!(
        call(
            addr,
            "PUT",
            "/api/agents/settings",
            COOKIE_A,
            r#"{"fullAuto":true,"confirm":"FULL AUTO"}"#
        )
        .await
        .1["code"],
        "full_auto_unavailable"
    );
    assert_eq!(
        call(
            addr,
            "PUT",
            "/api/agents/settings",
            COOKIE_A,
            r#"{"other":1}"#
        )
        .await
        .0,
        400
    );
    // The admin stop cancels every user's runs.
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    assert_eq!(
        call(addr, "POST", "/api/admin/agents/stop", COOKIE_ADMIN, "{}").await,
        (200, json!({"ok": true, "cancelled": 1}))
    );
    let _ = stop.send(());
}

#[tokio::test]
async fn a_restart_resumes_a_queued_run_and_interrupts_a_started_one() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    let _ = stop.send(());
    // A run the dead front left behind, and nobody holds the run lock. (A run of a live front keeps the
    // lock, and a front that starts meanwhile leaves it alone: runner tests.) A user has one active
    // run at a time, so the two cases go one after the other. First one that had started.
    let now = noevia_server::identity::now_ms();
    let store = server_agents::Store::open(d.path()).unwrap();
    let started = store
        .create_run(QA_A, "brief", "manual", "brief", "t", now - 60_000)
        .unwrap()
        .unwrap();
    assert!(
        store
            .set_state(QA_A, &started, "running", None, now - 59_000)
            .unwrap()
    );
    drop(store);
    let (addr, stop) = start(d.path(), &[ON]).await;
    // It is not replayed: interrupted by the restart.
    let detail = call(
        addr,
        "GET",
        &format!("/api/agents/runs/{started}"),
        COOKIE_A,
        "",
    )
    .await
    .1;
    assert_eq!(detail["state"], "interrupted");
    assert_eq!(detail["errorCode"], "restart");
    let _ = stop.send(());
    // Then one that never started: it changed nothing, so it waits for its turn again (noevia#3897).
    let queued = server_agents::Store::open(d.path())
        .unwrap()
        .create_run(QA_A, "brief", "manual", "brief", "t", now - 30_000)
        .unwrap()
        .unwrap();
    let (addr, stop) = start(d.path(), &[ON]).await;
    let detail = call(
        addr,
        "GET",
        &format!("/api/agents/runs/{queued}"),
        COOKIE_A,
        "",
    )
    .await
    .1;
    assert_eq!(detail["state"], "queued");
    assert!(detail["errorCode"].is_null(), "{detail}");
    let _ = stop.send(());
}

#[tokio::test]
async fn free_text_task_dispatch_validates_scopes_audits_and_runs() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    // Validation failures
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"   "}"#,
    )
    .await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["code"], "bad_prompt");

    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"ok","extra":1}"#,
    )
    .await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["code"], "bad_field");

    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"ok","effort":"turbo"}"#,
    )
    .await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["code"], "bad_effort");

    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"ok","approval":"yolo"}"#,
    )
    .await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["code"], "bad_approval");

    // Disallowed user gets 404
    let (s, _) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_B,
        r#"{"kind":"task","prompt":"ok"}"#,
    )
    .await;
    assert_eq!(s, 404);

    // Valid free-text task dispatch
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"Summarise weekly priorities\nInclude open tasks","harness":"auto","effort":"low","approval":"ask"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    let run_id = v["runId"].as_str().expect("runId").to_owned();

    // Owner sees run; other user gets 404
    let (s, detail) = call(
        addr,
        "GET",
        &format!("/api/agents/runs/{run_id}"),
        COOKIE_A,
        "",
    )
    .await;
    assert_eq!(s, 200, "{detail}");
    assert_eq!(detail["kind"], "task");
    assert_eq!(detail["title"], "Summarise weekly priorities");
    assert_eq!(
        detail["task"]["prompt"],
        "Summarise weekly priorities\nInclude open tasks"
    );
    assert_eq!(detail["task"]["effort"], "low");
    assert_eq!(detail["task"]["approval"], "ask");
    // noevia#4039: a task lists its own steps, with no brief wording and no fact gathering.
    let labels: Vec<(&str, &str)> = detail["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["id"].as_str().unwrap(), s["label"].as_str().unwrap()))
        .collect();
    assert_eq!(
        labels,
        [
            ("budgets", "Check budgets"),
            ("wait", "Wait for a free engine"),
            ("write", "Do the task"),
            ("post", "Post the result"),
        ]
    );

    let (s, _) = call(
        addr,
        "GET",
        &format!("/api/agents/runs/{run_id}"),
        COOKIE_B,
        "",
    )
    .await;
    assert_eq!(s, 404);

    // Audit records task.create
    let (s, audit) = call(addr, "GET", "/api/agents/audit", COOKIE_A, "").await;
    assert_eq!(s, 200, "{audit}");
    let entries = audit["entries"].as_array().expect("entries");
    assert!(
        entries
            .iter()
            .any(|e| e["action"] == "task.create" && e["runId"] == run_id),
        "expected task.create audit entry, got {entries:?}"
    );

    let _ = stop.send(());
}

#[tokio::test]
async fn task_attachments_upload_list_enforce_owner_limits_and_types() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"Review notes","approval":"ask"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    let run_id = v["runId"].as_str().expect("runId").to_owned();
    let att_path = format!("/api/agents/runs/{run_id}/attachments");

    // Path traversal rejected
    let (s, v) = call(
        addr,
        "POST",
        &att_path,
        COOKIE_A,
        r#"{"name":"../secret.txt","contentType":"text/plain","dataBase64":"SGVsbG8="}"#,
    )
    .await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["code"], "bad_name");

    // Disallowed file type rejected
    let (s, v) = call(
        addr,
        "POST",
        &att_path,
        COOKIE_A,
        r#"{"name":"payload.exe","contentType":"application/octet-stream","dataBase64":"SGVsbG8="}"#,
    )
    .await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["code"], "bad_type");

    // Disallowed user gets 404
    let (s, _) = call(
        addr,
        "POST",
        &att_path,
        COOKIE_B,
        r#"{"name":"notes.md","contentType":"text/markdown","dataBase64":"SGVsbG8gd29ybGQ="}"#,
    )
    .await;
    assert_eq!(s, 404);

    // Valid upload succeeds (201)
    let (s, v) = call(
        addr,
        "POST",
        &att_path,
        COOKIE_A,
        r#"{"name":"notes.md","contentType":"text/markdown","dataBase64":"SGVsbG8gd29ybGQ="}"#,
    )
    .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["name"], "notes.md");
    assert_eq!(v["bytes"], 11);

    // Owner lists attachments; other user gets 404
    let (s, list) = call(addr, "GET", &att_path, COOKIE_A, "").await;
    assert_eq!(s, 200, "{list}");
    let items = list["attachments"].as_array().expect("attachments");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["name"], "notes.md");
    assert_eq!(items[0]["bytes"], 11);

    let (s, _) = call(addr, "GET", &att_path, COOKIE_B, "").await;
    assert_eq!(s, 404);

    // Audit records task.attach
    let (s, audit) = call(addr, "GET", "/api/agents/audit", COOKIE_A, "").await;
    assert_eq!(s, 200, "{audit}");
    let entries = audit["entries"].as_array().expect("entries");
    assert!(
        entries
            .iter()
            .any(|e| e["action"] == "task.attach" && e["runId"] == run_id),
        "expected task.attach audit entry, got {entries:?}"
    );

    let _ = stop.send(());
}

#[tokio::test]
async fn task_approval_auto_requires_full_auto_setting() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    // Default full_auto is false -> 403 auto_not_enabled
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"Run auto","approval":"auto"}"#,
    )
    .await;
    assert_eq!(s, 403, "{v}");
    assert_eq!(v["code"], "auto_not_enabled");

    // Enable full_auto in the store -> 202 Accepted
    let st = server_agents::Store::open(d.path()).unwrap();
    let mut cfg = st.settings(QA_A).unwrap();
    cfg.full_auto = true;
    st.put_settings(QA_A, &cfg).unwrap();
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"Run auto","approval":"auto"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    let _ = stop.send(());
}

#[tokio::test]
async fn task_attachments_reject_overwrite_and_inactive_runs() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"Check files","approval":"ask"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    let run_id = v["runId"].as_str().expect("runId").to_owned();
    let att_path = format!("/api/agents/runs/{run_id}/attachments");

    // First upload succeeds (201)
    let (s, v) = call(
        addr,
        "POST",
        &att_path,
        COOKIE_A,
        r#"{"name":"dup.txt","contentType":"text/plain","dataBase64":"SGVsbG8="}"#,
    )
    .await;
    assert_eq!(s, 201, "{v}");

    // Duplicate name rejected (409 attachment_exists)
    let (s, v) = call(
        addr,
        "POST",
        &att_path,
        COOKIE_A,
        r#"{"name":"dup.txt","contentType":"text/plain","dataBase64":"V29ybGQ="}"#,
    )
    .await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["code"], "attachment_exists");

    // Cancel run -> further uploads rejected (409 run_not_active)
    let (s, v) = call(
        addr,
        "POST",
        &format!("/api/agents/runs/{run_id}/cancel"),
        COOKIE_A,
        "{}",
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = call(
        addr,
        "POST",
        &att_path,
        COOKIE_A,
        r#"{"name":"late.txt","contentType":"text/plain","dataBase64":"SGVsbG8="}"#,
    )
    .await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["code"], "run_not_active");

    let _ = stop.send(());
}

#[tokio::test]
async fn task_dispatch_rejects_unsupported_non_auto_harness() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"ok","harness":"codex"}"#,
    )
    .await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["code"], "harness_unsupported");
    let _ = stop.send(());
}

#[tokio::test]
async fn feed_reply_and_proposals_enforce_auth_csrf_allowlist_and_lifecycle() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    // 1. Unauthenticated -> 401 on GET messages, POST reply, POST proposal confirm/cancel
    for (method, path) in [
        ("GET", "/api/agents/feed/messages"),
        ("POST", "/api/agents/feed/reply"),
        ("POST", "/api/agents/feed/proposals/sp_demo/confirm"),
        ("POST", "/api/agents/feed/proposals/sp_demo/cancel"),
    ] {
        let (s, _) = send(addr, method, path, "", "{}", true).await;
        assert_eq!(s, 401, "unauthenticated {method} {path} must return 401");
    }

    // 2. Missing CSRF header on POST -> 403
    for path in [
        "/api/agents/feed/reply",
        "/api/agents/feed/proposals/sp_demo/confirm",
        "/api/agents/feed/proposals/sp_demo/cancel",
    ] {
        let (s, _) = send(addr, "POST", path, COOKIE_A, "{}", false).await;
        assert_eq!(s, 403, "missing CSRF on POST {path} must return 403");
    }

    // 3. Non-allowed user B -> 404 on every new feed route
    for (method, path) in [
        ("GET", "/api/agents/feed/messages"),
        ("POST", "/api/agents/feed/reply"),
        ("POST", "/api/agents/feed/proposals/sp_demo/confirm"),
        ("POST", "/api/agents/feed/proposals/sp_demo/cancel"),
    ] {
        let (s, _) = send(addr, method, path, COOKIE_B, "{}", true).await;
        assert_eq!(s, 404, "non-allowed user {method} {path} must return 404");
    }

    // 4. End-to-end schedule proposal -> persisted GET -> confirm -> replay 409 -> cross-user 404
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/feed/reply",
        COOKIE_A,
        r#"{"text":"Move my brief to weekdays at 7am","timezone":"America/New_York"}"#,
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let prop_id = v["proposalId"].as_str().unwrap().to_owned();
    assert_eq!(v["proposal"]["status"], "pending");

    // Allow B as well so we can verify cross-user 404 (not just allowlist 404)
    let (s, _) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        &json!({"enabled": true, "allowedUsers": [QA_A, QA_B]}).to_string(),
    )
    .await;
    assert_eq!(s, 200);

    // Allowed user B trying to confirm/cancel A's proposal gets 404!
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/feed/proposals/{prop_id}/confirm"),
        COOKIE_B,
        "{}",
    )
    .await;
    assert_eq!(s, 404, "allowed user B must get 404 on user A proposal confirm");

    // Owner confirms -> 200; replay -> 409; GET messages shows persisted confirmed status
    let (s, v) = call(
        addr,
        "POST",
        &format!("/api/agents/feed/proposals/{prop_id}/confirm"),
        COOKIE_A,
        "{}",
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["status"], "confirmed");
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/feed/proposals/{prop_id}/confirm"),
        COOKIE_A,
        "{}",
    )
    .await;
    assert_eq!(s, 409, "replay confirm must return 409");

    let (s, msgs) = call(addr, "GET", "/api/agents/feed/messages", COOKIE_A, "").await;
    assert_eq!(s, 200, "{msgs}");
    let list = msgs["messages"].as_array().unwrap();
    let prop_msg = list.iter().find(|m| m["action"] == "schedule_proposal").unwrap();
    assert_eq!(prop_msg["proposal"]["status"], "confirmed");

    // User B's GET messages must NOT see User A's messages
    let (s, msgs_b) = call(addr, "GET", "/api/agents/feed/messages", COOKIE_B, "").await;
    assert_eq!(s, 200, "{msgs_b}");
    assert!(msgs_b["messages"].as_array().unwrap().is_empty());

    let _ = stop.send(());
}


#[tokio::test]
async fn d6_run_outputs_and_steer_enforce_auth_csrf_ownership_and_traversal_through_serve() {
    let tmp = tempfile::tempdir().unwrap();
    seed_database(tmp.path());
    let (addr, stop) = start(tmp.path(), &[ON]).await;

    let (s, _) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        &json!({"enabled": true, "allowedUsers": [QA_A]}).to_string(),
    )
    .await;
    assert_eq!(s, 200);

    // Create a real task run owned by QA_A
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","prompt":"Run synthetic check"}"#,
    )
    .await;
    assert_eq!(s, 202, "{v}");
    let run_id = v["runId"].as_str().unwrap().to_owned();

    // 1. Signed-out -> 401 on all new routes
    for (method, path) in [
        ("GET", format!("/api/agents/runs/{run_id}/outputs")),
        ("GET", format!("/api/agents/runs/{run_id}/outputs/report.md")),
        ("POST", format!("/api/agents/runs/{run_id}/steer")),
    ] {
        let (st, _) = send(addr, method, &path, "", "{}", true).await;
        assert_eq!(st, 401, "signed-out {method} {path} must return 401");
    }

    // 2. Missing CSRF token on POST /steer -> 403
    let (st, _) = send(addr, "POST", &format!("/api/agents/runs/{run_id}/steer"), COOKIE_A, r#"{"text":"hi"}"#, false).await;
    assert_eq!(st, 403, "POST /steer without CSRF must return 403");

    // 3. Non-allowed user B -> 404
    for (method, path) in [
        ("GET", format!("/api/agents/runs/{run_id}/outputs")),
        ("GET", format!("/api/agents/runs/{run_id}/outputs/report.md")),
        ("POST", format!("/api/agents/runs/{run_id}/steer")),
    ] {
        let (st, _) = send(addr, method, &path, COOKIE_B, r#"{"text":"hi"}"#, true).await;
        assert_eq!(st, 404, "non-allowed user {method} {path} must return 404");
    }

    // 4. Allow B too and verify cross-user 404 (owner check, not allowlist)
    let (s, _) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        &json!({"enabled": true, "allowedUsers": [QA_A, QA_B]}).to_string(),
    )
    .await;
    assert_eq!(s, 200);

    for (method, path) in [
        ("GET", format!("/api/agents/runs/{run_id}/outputs")),
        ("GET", format!("/api/agents/runs/{run_id}/outputs/report.md")),
        ("POST", format!("/api/agents/runs/{run_id}/steer")),
    ] {
        let (st, _) = call(addr, method, &path, COOKIE_B, r#"{"text":"hijack"}"#).await;
        assert_eq!(st, 404, "allowed user B {method} {path} must return 404");
    }

    // 5. Traversal & HTML probes by owner are refused (400/404)
    for bad in ["..%2Ftask.json", "index.html", "evil.svg"] {
        let (st, _) = call(addr, "GET", &format!("/api/agents/runs/{run_id}/outputs/{bad}"), COOKIE_A, "").await;
        assert!(st == 400 || st == 404, "owner probe {bad} must be refused, got {st}");
    }

    // 6. Owner steer while queued succeeds (200, steerable=true)
    let (st, vs) = call(addr, "POST", &format!("/api/agents/runs/{run_id}/steer"), COOKIE_A, r#"{"text":"Focus on logs"}"#).await;
    assert_eq!(st, 200, "{vs}");
    assert_eq!(vs["steerable"], true);

    let _ = stop.send(());
}


#[tokio::test]
async fn admin_task_tools_switch_defaults_on_and_approvals_route_enforces_validation_and_ownership() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[("NOEVIA_AGENTS_FEED", "1")]).await;

    // Default admin config has taskToolsEnabled = true (owner decision on #4245).
    let (s, v) = call(addr, "GET", "/api/admin/agents", COOKIE_ADMIN, "").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["taskToolsEnabled"], true);

    // Non-admin cannot read or flip taskToolsEnabled.
    let (s, _) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_A,
        r#"{"taskToolsEnabled":false}"#,
    )
    .await;
    assert_eq!(s, 404);

    // Invalid non-boolean value is rejected with 400.
    let (s, _) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        r#"{"taskToolsEnabled":"yes"}"#,
    )
    .await;
    assert_eq!(s, 400);

    // Admin can toggle taskToolsEnabled OFF and back ON.
    let (s, v) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        &json!({"enabled": true, "taskToolsEnabled": false, "allowedUsers": [QA_A]}).to_string(),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["taskToolsEnabled"], false);

    let (s, v) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        r#"{"taskToolsEnabled":true}"#,
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["taskToolsEnabled"], true);

    // POST /api/agents/approvals/:id validates id shape, body choice, and returns 404 when missing.
    let valid_id = "0123456789abcdef0123456789abcdef";
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/approvals/{valid_id}"),
        COOKIE_A,
        r#"{"choice":"maybe"}"#,
    )
    .await;
    assert_eq!(s, 400);
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/approvals/{valid_id}"),
        COOKIE_A,
        r#"{"choice":"approve","extra":true}"#,
    )
    .await;
    assert_eq!(s, 400);
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/approvals/{valid_id}"),
        COOKIE_A,
        r#"{"choice":"approve"}"#,
    )
    .await;
    assert_eq!(s, 404);
    // Disallowed user B gets 404 before body parsing.
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/approvals/{valid_id}"),
        COOKIE_B,
        r#"{"choice":"approve"}"#,
    )
    .await;
    assert_eq!(s, 404);

    let _ = stop.send(());
}


#[tokio::test]
async fn app_tool_host_enforces_workspace_scoping_live_policy_and_diary_refusal() {
    use noevia_server::agents_tools::{AppToolHost, ToolDecision, ToolHost, decide_tool_call};

    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());

    // Seed QA_A's project with a synthetic text file, and QA_B's separate project.
    let dir_a = d.path().join("users").join(QA_A);
    let dir_b = d.path().join("users").join(QA_B);
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::write(
        dir_a.join("projects.json"),
        json!({
            "projects": [{
                "id": "proj-qa-a",
                "name": "QA A Workspace",
                "files": [
                    { "name": "checklist.md", "content": "QA_A synthetic checklist line 1" }
                ]
            }]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir_b.join("projects.json"),
        json!({
            "projects": [{
                "id": "proj-qa-b",
                "name": "QA B Private Workspace",
                "files": [
                    { "name": "secret-b.md", "content": "QA_B private content" }
                ]
            }]
        })
        .to_string(),
    )
    .unwrap();

    // Seed a Code policy row for QA_A (`code:read_workspace = ask`, `code:network = block`).
    {
        let db = Connection::open(d.path().join("cowork.db")).unwrap();
        db.execute_batch("CREATE TABLE IF NOT EXISTS tool_policies(user_id TEXT NOT NULL, tool TEXT NOT NULL, mode TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(user_id, tool));").unwrap();
        db.execute(
            "INSERT INTO tool_policies(user_id, tool, mode, updated_at) VALUES(?1, 'code:read_workspace', 'ask', 1)",
            [QA_A],
        )
        .unwrap();
        db.execute(
            "INSERT INTO tool_policies(user_id, tool, mode, updated_at) VALUES(?1, 'code:network', 'block', 1)",
            [QA_A],
        )
        .unwrap();
    }

    let env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", d.path().to_string_lossy().into_owned()),
        ("NOEVIA_AGENTS_FEED", "1".to_string()),
    ]);
    let cfg = Config::from_lookup(|k: &str| env.get(k).cloned()).unwrap();
    let app = App::new(cfg);
    let host = AppToolHost(Arc::downgrade(&app));

    // 1. Resolve for QA_A in QA_A's own project -> lists >0 governed tools, never Diary.
    let resolved = host.resolve(QA_A, "synth-model", Some("proj-qa-a")).await;
    assert!(!resolved.is_empty());
    assert_eq!(resolved.project_id.as_deref(), Some("proj-qa-a"));
    assert!(resolved.routes.contains_key("get_current_time"));
    assert!(resolved.routes.contains_key("read_project_file"));
    assert!(resolved.routes.contains_key("project_list_files"));
    assert!(resolved.routes.contains_key("project_read_file"));
    assert!(!resolved.routes.keys().any(|k| k.contains("diary")));

    // 2. Live policy snapshot reads QA_A's Code policy from SQLite (`read_workspace = ask`).
    let live = host.policy_snapshot(QA_A, Some("proj-qa-a")).await;
    let dec = decide_tool_call(
        "read_project_file",
        &js_json::wtf16::parse(r#"{"name":"checklist.md"}"#).unwrap(),
        host.user_dir(QA_A).as_deref(),
        Some("proj-qa-a"),
        &resolved,
        &live,
        "ask",
    );
    assert!(
        matches!(dec, ToolDecision::Ask { .. }),
        "expected Ask when code:read_workspace=ask, got {dec:?}"
    );

    // 3. Real tool execution reads QA_A's own project file and server clock.
    let stopped: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
    let read_route = resolved.routes.get("read_project_file").unwrap();
    let read_out = host
        .execute(
            QA_A,
            read_route,
            resolved.project_id.as_deref(),
            js_json::wtf16::parse(r#"{"name":"checklist.md"}"#).unwrap(),
            Arc::clone(&stopped),
        )
        .await;
    assert!(!read_out.failed, "read failed: {}", read_out.text);
    assert!(read_out.text.contains("QA_A synthetic checklist line 1"), "{}", read_out.text);

    let list_route = resolved.routes.get("project_list_files").unwrap();
    let list_out = host
        .execute(
            QA_A,
            list_route,
            resolved.project_id.as_deref(),
            js_json::JValue::Obj(Vec::new()),
            Arc::clone(&stopped),
        )
        .await;
    assert!(!list_out.failed, "list failed: {}", list_out.text);
    assert!(list_out.text.contains("checklist.md"), "{}", list_out.text);

    // 4. Cross-tenant isolation: QA_A cannot resolve or read QA_B's project.
    let cross = host.resolve(QA_A, "synth-model", Some("proj-qa-b")).await;
    assert_eq!(cross.project_id, None, "QA_A must not bind to QA_B's project");
    let cross_out = host
        .execute(
            QA_A,
            read_route,
            Some("proj-qa-b"),
            js_json::wtf16::parse(r#"{"name":"secret-b.md"}"#).unwrap(),
            Arc::clone(&stopped),
        )
        .await;
    assert!(cross_out.failed, "cross-tenant read must fail: {}", cross_out.text);
    assert!(!cross_out.text.contains("QA_B private content"));

    // 5. Diary isolation at executor boundary: Diary project and Diary path are refused.
    let diary_res = host
        .resolve(QA_A, "synth-model", Some("cowork-diary-extras"))
        .await;
    assert_eq!(diary_res.project_id, None);
    let diary_out = host
        .execute(
            QA_A,
            read_route,
            Some("proj-qa-a"),
            js_json::wtf16::parse(r#"{"name":"diary/2026-12.md"}"#).unwrap(),
            Arc::clone(&stopped),
        )
        .await;
    assert!(diary_out.failed, "diary path must fail: {}", diary_out.text);

    // 5b. Review r2 finding 3 (LOW): corrupt account-preferences.json fails closed (prefs=None -> web/storage OFF).
    let qa_a_dir = host.user_dir(QA_A).unwrap();
    std::fs::write(qa_a_dir.join("account-preferences.json"), "{corrupt_json").unwrap();
    let corrupt_live = host.policy_snapshot(QA_A, Some("proj-qa-a")).await;
    assert!(
        corrupt_live.prefs.is_none(),
        "corrupt account-preferences.json must surface as prefs=None"
    );
    std::fs::remove_file(qa_a_dir.join("account-preferences.json")).unwrap();

    // 6. Finding 2 (MED): simulated SQLite store error (tool_policies table missing) fails CLOSED
    //    at both resolve (offers zero tools) and policy_snapshot/decide (DENY, no card).
    {
        let db = Connection::open(d.path().join("cowork.db")).unwrap();
        db.execute_batch("DROP TABLE tool_policies;").unwrap();
    }
    let broken_resolved = host.resolve(QA_A, "synth-model", Some("proj-qa-a")).await;
    assert!(
        broken_resolved.is_empty(),
        "store error on tool_policies must fail closed at resolve"
    );
    let broken_live = host.policy_snapshot(QA_A, Some("proj-qa-a")).await;
    assert!(broken_live.tool_policies.is_none());
    let dec_time = decide_tool_call(
        "get_current_time",
        &js_json::JValue::Obj(Vec::new()),
        host.user_dir(QA_A).as_deref(),
        Some("proj-qa-a"),
        &resolved,
        &broken_live,
        "ask",
    );
    assert!(
        matches!(dec_time, ToolDecision::Deny { is_diary: false, .. }),
        "store error must DENY get_current_time (no approval card), got {dec_time:?}"
    );
    let dec_read = decide_tool_call(
        "read_project_file",
        &js_json::wtf16::parse(r#"{"name":"checklist.md"}"#).unwrap(),
        host.user_dir(QA_A).as_deref(),
        Some("proj-qa-a"),
        &resolved,
        &broken_live,
        "ask",
    );
    assert!(
        matches!(dec_read, ToolDecision::Deny { is_diary: false, .. }),
        "store error must DENY read_project_file (no approval card), got {dec_read:?}"
    );
}

#[tokio::test]
async fn http_pending_approval_rejects_other_user_replay_and_post_cancel() {
    // Finding 9a: end-to-end HTTP POST /api/agents/approvals/{id} against a real pending
    // approval opened by a task run through the real App + AppToolHost + RouterEngine stack.
    use axum::{Router as AxumRouter, routing::{get, post}};

    let router_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let router_addr = router_listener.local_addr().unwrap();
    let mock_router = AxumRouter::new()
        .route(
            "/models",
            get(|| async {
                axum::Json(json!({
                    "data": [{
                        "id": "qa-chat-model",
                        "status": { "value": "loaded" }
                    }]
                }))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|axum::Json(body): axum::Json<Value>| async move {
                let has_tool_result = body
                    .get("messages")
                    .and_then(Value::as_array)
                    .is_some_and(|msgs| {
                        msgs.iter()
                            .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
                    });
                if !has_tool_result {
                    axum::Json(json!({
                        "choices": [{
                            "message": {
                                "role": "assistant",
                                "content": null,
                                "tool_calls": [{
                                    "id": "call_http_read_1",
                                    "type": "function",
                                    "function": {
                                        "name": "read_project_file",
                                        "arguments": "{\"projectId\":\"proj-qa-a\",\"filename\":\"notes.md\"}"
                                    }
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": { "prompt_tokens": 12, "completion_tokens": 8 }
                    }))
                } else {
                    axum::Json(json!({
                        "choices": [{
                            "message": {
                                "role": "assistant",
                                "content": "Finished reading notes.md after approval."
                            },
                            "finish_reason": "stop"
                        }],
                        "usage": { "prompt_tokens": 20, "completion_tokens": 10 }
                    }))
                }
            }),
        );
    let (router_stop, router_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(router_listener, mock_router)
            .with_graceful_shutdown(async move {
                let _ = router_rx.await;
            })
            .await;
    });

    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    // Force `read_project_file` to `ask` in `tool_policies` so the task opens a real approval card.
    {
        let db = Connection::open(d.path().join("cowork.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS tool_policies(user_id TEXT NOT NULL, tool TEXT NOT NULL, mode TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(user_id, tool));",
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO tool_policies(user_id, tool, mode, updated_at) VALUES(?1, 'read_project_file', 'ask', 1)",
            [QA_A],
        )
        .unwrap();
    }
    let user_a_dir = d.path().join("users").join(QA_A);
    std::fs::create_dir_all(&user_a_dir).unwrap();
    std::fs::write(
        user_a_dir.join("projects.json"),
        serde_json::to_string(&json!({
            "projects": [{
                "id": "proj-qa-a",
                "name": "QA Project A",
                "files": [{
                    "name": "notes.md",
                    "content": "QA_A_HTTP_APPROVAL_BODY"
                }]
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let router_url = format!("http://{router_addr}");
    let (addr, stop) = start(
        d.path(),
        &[
            ("NOEVIA_AGENTS_FEED", "1"),
            ("MODEL_MANAGER_KIND", "llamacpp"),
            ("MODEL_MANAGER_BASE_URL", &router_url),
        ],
    )
    .await;

    // Allow both QA_A and QA_B in the agents rollout with task tools ON.
    let (s, v) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        COOKIE_ADMIN,
        &json!({
            "enabled": true,
            "taskToolsEnabled": true,
            "allowedUsers": [QA_A, QA_B]
        })
        .to_string(),
    )
    .await;
    assert_eq!(s, 200, "{v}");

    // Helper: poll QA_A's feed until an open approval card for `run_id` appears.
    async fn wait_open_approval(addr: std::net::SocketAddr, run_id: &str) -> String {
        for _ in 0..100 {
            let (s, feed) = call(addr, "GET", "/api/agents/feed", COOKIE_A, "").await;
            assert_eq!(s, 200, "{feed}");
            if let Some(items) = feed.get("items").and_then(Value::as_array) {
                for item in items {
                    let is_for_run = item
                        .get("links")
                        .and_then(Value::as_array)
                        .is_some_and(|links| {
                            links
                                .iter()
                                .any(|l| l.get("id").and_then(Value::as_str) == Some(run_id))
                        });
                    if is_for_run
                        && item.get("kind").and_then(Value::as_str) == Some("approval")
                        && item.pointer("/approval/state").and_then(Value::as_str) == Some("open")
                    {
                        if let Some(aid) = item.pointer("/approval/id").and_then(Value::as_str) {
                            return aid.to_owned();
                        }
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        String::new()
    }

    // Start run 1 as QA_A.
    let (s, created) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","effort":"low","approval":"ask","prompt":"Read notes.md"}"#,
    )
    .await;
    assert_eq!(s, 202, "{created}");
    let run1 = created["runId"].as_str().unwrap().to_owned();
    let aid1 = wait_open_approval(addr, &run1).await;
    assert!(!aid1.is_empty(), "timed out waiting for open approval card for run 1");

    // The app's "Waiting for you" reads this list: the one run that needs an answer, only for its
    // owner, and without a word of the card.
    let waiting = |jar: &'static str| async move {
        let (s, v) = call(
            addr,
            "GET",
            "/api/agents/runs?state=needs-input&archived=0&limit=100",
            jar,
            "",
        )
        .await;
        assert_eq!(s, 200, "{v}");
        v["runs"].as_array().unwrap().clone()
    };
    let mut open = Vec::new();
    for _ in 0..100 {
        open = waiting(COOKIE_A).await;
        if !open.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0]["id"], json!(run1));
    assert_eq!(open[0]["state"], "needs-input");
    for field in ["title", "channel", "createdAt", "archived"] {
        assert!(!open[0][field].is_null(), "{field}: {open:?}");
    }
    for field in ["approval", "action", "detail", "arguments", "body"] {
        assert!(open[0].get(field).is_none(), "{field}: {open:?}");
    }
    assert!(
        waiting(COOKIE_B).await.is_empty(),
        "another account's question must not be listed"
    );

    // 1. Another allowed user (QA_B) gets 404 and cannot resolve QA_A's pending approval.
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/approvals/{aid1}"),
        COOKIE_B,
        r#"{"choice":"approve"}"#,
    )
    .await;
    assert_eq!(s, 404, "another allowed user must get 404 on QA_A's pending approval");

    // 2. Owner (QA_A) approves -> 200 {"state":"approved"}.
    let (s, v) = call(
        addr,
        "POST",
        &format!("/api/agents/approvals/{aid1}"),
        COOKIE_A,
        r#"{"choice":"approve"}"#,
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["state"], "approved");

    // 3. Replay of the same approval id by owner -> 404.
    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/approvals/{aid1}"),
        COOKIE_A,
        r#"{"choice":"approve"}"#,
    )
    .await;
    assert_eq!(s, 404, "replay of decided approval must return 404");
    let mut left = waiting(COOKIE_A).await;
    for _ in 0..100 {
        if left.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        left = waiting(COOKIE_A).await;
    }
    assert!(left.is_empty(), "answered, but still listed: {left:?}");

    // Wait for run 1 to complete so QA_A can start run 2.
    let mut run1_done = false;
    for _ in 0..100 {
        let (s, r) = call(addr, "GET", &format!("/api/agents/runs/{run1}"), COOKIE_A, "").await;
        assert_eq!(s, 200, "{r}");
        if r.get("state").and_then(Value::as_str) == Some("done") {
            run1_done = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(run1_done, "run 1 should finish after approval");

    // 4. Start run 2, cancel it while approval is open, then answer -> 404.
    let (s, created2) = call(
        addr,
        "POST",
        "/api/agents/runs",
        COOKIE_A,
        r#"{"kind":"task","effort":"low","approval":"ask","prompt":"Read notes.md again"}"#,
    )
    .await;
    assert_eq!(s, 202, "{created2}");
    let run2 = created2["runId"].as_str().unwrap().to_owned();
    let aid2 = wait_open_approval(addr, &run2).await;
    assert!(!aid2.is_empty(), "timed out waiting for open approval card for run 2");

    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/runs/{run2}/cancel"),
        COOKIE_A,
        "{}",
    )
    .await;
    assert_eq!(s, 200);

    let (s, _) = call(
        addr,
        "POST",
        &format!("/api/agents/approvals/{aid2}"),
        COOKIE_A,
        r#"{"choice":"approve"}"#,
    )
    .await;
    assert_eq!(s, 404, "answer after cancel must return 404");

    let _ = stop.send(());
    let _ = router_stop.send(());
}

#[tokio::test]
async fn legacy_briefing_put_preserves_richer_rule_on_enabled_toggle_and_409_on_flatten() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[("NOEVIA_AGENTS_FEED", "1")]).await;
    allow_a(addr).await;

    // Create a richer brief via the schedules API (`0 8,18 * * *`).
    let (s, created) = call(
        addr,
        "POST",
        "/api/agents/schedules",
        COOKIE_A,
        r#"{"kind":"brief","rule":"0 8,18 * * *","timezone":"UTC","enabled":true}"#,
    )
    .await;
    assert_eq!(s, 201, "create richer brief failed: {created}");

    // Old PUT toggling only `enabled` -> 200 and keeps `0 8,18 * * *` intact.
    let (s, toggled) = call(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        COOKIE_A,
        r#"{"enabled":false}"#,
    )
    .await;
    assert_eq!(s, 200, "enabled-only legacy PUT must succeed: {toggled}");
    let (s, listed) = call(addr, "GET", "/api/agents/schedules", COOKIE_A, "").await;
    assert_eq!(s, 200);
    let brief = listed["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "brief")
        .unwrap();
    assert_eq!(brief["rule"], "0 8,18 * * *");
    assert_eq!(brief["enabled"], false);

    // Old PUT attempting to change hour/days -> 409 Conflict, stored rule preserved.
    let (s, conflict) = call(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        COOKIE_A,
        r#"{"hour":9,"minute":0,"days":[1,2,3,4,5]}"#,
    )
    .await;
    assert_eq!(s, 409, "flattening richer brief via legacy PUT must return 409: {conflict}");
    assert_eq!(conflict["code"], "schedule_not_legacy");

    let (s, listed2) = call(addr, "GET", "/api/agents/schedules", COOKIE_A, "").await;
    assert_eq!(s, 200);
    let brief2 = listed2["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "brief")
        .unwrap();
    assert_eq!(brief2["rule"], "0 8,18 * * *");
    assert_eq!(brief2["enabled"], false);

    let _ = stop.send(());
}
