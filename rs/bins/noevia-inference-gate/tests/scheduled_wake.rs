//! `POST /gate/v1/scheduled-wake`: wakes one fixed model on an idle engine, and nothing else.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use noevia_inference_gate::scheduled_wake::{LastRound, ScheduledWake};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::*;

const HERS: &str = "route-code";
const OTHER: &str = "route-other";
const SMALL: &str = "route-small";
const TOKEN: &str = "synthetic-wake-secret";
const ADMIN_SECRET: &str = "synthetic-admin-secret-0123456789";
const USER_SECRET: &str = "synthetic-user-secret";

fn claims(name: &str, text: Option<&str>) -> PathBuf {
    let path = std::env::temp_dir().join(format!("gate-wake-{}-{name}", std::process::id()));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    match text {
        Some(text) => std::fs::write(&path, text.replace("NOW", &now.to_string())).unwrap(),
        None => drop(std::fs::remove_file(&path)),
    }
    path
}

struct Setup {
    router: FakeRouter,
    gate: GateHandle,
}

async fn setup(name: &str, hers: St, other: St, text: Option<&str>, strict: bool) -> Setup {
    setup_for(name, hers, other, text, strict, HERS).await
}

async fn setup_for(
    name: &str,
    hers: St,
    other: St,
    text: Option<&str>,
    strict: bool,
    model: &str,
) -> Setup {
    let router = FakeRouter::start(
        &[
            (HERS, hers, false),
            (OTHER, other, false),
            (SMALL, St::Loaded, true),
        ],
        FakeConfig {
            props_total_slots: Some(json!(2)),
            ..FakeConfig::default()
        },
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.automated_no_load = true;
    cfg.require_token = strict;
    cfg.admin_token = Some(ADMIN_SECRET.to_owned());
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.admission.owner_hold_ms = 120_000;
    cfg.scheduled_wake = Some(ScheduledWake {
        token: TOKEN.to_owned(),
        model: model.to_owned(),
        claims_file: claims(name, text),
        timeout: Duration::from_secs(5),
        last_round: LastRound::default(),
        clear: noevia_inference_gate::clear_kept::ClearKept::default(),
    });
    let gate = start_gate(cfg).await;
    assert!(eventually(2_000, || router.listings() > 0).await);
    Setup { router, gate }
}

async fn ask(gate: &GateHandle, token: Option<&str>, body: &str) -> (u16, Value) {
    let mut request = client()
        .post(gate.url("/gate/v1/scheduled-wake"))
        .body(body.to_owned());
    if let Some(token) = token {
        request = request.header("x-noevia-wake-token", token);
    }
    let response = request.send().await.unwrap();
    (response.status().as_u16(), json_of(response).await)
}

async fn wake(gate: &GateHandle) -> (u16, Value) {
    ask(gate, Some(TOKEN), r#"{"purpose":"sleep-hour"}"#).await
}

async fn held(gate: &GateHandle) -> bool {
    let status = client().get(gate.url("/gate/v1/status")).send().await;
    json_of(status.unwrap()).await["maintenance"]["held"] == true
}

fn quiet(router: &FakeRouter) -> bool {
    !router.events().iter().any(|e| {
        matches!(
            e,
            Event::Load(_) | Event::Autoload(_) | Event::Wake(_) | Event::Unload { .. }
        )
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_wakes_or_loads_the_one_model_and_gives_the_hold_back() {
    for (name, hers, strict) in [
        ("asleep", St::Sleeping, false),
        ("unloaded", St::Unloaded, false),
        ("strict", St::Sleeping, true),
    ] {
        let s = setup(name, hers, St::Unloaded, Some("none NOW\n"), strict).await;
        let (status, body) = wake(&s.gate).await;
        assert_eq!(
            (status, body),
            (200, json!({"state": "awake", "model": HERS})),
            "{name}"
        );
        assert_eq!(s.router.status(HERS), St::Loaded, "{name}");
        assert!(!held(&s.gate).await, "{name}");
        // It is nobody\x27s turn: no owner hold follows.
        let state = client().get(s.gate.url("/gate/v1/status")).send().await;
        let state = json_of(state.unwrap()).await;
        assert_eq!(state["scheduler"]["owner_hold"], false, "{name}");
        // A person is served at once afterwards.
        let person = client()
            .post(s.gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER_SECRET)
            .body(chat_body(HERS, 1, 10));
        assert_eq!(person.send().await.unwrap().status(), 200, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chat_model_that_is_awake_is_left_alone() {
    for (name, hers, other, want) in [
        ("hers", St::Loaded, St::Unloaded, HERS),
        ("another", St::Unloaded, St::Loaded, OTHER),
        ("another-hers-asleep", St::Sleeping, St::Loaded, OTHER),
    ] {
        // Also with a claim open.
        let s = setup(name, hers, other, Some("open NOW"), false).await;
        let (status, body) = wake(&s.gate).await;
        assert_eq!(
            (status, body),
            (200, json!({"state": "awake", "model": want})),
            "{name}"
        );
        assert!(quiet(&s.router), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_else_wins_over_the_wake() {
    for (name, hers, other, text, model, status, code) in [
        (
            "sleeper",
            St::Unloaded,
            St::Sleeping,
            Some("none NOW"),
            HERS,
            409,
            "other_model_asleep",
        ),
        (
            "claim",
            St::Sleeping,
            St::Unloaded,
            Some("open NOW"),
            HERS,
            409,
            "gpu_claimed",
        ),
        (
            "old",
            St::Sleeping,
            St::Unloaded,
            Some("none 1000"),
            HERS,
            409,
            "claims_unknown",
        ),
        (
            "nofile",
            St::Sleeping,
            St::Unloaded,
            None,
            HERS,
            409,
            "claims_unknown",
        ),
        (
            "missing",
            St::Sleeping,
            St::Unloaded,
            Some("none NOW"),
            "route-gone",
            409,
            "model_missing",
        ),
        (
            "small",
            St::Sleeping,
            St::Unloaded,
            Some("none NOW"),
            SMALL,
            409,
            "model_missing",
        ),
    ] {
        let s = setup_for(name, hers, other, text, false, model).await;
        let (got, body) = wake(&s.gate).await;
        assert_eq!(
            (got, body["error"]["code"].as_str().unwrap()),
            (status, code),
            "{name}"
        );
        assert!(quiet(&s.router), "{name}");
        assert!(!held(&s.gate).await, "{name}");
    }
    // Somebody else\x27s maintenance hold, and it stays theirs.
    let s = setup("hold", St::Sleeping, St::Unloaded, Some("none NOW"), false).await;
    let hold = client()
        .post(s.gate.url("/gate/v1/maintenance"))
        .header("x-noevia-gate-admin", ADMIN_SECRET)
        .body("{}");
    assert_eq!(hold.send().await.unwrap().status(), 201);
    let (got, body) = wake(&s.gate).await;
    assert_eq!(
        (got, &body["error"]["code"]),
        (409, &json!("maintenance_held"))
    );
    assert!(held(&s.gate).await);
    assert!(quiet(&s.router));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_its_token_and_a_known_purpose_open_it() {
    let s = setup("token", St::Sleeping, St::Unloaded, Some("none NOW"), false).await;
    let good = r#"{"purpose":"sleep-hour"}"#;
    for token in [None, Some("wrong"), Some(ADMIN_SECRET), Some(USER_SECRET)] {
        let (status, body) = ask(&s.gate, token, good).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (401, &json!("wake_token_required"))
        );
    }
    let long = format!(r#"{{"purpose":"sleep-hour","x":"{}"}}"#, "a".repeat(5_000));
    for body in [
        "",
        "{}",
        r#"{"purpose":"nap"}"#,
        r#"{"purpose":"sleep-hour","model":"route-other"}"#,
        long.as_str(),
    ] {
        let (status, answer) = ask(&s.gate, Some(TOKEN), body).await;
        assert_eq!(
            (status, &answer["error"]["code"]),
            (400, &json!("invalid_purpose")),
            "{body:.40}"
        );
    }
    assert!(quiet(&s.router));
    // Its token opens nothing else.
    let lease = client()
        .post(s.gate.url("/gate/v1/maintenance"))
        .header("x-noevia-gate-admin", TOKEN)
        .body("{}");
    assert_eq!(lease.send().await.unwrap().status(), 403);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_is_not_there_unless_it_is_set_up() {
    let router = FakeRouter::start(&[(HERS, St::Sleeping, false)], FakeConfig::default()).await;
    let gate = start_gate(test_config(router.url())).await;
    let (status, body) = wake(&gate).await;
    assert_eq!((status, &body["error"]["code"]), (404, &json!("not_found")));
    assert!(quiet(&router));
}

/// A caller that hangs up while the model loads leaves no hold behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_that_leaves_leaves_no_hold() {
    let s = setup(
        "leaves",
        St::Unloaded,
        St::Unloaded,
        Some("none NOW"),
        false,
    )
    .await;
    s.router.configure(|c| c.load_ms = 1_500);
    let asked = client()
        .post(s.gate.url("/gate/v1/scheduled-wake"))
        .header("x-noevia-wake-token", TOKEN)
        .timeout(Duration::from_millis(300))
        .body(r#"{"purpose":"sleep-hour"}"#)
        .send()
        .await;
    assert!(asked.is_err());
    let until = std::time::Instant::now() + Duration::from_secs(4);
    while held(&s.gate).await {
        assert!(std::time::Instant::now() < until, "the hold stayed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

const ROUND: &str = r#"{"purpose":"round"}"#;

/// A round of her own wakes the model like the sleep hour does, but not again within five minutes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_round_wakes_the_model_once_in_five_minutes() {
    let s = setup("round", St::Sleeping, St::Unloaded, Some("none NOW"), true).await;
    let (status, body) = ask(&s.gate, Some(TOKEN), ROUND).await;
    assert_eq!(
        (status, body),
        (200, json!({"state": "awake", "model": HERS}))
    );
    assert_eq!(s.router.status(HERS), St::Loaded);
    // Awake is awake: no wake, no limit.
    for _ in 0..3 {
        assert_eq!(ask(&s.gate, Some(TOKEN), ROUND).await.0, 200);
    }
    s.router.set_status(HERS, St::Sleeping);
    let response = client()
        .post(s.gate.url("/gate/v1/scheduled-wake"))
        .header("x-noevia-wake-token", TOKEN)
        .body(ROUND)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 429);
    let after = response.headers()["retry-after"].to_str().unwrap();
    assert!(
        (1..=300).contains(&after.parse::<u64>().unwrap()),
        "{after}"
    );
    assert_eq!(json_of(response).await["error"]["code"], "too_soon");
    assert_eq!(s.router.status(HERS), St::Sleeping);
    assert!(!held(&s.gate).await);
    // The planned sleep hour is not held up by it.
    assert_eq!(wake(&s.gate).await.0, 200);
    assert_eq!(s.router.status(HERS), St::Loaded);
}

/// What was refused did not wake anything, so the next try may come at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_round_does_not_count() {
    let s = setup(
        "round-no",
        St::Sleeping,
        St::Unloaded,
        Some("open NOW"),
        false,
    )
    .await;
    for _ in 0..2 {
        let (status, body) = ask(&s.gate, Some(TOKEN), ROUND).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("gpu_claimed"))
        );
    }
    assert!(quiet(&s.router));
    drop(claims("round-no", Some("none NOW")));
    assert_eq!(ask(&s.gate, Some(TOKEN), ROUND).await.0, 200);
    assert_eq!(s.router.status(HERS), St::Loaded);
}
