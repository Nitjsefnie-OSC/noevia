//! Phase 1 of #3909 end-to-end: per-model `/props` `total_slots` parsing and asymmetric
//! reserved user slot gated behind `INFERENCE_GATE_RESERVE_USER_SLOT` (default OFF).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

const CODE: &str = "route-code";
const USER_SECRET: &str = "synthetic-user-secret";
const AGENT_SECRET: &str = "synthetic-agent-secret";

async fn setup(
    reserve_user_slot: bool,
    props_total_slots: Option<serde_json::Value>,
    owner_hold_ms: u64,
) -> (FakeRouter, Arc<GateHandle>) {
    let fcfg = FakeConfig {
        props_total_slots,
        ..FakeConfig::default()
    };
    let router = FakeRouter::start(&[(CODE, St::Loaded, false)], fcfg).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 0;
    cfg.policy.reserve_user_slot = reserve_user_slot;
    cfg.admission.owner_hold_ms = owner_hold_ms;
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.agent_token = Some(AGENT_SECRET.to_owned());
    let gate = Arc::new(start_gate(cfg).await);
    (router, gate)
}

async fn send_chat(
    gate: Arc<GateHandle>,
    class: &'static str,
    token: &'static str,
    chunks: u64,
    chunk_ms: u64,
) -> (u16, Instant) {
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", class)
        .header("x-noevia-class-token", token)
        .body(chat_body(CODE, chunks, chunk_ms))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let _ = resp.text().await;
    (status, Instant::now())
}

#[tokio::test]
async fn default_off_does_not_limit_agents_on_two_slot_model() {
    let (_router, gate) = setup(false, Some(json!(2)), 0).await;
    let a1 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 8, 40));
    tokio::time::sleep(Duration::from_millis(40)).await;
    let a2 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 2, 20));
    let (s2, a2_end) = a2.await.unwrap();
    let (s1, a1_end) = a1.await.unwrap();
    assert_eq!(s1, 200);
    assert_eq!(s2, 200);
    assert!(
        a2_end < a1_end,
        "default OFF must let agent 2 finish while agent 1 is still streaming"
    );
}

#[tokio::test]
async fn reserve_on_two_slots_queues_second_agent_and_admits_user_immediately() {
    let (_router, gate) = setup(true, Some(json!(2)), 0).await;
    let a1 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 10, 40));
    tokio::time::sleep(Duration::from_millis(60)).await;

    let a2 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 2, 20));
    tokio::time::sleep(Duration::from_millis(40)).await;

    let user_start = Instant::now();
    let u = tokio::spawn(send_chat(Arc::clone(&gate), "user", USER_SECRET, 2, 20));

    let (su, u_end) = u.await.unwrap();
    let (s1, a1_end) = a1.await.unwrap();
    let (s2, a2_end) = a2.await.unwrap();
    assert_eq!(s1, 200);
    assert_eq!(s2, 200);
    assert_eq!(su, 200);
    assert!(
        u_end < a1_end,
        "user must enter reserved slot 2 and finish while agent 1 is still streaming (u_wait={:?})",
        u_end.duration_since(user_start)
    );
    assert!(
        a2_end > a1_end,
        "agent 2 must queue behind reserved user slot until agent 1 finishes"
    );
}

#[tokio::test]
async fn reserve_on_one_slot_never_starves_agent_and_user_waits() {
    let (_router, gate) = setup(true, Some(json!(1)), 0).await;
    let a1 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 8, 40));
    tokio::time::sleep(Duration::from_millis(60)).await;
    let u = tokio::spawn(send_chat(Arc::clone(&gate), "user", USER_SECRET, 2, 20));

    let (s1, a1_end) = a1.await.unwrap();
    let (su, u_end) = u.await.unwrap();
    assert_eq!(s1, 200);
    assert_eq!(su, 200);
    assert!(
        u_end > a1_end,
        "on total_slots=1, agent 1 holds slot 1 and user waits normally"
    );
}

#[tokio::test]
async fn reserve_on_malformed_missing_or_zero_total_slots_defaults_to_one() {
    for case in [None, Some(json!(0)), Some(json!("2")), Some(json!(2.5))] {
        let (_router, gate) = setup(true, case.clone(), 0).await;
        let a1 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 8, 40));
        tokio::time::sleep(Duration::from_millis(60)).await;
        let u = tokio::spawn(send_chat(Arc::clone(&gate), "user", USER_SECRET, 2, 20));

        let (s1, a1_end) = a1.await.unwrap();
        let (su, u_end) = u.await.unwrap();
        assert_eq!(s1, 200, "case {case:?}");
        assert_eq!(su, 200, "case {case:?}");
        assert!(
            u_end > a1_end,
            "case {case:?}: invalid/missing total_slots must default to 1"
        );
    }
}
