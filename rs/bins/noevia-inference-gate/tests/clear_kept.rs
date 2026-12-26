//! `/gate/v1/clear-kept`: the kept chats go with the model's process, on an idle engine only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use noevia_inference_gate::clear_kept::ClearKept;
use noevia_inference_gate::scheduled_wake::{LastRound, ScheduledWake};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::*;

const HERS: &str = "route-code";
const OTHER: &str = "route-other";
const SMALL: &str = "route-small";
const TOKEN: &str = "synthetic-wake-secret";
const ADMIN: &str = "synthetic-admin-secret-0123456789";
const USER: &str = "synthetic-user-secret";

fn claims(name: &str, state: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("gate-clear-{}-{name}", std::process::id()));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(&path, format!("{state} {now}\n")).unwrap();
    path
}

struct Setup {
    router: FakeRouter,
    gate: GateHandle,
}

async fn setup(name: &str, hers: St, other: St, claim: &str, times: [u64; 2]) -> Setup {
    setup_with(name, hers, other, claim, times, |_| {}).await
}

async fn setup_with(
    name: &str,
    hers: St,
    other: St,
    claim: &str,
    times: [u64; 2],
    change: impl FnOnce(&mut noevia_inference_gate::GateConfig),
) -> Setup {
    let router = FakeRouter::start(
        &[
            (HERS, hers, false),
            (OTHER, other, false),
            (SMALL, St::Loaded, true),
        ],
        FakeConfig {
            stop_ms: 100,
            // The big one and the small one beside it, or the made-up router makes room by itself.
            models_max: 3,
            ..FakeConfig::default()
        },
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.automated_no_load = true;
    cfg.require_token = true;
    cfg.admin_token = Some(ADMIN.to_owned());
    cfg.user_token = Some(USER.to_owned());
    cfg.scheduled_wake = Some(ScheduledWake {
        token: TOKEN.to_owned(),
        model: HERS.to_owned(),
        claims_file: claims(name, claim),
        timeout: Duration::from_secs(5),
        last_round: LastRound::default(),
        clear: ClearKept::with_times(
            Duration::from_millis(20),
            Duration::from_millis(times[0]),
            Duration::from_millis(times[1]),
            Duration::from_millis(600),
        ),
    });
    change(&mut cfg);
    let gate = start_gate(cfg).await;
    assert!(eventually(2_000, || router.listings() > 0).await);
    Setup { router, gate }
}

impl Setup {
    async fn call(&self, method: reqwest::Method, token: Option<&str>) -> (u16, Value) {
        let mut request = client().request(method, self.gate.url("/gate/v1/clear-kept"));
        if let Some(token) = token {
            request = request.header("x-noevia-wake-token", token);
        }
        let response = request.send().await.unwrap();
        (response.status().as_u16(), json_of(response).await)
    }

    async fn ask(&self) -> Value {
        let (status, body) = self.call(reqwest::Method::POST, Some(TOKEN)).await;
        assert_eq!(status, 202);
        body
    }

    async fn state(&self) -> Value {
        let (status, body) = self.call(reqwest::Method::GET, Some(TOKEN)).await;
        assert_eq!(status, 200);
        body
    }

    async fn is_done(&self, ms: u64) -> bool {
        let until = std::time::Instant::now() + Duration::from_millis(ms);
        while std::time::Instant::now() < until {
            if self.state().await["state"] == "done" {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    /// Done, the model there again and the engine free.
    async fn settled(&self, model: &str) {
        assert!(self.is_done(5_000).await);
        assert!(eventually(5_000, || self.router.status(model) == St::Loaded).await);
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while status(&self.gate).await["maintenance"]["held"] == true {
            assert!(std::time::Instant::now() < until, "the hold stayed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn unloads(&self) -> Vec<(String, bool)> {
        let events = self.router.events().into_iter();
        events
            .filter_map(|e| match e {
                Event::Unload { model, busy } => Some((model, busy)),
                _ => None,
            })
            .collect()
    }

    fn person(&self, chunks: u64, chunk_ms: u64) -> reqwest::RequestBuilder {
        client()
            .post(self.gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", USER)
            .body(chat_body(HERS, chunks, chunk_ms))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_model_goes_and_comes_back_whichever_it_is() {
    for (name, hers, other, there) in [
        ("awake", St::Loaded, St::Unloaded, HERS),
        ("asleep", St::Sleeping, St::Unloaded, HERS),
        ("another", St::Unloaded, St::Loaded, OTHER),
    ] {
        let s = setup(name, hers, other, "none", [0, 0]).await;
        assert_eq!(s.state().await["state"], "none", "{name}");
        let noted = s.ask().await;
        assert_eq!(noted["state"], "noted", "{name}");
        s.settled(there).await;
        let done = s.state().await;
        assert_eq!(done["asked_at"], noted["asked_at"], "{name}");
        assert_eq!(done["reload"], "loaded", "{name}");
        assert!(
            done["done_at"].as_u64().unwrap() >= noted["asked_at"].as_u64().unwrap(),
            "{name}"
        );
        // Once, nothing cut, and the small model beside it stayed.
        assert_eq!(s.unloads(), [(there.to_owned(), false)], "{name}");
        assert_eq!(s.router.status(SMALL), St::Loaded, "{name}");
        assert_eq!(s.person(1, 10).send().await.unwrap().status(), 200);
    }
}

/// `done` says that the process is gone, not that its unload was accepted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_is_not_done_before_the_model_is_gone() {
    let s = setup("stuck", St::Loaded, St::Unloaded, "none", [0, 0]).await;
    s.router.set_stuck(true);
    s.ask().await;
    assert!(eventually(2_000, || !s.unloads().is_empty()).await);
    // Longer than the gate waits for it in one try.
    assert!(!s.is_done(900).await);
    assert_eq!(s.router.status(HERS), St::Stopping);
    s.router.set_stuck(false);
    // The try that ended without it still owes the model.
    s.settled(HERS).await;
    assert_eq!(s.state().await["reload"], "loaded");
    assert_eq!(s.unloads().len(), 1);
}

/// Neither when the listing has a word of its own for a process on its way out, or one nobody knows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_its_way_out_is_not_gone() {
    for (name, word) in [("unloading", "unloading"), ("word", "winding-down")] {
        let s = setup(name, St::Loaded, St::Unloaded, "none", [0, 0]).await;
        s.router.configure(|c| c.stopping_says = word);
        s.router.set_stuck(true);
        s.ask().await;
        assert!(eventually(2_000, || !s.unloads().is_empty()).await);
        assert!(!s.is_done(300).await, "{name}");
        s.router.set_stuck(false);
        s.settled(HERS).await;
        assert_eq!(s.state().await["reload"], "loaded", "{name}");
    }
    // It was on its way out before anybody asked.
    let s = setup("before", St::Stopping, St::Unloaded, "none", [0, 0]).await;
    s.router.configure(|c| c.stopping_says = "unloading");
    tokio::time::sleep(Duration::from_millis(100)).await;
    s.ask().await;
    assert!(!s.is_done(300).await);
}

/// In the minutes after a person's turn the owner hold keeps others out, and not the gate's own work.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_model_comes_back_during_the_owner_hold() {
    let s = setup_with("owner", St::Loaded, St::Unloaded, "none", [0, 0], |c| {
        c.admission.owner_hold_ms = 120_000;
    })
    .await;
    let answer = s.person(1, 1).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    answer.text().await.unwrap();
    assert_eq!(
        status(&s.gate).await["scheduler"]["owner_hold"],
        json!(true)
    );
    s.ask().await;
    s.settled(HERS).await;
    assert_eq!(s.state().await["reload"], "loaded");
}

/// A model that is not for chat beside hers: both go, one after the other, and hers comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_models_go_one_after_the_other() {
    let s = setup_with("two", St::Loaded, St::Loaded, "none", [0, 0], |c| {
        c.admission.not_chat = [OTHER.to_owned()].into_iter().collect();
    })
    .await;
    s.ask().await;
    s.settled(HERS).await;
    let mut gone = s.unloads();
    gone.sort();
    assert_eq!(gone, [(HERS.to_owned(), false), (OTHER.to_owned(), false)]);
    assert_eq!(s.router.status(OTHER), St::Unloaded);
    assert_eq!(s.state().await["reload"], "loaded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_in_between_keeps_the_model_out() {
    let s = setup("between", St::Loaded, St::Unloaded, "none", [0, 0]).await;
    s.router.configure(|c| c.stop_ms = 400);
    s.ask().await;
    assert!(eventually(2_000, || !s.unloads().is_empty()).await);
    drop(claims("between", "open"));
    assert!(s.is_done(3_000).await);
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while s.state().await["reload"] == "loading" {
        assert!(std::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(s.state().await["reload"], "skipped");
    assert_eq!(s.router.status(HERS), St::Unloaded);
}

/// The caller hears that the chats are gone, and also that the model did not come back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_reload_is_told() {
    let s = setup_with("fails", St::Loaded, St::Unloaded, "none", [0, 0], |c| {
        if let Some(wake) = c.scheduled_wake.as_mut() {
            wake.timeout = Duration::from_millis(300);
        }
    })
    .await;
    s.router.configure(|c| c.load_ms = 1_500);
    s.ask().await;
    assert!(s.is_done(3_000).await);
    assert_eq!(s.state().await["reload"], "loading");
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while s.state().await["reload"] == "loading" {
        assert!(std::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let state = s.state().await;
    assert_eq!(
        (&state["state"], &state["reload"]),
        (&json!("done"), &json!("failed"))
    );
}

/// The rest begins when the work ends: a long answer that is just over is no rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_rest_counts_from_the_end_of_the_work() {
    let s = setup("end", St::Loaded, St::Unloaded, "none", [500, 60_000]).await;
    let person = tokio::spawn(s.person(40, 20).send());
    tokio::time::sleep(Duration::from_millis(100)).await;
    s.ask().await;
    person.await.unwrap().unwrap().text().await.unwrap();
    assert!(!s.is_done(300).await);
    assert!(s.unloads().is_empty());
    s.settled(HERS).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_no_model_there_is_nothing_to_clear() {
    let s = setup("empty", St::Unloaded, St::Unloaded, "none", [0, 0]).await;
    s.ask().await;
    assert!(s.is_done(2_000).await);
    assert_eq!(s.state().await["reload"], "none");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(s.unloads().is_empty());
    assert_eq!(s.router.status(HERS), St::Unloaded);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_answer_is_never_cut() {
    let s = setup("busy", St::Loaded, St::Unloaded, "none", [0, 0]).await;
    let person = tokio::spawn(s.person(60, 20).send());
    assert!(
        eventually(2_000, || s
            .router
            .events()
            .iter()
            .any(|e| matches!(e, Event::Request { .. })))
        .await
    );
    s.ask().await;
    assert!(!s.is_done(300).await);
    assert!(s.unloads().is_empty());
    let answer = person.await.unwrap().unwrap();
    assert_eq!(answer.status(), 200);
    answer.text().await.unwrap();
    s.settled(HERS).await;
    assert!(s.router.cuts().is_empty());
}

/// Between two steps of somebody's work the engine is idle too: it waits for a longer rest, but not
/// for ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_waits_for_a_rest_and_not_for_ever() {
    for (name, patience, cleared) in [("rest", 60_000, false), ("patience", 600, true)] {
        let s = setup(name, St::Loaded, St::Unloaded, "none", [500, patience]).await;
        s.ask().await;
        for _ in 0..12 {
            let answer = s.person(1, 1).send().await.unwrap();
            assert_eq!(answer.status(), 200, "{name}");
            answer.text().await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(!s.unloads().is_empty(), cleared, "{name}");
        s.settled(HERS).await;
        assert!(s.router.cuts().is_empty(), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_and_a_hold_of_others_come_first() {
    let s = setup("claim", St::Loaded, St::Unloaded, "open", [0, 0]).await;
    s.ask().await;
    assert!(!s.is_done(300).await);
    // Neither does it start when the claims can't be told.
    drop(claims("claim", "maybe"));
    assert!(!s.is_done(300).await);
    assert!(s.unloads().is_empty());
    drop(claims("claim", "none"));
    s.settled(HERS).await;

    let s = setup("hold", St::Loaded, St::Unloaded, "none", [0, 0]).await;
    let hold = client()
        .post(s.gate.url("/gate/v1/maintenance"))
        .header("x-noevia-gate-admin", ADMIN)
        .body("{}")
        .send()
        .await
        .unwrap();
    let hold = json_of(hold).await["hold"].as_str().unwrap().to_owned();
    s.ask().await;
    assert!(!s.is_done(300).await);
    assert!(s.unloads().is_empty());
    let end = client()
        .delete(s.gate.url(&format!("/gate/v1/maintenance/{hold}")))
        .header("x-noevia-gate-admin", ADMIN);
    assert_eq!(end.send().await.unwrap().status(), 204);
    s.settled(HERS).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn asked_twice_it_happens_once_and_after_done_once_more() {
    let s = setup("twice", St::Loaded, St::Unloaded, "none", [300, 60_000]).await;
    let first = s.ask().await;
    for _ in 0..4 {
        assert_eq!(s.ask().await, first);
    }
    s.settled(HERS).await;
    assert_eq!(s.unloads().len(), 1);
    assert_eq!(s.ask().await["done_at"], Value::Null);
    s.settled(HERS).await;
    assert_eq!(s.unloads().len(), 2);
}

/// Asked while the model is loaded again: that chat may already be a new one, so it is a new round.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn asked_during_the_loading_it_happens_again() {
    let s = setup("during", St::Loaded, St::Unloaded, "none", [0, 0]).await;
    s.router.configure(|c| c.load_ms = 600);
    s.ask().await;
    assert!(s.is_done(3_000).await);
    assert_eq!(s.ask().await["state"], "noted");
    assert_eq!(s.unloads().len(), 1);
    s.settled(HERS).await;
    assert_eq!(s.unloads().len(), 2);
}

/// Whoever writes meanwhile waits for the model and is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_meanwhile_is_answered() {
    let s = setup("meanwhile", St::Loaded, St::Unloaded, "none", [0, 0]).await;
    s.router.configure(|c| c.load_ms = 400);
    s.ask().await;
    assert!(eventually(2_000, || !s.unloads().is_empty()).await);
    let answer = s.person(1, 10).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    answer.text().await.unwrap();
    s.settled(HERS).await;
    assert_eq!(s.unloads(), [(HERS.to_owned(), false)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_its_token_opens_it() {
    let s = setup("token", St::Loaded, St::Unloaded, "none", [0, 0]).await;
    for token in [None, Some("wrong"), Some(ADMIN), Some(USER)] {
        for method in [reqwest::Method::POST, reqwest::Method::GET] {
            let (status, body) = s.call(method, token).await;
            assert_eq!(
                (status, &body["error"]["code"]),
                (401, &json!("wake_token_required"))
            );
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(s.state().await["state"], "none");
    assert!(s.unloads().is_empty());

    let router = FakeRouter::start(&[(HERS, St::Loaded, false)], FakeConfig::default()).await;
    let gate = start_gate(test_config(router.url())).await;
    let s = Setup { router, gate };
    let (status, body) = s.call(reqwest::Method::POST, Some(TOKEN)).await;
    assert_eq!((status, &body["error"]["code"]), (404, &json!("not_found")));
}
