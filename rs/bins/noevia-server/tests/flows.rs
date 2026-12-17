//! `/api/flows/*` end to end on a real front: who may call it, saving, running and the history.
//! Synthetic data only; no model engine and no network.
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
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const ADMIN: &str = "cowork_session=session-admin; cowork_csrf=csrf";
const MEMBER: &str = "cowork_session=session-member; cowork_csrf=csrf";
const ADMIN_B: &str = "cowork_session=session-admin-b; cowork_csrf=csrf";

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn seed(dir: &std::path::Path) {
    let db = Connection::open(server_store::db_path(dir)).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, name, role, token) in [
        (
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "ada",
            "admin",
            "session-admin",
        ),
        (
            "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            "bob",
            "member",
            "session-member",
        ),
        (
            "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
            "cara",
            "admin",
            "session-admin-b",
        ),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,?2,'Synthetic',?3,'x',?1,1,1)",
            (uid, name, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
    }
}

async fn front(dir: &std::path::Path, flag: Option<&str>) -> SocketAddr {
    front_and_app(dir, flag).await.0
}

async fn front_and_app(dir: &std::path::Path, flag: Option<&str>) -> (SocketAddr, Arc<App>) {
    let dir_s = dir.to_string_lossy().to_string();
    let cfg = Config::from_lookup(|k| match k {
        "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".to_string()),
        "UI_DATA_DIR" => Some(dir_s.clone()),
        "NOEVIA_FEATURE_NATIVE_WORKFLOWS" => flag.map(str::to_string),
        _ => None,
    })
    .unwrap();
    let app = App::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = Arc::clone(&app);
    tokio::spawn(async move {
        let _ = serve(listener, served, Limits::default(), std::future::pending()).await;
    });
    (addr, app)
}

async fn send(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: Option<&Value>,
    csrf: bool,
) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
        if method != "GET" && csrf {
            req.push_str(&format!("X-CSRF-Token: csrf\r\nOrigin: http://{addr}\r\n"));
        }
    }
    if !body.is_empty() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn definition() -> Value {
    json!({"definition": {
        "name": "Echo",
        "inputs": [{"name": "word", "default": "hello"}],
        "steps": [
            {"id": "shout", "name": "Say it", "kind": "transform", "op": "text", "input": "You said {{input.word}}"}
        ]
    }})
}

/// By hand, against a real model server: the ready-made workflows run end to end. It uses the model
/// that is already loaded and never loads one.
///
///     NOEVIA_TEST_ROUTER=http://host:port/v1 NOEVIA_TEST_DEFINITIONS=starters.json \
///       cargo test -p noevia-server --test flows -- --ignored --nocapture
///
/// The file is `web/contracts/flow-starters.json` (give its full path).
/// The same body carrying what the review of it returned, as the page sends a save.
async fn reviewed(addr: SocketAddr, body: &Value) -> Value {
    let (st, view) = send(
        addr,
        "POST",
        "/api/flows/review",
        Some(ADMIN),
        Some(body),
        true,
    )
    .await;
    assert_eq!(st, 200, "{view}");
    let mut body = body.clone();
    body["digest"] = view["digest"].clone();
    body
}

#[tokio::test]
#[ignore = "needs a model server"]
async fn the_ready_made_workflows_run_on_a_real_model() {
    let router = std::env::var("NOEVIA_TEST_ROUTER").expect("NOEVIA_TEST_ROUTER");
    let file = std::env::var("NOEVIA_TEST_DEFINITIONS").expect("NOEVIA_TEST_DEFINITIONS");
    let definitions: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let dir_s = dir.path().to_string_lossy().to_string();
    let cfg = Config::from_lookup(|k| match k {
        "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".to_string()),
        "UI_DATA_DIR" => Some(dir_s.clone()),
        "NOEVIA_FEATURE_NATIVE_WORKFLOWS" | "NOEVIA_AGENTS_FEED" => Some("1".to_string()),
        "MODEL_MANAGER_KIND" => Some("llamacpp".to_string()),
        "MODEL_MANAGER_BASE_URL" => Some(router.clone()),
        _ => None,
    })
    .unwrap();
    let app = App::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = serve(listener, app, Limits::default(), std::future::pending()).await;
    });
    let mut failed = 0;
    for definition in definitions {
        let new = reviewed(addr, &json!({ "definition": definition })).await;
        let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&new), true).await;
        assert_eq!(st, 201, "{body}");
        let run = format!("/api/flows/{}/run", body["id"].as_str().unwrap());
        let zone = json!({ "timezone": "America/New_York" });
        let (st, body) = send(addr, "POST", &run, Some(ADMIN), Some(&zone), true).await;
        assert_eq!(st, 202, "{body}");
        let one = format!("/api/flows/runs/{}", body["runId"].as_str().unwrap());
        let started = std::time::Instant::now();
        let detail = loop {
            let (_, detail) = send(addr, "GET", &one, Some(ADMIN), None, true).await;
            let state = detail["run"]["state"].as_str().unwrap_or("").to_string();
            if !matches!(state.as_str(), "queued" | "running") {
                break detail;
            }
            assert!(started.elapsed() < Duration::from_secs(600), "{detail}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        println!(
            "=== {} · {} · {:.1}s",
            definition_name(&new),
            detail["run"]["state"],
            started.elapsed().as_secs_f64()
        );
        for step in detail["steps"].as_array().into_iter().flatten() {
            let text = step["error"].as_str().or(step["output"].as_str());
            println!(
                "--- {} {}: {}",
                step["name"],
                step["state"],
                text.unwrap_or("").chars().take(900).collect::<String>()
            );
        }
        failed += usize::from(detail["run"]["state"] != "succeeded");
    }
    assert_eq!(failed, 0, "see the output above");
}

fn definition_name(new: &Value) -> &str {
    new["definition"]["name"].as_str().unwrap_or("")
}

#[tokio::test]
async fn flows_are_admin_only_saved_run_and_kept_with_step_results() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let new = reviewed(addr, &definition()).await;

    assert_eq!(
        send(addr, "GET", "/api/flows", None, None, true).await.0,
        401
    );
    assert_eq!(
        send(addr, "GET", "/api/flows", Some(MEMBER), None, true)
            .await
            .0,
        403
    );
    assert_eq!(
        send(addr, "POST", "/api/flows", Some(ADMIN), Some(&new), false)
            .await
            .0,
        403
    );

    let bad = json!({"definition": {"name": "x", "steps": [
        {"id": "a", "name": "A", "kind": "http", "method": "GET", "url": "http://example.com/"}
    ]}});
    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&bad), true).await;
    assert_eq!(st, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("https://"),
        "{body}"
    );

    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&new), true).await;
    assert_eq!(st, 201, "{body}");
    let id = body["id"].as_str().unwrap().to_string();

    let run_path = format!("/api/flows/{id}/run");
    let input = json!({"input": {"word": "hi"}});
    let (st, body) = send(addr, "POST", &run_path, Some(ADMIN), Some(&input), true).await;
    assert_eq!(st, 202, "{body}");
    let run_id = body["runId"].as_str().unwrap().to_string();

    let one = format!("/api/flows/runs/{run_id}");
    let mut detail = Value::Null;
    for _ in 0..500 {
        let (st, body) = send(addr, "GET", &one, Some(ADMIN), None, true).await;
        assert_eq!(st, 200, "{body}");
        detail = body;
        if detail["run"]["state"] == "succeeded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(detail["run"]["state"], "succeeded", "{detail}");
    assert_eq!(detail["run"]["output"], "You said hi");
    assert_eq!(detail["steps"][0]["name"], "Say it");
    assert_eq!(detail["steps"][0]["state"], "succeeded");

    let (st, body) = send(addr, "GET", "/api/flows", Some(ADMIN), None, true).await;
    assert_eq!(st, 200);
    assert_eq!(body["flows"][0]["lastRun"]["id"], run_id.as_str());
    let (_, body) = send(
        addr,
        "GET",
        &format!("/api/flows/runs?flowId={id}"),
        Some(ADMIN),
        None,
        true,
    )
    .await;
    assert_eq!(body["runs"].as_array().unwrap().len(), 1);

    let off = json!({"enabled": false});
    let enabled = format!("/api/flows/{id}/enabled");
    assert_eq!(
        send(addr, "POST", &enabled, Some(ADMIN), Some(&off), true)
            .await
            .0,
        200
    );
    let item = format!("/api/flows/{id}");
    let (_, body) = send(addr, "GET", &item, Some(ADMIN), None, true).await;
    assert_eq!(body["enabled"], false);
    assert_eq!(body["definition"]["name"], "Echo");

    let cancel = format!("{one}/cancel");
    assert_eq!(
        send(addr, "POST", &cancel, Some(ADMIN), Some(&json!({})), true)
            .await
            .0,
        409
    );
    assert_eq!(
        send(addr, "DELETE", &item, Some(ADMIN), None, true).await.0,
        200
    );
    assert_eq!(
        send(addr, "GET", &one, Some(ADMIN), None, true).await.0,
        404
    );
}

#[tokio::test]
async fn flows_answer_404_and_create_no_file_when_switched_off() {
    for flag in [None, Some("0")] {
        let dir = tempfile::tempdir().unwrap();
        seed(dir.path());
        let addr = front(dir.path(), flag).await;
        assert_eq!(
            send(addr, "GET", "/api/flows", None, None, true).await.0,
            401
        );
        assert_eq!(
            send(addr, "GET", "/api/flows", Some(ADMIN), None, true)
                .await
                .0,
            404
        );
        let id = "0".repeat(32);
        assert_eq!(call(addr, &id, Some("nwh_x"), "").await.0, 404);
        assert!(!dir.path().join("workflows.db").exists());
    }
}

/// A webhook call: no cookie, the secret (if any) as a bearer token.
async fn call(addr: SocketAddr, id: &str, secret: Option<&str>, body: &str) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req =
        format!("POST /api/flows/hooks/{id} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(secret) = secret {
        req.push_str(&format!("Authorization: Bearer {secret}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    // A refused body may close the connection before all of it is taken.
    let _ = s.read_to_end(&mut out).await;
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_schedule_is_checked_and_a_webhook_runs_only_with_its_secret() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let new = reviewed(addr, &definition()).await;
    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&new), true).await;
    assert_eq!(st, 201, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    let item = format!("/api/flows/{id}");

    let schedule = format!("{item}/schedule");
    for bad in [
        json!({"cron": "* * * * *", "timezone": "UTC"}),
        json!({"cron": "0 8 * * *", "timezone": "Mars/Base"}),
        json!({"cron": "not a rule", "timezone": "UTC"}),
    ] {
        let (st, body) = send(addr, "PUT", &schedule, Some(ADMIN), Some(&bad), true).await;
        assert_eq!(st, 400, "{body}");
    }
    let daily = json!({"cron": "0 8 * * *", "timezone": "America/New_York"});
    assert_eq!(
        send(addr, "PUT", &schedule, Some(MEMBER), Some(&daily), true)
            .await
            .0,
        403
    );
    assert_eq!(
        send(addr, "PUT", &schedule, Some(ADMIN), Some(&daily), false)
            .await
            .0,
        403
    );
    let (st, body) = send(addr, "PUT", &schedule, Some(ADMIN), Some(&daily), true).await;
    assert_eq!(st, 200, "{body}");
    let (_, view) = send(addr, "GET", &item, Some(ADMIN), None, true).await;
    assert_eq!(view["schedule"]["cron"], "0 8 * * *");
    assert!(view["schedule"]["nextRunAt"].as_i64().unwrap() > noevia_server::identity::now_ms());
    assert_eq!(view["hasHook"], false);

    let hook = format!("{item}/hook");
    assert_eq!(
        send(addr, "POST", &hook, Some(MEMBER), Some(&json!({})), true)
            .await
            .0,
        403
    );
    let (st, body) = send(addr, "POST", &hook, Some(ADMIN), Some(&json!({})), true).await;
    assert_eq!(st, 201, "{body}");
    let secret = body["secret"].as_str().unwrap().to_string();
    assert_eq!(body["path"], format!("/api/flows/hooks/{id}"));
    let (_, view) = send(addr, "GET", &item, Some(ADMIN), None, true).await;
    assert_eq!(view["hasHook"], true);
    assert!(
        !view.to_string().contains("nwh_"),
        "the secret is shown once only"
    );

    assert_eq!(call(addr, &id, None, "").await.0, 404);
    assert_eq!(call(addr, &id, Some("nwh_wrong"), "").await.0, 404);
    let large = "x".repeat(17 * 1024);
    // Without the secret a large body is not even read.
    assert_eq!(call(addr, &id, Some("nwh_wrong"), &large).await.0, 404);
    assert_eq!(call(addr, &id, Some(&secret), &large).await.0, 413);
    assert_eq!(
        call(addr, &id, Some(&secret), r#"{"other":1}"#).await.0,
        400
    );
    assert_eq!(
        call(addr, &id, Some(&secret), r#"{"input":{"nope":"x"}}"#)
            .await
            .0,
        400
    );
    let (st, body) = call(addr, &id, Some(&secret), r#"{"input":{"word":"hook"}}"#).await;
    assert_eq!(st, 202, "{body}");
    let one = format!("/api/flows/runs/{}", body["runId"].as_str().unwrap());
    let mut detail = Value::Null;
    for _ in 0..500 {
        detail = send(addr, "GET", &one, Some(ADMIN), None, true).await.1;
        if detail["run"]["state"] == "succeeded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(detail["run"]["trigger"], "webhook", "{detail}");
    assert_eq!(detail["run"]["output"], "You said hook");

    let enabled = format!("{item}/enabled");
    let off = json!({"enabled": false});
    assert_eq!(
        send(addr, "POST", &enabled, Some(ADMIN), Some(&off), true)
            .await
            .0,
        200
    );
    assert_eq!(call(addr, &id, Some(&secret), "").await.0, 409);
    assert_eq!(
        send(addr, "DELETE", &hook, Some(ADMIN), None, true).await.0,
        200
    );
    assert_eq!(call(addr, &id, Some(&secret), "").await.0, 404);
}

#[tokio::test]
async fn timetables_need_defaults_secrets_are_digests_and_only_the_leader_answers_webhooks() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let daily = json!({"cron": "0 8 * * *", "timezone": "UTC"});

    let mut needy = definition();
    needy["definition"]["inputs"][0]["default"] = json!("");
    let needy = reviewed(addr, &needy).await;
    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&needy), true).await;
    assert_eq!(st, 201, "{body}");
    let item = format!("/api/flows/{}/schedule", body["id"].as_str().unwrap());
    let (st, body) = send(addr, "PUT", &item, Some(ADMIN), Some(&daily), true).await;
    assert_eq!(st, 400, "{body}");

    let new = reviewed(addr, &definition()).await;
    let (_, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&new), true).await;
    let id = body["id"].as_str().unwrap().to_string();
    let item = format!("/api/flows/{id}");
    let schedule = format!("{item}/schedule");
    let (st, body) = send(addr, "PUT", &schedule, Some(ADMIN), Some(&daily), true).await;
    assert_eq!(st, 200, "{body}");
    // Nor can an edit take the default away from a workflow that has a timetable.
    let needy = reviewed(addr, &json!({"definition": needy["definition"], "id": id})).await;
    assert_eq!(
        send(addr, "PUT", &item, Some(ADMIN), Some(&needy), true)
            .await
            .0,
        400
    );

    // Times that passed while it was off are not made up.
    let enabled = format!("{item}/enabled");
    let off = json!({"enabled": false});
    assert_eq!(
        send(addr, "POST", &enabled, Some(ADMIN), Some(&off), true)
            .await
            .0,
        200
    );
    let db = Connection::open(dir.path().join("workflows.db")).unwrap();
    db.execute("UPDATE workflows SET next_run_at=1 WHERE id=?1", [&id])
        .unwrap();
    let on = json!({"enabled": true});
    let (st, body) = send(addr, "POST", &enabled, Some(ADMIN), Some(&on), true).await;
    assert_eq!(
        (st, &body["scheduleRemoved"]),
        (200, &json!(false)),
        "{body}"
    );
    let (_, view) = send(addr, "GET", &item, Some(ADMIN), None, true).await;
    assert!(view["schedule"]["nextRunAt"].as_i64().unwrap() > noevia_server::identity::now_ms());

    let hook = format!("{item}/hook");
    let (_, body) = send(addr, "POST", &hook, Some(ADMIN), Some(&json!({})), true).await;
    let secret = body["secret"].as_str().unwrap().to_string();
    let stored: String = db
        .query_row("SELECT hook_hash FROM workflows WHERE id=?1", [&id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored, hex(&secret));
    for file in ["workflows.db", "workflows.db-wal"] {
        let bytes = std::fs::read(dir.path().join(file)).unwrap_or_default();
        assert!(
            !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "{file} holds the secret"
        );
    }

    // A second front, as in a release swap: it answers the webhook, and starts nothing.
    let second = front(dir.path(), Some("1")).await;
    let (st, body) = call(second, &id, Some(&secret), "").await;
    assert_eq!(st, 503, "{body}");
}

/// A workflow with a web address: its id and secret.
async fn with_hook(addr: SocketAddr) -> (String, String) {
    let new = reviewed(addr, &definition()).await;
    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&new), true).await;
    assert_eq!(st, 201, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    let hook = format!("/api/flows/{id}/hook");
    let (st, body) = send(addr, "POST", &hook, Some(ADMIN), Some(&json!({})), true).await;
    assert_eq!(st, 201, "{body}");
    (id, body["secret"].as_str().unwrap().to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bad_calls_do_not_lock_out_the_real_caller() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let (addr, app) = front_and_app(dir.path(), Some("1")).await;
    let svc = app.flows.clone().unwrap();
    let (id, secret) = with_hook(addr).await;

    // Every check busy: the call waits its turn.
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(svc.hook_slot().await.unwrap());
    }
    let waiting = tokio::spawn({
        let (id, secret) = (id.clone(), secret.clone());
        async move { call(addr, &id, Some(&secret), "").await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished());
    drop(held);
    let (st, body) = waiting.await.unwrap();
    assert_eq!(st, 202, "{body}");

    // Forty callers hammering with a wrong secret.
    let stop = Arc::new(AtomicBool::new(false));
    let flood: Vec<_> = (0..40)
        .map(|_| {
            let (id, stop) = (id.clone(), Arc::clone(&stop));
            tokio::spawn(async move {
                while !stop.load(Ordering::Relaxed) {
                    call(addr, &id, Some("nwh_wrong"), "").await;
                }
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    for n in 0..5 {
        let (st, body) = call(addr, &id, Some(&secret), "").await;
        // 409: an earlier run is still going, which also means the secret was accepted.
        assert!(st == 202 || st == 409, "call {n}: {st} {body}");
    }
    stop.store(true, Ordering::Relaxed);
    for task in flood {
        task.await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_webhook_call_gives_up_when_no_check_comes_free() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let (addr, app) = front_and_app(dir.path(), Some("1")).await;
    let svc = app.flows.clone().unwrap();
    let (id, secret) = with_hook(addr).await;
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(svc.hook_slot().await.unwrap());
    }

    // Sixty-four may wait; the next is refused at once.
    let waiting: Vec<_> = (0..64)
        .map(|_| {
            let id = id.clone();
            tokio::spawn(async move { call(addr, &id, Some("nwh_wrong"), "").await.0 })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let asked = std::time::Instant::now();
    assert_eq!(call(addr, &id, Some(&secret), "").await.0, 429);
    assert!(
        asked.elapsed() < Duration::from_secs(1),
        "{:?}",
        asked.elapsed()
    );
    // Those that waited give up after two seconds.
    for task in waiting {
        assert_eq!(task.await.unwrap(), 429);
    }
    let asked = std::time::Instant::now();
    assert_eq!(call(addr, &id, Some(&secret), "").await.0, 429);
    assert!(asked.elapsed() >= Duration::from_secs(2));
}

#[tokio::test]
async fn a_webhook_body_that_never_ends_is_cut_off() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let (id, secret) = with_hook(addr).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "POST /api/flows/hooks/{id} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {secret}\r\nContent-Length: 100\r\n\r\n{{"
    );
    s.write_all(head.as_bytes()).await.unwrap();
    let asked = std::time::Instant::now();
    let mut reply = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(20), s.read(&mut reply))
        .await
        .expect("no answer to a stalled body")
        .unwrap();
    let text = String::from_utf8_lossy(&reply[..n]);
    assert!(text.starts_with("HTTP/1.1 408"), "{text}");
    assert!(asked.elapsed() >= Duration::from_secs(9));
}

/// One thread, so a database wait on it would stall every other request.
#[tokio::test]
async fn a_webhook_start_waiting_on_the_database_does_not_stall_the_front() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let (id, secret) = with_hook(addr).await;
    let db = Connection::open(dir.path().join("workflows.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let starting = tokio::spawn({
        let (id, secret) = (id.clone(), secret.clone());
        async move { call(addr, &id, Some(&secret), "").await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!starting.is_finished(), "the run was not held back");
    let asked = std::time::Instant::now();
    // A request that needs no database: the workflow store is one connection, and it is busy.
    // Signed out, so it is answered from the sessions table alone.
    let refused = send(addr, "GET", "/api/flows", None, None, true).await.0;
    assert_eq!(refused, 401);
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "{:?}",
        asked.elapsed()
    );
    db.execute_batch("COMMIT").unwrap();
    let (st, body) = starting.await.unwrap();
    assert_eq!(st, 202, "{body}");
}

#[tokio::test]
async fn switching_back_on_drops_a_timetable_that_has_nobody_to_ask() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let mut needy = definition();
    needy["definition"]["inputs"][0]["default"] = json!("");
    let needy = reviewed(addr, &needy).await;
    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&needy), true).await;
    assert_eq!(st, 201, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    let item = format!("/api/flows/{id}");
    let enabled = format!("{item}/enabled");
    let off = json!({"enabled": false});
    let (st, _) = send(addr, "POST", &enabled, Some(ADMIN), Some(&off), true).await;
    assert_eq!(st, 200);
    // As saved by a build that did not ask for defaults.
    let later = noevia_server::identity::now_ms() + 3_600_000;
    let kept = server_workflows::Store::open(dir.path())
        .unwrap()
        .set_schedule(
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            &id,
            Some(("0 8 * * *", "UTC", later)),
            noevia_server::identity::now_ms(),
        )
        .unwrap();
    assert!(kept);
    let on = json!({"enabled": true});
    let (st, body) = send(addr, "POST", &enabled, Some(ADMIN), Some(&on), true).await;
    assert_eq!(
        (st, &body["scheduleRemoved"]),
        (200, &json!(true)),
        "{body}"
    );
    let (_, view) = send(addr, "GET", &item, Some(ADMIN), None, true).await;
    assert!(view["schedule"].is_null(), "{view}");
}

#[tokio::test]
async fn only_what_was_reviewed_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let fetch = json!({"definition": {"name": "Page", "steps": [
        {"id": "get", "name": "Get", "kind": "http", "method": "GET", "url": "https://news.ycombinator.com/?key=abc"}
    ]}, "schedule": {"cron": "0 8 * * *", "timezone": "UTC"}});

    for (cookie, csrf, status) in [
        (None, true, 401),
        (Some(MEMBER), true, 403),
        (Some(ADMIN), false, 403),
    ] {
        assert_eq!(
            send(
                addr,
                "POST",
                "/api/flows/review",
                cookie,
                Some(&fetch),
                csrf
            )
            .await
            .0,
            status
        );
    }
    let (st, view) = send(
        addr,
        "POST",
        "/api/flows/review",
        Some(ADMIN),
        Some(&fetch),
        true,
    )
    .await;
    assert_eq!(st, 200, "{view}");
    assert_eq!(
        view["outbound"][0]["destination"]["host"],
        "news.ycombinator.com"
    );
    assert_eq!(view["outbound"][0]["secret"], true);
    assert!(view["schedule"]["nextRunAt"].as_i64().unwrap() > 0);

    // A host a step's result would pick is never reviewed, and so never saved.
    let steered = json!({"definition": {"name": "N", "steps": [
        {"id": "a", "name": "A", "kind": "system_check"},
        {"id": "b", "name": "B", "kind": "http", "method": "GET", "url": "https://{{steps.a}}/x"}
    ]}});
    let lan = json!({"definition": {"name": "N", "inputs": [{"name": "url", "default": "https://nas.lan/"}], "steps": [ // host-hygiene: allow local-hostname -- synthetic refused-address fixture
        {"id": "a", "name": "A", "kind": "http", "method": "GET", "url": "{{input.url}}"}
    ]}});
    for bad in [&steered, &lan] {
        for path in ["/api/flows/review", "/api/flows"] {
            let (st, body) = send(addr, "POST", path, Some(ADMIN), Some(bad), true).await;
            assert_eq!(st, 400, "{body}");
        }
    }

    // No digest, another definition or another timetable than the reviewed one.
    let mut saved = fetch.clone();
    saved["digest"] = view["digest"].clone();
    let mut other = saved.clone();
    other["definition"]["steps"][0]["url"] = json!("https://example.org/");
    let mut sooner = saved.clone();
    sooner["schedule"]["cron"] = json!("0 * * * *");
    let mut unscheduled = saved.clone();
    unscheduled["schedule"] = Value::Null;
    for wrong in [&fetch, &other, &sooner, &unscheduled] {
        let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(wrong), true).await;
        assert_eq!(st, 409, "{body}");
    }
    let (_, list) = send(addr, "GET", "/api/flows", Some(ADMIN), None, true).await;
    assert_eq!(list["flows"], json!([]));

    // What was reviewed is saved, timetable and all.
    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&saved), true).await;
    assert_eq!(st, 201, "{body}");
    let item = format!("/api/flows/{}", body["id"].as_str().unwrap());
    let (_, one) = send(addr, "GET", &item, Some(ADMIN), None, true).await;
    assert_eq!(one["schedule"]["cron"], "0 8 * * *", "{one}");

    // Another administrator cannot save what this one was shown.
    let (st, body) = send(
        addr,
        "POST",
        "/api/flows",
        Some(ADMIN_B),
        Some(&saved),
        true,
    )
    .await;
    assert_eq!(st, 409, "{body}");

    // An edit is reviewed again; the digest of the first save does not carry it.
    let edit = json!({"definition": other["definition"], "digest": view["digest"]});
    let (st, body) = send(addr, "PUT", &item, Some(ADMIN), Some(&edit), true).await;
    assert_eq!(st, 409, "{body}");
    // Nor does a review of a workflow with no timetable, or of a new one, save over this scheduled one.
    let no_id = reviewed(addr, &json!({"definition": other["definition"]})).await;
    let (st, body) = send(addr, "PUT", &item, Some(ADMIN), Some(&no_id), true).await;
    assert_eq!(st, 409, "{body}");
    let id = item.rsplit('/').next().unwrap();
    // A review of this workflow is for this workflow and the timetable it has now.
    let (st, mine) = send(
        addr,
        "POST",
        "/api/flows/review",
        Some(ADMIN),
        Some(&json!({"definition": other["definition"], "id": id})),
        true,
    )
    .await;
    assert_eq!(st, 200, "{mine}");
    assert_eq!(mine["schedule"]["cron"], "0 8 * * *", "{mine}");
    let edit = json!({"definition": other["definition"], "digest": mine["digest"]});
    // Not for another administrator's save (the workflow is not theirs to see) ...
    let (st, body) = send(addr, "PUT", &item, Some(ADMIN_B), Some(&edit), true).await;
    assert_eq!(st, 404, "{body}");
    let (st, body) = send(
        addr,
        "POST",
        "/api/flows/review",
        Some(ADMIN_B),
        Some(&json!({"definition": other["definition"], "id": id})),
        true,
    )
    .await;
    assert_eq!(st, 404, "{body}");
    // ... and not once its timetable has changed since it was shown.
    let moved = json!({"cron": "0 9 * * *", "timezone": "America/New_York"});
    let path = format!("{item}/schedule");
    let (st, body) = send(addr, "PUT", &path, Some(ADMIN), Some(&moved), true).await;
    assert_eq!(st, 200, "{body}");
    let (st, body) = send(addr, "PUT", &item, Some(ADMIN), Some(&edit), true).await;
    assert_eq!(st, 409, "{body}");
    let (_, again) = send(
        addr,
        "POST",
        "/api/flows/review",
        Some(ADMIN),
        Some(&json!({"definition": other["definition"], "id": id})),
        true,
    )
    .await;
    let edit = json!({"definition": other["definition"], "digest": again["digest"]});
    let (st, body) = send(addr, "PUT", &item, Some(ADMIN), Some(&edit), true).await;
    assert_eq!(st, 200, "{body}");
    let (_, one) = send(addr, "GET", &item, Some(ADMIN), None, true).await;
    assert_eq!(one["schedule"]["cron"], "0 9 * * *", "{one}");
}

#[tokio::test]
async fn a_webhook_cannot_choose_where_a_workflow_sends() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let new = reviewed(addr, &json!({"definition": {"name": "Send", "inputs": [
        {"name": "to", "default": "https://news.ycombinator.com/"}, {"name": "word", "default": "x"}
    ], "steps": [
        {"id": "post", "name": "Post", "kind": "http", "method": "POST", "url": "{{input.to}}", "body": "{{input.word}}"}
    ]}})).await;
    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&new), true).await;
    assert_eq!(st, 201, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    let hook = format!("/api/flows/{id}/hook");
    let (_, body) = send(addr, "POST", &hook, Some(ADMIN), Some(&json!({})), true).await;
    let secret = body["secret"].as_str().unwrap().to_string();

    let elsewhere = r#"{"input":{"word":"y","to":"https://example.org/in"}}"#;
    let (st, body) = call(addr, &id, Some(&secret), elsewhere).await;
    assert_eq!(st, 400, "{body}");
    let (_, runs) = send(addr, "GET", "/api/flows/runs", Some(ADMIN), None, true).await;
    assert_eq!(runs["runs"], json!([]));
}

#[tokio::test]
async fn drafting_and_dry_runs_are_admin_only_and_keep_nothing() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let ask = json!({"description": "Say hello each morning"});
    let attempt = definition();

    for (path, body) in [("/api/flows/draft", &ask), ("/api/flows/dry-run", &attempt)] {
        for (cookie, csrf, status) in [
            (None, true, 401),
            (Some(MEMBER), true, 403),
            (Some(ADMIN), false, 403),
        ] {
            assert_eq!(
                send(addr, "POST", path, cookie, Some(body), csrf).await.0,
                status,
                "{path}"
            );
        }
        assert_eq!(
            send(
                addr,
                "POST",
                path,
                Some(ADMIN),
                Some(&json!({"x": 1})),
                true
            )
            .await
            .0,
            400,
            "{path}"
        );
    }

    let (st, body) = send(
        addr,
        "POST",
        "/api/flows/dry-run",
        Some(ADMIN),
        Some(&attempt),
        true,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["state"], "succeeded", "{body}");
    assert_eq!(body["steps"][0]["output"], "You said hello", "{body}");

    // No model engine is set up here, and the answer says so.
    let (st, body) = send(
        addr,
        "POST",
        "/api/flows/draft",
        Some(ADMIN),
        Some(&ask),
        true,
    )
    .await;
    assert_eq!(st, 503, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("model engine"),
        "{body}"
    );

    let (_, body) = send(addr, "GET", "/api/flows", Some(ADMIN), None, true).await;
    assert_eq!(body["flows"], json!([]));
    let (_, body) = send(addr, "GET", "/api/flows/runs", Some(ADMIN), None, true).await;
    assert_eq!(body["runs"], json!([]));
}
