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

#[tokio::test]
async fn reload_invalidates_total_slots_and_discards_inflight_stale_props() {
    let fcfg = FakeConfig {
        props_total_slots: Some(json!(2)),
        props_delay_ms: 250,
        ..FakeConfig::default()
    };
    let router = FakeRouter::start(&[(CODE, St::Loaded, false)], fcfg).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 0;
    cfg.policy.reserve_user_slot = true;
    cfg.admission.owner_hold_ms = 0;
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.agent_token = Some(AGENT_SECRET.to_owned());
    let gate = Arc::new(start_gate(cfg).await);

    // Wait until the pre-reload `/props` probe (delayed 250 ms, returning total_slots=2) is in flight.
    assert!(
        eventually(500, || router.props_probes() >= 1).await,
        "expected initial /props probe to start"
    );

    // Trigger reload while the stale total_slots=2 probe is in flight, then switch router to total_slots=1.
    let reload_resp = client()
        .get(gate.url("/models?reload=1"))
        .header("x-noevia-gate-admin", ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(reload_resp.status().as_u16(), 200);
    router.configure(|c| {
        c.props_total_slots = Some(json!(1));
        c.props_delay_ms = 0;
    });

    // Let the stale pre-reload probe finish (must be discarded by caps_epoch).
    tokio::time::sleep(Duration::from_millis(320)).await;
    // Wait for a fresh post-reload /props probe to complete.
    assert!(
        eventually(500, || router.props_probes() >= 2).await,
        "expected post-reload /props re-probe"
    );

    let a1 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 8, 40));
    tokio::time::sleep(Duration::from_millis(60)).await;
    let u = tokio::spawn(send_chat(Arc::clone(&gate), "user", USER_SECRET, 2, 20));

    let (s1, a1_end) = a1.await.unwrap();
    let (su, u_end) = u.await.unwrap();
    assert_eq!(s1, 200);
    assert_eq!(su, 200);
    assert!(
        u_end > a1_end,
        "stale pre-reload total_slots=2 must be discarded; post-reload total_slots=1 serializes user behind agent"
    );
}

#[tokio::test]
async fn cold_load_loading_state_does_not_poison_neg_cache_and_wakes_queued_user() {
    let fcfg = FakeConfig {
        load_ms: 250,
        props_total_slots: Some(json!(2)),
        props_503_while_loading: true,
        ..FakeConfig::default()
    };
    let router = FakeRouter::start(&[(CODE, St::Unloaded, false)], fcfg).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 0;
    cfg.policy.reserve_user_slot = true;
    cfg.admission.owner_hold_ms = 0;
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.agent_token = Some(AGENT_SECRET.to_owned());
    let gate = Arc::new(start_gate(cfg).await);

    // Start Agent 1, triggering cold load (St::Unloaded -> St::Loading for 250 ms).
    let a1 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 14, 40));
    assert!(
        eventually(400, || router.status(CODE) == St::Loading).await,
        "expected model to enter St::Loading"
    );
    assert_eq!(
        router.props_probes(),
        0,
        "must not probe /props while model is St::Loading"
    );

    // User 1 arrives during St::Loading: must NOT probe /props or poison the 60s neg cache.
    let u = tokio::spawn(send_chat(Arc::clone(&gate), "user", USER_SECRET, 2, 20));
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        router.props_probes(),
        0,
        "user arrival during St::Loading must not probe /props or poison props_neg_until"
    );

    let (su, u_end) = u.await.unwrap();
    let (s1, a1_end) = a1.await.unwrap();
    assert_eq!(s1, 200);
    assert_eq!(su, 200);
    assert!(
        router.props_probes() >= 1,
        "expected /props refresh once model transitioned Loading -> Loaded"
    );
    assert!(
        u_end < a1_end,
        "queued user must wake into reserved slot 2 once Loading -> Loaded completes"
    );
}

#[tokio::test]
async fn external_unload_and_restart_invalidates_cached_total_slots() {
    let fcfg = FakeConfig {
        props_total_slots: Some(json!(2)),
        ..FakeConfig::default()
    };
    let router = FakeRouter::start(&[(CODE, St::Loaded, false)], fcfg).await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 0;
    cfg.policy.reserve_user_slot = true;
    cfg.admission.owner_hold_ms = 0;
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.agent_token = Some(AGENT_SECRET.to_owned());
    let gate = Arc::new(start_gate(cfg).await);

    // Verify initial total_slots=2 allows user concurrently with agent.
    let a1 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 8, 40));
    tokio::time::sleep(Duration::from_millis(60)).await;
    let u1 = tokio::spawn(send_chat(Arc::clone(&gate), "user", USER_SECRET, 2, 20));
    let (su1, u1_end) = u1.await.unwrap();
    let (s1, a1_end) = a1.await.unwrap();
    assert_eq!(s1, 200);
    assert_eq!(su1, 200);
    assert!(
        u1_end < a1_end,
        "initial total_slots=2 must run concurrently"
    );

    // External unload + wait until gate observes model non-resident.
    assert_eq!(
        status(&gate).await["scheduler"]["holder"].as_str(),
        Some(CODE),
        "expected CODE to be the active holder before external unload"
    );
    let before_probes = router.props_probes();
    router.set_status(CODE, St::Unloaded);
    let deadline = Instant::now() + Duration::from_millis(800);
    loop {
        if status(&gate).await["scheduler"]["holder"].is_null() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected gate to observe external unload"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // External reload with total_slots=1.
    router.configure(|c| c.props_total_slots = Some(json!(1)));
    router.set_status(CODE, St::Loaded);
    assert!(
        eventually(800, || router.props_probes() > before_probes).await,
        "expected gate to re-probe /props after external reload"
    );

    let a2 = tokio::spawn(send_chat(Arc::clone(&gate), "agent", AGENT_SECRET, 8, 40));
    tokio::time::sleep(Duration::from_millis(60)).await;
    let u2 = tokio::spawn(send_chat(Arc::clone(&gate), "user", USER_SECRET, 2, 20));
    let (s2, a2_end) = a2.await.unwrap();
    let (su2, u2_end) = u2.await.unwrap();
    assert_eq!(s2, 200);
    assert_eq!(su2, 200);
    assert!(
        u2_end > a2_end,
        "external unload/restart from total_slots=2 to 1 must invalidate stale cached slots"
    );
}
