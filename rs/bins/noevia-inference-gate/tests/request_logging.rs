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
        !events(&logs, "gate.grant").is_empty(),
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

#[tokio::test]
async fn non_streaming_content_length_response_logs_client_gone_false() {
    let (_router, gate, logs) = setup(0).await;

    let body = serde_json::json!({
        "model": MODEL,
        "stream": false,
        "messages": [{ "role": "user", "content": PROMPT_SENTINEL }],
    })
    .to_string();

    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .header("x-noevia-client", "web-sync")
        .header("x-noevia-ticket", "t-sync-1")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(resp.headers().get("content-length").is_some());
    let _ = resp.text().await.unwrap();

    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-sync-1").await;
    assert_eq!(done["class"], "user");
    assert_eq!(done["client"], "web-sync");
    assert_eq!(done["model"], MODEL);
    assert_eq!(done["client_gone"], false);
    assert_no_secrets_or_prompt(&logs, &[]);
}

#[tokio::test]
async fn duplicate_unclaimed_ticket_is_omitted_from_queue_grant_and_done() {
    let (_router, gate, logs) = setup(0).await;

    let g1 = Arc::clone(&gate);
    let first = tokio::spawn(async move {
        let resp = client()
            .post(g1.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .header("x-noevia-client", "holder-one")
            .header("x-noevia-ticket", "t-dup-1")
            .body(chat_body_with_prompt(MODEL, 5, 40, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let _ = resp.text().await.unwrap();
    });

    tokio::time::sleep(Duration::from_millis(50)).await;

    let g2 = Arc::clone(&gate);
    let second = tokio::spawn(async move {
        let resp = client()
            .post(g2.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .header("x-noevia-client", "dup-client")
            .header("x-noevia-ticket", "t-dup-1")
            .body(chat_body_with_prompt(MODEL, 2, 10, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let _ = resp.text().await.unwrap();
    });

    first.await.unwrap();
    second.await.unwrap();

    let queued = wait_for_event(&logs, "gate.queue", |e| e["client"] == "dup-client").await;
    assert!(
        queued.get("ticket").is_none(),
        "unclaimed duplicate ticket must be omitted on gate.queue: {queued}"
    );

    let granted = wait_for_event(&logs, "gate.grant", |e| e["client"] == "dup-client").await;
    assert!(
        granted.get("ticket").is_none(),
        "unclaimed duplicate ticket must be omitted on gate.grant: {granted}"
    );

    let dup_done = wait_for_event(&logs, "gate.done", |e| e["client"] == "dup-client").await;
    assert!(
        dup_done.get("ticket").is_none(),
        "unclaimed duplicate ticket must be omitted on gate.done: {dup_done}"
    );
    assert_eq!(dup_done["client_gone"], false);

    let holder_done = wait_for_event(&logs, "gate.done", |e| e["client"] == "holder-one").await;
    assert_eq!(holder_done["ticket"], "t-dup-1");
    assert_eq!(holder_done["client_gone"], false);

    assert_no_secrets_or_prompt(&logs, &[]);
}

#[tokio::test]
async fn duplicate_unclaimed_ticket_on_lease_is_omitted_from_queue_and_grant() {
    let (_router, gate, logs) = setup(0).await;

    let g1 = Arc::clone(&gate);
    let holder = tokio::spawn(async move {
        let resp = client()
            .post(g1.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .header("x-noevia-client", "lease-holder")
            .header("x-noevia-ticket", "t-dup-lease")
            .body(chat_body_with_prompt(MODEL, 5, 40, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let _ = resp.text().await.unwrap();
    });

    tokio::time::sleep(Duration::from_millis(50)).await;

    let g2 = Arc::clone(&gate);
    let lease_task = tokio::spawn(async move {
        let resp = client()
            .post(g2.url("/gate/v1/leases"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "agent")
            .header("x-noevia-class-token", AGENT_SECRET)
            .header("x-noevia-client", "dup-lease")
            .header("x-noevia-ticket", "t-dup-lease")
            .body(
                serde_json::json!({ "model": MODEL, "holder": "agent-dup", "max_wait_ms": 5000 })
                    .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        let token = body
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str::<serde_json::Value>(d).ok())
            .find_map(|v| v["lease"].as_str().map(str::to_owned))
            .unwrap();
        let _ = release_lease(&g2, &token).await;
    });

    holder.await.unwrap();
    lease_task.await.unwrap();

    let queued = wait_for_event(&logs, "gate.queue", |e| e["client"] == "dup-lease").await;
    assert_eq!(queued["kind"], "lease");
    assert!(
        queued.get("ticket").is_none(),
        "unclaimed duplicate lease ticket must be omitted on gate.queue: {queued}"
    );

    let granted = wait_for_event(&logs, "gate.grant", |e| e["client"] == "dup-lease").await;
    assert!(
        granted.get("ticket").is_none(),
        "unclaimed duplicate lease ticket must be omitted on gate.grant: {granted}"
    );

    assert_no_secrets_or_prompt(&logs, &[]);
}

#[derive(Clone, Copy)]
enum ScriptedMode {
    Empty200,
    Buffered400,
    Switching101,
    MidStreamError,
}

const ERROR_BODY_SENTINEL: &str = "SENTINEL_ERROR_BODY_DO_NOT_LOG_4c7a9b";

async fn start_scripted_upstream(
    mode: Arc<Mutex<ScriptedMode>>,
) -> (String, tokio::sync::oneshot::Sender<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                res = listener.accept() => match res {
                    Ok(v) => v,
                    Err(_) => break,
                },
                _ = &mut stop_rx => break,
            };
            let (mut sock, _) = accepted;
            let mode = Arc::clone(&mode);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let mut total = 0;
                // Read HTTP headers (and any small body) before responding.
                loop {
                    let n = match sock.read(&mut buf[total..]).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    total += n;
                    if let Some(pos) = buf[..total].windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        let content_len = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        let body_have = total - (pos + 4);
                        if body_have >= content_len {
                            break;
                        }
                    }
                    if total == buf.len() {
                        break;
                    }
                }
                let req_line = String::from_utf8_lossy(&buf[..total])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned();
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("").split('?').next().unwrap_or("");

                if method == "GET" && (path == "/models" || path == "/v1/models") {
                    let body = serde_json::json!({
                        "data": [{
                            "id": MODEL,
                            "aliases": [],
                            "status": { "value": "loaded", "args": ["--ctx-size", "4096"] }
                        }]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }
                if method == "GET" && path == "/props" {
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }

                let cur = *mode.lock().unwrap();
                match cur {
                    ScriptedMode::Empty200 => {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                    ScriptedMode::Buffered400 => {
                        let body =
                            format!("{{\"error\":{{\"message\":\"{ERROR_BODY_SENTINEL}\"}}}}");
                        let resp = format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                    ScriptedMode::Switching101 => {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: h2c\r\n\r\n",
                            )
                            .await;
                    }
                    ScriptedMode::MidStreamError => {
                        let chunk = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
                            chunk.len()
                        );
                        let _ = sock.write_all(header.as_bytes()).await;
                        let _ = sock.write_all(chunk).await;
                        let _ = sock.write_all(b"\r\n").await;
                        let _ = sock.flush().await;
                        // Close abruptly without writing the terminating 0\r\n\r\n chunk.
                        drop(sock);
                    }
                }
            });
        }
    });

    (format!("http://{addr}"), stop_tx)
}

#[tokio::test]
async fn empty_body_101_and_upstream_error_paths_log_client_gone_false() {
    let mode = Arc::new(Mutex::new(ScriptedMode::Empty200));
    let (url, stop_tx) = start_scripted_upstream(Arc::clone(&mode)).await;

    let mut cfg = test_config(url);
    cfg.policy.slots = 1;
    cfg.admission.max_wait_ms = 5_000;
    cfg.listing_idle_interval = Duration::from_secs(60);
    cfg.listing_busy_interval = Duration::from_secs(60);
    cfg.tick = Duration::from_millis(20);
    let logs: Logs = Arc::default();
    let sink = Arc::clone(&logs);
    cfg.log_sink = Some(Arc::new(move |ev| sink.lock().unwrap().push(ev.clone())));
    let gate = start_gate(cfg).await;

    // 1. Empty 200 OK (Content-Length: 0).
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "empty-ok")
        .header("x-noevia-ticket", "t-empty-200")
        .body(serde_json::json!({ "model": MODEL, "stream": false, "messages": [{ "role": "user", "content": PROMPT_SENTINEL }] }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(resp.text().await.unwrap(), "");
    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-empty-200").await;
    assert_eq!(done["client_gone"], false);

    // 2. Non-retryable buffered 400 (must not leak error body sentinel).
    *mode.lock().unwrap() = ScriptedMode::Buffered400;
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "err-400")
        .header("x-noevia-ticket", "t-err-400")
        .body(
            serde_json::json!({
                "model": MODEL,
                "stream": false,
                "reasoning_effort": "high",
                "messages": [{ "role": "user", "content": PROMPT_SENTINEL }]
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);
    let _ = resp.text().await.unwrap();
    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-err-400").await;
    assert_eq!(done["client_gone"], false);

    // 3. Upstream 101 Switching Protocols -> 502 and client_gone=false.
    *mode.lock().unwrap() = ScriptedMode::Switching101;
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "err-101")
        .header("x-noevia-ticket", "t-err-101")
        .body(serde_json::json!({ "model": MODEL, "stream": false, "messages": [{ "role": "user", "content": PROMPT_SENTINEL }] }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);
    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-err-101").await;
    assert_eq!(done["client_gone"], false);

    // 4. Mid-stream upstream error (truncated chunked SSE body).
    *mode.lock().unwrap() = ScriptedMode::MidStreamError;
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "err-stream")
        .header("x-noevia-ticket", "t-err-stream")
        .body(serde_json::json!({ "model": MODEL, "stream": true, "messages": [{ "role": "user", "content": PROMPT_SENTINEL }] }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let _ = resp.text().await;
    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-err-stream").await;
    assert_eq!(done["client_gone"], false);

    // 5. Upstream connect failure after model is known.
    let _ = stop_tx.send(());
    tokio::time::sleep(Duration::from_millis(50)).await;
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "err-conn")
        .header("x-noevia-ticket", "t-err-conn")
        .body(serde_json::json!({ "model": MODEL, "stream": false, "messages": [{ "role": "user", "content": PROMPT_SENTINEL }] }).to_string())
        .send()
        .await
        .unwrap();
    assert!(
        resp.status().as_u16() == 502 || resp.status().as_u16() == 503,
        "unexpected status {}",
        resp.status()
    );
    let done = wait_for_event(&logs, "gate.done", |e| e["ticket"] == "t-err-conn").await;
    assert_eq!(done["client_gone"], false);

    assert_no_secrets_or_prompt(&logs, &[ERROR_BODY_SENTINEL]);
}

/// An unknown caller neither loads a model nor waits for one (noevia#4659): it is refused at once, and
/// the log says so, without its prompt or the model it asked for.
#[tokio::test]
async fn a_refused_request_is_logged() {
    let router = FakeRouter::start(&[(MODEL, St::Loaded, false)], FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 1;
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.automated_no_load = true;
    let logs: Logs = Arc::default();
    let sink = Arc::clone(&logs);
    cfg.log_sink = Some(Arc::new(move |ev| sink.lock().unwrap().push(ev.clone())));
    let gate = Arc::new(start_gate(cfg).await);
    let running = Arc::clone(&gate);
    let long = tokio::spawn(async move {
        client()
            .post(running.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .body(chat_body_with_prompt(MODEL, 10, 60, PROMPT_SENTINEL))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let refused = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "code-task")
        .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status().as_u16(), 409);
    assert_eq!(refused.headers()["x-noevia-gate-refusal"], "engine_busy");
    let line = wait_for_event(&logs, "gate.refused", |e| e["client"] == "code-task").await;
    assert_eq!(line["code"], "engine_busy");
    assert_eq!(line["method"], "POST");
    assert_eq!(line["path"], "/v1/chat/completions");
    assert_eq!(line["client_source"], "header");
    assert_eq!(line["lane"], "none");
    assert!(line.get("model").is_none(), "{line}");
    long.await.unwrap();
    assert_eq!(events(&logs, "gate.refused").len(), 1);
    assert_no_secrets_or_prompt(&logs, &[]);
}

/// D26a: `403 path_not_allowed` and `401 token_required` emit structured `gate.refused` with
/// code, method, sanitized bounded path (query strings stripped), client, client_source, and
/// lane — never leaking query secrets, auth tokens, headers, or request bodies.
#[tokio::test]
async fn blocked_path_and_unauthenticated_refusals_emit_structured_gate_refused() {
    let router = FakeRouter::start(&[(MODEL, St::Loaded, false)], FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some("synthetic-hermes-secret".into());
    cfg.require_token = true;
    let logs: Logs = Arc::default();
    let sink = Arc::clone(&logs);
    cfg.log_sink = Some(Arc::new(move |ev| sink.lock().unwrap().push(ev.clone())));
    let gate = Arc::new(start_gate(cfg).await);

    let query_secret = "QUERY_SECRET_SENTINEL_7c9a";

    // 1. Blocked path with valid X-Noevia-Client + agent token + secret query string
    let blocked = client()
        .get(gate.url(&format!("/slots?token={query_secret}&debug=1")))
        .header("x-noevia-client", "slot-probe")
        .header("x-noevia-class-token", AGENT_SECRET)
        .header("x-custom-secret", OTHER_HEADER_SENTINEL)
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status().as_u16(), 403);
    assert_eq!(
        blocked.headers()["x-noevia-gate-refusal"],
        "path_not_allowed"
    );

    let ev1 = wait_for_event(&logs, "gate.refused", |e| {
        e["code"] == "path_not_allowed" && e["client"] == "slot-probe"
    })
    .await;
    assert_eq!(ev1["method"], "GET");
    assert_eq!(ev1["path"], "/slots");
    assert_eq!(ev1["client"], "slot-probe");
    assert_eq!(ev1["client_source"], "header");
    assert_eq!(ev1["lane"], "agent");

    // 2. Overlong blocked path without X-Noevia-Client (falls back to relay/default) & capped <= 128
    let long_path = format!("/blocked/{}?secret={query_secret}", "x".repeat(200));
    let blocked_long = client()
        .post(gate.url(&long_path))
        .header("content-type", "application/json")
        .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked_long.status().as_u16(), 403);
    let ev2 = wait_for_event(&logs, "gate.refused", |e| {
        e["code"] == "path_not_allowed" && e["client"] == "relay"
    })
    .await;
    assert_eq!(ev2["method"], "POST");
    let logged_path = ev2["path"].as_str().unwrap();
    assert_eq!(logged_path.len(), 128);
    assert!(logged_path.starts_with("/blocked/xxxx"));
    assert_eq!(ev2["client_source"], "default");
    assert_eq!(ev2["lane"], "none");

    // 3. Unauthenticated POST /v1/chat/completions in require_token mode -> 401 token_required
    let unauth = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-client", "anon-caller")
        .header("x-noevia-class-token", "WRONG_SECRET_SENTINEL_1122")
        .body(chat_body_with_prompt(MODEL, 1, 10, PROMPT_SENTINEL))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);
    assert_eq!(unauth.headers()["x-noevia-gate-refusal"], "token_required");
    let ev3 = wait_for_event(&logs, "gate.refused", |e| {
        e["code"] == "token_required" && e["client"] == "anon-caller"
    })
    .await;
    assert_eq!(ev3["method"], "POST");
    assert_eq!(ev3["path"], "/v1/chat/completions");
    assert_eq!(ev3["client_source"], "header");
    assert_eq!(ev3["lane"], "none");

    assert_no_secrets_or_prompt(
        &logs,
        &[
            query_secret,
            "WRONG_SECRET_SENTINEL_1122",
            "synthetic-hermes-secret",
        ],
    );
}
