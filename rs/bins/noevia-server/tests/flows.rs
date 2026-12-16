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
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const ADMIN: &str = "cowork_session=session-admin; cowork_csrf=csrf";
const MEMBER: &str = "cowork_session=session-member; cowork_csrf=csrf";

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
    tokio::spawn(async move {
        let _ = serve(listener, app, Limits::default(), std::future::pending()).await;
    });
    addr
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

#[tokio::test]
async fn flows_are_admin_only_saved_run_and_kept_with_step_results() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let addr = front(dir.path(), Some("1")).await;
    let new = definition();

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
    let new = definition();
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
    let (st, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&needy), true).await;
    assert_eq!(st, 201, "{body}");
    let item = format!("/api/flows/{}/schedule", body["id"].as_str().unwrap());
    let (st, body) = send(addr, "PUT", &item, Some(ADMIN), Some(&daily), true).await;
    assert_eq!(st, 400, "{body}");

    let new = definition();
    let (_, body) = send(addr, "POST", "/api/flows", Some(ADMIN), Some(&new), true).await;
    let id = body["id"].as_str().unwrap().to_string();
    let item = format!("/api/flows/{id}");
    let schedule = format!("{item}/schedule");
    let (st, body) = send(addr, "PUT", &schedule, Some(ADMIN), Some(&daily), true).await;
    assert_eq!(st, 200, "{body}");
    // Nor can an edit take the default away from a workflow that has a timetable.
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
