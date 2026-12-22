//! `INFERENCE_GATE_ACTIVE_MODEL_ALIAS`: a name that always means the loaded chat model, for
//! every lane, and never loads or swaps one. A person's chat queues like one that names the model
//! and may wake a sleeping one. Plus the lane rule the Novie lane split relies on: `background`
//! sent with the user token never takes the reserved user slot.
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
const EMBED: &str = "embed-model";
const USER_SECRET: &str = "synthetic-user-secret";

async fn setup(models: &[(&str, St, bool)], alias: bool) -> (FakeRouter, Arc<GateHandle>) {
    let router = FakeRouter::start(models, FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.automated_no_load = true;
    cfg.active_model_alias = alias.then(|| ALIAS.to_owned());
    cfg.admission.not_chat.insert(EMBED.to_owned());
    let gate = Arc::new(start_gate(cfg).await);
    (router, gate)
}

/// A gate as deployed: the user slot is reserved and slot counts come from the engine.
async fn slotted(slots: u64, models: &[(&str, St, bool)]) -> (FakeRouter, Arc<GateHandle>) {
    let fcfg = FakeConfig {
        props_total_slots: Some(serde_json::json!(slots)),
        ..FakeConfig::default()
    };
    let router = FakeRouter::start(models, fcfg).await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.automated_no_load = true;
    cfg.active_model_alias = Some(ALIAS.to_owned());
    cfg.admission.not_chat.insert(EMBED.to_owned());
    cfg.admission.owner_hold_ms = 0;
    cfg.policy.slots = 0;
    cfg.policy.reserve_user_slot = true;
    (router, Arc::new(start_gate(cfg).await))
}

fn start(
    gate: &Arc<GateHandle>,
    class: &'static str,
    model: &'static str,
    chunks: u64,
) -> tokio::task::JoinHandle<u16> {
    let gate = Arc::clone(gate);
    tokio::spawn(async move { send(&gate, class, model, chunks, 40).await })
}

async fn post(gate: &GateHandle, class: Option<&str>, path: &str, model: &str) -> u16 {
    let mut request = client()
        .post(gate.url(path))
        .header("content-type", "application/json");
    if let Some(class) = class {
        request = request
            .header("x-noevia-class", class)
            .header("x-noevia-class-token", USER_SECRET);
    }
    let resp = request.body(chat_body(model, 1, 1)).send().await.unwrap();
    resp.status().as_u16()
}

/// Everything that loaded, woke or unloaded a model.
fn moves(router: &FakeRouter) -> Vec<Event> {
    router
        .events()
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                Event::Load(_)
                    | Event::Autoload(_)
                    | Event::Wake(_)
                    | Event::Unload { .. }
                    | Event::Evict(_)
            )
        })
        .collect()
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
    !moves(router).is_empty()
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
    let (router, gate) = setup(&[(A, St::Unloaded, false), (B, St::Unloaded, false)], true).await;
    for path in [
        "/v1/chat/completions",
        "/v1/chat/completions?autoload=true",
        "/v1/chat/completions?autoload=1&autoload=true",
        "/tokenize",
        "/v1/embeddings",
        "/models/load",
        "/models/unload",
    ] {
        for class in [None, Some("user"), Some("background")] {
            assert_ne!(
                post(&gate, class, path, ALIAS).await,
                200,
                "{path} {class:?}"
            );
        }
    }
    assert!(served(&router).is_empty());
    assert_eq!(moves(&router), vec![]);
}

#[tokio::test]
async fn only_a_persons_chat_wakes_a_sleeping_model() {
    let (router, gate) = setup(&[(A, St::Unloaded, false), (B, St::Sleeping, false)], true).await;
    for (path, class) in [
        ("/v1/chat/completions", None),
        ("/v1/chat/completions?autoload=true", Some("background")),
        ("/v1/chat/completions?autoload=false", Some("user")),
        ("/tokenize", Some("user")),
        ("/tokenize", Some("background")),
    ] {
        assert_eq!(
            post(&gate, class, path, ALIAS).await,
            409,
            "{path} {class:?}"
        );
    }
    assert_eq!(moves(&router), vec![]);

    assert_eq!(send(&gate, "user", ALIAS, 1, 1).await, 200);
    assert_eq!(moves(&router), vec![Event::Wake(B.to_owned())]);
    assert_eq!(served(&router), vec![B]);
}

/// The model stops just before the request arrives, and the gate may not know yet: still nothing loads.
#[tokio::test]
async fn a_model_that_just_stopped_is_not_loaded_again() {
    let (router, gate) = setup(&[(A, St::Loaded, false), (B, St::Unloaded, false)], true).await;
    assert_eq!(send(&gate, "user", ALIAS, 1, 1).await, 200);
    router.set_status(A, St::Unloaded);
    assert_ne!(send(&gate, "user", ALIAS, 1, 1).await, 200);
    assert_eq!(moves(&router), vec![]);
}

/// Every slot in use: the owner's chat waits by alias exactly as it does by name.
#[tokio::test]
async fn a_persons_chat_waits_for_a_slot_by_alias_as_by_name() {
    for model in [A, ALIAS] {
        let (_router, gate) = slotted(1, &[(A, St::Loaded, false)]).await;
        let job = start(&gate, "background", A, 12);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            send(&gate, "user", model, 1, 1).await,
            200,
            "one slot, {model}"
        );
        assert_eq!(job.await.unwrap(), 200);

        let (_router, gate) = slotted(2, &[(A, St::Loaded, false)]).await;
        let running = [start(&gate, "user", A, 12), start(&gate, "user", A, 12)];
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Background is still refused, not queued.
        assert_eq!(send(&gate, "background", model, 1, 1).await, 409);
        assert_eq!(
            send(&gate, "user", model, 1, 1).await,
            200,
            "two slots, {model}"
        );
        for request in running {
            assert_eq!(request.await.unwrap(), 200);
        }
    }
}

/// While the owner switches models, alias chats are served by whichever is loaded when their
/// turn comes. None is refused, and none brings the old model back.
#[tokio::test]
async fn alias_chats_follow_a_switch_and_never_cause_one() {
    let (router, gate) = slotted(2, &[(A, St::Loaded, false), (B, St::Unloaded, false)]).await;
    let mut chats = vec![start(&gate, "user", ALIAS, 20)];
    tokio::time::sleep(Duration::from_millis(100)).await;
    let switch = start(&gate, "user", B, 1);
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(120)).await;
        chats.push(start(&gate, "user", ALIAS, 10));
    }
    assert_eq!(switch.await.unwrap(), 200);
    for chat in chats {
        assert_eq!(chat.await.unwrap(), 200);
    }
    assert_eq!(send(&gate, "user", ALIAS, 1, 1).await, 200);
    let served = served(&router);
    assert_eq!(served.last().map(String::as_str), Some(B));
    let first_b = served.iter().position(|m| m == B).unwrap();
    assert!(served.iter().skip(first_b).all(|m| m == B), "{served:?}");
    assert_eq!(
        moves(&router),
        vec![
            Event::Unload {
                model: A.to_owned(),
                busy: false
            },
            Event::Autoload(B.to_owned())
        ]
    );
}

/// The model is unloaded while a chat waits: nothing is left to run on, and nothing loads.
#[tokio::test]
async fn a_waiting_alias_chat_is_refused_when_the_model_goes_away() {
    let (router, gate) = slotted(1, &[(A, St::Loaded, false)]).await;
    let job = start(&gate, "user", A, 10);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let chat = start(&gate, "user", ALIAS, 1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    router.set_status(A, St::Unloaded);
    let _ = job.await.unwrap();
    // 409 from the gate, or the engine's own 400 when the last listing still showed the model.
    let status = chat.await.unwrap();
    assert!(matches!(status, 400 | 409), "{status}");
    assert_eq!(moves(&router), vec![]);
}

#[tokio::test]
async fn the_alias_never_means_an_embedding_model() {
    let (router, gate) = setup(
        &[(EMBED, St::Loaded, false), (A, St::Unloaded, false)],
        true,
    )
    .await;
    for class in ["user", "background"] {
        assert_eq!(send(&gate, class, ALIAS, 1, 1).await, 409, "{class}");
    }
    assert!(served(&router).is_empty());
    assert!(!switched(&router));
}

#[tokio::test]
async fn a_real_model_with_the_same_name_is_not_hidden() {
    let (router, gate) = setup(
        &[(A, St::Loaded, false), (ALIAS, St::Unloaded, false)],
        true,
    )
    .await;
    assert_eq!(send(&gate, "user", ALIAS, 1, 1).await, 200);
    assert_eq!(served(&router), vec![ALIAS]);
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
