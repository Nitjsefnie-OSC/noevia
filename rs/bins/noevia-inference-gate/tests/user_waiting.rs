//! `GET /gate/v1/user-waiting`: the one number an agent reads with its own lane token.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use std::sync::Arc;
use std::time::Duration;
use support::*;

const CODE: &str = "route-code";
const USER_SECRET: &str = "synthetic-user-secret";
const AGENT_SECRET: &str = "synthetic-agent-secret";
const PATH: &str = "/gate/v1/user-waiting";

async fn setup() -> (FakeRouter, GateHandle) {
    let router = FakeRouter::start(&[(CODE, St::Loaded, false)], FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 1;
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.admin_token = Some(ADMIN.into());
    let gate = start_gate(cfg).await;
    (router, gate)
}

fn spawn_chat(gate: &Arc<GateHandle>, class: &'static str, token: &'static str, chunks: u64) {
    let gate = Arc::clone(gate);
    tokio::spawn(async move {
        let resp = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", class)
            .header("x-noevia-class-token", token)
            .body(chat_body(CODE, chunks, 100))
            .send()
            .await
            .unwrap();
        let _ = resp.text().await;
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_agent_token_reads_only_the_count_of_people_waiting() {
    let (_router, gate) = setup().await;
    let gate = Arc::new(gate);
    spawn_chat(&gate, "agent", AGENT_SECRET, 20);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let ask = || async {
        let resp = client()
            .get(gate.url(PATH))
            .header("x-noevia-class-token", AGENT_SECRET)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        json_of(resp).await
    };
    let none = ask().await;
    assert_eq!(none, serde_json::json!({ "userWaiting": 0 }));
    spawn_chat(&gate, "user", USER_SECRET, 2);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let one = ask().await;
    assert_eq!(
        one,
        serde_json::json!({ "userWaiting": 1 }),
        "exactly the count: {one}"
    );
    assert_eq!(one.as_object().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_admin_token_may_read_it_and_every_other_credential_may_not() {
    let (_router, gate) = setup().await;
    let admin = client()
        .get(gate.url(PATH))
        .header("x-noevia-gate-admin", ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(admin.status().as_u16(), 200);
    assert_eq!(
        json_of(admin).await,
        serde_json::json!({ "userWaiting": 0 })
    );
    let none = client().get(gate.url(PATH)).send().await.unwrap();
    assert_eq!(none.status().as_u16(), 401, "no token");
    for (name, value) in [
        ("x-noevia-class-token", USER_SECRET),
        ("x-noevia-class-token", "wrong-token"),
        ("x-noevia-gate-admin", "wrong-admin"),
    ] {
        let r = client()
            .get(gate.url(PATH))
            .header(name, value)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let body = r.text().await.unwrap();
        assert!(status == 403 || status == 401, "{name}: {status}");
        assert!(!body.contains("userWaiting"), "{name}: {body}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_agent_token_does_not_open_the_admin_surface() {
    let (_router, gate) = setup().await;
    for path in ["/internal/queue", "/gate/v1/queue"] {
        let r = client()
            .get(gate.url(path))
            .header("x-noevia-class-token", AGENT_SECRET)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 403, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_endpoint_is_rate_limited() {
    let (_router, gate) = setup().await;
    let mut limited = false;
    for _ in 0..60 {
        let r = client()
            .get(gate.url(PATH))
            .header("x-noevia-class-token", AGENT_SECRET)
            .send()
            .await
            .unwrap();
        if r.status().as_u16() == 429 {
            assert_eq!(r.headers().get("retry-after").unwrap(), "1");
            limited = true;
            break;
        }
    }
    assert!(limited, "60 asks in a moment must hit the limit");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let r = client()
        .get(gate.url(PATH))
        .header("x-noevia-class-token", AGENT_SECRET)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "a new second, a new window");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn user_active_is_true_while_a_person_is_answered_and_needs_the_same_token() {
    let (_router, gate) = setup().await;
    let gate = Arc::new(gate);
    let ask = || async {
        let resp = client()
            .get(gate.url("/gate/v1/user-active"))
            .header("x-noevia-class-token", AGENT_SECRET)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        json_of(resp).await
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(ask().await, serde_json::json!({ "userActive": false }));
    // Running, not waiting: the slot is free, so the count of people waiting stays zero.
    spawn_chat(&gate, "user", USER_SECRET, 20);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(ask().await, serde_json::json!({ "userActive": true }));
    for (value, want) in [(None, 401), (Some(USER_SECRET), 403), (Some("wrong"), 403)] {
        let mut req = client().get(gate.url("/gate/v1/user-active"));
        if let Some(v) = value {
            req = req.header("x-noevia-class-token", v);
        }
        assert_eq!(
            req.send().await.unwrap().status().as_u16(),
            want,
            "{value:?}"
        );
    }
}
