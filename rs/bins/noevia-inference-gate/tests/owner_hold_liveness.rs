//! Liveness regression test: unleased background waiter dispatches promptly at owner-hold expiry via gate ticker.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};
use support::{chat_body, client, start_gate, test_config, FakeConfig, FakeRouter, St};

const USER_SECRET: &str = "t2-user-secret";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn liveness_at_expiry_unleased_waiter_dispatched_by_ticker_without_listing_poll() {
    let router = FakeRouter::start(
        &[
            ("model-a", St::Loaded, false),
            ("model-b", St::Unloaded, false),
        ],
        FakeConfig::default(),
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 1;
    cfg.admission.owner_hold_ms = 500;
    cfg.admission.max_wait_ms = 8_000;
    // Set listing intervals huge so ONLY the internal `tick` timer can advance poll() at expiry!
    cfg.listing_idle_interval = Duration::from_secs(60);
    cfg.listing_busy_interval = Duration::from_secs(60);
    cfg.tick = Duration::from_millis(50);
    cfg.user_token = Some(USER_SECRET.into());
    let gate = Arc::new(start_gate(cfg).await);

    // 1. Unleased user turn finishes on model-a -> activates 500 ms owner hold.
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body("model-a", 1, 10))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let _ = resp.bytes().await.unwrap();
    let hold_started = Instant::now();

    // 2. Unleased background request arrives on model-a -> must wait during hold, then be
    //    dispatched promptly by the gate tick timer at ~500 ms (NOT wait for 8s max_wait_ms
    //    or 60s listing interval!).
    let bg_resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-max-wait-ms", "8000")
        .body(chat_body("model-a", 1, 10))
        .send()
        .await
        .unwrap();
    let elapsed = hold_started.elapsed();
    assert_eq!(bg_resp.status(), 200);
    let _ = bg_resp.bytes().await.unwrap();

    assert!(
        elapsed >= Duration::from_millis(450),
        "background should have waited for 500ms hold, finished in {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(2_000),
        "background was not promptly dispatched at hold expiry by gate ticker: {elapsed:?}"
    );
}
