//! Structured per-request logging (`gate.queue`, `gate.grant`, `gate.done`) for sbstndalton/noevia#3908.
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

const MODEL: &str = "route-chat";
const USER_SECRET: &str = "synthetic-user-secret";
const AGENT_SECRET: &str = "synthetic-agent-secret";
const PROMPT_SENTINEL: &str = "SENTINEL_PROMPT_DO_NOT_LOG_9f4e2a";
const OTHER_HEADER_SENTINEL: &str = "SENTINEL_HEADER_DO_NOT_LOG_8b1c7d";

type Logs = Arc<Mutex<Vec<serde_json::Value>>>;

async fn setup(owner_hold_ms: u64) -> (FakeRouter, Arc<GateHandle>, Logs) {
    let router = FakeRouter::start(&[(MODEL, St::Loaded, false)], FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 1;
    cfg.admission.owner_hold_ms = owner_hold_ms;
    cfg.admission.max_wait_ms = 5_000;
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.tick = Duration::from_millis(20);
    let logs: Logs = Arc::default();
    let sink = Arc::clone(&logs);
    cfg.log_sink = Some(Arc::new(move |ev| sink.lock().unwrap().push(ev.clone())));
    (router, Arc::new(start_gate(cfg).await), logs)
}

fn chat_body_with_prompt(model: &str, chunks: u64, chunk_ms: u64, prompt: &str) -> String {
    serde_json::json!({
        "model": model,
        "stream": true,
        "messages": [{ "role": "user", "content": prompt }],
        "fake_chunks": chunks,
        "fake_chunk_ms": chunk_ms,
    })
    .to_string()
}

fn events(logs: &Logs, name: &str) -> Vec<serde_json::Value> {
    logs.lock()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == name)
        .cloned()
        .collect()
}

async fn wait_for_event(
    logs: &Logs,
    name: &str,
    pred: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(found) = logs
            .lock()
            .unwrap()
            .iter()
            .find(|e| e["event"] == name && pred(e))
            .cloned()
        {
            return found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {name}; logs={:?}",
            *logs.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

fn assert_no_secrets_or_prompt(logs: &Logs, extra_forbidden: &[&str]) {
    for ev in logs.lock().unwrap().iter() {
        let raw = ev.to_string();
        assert!(!raw.contains(PROMPT_SENTINEL), "prompt leaked in {raw}");
        assert!(
            !raw.contains(OTHER_HEADER_SENTINEL),
            "extra header leaked in {raw}"
        );
        assert!(!raw.contains(USER_SECRET), "user token leaked in {raw}");
        assert!(!raw.contains(AGENT_SECRET), "agent token leaked in {raw}");
        for s in extra_forbidden {
            assert!(!raw.contains(s), "forbidden text {s:?} leaked in {raw}");
        }
    }
}

#[tokio::test]
async fn queued_request_logs_class_client_ticket_grant_and_done_without_prompt() {
    let (_router, gate, logs) = setup(0).await;

    let g1 = Arc::clone(&gate);
    let user_task = tokio::spawn(async move {
        let resp = client()
            .post(g1.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .header("x-noevia-client", "web-ui")
            .header("x-noevia-ticket", "t-user-1")
            .header("x-unrelated-header", OTHER_HEADER_SENTINEL)
            .body(chat_body_with_prompt(MODEL, 5, 40, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let _ = resp.text().await.unwrap();
    });

    // Wait until the user request holds the only slot so the agent request queues.
    tokio::time::sleep(Duration::from_millis(60)).await;

    let g2 = Arc::clone(&gate);
    let agent_task = tokio::spawn(async move {
        let resp = client()
            .post(g2.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .header("x-noevia-client", "hermes-loop")
            .header("x-noevia-ticket", "t-agent-1")
            .header("x-unrelated-header", OTHER_HEADER_SENTINEL)
            .body(chat_body_with_prompt(MODEL, 2, 10, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let _ = resp.text().await.unwrap();
    });

    user_task.await.unwrap();
    agent_task.await.unwrap();

    let queued = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-agent-1").await;
    assert_eq!(queued["model"], MODEL);
    assert!(queued["position"].as_u64().unwrap() >= 1);
    assert_eq!(queued["class"], "agent");
    assert_eq!(queued["client"], "hermes-loop");
    assert_eq!(queued["ticket"], "t-agent-1");

    let granted = wait_for_event(&logs, "gate.grant", |e| e["ticket"] == "t-agent-1").await;
    assert_eq!(granted["model"], MODEL);
    assert!(granted["waited_ms"].is_u64());
    assert_eq!(granted["class"], "agent");
    assert_eq!(granted["client"], "hermes-loop");
    assert_eq!(granted["ticket"], "t-agent-1");
    assert_eq!(granted["owner_hold"], false);

    let user_done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-user-1").await;
    assert_eq!(user_done["class"], "user");
    assert_eq!(user_done["client"], "web-ui");
    assert_eq!(user_done["model"], MODEL);
    assert!(user_done["total_ms"].is_u64());
    assert_eq!(user_done["client_gone"], false);

    let agent_done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-agent-1").await;
    assert_eq!(agent_done["class"], "agent");
    assert_eq!(agent_done["client"], "hermes-loop");
    assert_eq!(agent_done["model"], MODEL);
    assert!(agent_done["total_ms"].is_u64());
    assert_eq!(agent_done["client_gone"], false);

    assert_no_secrets_or_prompt(&logs, &[]);
}

#[tokio::test]
async fn owner_hold_wait_sets_owner_hold_true_on_gate_grant() {
    let (_router, gate, logs) = setup(350).await;

    // Complete one user request to activate the owner hold.
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("x-noevia-client", "web-ui")
        .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let _ = resp.text().await.unwrap();

    // Agent arrives while the slot is idle, so the owner hold is the sole reason it waits.
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .header("x-noevia-client", "bg-worker")
        .header("x-noevia-ticket", "t-held-1")
        .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let _ = resp.text().await.unwrap();

    let queued = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-held-1").await;
    assert_eq!(queued["class"], "agent");
    assert_eq!(queued["client"], "bg-worker");

    let granted = wait_for_event(&logs, "gate.grant", |e| e["ticket"] == "t-held-1").await;
    assert_eq!(granted["class"], "agent");
    assert_eq!(granted["client"], "bg-worker");
    assert_eq!(granted["ticket"], "t-held-1");
    assert_eq!(granted["owner_hold"], true);
    assert!(granted["waited_ms"].as_u64().unwrap() > 0);

    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-held-1").await;
    assert_eq!(done["class"], "agent");
    assert_eq!(done["client"], "bg-worker");
    assert_eq!(done["model"], MODEL);
    assert_eq!(done["client_gone"], false);

    assert_no_secrets_or_prompt(&logs, &[]);
}

#[tokio::test]
async fn absent_or_invalid_headers_are_sanitised_and_client_disconnect_is_logged() {
    let (_router, gate, logs) = setup(0).await;
    let bad_client = "BAD/CLIENT-VALUE-WITH-TOO-MANY-CHARS-12345";
    let bad_ticket = "bad ticket! / nope";

    let mut resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", bad_client)
        .header("x-noevia-ticket", bad_ticket)
        .header("x-other-secret", OTHER_HEADER_SENTINEL)
        .body(chat_body_with_prompt(MODEL, 30, 50, PROMPT_SENTINEL))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    // Read one chunk, then disconnect mid-generation.
    let first = resp.chunk().await.unwrap();
    assert!(first.is_some());
    drop(resp);

    let done = wait_for_event(&logs, "gate.done", |e| e["model"] == MODEL).await;
    assert_eq!(done["class"], "background");
    assert_eq!(done["client"], "relay");
    assert!(
        done.get("ticket").is_none(),
        "ticket must be omitted: {done}"
    );
    assert!(done["total_ms"].is_u64());
    assert_eq!(done["client_gone"], true);

    assert_no_secrets_or_prompt(&logs, &[bad_client, bad_ticket]);
}

#[tokio::test]
async fn queued_lease_logs_client_ticket_and_owner_hold() {
    let (_router, gate, logs) = setup(350).await;

    // Activate owner hold with a completed user turn.
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let _ = resp.text().await.unwrap();

    // Acquire an agent lease while the owner hold is active.
    let lease_resp = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "agent")
        .header("x-noevia-class-token", AGENT_SECRET)
        .header("x-noevia-client", "lease-bot")
        .header("x-noevia-ticket", "t-lease-1")
        .body(
            serde_json::json!({ "model": MODEL, "holder": "agent-h", "max_wait_ms": 5000 })
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(lease_resp.status().as_u16(), 200);
    let body = lease_resp.text().await.unwrap();
    assert!(
        body.contains("event: granted"),
        "expected granted SSE: {body}"
    );

    let queued = wait_for_event(&logs, "gate.queue", |e| e["ticket"] == "t-lease-1").await;
    assert_eq!(queued["kind"], "lease");
    assert_eq!(queued["class"], "agent");
    assert_eq!(queued["client"], "lease-bot");
    assert_eq!(queued["ticket"], "t-lease-1");

    let granted = wait_for_event(&logs, "gate.grant", |e| e["ticket"] == "t-lease-1").await;
    assert_eq!(granted["class"], "agent");
    assert_eq!(granted["client"], "lease-bot");
    assert_eq!(granted["ticket"], "t-lease-1");
    assert_eq!(granted["owner_hold"], true);

    assert!(
        events(&logs, "gate.grant").len() >= 1,
        "expected gate.grant event"
    );
    assert_no_secrets_or_prompt(&logs, &[]);
}

#[tokio::test]
async fn leased_request_logs_admitted_lease_class_in_gate_done() {
    let (_router, gate, logs) = setup(0).await;

    // Acquire a user-class lease.
    let lease_resp = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("x-noevia-client", "web-lease")
        .header("x-noevia-ticket", "t-leased-done")
        .body(
            serde_json::json!({ "model": MODEL, "holder": "owner", "max_wait_ms": 5000 })
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(lease_resp.status().as_u16(), 200);
    let body = lease_resp.text().await.unwrap();
    let token = body
        .lines()
        .find_map(|l| l.strip_prefix("data: "))
        .and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok())
        .and_then(|v| v["lease"].as_str().map(str::to_owned))
        .unwrap();

    // Send a request on that lease WITHOUT repeating x-noevia-class / token.
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-lease", &token)
        .header("x-noevia-client", "web-turn")
        .header("x-noevia-ticket", "t-leased-done")
        .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let _ = resp.text().await.unwrap();

    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-leased-done").await;
    assert_eq!(done["class"], "user");
    assert_eq!(done["client"], "web-turn");
    assert_eq!(done["model"], MODEL);
    assert_eq!(done["client_gone"], false);
    assert_no_secrets_or_prompt(&logs, &[&token]);
}

#[tokio::test]
async fn owner_hold_activated_after_queue_marks_waiter_owner_hold_true() {
    let (_router, gate, logs) = setup(300).await;

    // 1. Background request holds the only slot (owner hold is NOT active yet).
    let g1 = Arc::clone(&gate);
    let bg_first = tokio::spawn(async move {
        let resp = client()
            .post(g1.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(chat_body_with_prompt(MODEL, 6, 30, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap();
        let _ = resp.text().await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(40)).await;

    // 2. Agent request queues behind the background request (before owner hold starts).
    let g2 = Arc::clone(&gate);
    let agent_task = tokio::spawn(async move {
        let resp = client()
            .post(g2.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .header("x-noevia-client", "agent-late")
            .header("x-noevia-ticket", "t-late-hold")
            .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap();
        let _ = resp.text().await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(40)).await;

    // 3. User request queues and beats the agent once the background finishes, activating owner hold.
    let g3 = Arc::clone(&gate);
    let user_task = tokio::spawn(async move {
        let resp = client()
            .post(g3.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .header("x-noevia-client", "web-ui")
            .header("x-noevia-ticket", "t-preempt")
            .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap();
        let _ = resp.text().await.unwrap();
    });

    bg_first.await.unwrap();
    user_task.await.unwrap();
    agent_task.await.unwrap();

    let granted = wait_for_event(&logs, "gate.grant", |e| e["ticket"] == "t-late-hold").await;
    assert_eq!(granted["owner_hold"], true);
    assert_eq!(granted["class"], "agent");
    assert_eq!(granted["client"], "agent-late");
    assert_no_secrets_or_prompt(&logs, &[]);
}
