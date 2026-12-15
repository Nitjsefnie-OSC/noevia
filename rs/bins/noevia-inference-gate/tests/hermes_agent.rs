//! The Hermes instance's own agent credential (`INFERENCE_GATE_HERMES_AGENT_TOKEN`): the agent
//! ceiling, and it may read the people-waiting count, like the shared agent token. Its own secret,
//! so unsetting it revokes the Hermes instance alone; its requests are logged as `hermes-agent`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

const CODE: &str = "route-code";
const USER_SECRET: &str = "synthetic-user-secret";
const AGENT_SECRET: &str = "synthetic-agent-secret";
const HERMES_SECRET: &str = "synthetic-hermes-agent-secret";
const WAITING: &str = "/gate/v1/user-waiting";

type Logs = Arc<Mutex<Vec<serde_json::Value>>>;

async fn setup(hermes: Option<&str>) -> (FakeRouter, Arc<GateHandle>, Logs) {
    let router = FakeRouter::start(&[(CODE, St::Loaded, false)], FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 1;
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = hermes.map(str::to_owned);
    cfg.admin_token = Some(ADMIN.into());
    let logs: Logs = Arc::default();
    let sink = Arc::clone(&logs);
    cfg.log_sink = Some(Arc::new(move |ev| sink.lock().unwrap().push(ev.clone())));
    (router, Arc::new(start_gate(cfg).await), logs)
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

async fn waiting_with(gate: &GateHandle, token: &str) -> (u16, String) {
    let r = client()
        .get(gate.url(WAITING))
        .header("x-noevia-class-token", token)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_hermes_agent_token_is_the_agent_lane_and_reads_the_queue() {
    let (_router, gate, logs) = setup(Some(HERMES_SECRET)).await;
    assert_eq!(waiting_with(&gate, HERMES_SECRET).await.0, 200);
    spawn_chat(&gate, "agent", HERMES_SECRET, 20);
    tokio::time::sleep(Duration::from_millis(150)).await;
    // Asking for `user` with the Hermes credential is capped at `agent`: not a person waiting.
    spawn_chat(&gate, "user", HERMES_SECRET, 2);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (status, body) = waiting_with(&gate, HERMES_SECRET).await;
    assert_eq!((status, body.as_str()), (200, r#"{"userWaiting":0}"#));
    spawn_chat(&gate, "user", USER_SECRET, 2);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (_, body) = waiting_with(&gate, HERMES_SECRET).await;
    assert_eq!(body, r#"{"userWaiting":1}"#);
    let logs = logs.lock().unwrap();
    let labelled: Vec<_> = logs
        .iter()
        .filter(|l| l["event"] == "gate.request" && l["lane"] == "hermes-agent")
        .collect();
    assert_eq!(
        labelled.len(),
        2,
        "two Hermes requests, two labelled lines: {logs:?}"
    );
    assert!(labelled
        .iter()
        .all(|l| l["class"] == "agent" && l["model"] == CODE));
    let all = serde_json::to_string(&*logs).unwrap();
    assert!(
        !all.contains(HERMES_SECRET) && !all.contains(USER_SECRET),
        "{all}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unset_the_hermes_agent_token_is_revoked_alone() {
    let (_router, gate, logs) = setup(None).await;
    let (status, body) = waiting_with(&gate, HERMES_SECRET).await;
    assert_eq!(status, 403, "{body}");
    assert!(!body.contains("userWaiting"), "{body}");
    // The shared agent token still reads it, and the revoked secret is not labelled hermes-agent.
    assert_eq!(waiting_with(&gate, AGENT_SECRET).await.0, 200);
    let gate2 = Arc::clone(&gate);
    spawn_chat(&gate2, "agent", HERMES_SECRET, 1);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !logs
            .lock()
            .unwrap()
            .iter()
            .any(|l| l["lane"] == "hermes-agent"),
        "a revoked credential is not the Hermes lane"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_hermes_agent_token_opens_no_admin_surface() {
    let (_router, gate, _logs) = setup(Some(HERMES_SECRET)).await;
    for path in ["/internal/queue", "/gate/v1/queue"] {
        let r = client()
            .get(gate.url(path))
            .header("x-noevia-class-token", HERMES_SECRET)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 403, "{path}");
    }
}
