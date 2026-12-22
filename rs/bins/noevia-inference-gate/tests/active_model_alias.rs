//! `INFERENCE_GATE_ACTIVE_MODEL_ALIAS`: a name that always means the loaded chat model, for
//! every lane, and never loads, wakes or swaps one. Plus the lane rule the Novie lane split
//! relies on: `background` sent with the user token never takes the reserved user slot.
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

const ALIAS: &str = "noevia-active";
const A: &str = "route-a";
const B: &str = "route-b";
const USER_SECRET: &str = "synthetic-user-secret";

async fn setup(models: &[(&str, St, bool)], alias: bool) -> (FakeRouter, Arc<GateHandle>) {
    let router = FakeRouter::start(models, FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.automated_no_load = true;
    cfg.active_model_alias = alias.then(|| ALIAS.to_owned());
    let gate = Arc::new(start_gate(cfg).await);
    (router, gate)
}

async fn send(gate: &GateHandle, class: &str, model: &str, chunks: u64, chunk_ms: u64) -> u16 {
    let resp = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", class)
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body(model, chunks, chunk_ms))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let _ = resp.text().await;
    status
}

fn served(router: &FakeRouter) -> Vec<String> {
    router
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Request { model, path } if path.contains("chat") => Some(model),
            _ => None,
        })
        .collect()
}

fn switched(router: &FakeRouter) -> bool {
    router.events().iter().any(|event| {
        matches!(
            event,
            Event::Load(_)
                | Event::Autoload(_)
                | Event::Wake(_)
                | Event::Unload { .. }
                | Event::Evict(_)
        )
    })
}

#[tokio::test]
async fn both_lanes_follow_whatever_is_loaded_without_switching() {
    let (router, gate) = setup(&[(A, St::Loaded, false), (B, St::Unloaded, false)], true).await;
    assert_eq!(send(&gate, "user", ALIAS, 1, 1).await, 200);
    assert_eq!(send(&gate, "background", ALIAS, 1, 1).await, 200);
    assert_eq!(served(&router), vec![A, A]);
    assert!(!switched(&router));

    router.set_status(A, St::Unloaded);
    router.set_status(B, St::Loaded);
    assert!(eventually(2_000, || router.listings() > 0).await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(send(&gate, "user", ALIAS, 1, 1).await, 200);
    assert_eq!(served(&router).last().map(String::as_str), Some(B));
    assert!(!switched(&router));
}

#[tokio::test]
async fn nothing_loaded_is_refused_and_nothing_loads() {
    let (router, gate) = setup(&[(A, St::Unloaded, false), (B, St::Sleeping, false)], true).await;
    for class in ["user", "background"] {
        assert_eq!(send(&gate, class, ALIAS, 1, 1).await, 409);
    }
    assert!(served(&router).is_empty());
    assert!(!switched(&router));
}

#[tokio::test]
async fn the_alias_is_off_unless_it_is_configured() {
    let (router, gate) = setup(&[(A, St::Loaded, false)], false).await;
    assert_ne!(send(&gate, "user", ALIAS, 1, 1).await, 200);
    assert!(!served(&router).contains(&A.to_owned()));
}

#[tokio::test]
async fn props_for_the_alias_reads_the_loaded_model() {
    let (router, gate) = setup(&[(A, St::Loaded, false)], true).await;
    let status = client()
        .get(gate.url(&format!("/props?model={ALIAS}&autoload=false")))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 200);
    assert!(router.props_probes() > 0);
    assert!(!switched(&router));
}

#[tokio::test]
async fn background_with_the_user_token_is_refused_the_last_slot() {
    let fcfg = FakeConfig {
        props_total_slots: Some(serde_json::json!(2)),
        ..FakeConfig::default()
    };
    let router = FakeRouter::start(&[(A, St::Loaded, false)], fcfg).await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.automated_no_load = true;
    cfg.policy.slots = 0;
    cfg.policy.reserve_user_slot = true;
    cfg.admission.owner_hold_ms = 0;
    let gate = Arc::new(start_gate(cfg).await);

    let spawn = |class: &'static str, chunks: u64| {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let status = send(&gate, class, A, chunks, 40).await;
            (status, Instant::now())
        })
    };
    let first = spawn("background", 12);
    tokio::time::sleep(Duration::from_millis(80)).await;
    // One slot is left and it is the user's. A request that may not load a model is
    // refused at once rather than queued; the client retries.
    assert_eq!(send(&gate, "background", A, 1, 40).await, 409);
    let owner = spawn("user", 1);
    let (owner_status, owner_end) = owner.await.unwrap();
    let (first_status, first_end) = first.await.unwrap();
    assert_eq!((owner_status, first_status), (200, 200));
    assert!(owner_end < first_end, "the owner did not get the free slot");
    assert_eq!(send(&gate, "background", A, 1, 1).await, 200);
}

#[tokio::test]
async fn background_is_refused_while_the_user_holds_the_only_slot_it_may_not_take() {
    let fcfg = FakeConfig {
        props_total_slots: Some(serde_json::json!(2)),
        ..FakeConfig::default()
    };
    let router = FakeRouter::start(&[(A, St::Loaded, false)], fcfg).await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.automated_no_load = true;
    cfg.policy.reserve_user_slot = true;
    cfg.admission.owner_hold_ms = 0;
    let gate = Arc::new(start_gate(cfg).await);

    let chat = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move { send(&gate, "user", A, 12, 40).await })
    };
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(send(&gate, "background", A, 1, 1).await, 409);
    assert_eq!(chat.await.unwrap(), 200);
    assert_eq!(send(&gate, "background", A, 1, 1).await, 200);
}
