//! The gate's priority queue end to end: classes from headers, the class token, the slot limit
//! and the queue endpoint, in front of the synthetic router.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

const CODE: &str = "route-code";
const USER_SECRET: &str = "synthetic-user-secret";
const AGENT_SECRET: &str = "synthetic-agent-secret";

async fn setup() -> (FakeRouter, GateHandle) {
    setup_with(Some(USER_SECRET), Some(AGENT_SECRET)).await
}

async fn setup_with(user: Option<&str>, agent: Option<&str>) -> (FakeRouter, GateHandle) {
    let router = FakeRouter::start(&[(CODE, St::Loaded, false)], FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 1;
    cfg.user_token = user.map(str::to_owned);
    cfg.agent_token = agent.map(str::to_owned);
    let gate = start_gate(cfg).await;
    (router, gate)
}

/// A streamed chat with the given class headers; returns when its answer ended.
async fn classed_chat(
    gate: Arc<GateHandle>,
    class: Option<&'static str>,
    token: Option<&'static str>,
    ticket: Option<&'static str>,
    chunks: u64,
    chunk_ms: u64,
) -> (u16, Instant) {
    let mut req = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(chat_body(CODE, chunks, chunk_ms));
    if let Some(class) = class {
        req = req.header("x-noevia-class", class);
    }
    if let Some(token) = token {
        req = req.header("x-noevia-class-token", token);
    }
    if let Some(ticket) = ticket {
        req = req.header("x-noevia-ticket", ticket);
    }
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    let _ = resp.text().await;
    (status, Instant::now())
}

type Chat = tokio::task::JoinHandle<(u16, Instant)>;

fn spawn_chat(
    gate: &Arc<GateHandle>,
    class: Option<&'static str>,
    token: Option<&'static str>,
    ticket: Option<&'static str>,
    chunks: u64,
) -> Chat {
    let gate = Arc::clone(gate);
    tokio::spawn(async move { classed_chat(gate, class, token, ticket, chunks, 25).await })
}

/// One long background chat running, three background ones queued, then `late` (a request with
/// these headers): returns when each finished (running, queued 1-3, late).
async fn flood_then(
    gate: &Arc<GateHandle>,
    late: (Option<&'static str>, Option<&'static str>),
) -> (Instant, [Instant; 3], Instant) {
    let running = spawn_chat(gate, None, None, None, 16);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut queued = Vec::new();
    for _ in 0..3 {
        queued.push(spawn_chat(gate, None, None, None, 4));
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let late = spawn_chat(gate, late.0, late.1, None, 4);
    let running = running.await.unwrap();
    assert_eq!(running.0, 200);
    let mut ends = Vec::new();
    for q in queued {
        let (status, at) = q.await.unwrap();
        assert_eq!(status, 200);
        ends.push(at);
    }
    let (status, late_at) = late.await.unwrap();
    assert_eq!(status, 200);
    (running.1, [ends[0], ends[1], ends[2]], late_at)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_user_request_overtakes_queued_background_work_but_not_the_running_one() {
    let (router, gate) = setup().await;
    let gate = Arc::new(gate);
    let (running, queued, user) = flood_then(&gate, (Some("user"), Some(USER_SECRET))).await;
    assert!(user > running, "the running generation was not cut");
    for q in queued {
        assert!(
            user < q,
            "the user request finished before queued background"
        );
    }
    assert!(router.cuts().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_class_the_late_request_waits_its_turn() {
    let (_router, gate) = setup().await;
    let gate = Arc::new(gate);
    let (_running, queued, late) = flood_then(&gate, (None, None)).await;
    for q in queued {
        assert!(late > q, "first come, first served among equals");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_class_header_without_the_right_token_counts_as_the_default() {
    let (_router, gate) = setup().await;
    let gate = Arc::new(gate);
    for (token, honoured) in [
        (None, false),
        (Some("wrong"), false),
        // The agent credential asking for user is served as agent: still ahead of background
        // (its lane is checked in the test that reads the queue).
        (Some(AGENT_SECRET), true),
        (Some(USER_SECRET), true),
    ] {
        let (_running, queued, late) = flood_then(&gate, (Some("user"), token)).await;
        for q in queued {
            assert_eq!(late < q, honoured, "token {token:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_agent_credential_cannot_enter_the_user_lane_and_no_token_means_no_lane() {
    // Lanes are bound to credentials: the agent token asking for the user lane is served as agent,
    // and no person is ever counted for it.
    let (_router, gate) = setup().await;
    let gate = Arc::new(gate);
    let running = spawn_chat(&gate, None, None, None, 20);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let asked = spawn_chat(&gate, Some("user"), Some(AGENT_SECRET), Some("t-asked"), 2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let q = json_of(
        client()
            .get(gate.url("/internal/queue"))
            .header("x-noevia-gate-admin", ADMIN)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(q["waiting"], 1, "{q}");
    assert_eq!(q["userWaiting"], 0, "not a person: {q}");
    let t = json_of(
        client()
            .get(gate.url("/internal/queue?ticket=t-asked"))
            .header("x-noevia-gate-admin", ADMIN)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(t["lane"], "agent", "{t}");
    for chat in [running, asked] {
        assert_eq!(chat.await.unwrap().0, 200);
    }
    // With no token configured for a lane, no header can raise a request into it.
    let (_router, gate) = setup_with(None, None).await;
    let gate = Arc::new(gate);
    for token in [None, Some(USER_SECRET), Some(AGENT_SECRET)] {
        let (_running, queued, late) = flood_then(&gate, (Some("user"), token)).await;
        for q in queued {
            assert!(late > q, "token {token:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_queue_routes_need_the_admin_token() {
    let (_router, gate) = setup().await;
    for path in [
        "/internal/queue",
        "/gate/v1/queue",
        "/internal/queue?ticket=t-1",
    ] {
        let none = client().get(gate.url(path)).send().await.unwrap();
        assert_eq!(none.status().as_u16(), 403, "{path}");
        let wrong = client()
            .get(gate.url(path))
            .header("x-noevia-gate-admin", "not-the-token")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status().as_u16(), 403, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_queue_endpoint_counts_every_lane_and_reads_one_ticket() {
    let (_router, gate) = setup().await;
    let gate = Arc::new(gate);
    let running = spawn_chat(&gate, None, None, Some("t-run"), 20);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let first = spawn_chat(&gate, Some("agent"), Some(AGENT_SECRET), Some("t-agent"), 2);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let second = spawn_chat(&gate, Some("background"), None, Some("t-bg"), 2);
    tokio::time::sleep(Duration::from_millis(100)).await;

    for path in ["/internal/queue", "/gate/v1/queue"] {
        let r = client()
            .get(gate.url(path))
            .header("x-noevia-gate-admin", ADMIN)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let q = json_of(r).await;
        assert_eq!(q["waiting"], 2, "{q}");
        assert_eq!(
            q["userWaiting"], 0,
            "agent and background are not people: {q}"
        );
        assert_eq!(q["running"], 1, "{q}");
        assert_eq!(q["swapping"], false);
        assert!(q["etaS"].is_null(), "no data yet: {q}");
        assert!(q["updatedAt"].as_u64().unwrap() > 0);
        assert_eq!(q["ownerHold"], false);
        assert_eq!(q["ownerHoldRemainingS"], 0);
        // Counts and flags only: nothing about models or other people's requests.
        let keys: Vec<&String> = q.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 8, "{keys:?}");
    }
    let one = |ticket: &'static str| {
        let url = gate.url(&format!("/internal/queue?ticket={ticket}"));
        async move {
            client()
                .get(url)
                .header("x-noevia-gate-admin", ADMIN)
                .send()
                .await
                .unwrap()
        }
    };
    let r = one("t-agent").await;
    assert_eq!(r.status().as_u16(), 200);
    let q = json_of(r).await;
    assert_eq!(q["state"], "queued");
    assert_eq!(q["position"], 1);
    assert_eq!(q["lane"], "agent");
    assert!(q["etaS"].is_null());
    let q = json_of(one("t-bg").await).await;
    assert_eq!(q["position"], 2);
    assert_eq!(q["lane"], "background");
    assert_eq!(one("nobody").await.status().as_u16(), 404);
    assert_eq!(one("bad%20ticket").await.status().as_u16(), 404);

    for chat in [running, first, second] {
        assert_eq!(chat.await.unwrap().0, 200);
    }
    // Once everything ran, nothing queues, and a finished ticket is gone.
    let q = json_of(
        client()
            .get(gate.url("/internal/queue"))
            .header("x-noevia-gate-admin", ADMIN)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(q["waiting"], 0);
    assert_eq!(q["running"], 0);
    assert_eq!(one("t-bg").await.status().as_u16(), 404);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_request_gives_the_next_estimate_some_data() {
    let (_router, gate) = setup().await;
    let gate = Arc::new(gate);
    let (status, _) = classed_chat(
        Arc::clone(&gate),
        Some("user"),
        Some(USER_SECRET),
        None,
        4,
        10,
    )
    .await;
    assert_eq!(status, 200);
    let running = spawn_chat(&gate, None, None, None, 20);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let waiting = spawn_chat(&gate, None, None, Some("t-wait"), 2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let q = json_of(
        client()
            .get(gate.url("/internal/queue?ticket=t-wait"))
            .header("x-noevia-gate-admin", ADMIN)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(
        q["etaS"].is_u64(),
        "an estimate from the finished request: {q}"
    );
    for chat in [running, waiting] {
        chat.await.unwrap();
    }
}
