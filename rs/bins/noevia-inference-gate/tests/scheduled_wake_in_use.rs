//! The scheduled wake never pushes out a model that is in use, with the listing interval of production.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_arguments
)]

mod support;

use noevia_inference_gate::scheduled_wake::{LastRound, ScheduledWake};
use serde_json::{json, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::*;

const HERS: &str = "route-code";
const OTHER: &str = "route-other";
const TOKEN: &str = "synthetic-wake-secret";
const USER: &str = "synthetic-user-secret";

struct S {
    router: FakeRouter,
    gate: GateHandle,
}

async fn setup(
    name: &str,
    hers: St,
    other: St,
    idle_ms: u64,
    load_ms: u64,
    hold: u64,
    grace: u64,
    wake_s: u64,
    not_chat: bool,
) -> S {
    let router = FakeRouter::start(
        &[(HERS, hers, false), (OTHER, other, false)],
        FakeConfig {
            load_ms,
            ..FakeConfig::default()
        },
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.automated_no_load = true;
    cfg.user_token = Some(USER.into());
    cfg.admission.owner_hold_ms = hold;
    cfg.admission.residency_grace_ms = grace;
    cfg.listing_idle_interval = Duration::from_millis(idle_ms);
    if not_chat {
        cfg.admission.not_chat = [OTHER.to_owned()].into_iter().collect();
    }
    let p = std::env::temp_dir().join(format!("rev-wake-{}-{name}", std::process::id()));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(&p, format!("none {now}\n")).unwrap();
    cfg.scheduled_wake = Some(ScheduledWake {
        token: TOKEN.into(),
        model: HERS.into(),
        claims_file: p,
        timeout: Duration::from_secs(wake_s),
        last_round: LastRound::default(),
        clear: noevia_inference_gate::clear_kept::ClearKept::default(),
    });
    let gate = start_gate(cfg).await;
    assert!(eventually(2_000, || router.listings() > 0).await);
    tokio::time::sleep(Duration::from_millis(50)).await;
    S { router, gate }
}

async fn wake(g: &GateHandle) -> (u16, Value) {
    let r = client()
        .post(g.url("/gate/v1/scheduled-wake"))
        .header("x-noevia-wake-token", TOKEN)
        .body(r#"{"purpose":"sleep-hour"}"#)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), json_of(r).await)
}

async fn person(g: &GateHandle, model: &str) -> (u16, String) {
    let r = client()
        .post(g.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER)
        .body(chat_body(model, 2, 10))
        .send()
        .await
        .unwrap();
    (
        r.status().as_u16(),
        r.text().await.unwrap_or_else(|_| "<cut>".into()),
    )
}

fn kept(s: &S, tag: &str, answer: &(u16, Value)) {
    let gone =
        s.router.events().iter().any(
            |e| matches!(e, Event::Unload { model, .. } | Event::Evict(model) if model == OTHER),
        );
    assert!(
        !gone && s.router.status(OTHER) == St::Loaded,
        "{tag}: the model in use was pushed out; answer {answer:?}"
    );
}

// The production listing interval (5 s). A person's short chat loads OTHER between two readings.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_short_turn() {
    let s = setup(
        "p1",
        St::Unloaded,
        St::Unloaded,
        5_000,
        1_000,
        0,
        100,
        20,
        false,
    )
    .await;
    assert_eq!(person(&s.gate, OTHER).await.0, 200);
    let a = wake(&s.gate).await;
    kept(&s, "p1", &a);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_short_turn_with_the_owner_hold_on() {
    let s = setup(
        "p2",
        St::Unloaded,
        St::Unloaded,
        5_000,
        1_000,
        120_000,
        100,
        20,
        false,
    )
    .await;
    assert_eq!(person(&s.gate, OTHER).await.0, 200);
    let a = wake(&s.gate).await;
    kept(&s, "p2", &a);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_short_turn_with_a_long_grace() {
    // Grace longer than the reading interval: a fresh reading arrives while the wake waits.
    let s = setup(
        "p3",
        St::Unloaded,
        St::Unloaded,
        2_000,
        200,
        0,
        4_000,
        20,
        false,
    )
    .await;
    assert_eq!(person(&s.gate, OTHER).await.0, 200);
    let a = wake(&s.gate).await;
    kept(&s, "p3", &a);
}

// Loaded at the engine itself since the last reading.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn loaded_beside_the_gate() {
    let s = setup(
        "p4",
        St::Unloaded,
        St::Unloaded,
        5_000,
        60,
        0,
        100,
        20,
        false,
    )
    .await;
    s.router.set_status(OTHER, St::Loaded);
    let a = wake(&s.gate).await;
    kept(&s, "p4", &a);
}

// Control: the same turn, and the listing is read again before the wake.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_new_listing() {
    let s = setup(
        "c1",
        St::Unloaded,
        St::Unloaded,
        500,
        100,
        0,
        100,
        20,
        false,
    )
    .await;
    assert_eq!(person(&s.gate, OTHER).await.0, 200);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let a = wake(&s.gate).await;
    kept(&s, "c1", &a);
    assert_eq!(a, (200, json!({"state":"awake","model":OTHER})));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_timeout_is_504_and_the_hold_ends() {
    let s = setup(
        "o1",
        St::Unloaded,
        St::Unloaded,
        100,
        4_000,
        0,
        100,
        1,
        false,
    )
    .await;
    let a = wake(&s.gate).await;
    assert_eq!((a.0, &a.1["error"]["code"]), (504, &json!("wake_timeout")));
    assert_eq!(status(&s.gate).await["maintenance"]["held"], false);
    assert_eq!(person(&s.gate, HERS).await.0, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_engine_that_is_down_is_503() {
    let s = setup("o2", St::Sleeping, St::Unloaded, 50, 60, 0, 100, 5, false).await;
    s.router
        .down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    let a = wake(&s.gate).await;
    assert_eq!(
        (a.0, &a.1["error"]["code"]),
        (503, &json!("engine_unavailable"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_and_a_second_wake_during_the_wake() {
    let s = setup(
        "o3",
        St::Unloaded,
        St::Unloaded,
        5_000,
        1_500,
        0,
        100,
        10,
        false,
    )
    .await;
    let (w, p, second) = tokio::join!(
        wake(&s.gate),
        async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            person(&s.gate, HERS).await
        },
        async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            wake(&s.gate).await
        }
    );
    assert_eq!((w.0, p.0), (200, 200));
    assert_eq!(second.0, 409);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_work_is_busy() {
    let s = setup(
        "o4",
        St::Unloaded,
        St::Unloaded,
        5_000,
        1_500,
        0,
        100,
        10,
        false,
    )
    .await;
    let (p, w) = tokio::join!(person(&s.gate, OTHER), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        wake(&s.gate).await
    });
    assert_eq!(
        (p.0, w.0, &w.1["error"]["code"]),
        (200, 409, &json!("engine_busy"))
    );
    kept(&s, "o4", &w);
}

/// A model in the slot that is not one to chat with is no answer, and stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_that_is_not_for_chat_is_not_the_answer() {
    let s = setup(
        "notchat",
        St::Unloaded,
        St::Loaded,
        5_000,
        60,
        0,
        100,
        10,
        true,
    )
    .await;
    let a = wake(&s.gate).await;
    kept(&s, "not chat", &a);
    assert_eq!((a.0, &a.1["error"]["code"]), (409, &json!("engine_busy")));
}

/// Sent to another route by mistake, the token stays in the gate.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_token_is_never_passed_on() {
    let s = setup(
        "header",
        St::Loaded,
        St::Unloaded,
        5_000,
        60,
        0,
        100,
        10,
        false,
    )
    .await;
    let sent = client()
        .post(s.gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-wake-token", TOKEN)
        .body(chat_body(HERS, 1, 5));
    assert_eq!(sent.send().await.unwrap().status(), 200);
    let seen = s.router.state.lock().unwrap().seen_headers.clone();
    assert!(seen.iter().any(|(p, _)| p == "/v1/chat/completions"));
    assert!(!seen
        .iter()
        .any(|(_, h)| h.contains_key("x-noevia-wake-token")));
}

/// Loaded beside the gate after its first look: the claims file is a pipe here, so the wake stands still
/// under its hold until the test writes into it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn loaded_between_the_two_looks() {
    let s = setup(
        "between",
        St::Unloaded,
        St::Unloaded,
        5_000,
        60,
        0,
        100,
        10,
        false,
    )
    .await;
    let pipe = std::env::temp_dir().join(format!("rev-wake-{}-between", std::process::id()));
    std::fs::remove_file(&pipe).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let (answer, ()) = tokio::join!(wake(&s.gate), async {
        while status(&s.gate).await["maintenance"]["held"] != true {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        s.router.set_status(OTHER, St::Loaded);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let text = format!("none {}\n", now.as_secs());
        tokio::task::spawn_blocking(move || std::fs::write(pipe, text).unwrap())
            .await
            .unwrap();
    });
    kept(&s, "between", &answer);
    assert_eq!(answer, (200, json!({"state": "awake", "model": OTHER})));
}
