//! `GATE_OWNER_HOLD_EXEMPT_CLIENTS` end to end, with the switches of the running gate: a 120 s owner hold,
//! two slots with one reserved, and no loads for automated callers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use serde_json::json;
use std::time::Duration;
use support::*;

const CODE: &str = "route-code";
const OTHER: &str = "route-other";
const USER_SECRET: &str = "synthetic-user-secret";
const BEAT: &str = "novie-heartbeat";

async fn setup(exempt: &[&str]) -> (FakeRouter, GateHandle) {
    let router = FakeRouter::start(
        &[(CODE, St::Loaded, false), (OTHER, St::Unloaded, false)],
        FakeConfig {
            props_total_slots: Some(json!(2)),
            ..FakeConfig::default()
        },
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 0;
    cfg.policy.reserve_user_slot = true;
    cfg.automated_no_load = true;
    cfg.admission.owner_hold_ms = 120_000;
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.hold_exempt_clients = exempt.iter().map(|c| (*c).to_owned()).collect();
    (router, start_gate(cfg).await)
}

/// A background request from `client` (no name when empty).
async fn background(gate: &GateHandle, client_name: &str, model: &str) -> (u16, String) {
    let mut request = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "background")
        .header("x-noevia-max-wait-ms", "300")
        .body(chat_body(model, 2, 10));
    if !client_name.is_empty() {
        request = request.header("x-noevia-client", client_name);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status().as_u16();
    (status, answer.text().await.unwrap_or_default())
}

fn turn(gate: &GateHandle, chunks: u64) -> reqwest::RequestBuilder {
    client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET)
        .body(chat_body(CODE, chunks, 40))
}

async fn status_for(gate: &GateHandle, client_name: &str) -> serde_json::Value {
    let mut request = client().get(gate.url("/gate/v1/status"));
    if !client_name.is_empty() {
        request = request.header("x-noevia-client", client_name);
    }
    json_of(request.send().await.unwrap()).await
}

#[tokio::test]
async fn only_the_named_client_passes_the_hold() {
    let (_router, gate) = setup(&[BEAT]).await;
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    assert_eq!(background(&gate, BEAT, CODE).await.0, 200);
    for other in ["", "relay", "novie-heartbeat2", "Novie-Heartbeat", "web"] {
        let (status, body) = background(&gate, other, CODE).await;
        assert!(status != 200, "{other:?} passed the hold");
        assert!(body.contains("engine_busy"), "{other:?}: {status} {body}");
    }
    // still held after the exempt request
    assert_eq!(status(&gate).await["scheduler"]["owner_hold"], true);
}

#[tokio::test]
async fn with_no_names_set_everyone_waits() {
    let (_router, gate) = setup(&[]).await;
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    let (status, body) = background(&gate, BEAT, CODE).await;
    assert!(status != 200 && body.contains("engine_busy"), "{status}");
    assert_eq!(
        status_for(&gate, BEAT).await["caller"]["held_for_owner"],
        true
    );
}

#[tokio::test]
async fn it_waits_while_the_owner_is_being_answered_and_goes_on_right_after() {
    let (_router, gate) = setup(&[BEAT]).await;
    let reply = turn(&gate, 25).send().await.unwrap();
    assert_eq!(reply.status(), 200);
    let (status, body) = background(&gate, BEAT, CODE).await;
    assert!(status != 200 && body.contains("engine_busy"), "{status}");
    let _ = reply.text().await;
    let mut last = (0, String::new());
    let started = std::time::Instant::now();
    while last.0 != 200 && started.elapsed() < Duration::from_secs(5) {
        last = background(&gate, BEAT, CODE).await;
    }
    assert_eq!(last.0, 200, "{}", last.1);
}

/// The status must not say "go" to a client whose next request is refused for the hold, or the other way.
#[tokio::test]
async fn the_status_and_the_requests_follow_one_rule() {
    let (_router, gate) = setup(&[BEAT]).await;
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    for name in [
        BEAT,
        "",
        "relay",
        "web",
        "novie-heartbeat2",
        "Novie-Heartbeat",
    ] {
        let held = status_for(&gate, name).await["caller"]["held_for_owner"]
            .as_bool()
            .unwrap();
        let (status, body) = background(&gate, name, CODE).await;
        assert_eq!(held, status != 200, "{name:?}: {status} {body}");
    }
}

#[tokio::test]
async fn it_cannot_load_another_model() {
    let (router, gate) = setup(&[BEAT]).await;
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    let _ = background(&gate, BEAT, OTHER).await;
    assert_eq!(router.status(OTHER), St::Unloaded);
    assert_eq!(router.status(CODE), St::Loaded);
}

#[tokio::test]
async fn the_status_answers_for_the_client_that_asks() {
    let (_router, gate) = setup(&[BEAT]).await;
    let before = status_for(&gate, "").await;
    assert_eq!(before["scheduler"]["owner_hold"], false);
    assert_eq!(before["caller"]["held_for_owner"], false);
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    for (name, held) in [(BEAT, false), ("", true), ("relay", true), ("web", true)] {
        let status = status_for(&gate, name).await;
        assert_eq!(status["scheduler"]["owner_hold"], true, "{name:?}");
        assert_eq!(status["caller"]["held_for_owner"], held, "{name:?}");
    }
}
