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
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

const CODE: &str = "route-code";
const OTHER: &str = "route-other";
const SMALL: &str = "route-small";
const USER_SECRET: &str = "synthetic-user-secret";
const BEAT: &str = "novie-heartbeat";
const ADMIN: &str = "synthetic-admin-secret-0123456789";

type Logs = Arc<Mutex<Vec<serde_json::Value>>>;

async fn setup(exempt: &[&str]) -> (FakeRouter, GateHandle) {
    let (router, gate, _) = setup_with(exempt, true).await;
    (router, gate)
}

async fn setup_with(exempt: &[&str], no_load: bool) -> (FakeRouter, GateHandle, Logs) {
    let router = FakeRouter::start(
        &[
            (CODE, St::Loaded, false),
            (OTHER, St::Unloaded, false),
            (SMALL, St::Unloaded, true),
        ],
        FakeConfig {
            props_total_slots: Some(json!(2)),
            ..FakeConfig::default()
        },
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.policy.slots = 0;
    cfg.policy.reserve_user_slot = true;
    cfg.automated_no_load = no_load;
    cfg.admission.owner_hold_ms = 120_000;
    cfg.user_token = Some(USER_SECRET.to_owned());
    cfg.admin_token = Some(ADMIN.to_owned());
    cfg.hold_exempt_clients = exempt.iter().map(|c| (*c).to_owned()).collect();
    let logs: Logs = Arc::default();
    let sink = Arc::clone(&logs);
    cfg.log_sink = Some(Arc::new(move |ev| sink.lock().unwrap().push(ev.clone())));
    (router, start_gate(cfg).await, logs)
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

/// Without the switch that keeps automated callers from loading (it is off by default), a copied name still
/// wakes and loads nothing while the model that was just used is asleep or gone.
#[tokio::test]
async fn a_copied_name_does_not_wake_or_load_the_model() {
    for state in [St::Sleeping, St::Unloaded] {
        let (router, gate, _) = setup_with(&[BEAT], false).await;
        assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
        router.set_status(CODE, state);
        let started = std::time::Instant::now();
        while status_for(&gate, BEAT).await["caller"]["held_for_owner"] != true {
            assert!(started.elapsed() < Duration::from_secs(5), "{state:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_ne!(background(&gate, BEAT, CODE).await.0, 200, "{state:?}");
        assert_eq!(router.status(CODE), state);
        assert!(!router
            .events()
            .iter()
            .any(|e| matches!(e, Event::Autoload(_) | Event::Wake(_) | Event::Load(_))));
    }
}

/// Two names in one request are no name.
#[tokio::test]
async fn a_doubled_name_is_not_the_named_client() {
    let (_router, gate) = setup(&[BEAT]).await;
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    for second in [BEAT, "web"] {
        let names = |r: reqwest::RequestBuilder| {
            r.header("x-noevia-client", BEAT)
                .header("x-noevia-client", second)
        };
        let status = names(client().get(gate.url("/gate/v1/status")));
        let status = json_of(status.send().await.unwrap()).await;
        assert_eq!(status["caller"]["held_for_owner"], true, "{second}");
        let request = client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-class", "background")
            .body(chat_body(CODE, 1, 10));
        assert_eq!(names(request).send().await.unwrap().status(), 409);
    }
}

/// The log says "waited for the owner hold" only of requests that did.
#[tokio::test]
async fn the_log_does_not_say_an_exempt_request_waited_for_the_hold() {
    let (_router, gate, logs) = setup_with(&[BEAT], false).await;
    let reply = turn(&gate, 10).send().await.unwrap();
    assert_eq!(reply.status(), 200);
    // both wait in the queue, one for a free slot and one for the hold
    let (beat, _, _) = tokio::join!(
        async {
            let request = client()
                .post(gate.url("/v1/chat/completions"))
                .header("content-type", "application/json")
                .header("x-noevia-class", "background")
                .header("x-noevia-client", BEAT)
                .body(chat_body(CODE, 1, 10));
            request.send().await.unwrap().status().as_u16()
        },
        background(&gate, "web", CODE),
        reply.text(),
    );
    assert_eq!(beat, 200);
    let logs = logs.lock().unwrap();
    let grants: Vec<_> = logs
        .iter()
        .filter(|e| e["event"] == "gate.grant" && e["client"] == BEAT)
        .collect();
    assert_eq!(grants.len(), 1, "{logs:?}");
    assert_eq!(grants[0]["owner_hold"], false);
}

/// The gate's listing is some seconds old and the model is gone: the engine is told not to load it.
#[tokio::test]
async fn a_model_that_went_away_since_the_listing_is_not_loaded() {
    let (router, gate, _) = setup_with(&[BEAT], false).await;
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    assert_eq!(
        status_for(&gate, BEAT).await["caller"]["held_for_owner"],
        false
    );
    router.configure(|c| c.listing_ms = 3_000);
    router.set_status(CODE, St::Unloaded);
    let (status, body) = background(&gate, BEAT, CODE).await;
    assert_eq!(status, 400, "the engine should have been asked: {body}");
    assert_eq!(router.status(CODE), St::Unloaded);
    // with the hold off nothing changes: the client may load, as before
    let (router, gate, _) = setup_with(&[BEAT], false).await;
    router.set_status(CODE, St::Unloaded);
    assert_eq!(background(&gate, BEAT, CODE).await.0, 200);
    assert_eq!(router.status(CODE), St::Loaded);
}

/// Every way a request can load a model: with an old listing, a named client loads nothing in the hold.
#[tokio::test]
async fn no_path_loads_a_model_in_the_hold() {
    for path in [
        "/v1/chat/completions",
        "/v1/completions",
        "/v1/embeddings",
        "/tokenize",
        "/models/load",
    ] {
        let (router, gate, _) = setup_with(&[BEAT], false).await;
        assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
        router.configure(|c| c.listing_ms = 3_000);
        router.set_status(CODE, St::Unloaded);
        let request = client()
            .post(gate.url(path))
            .header("content-type", "application/json")
            .header("x-noevia-client", BEAT)
            .header("x-noevia-max-wait-ms", "300")
            .body(
                json!({"model": CODE, "content": "a", "input": "a", "prompt": "a", "messages": []})
                    .to_string(),
            );
        assert_ne!(request.send().await.unwrap().status(), 200, "{path}");
        assert_eq!(router.status(CODE), St::Unloaded, "{path}");
        let loads = |e: &Event| matches!(e, Event::Autoload(_) | Event::Load(_));
        assert!(!router.events().iter().any(loads), "{path}");
    }
}

/// The hold takes nothing from those it does not hold: a person, the holder of the maintenance hold and a
/// small model load as before, also when they come from a named client.
#[tokio::test]
async fn others_still_load_in_the_hold() {
    let ask = |gate: &GateHandle, model: &str| {
        client()
            .post(gate.url("/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("x-noevia-client", BEAT)
            .body(chat_body(model, 1, 10))
    };
    let (router, gate, _) = setup_with(&[BEAT], false).await;
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    assert_eq!(ask(&gate, SMALL).send().await.unwrap().status(), 200);
    assert_eq!(router.status(SMALL), St::Loaded);
    let person = ask(&gate, OTHER)
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER_SECRET);
    assert_eq!(person.send().await.unwrap().status(), 200);
    assert_eq!(router.status(OTHER), St::Loaded);

    let (router, gate, _) = setup_with(&[BEAT], false).await;
    assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
    let hold = client()
        .post(gate.url("/gate/v1/maintenance"))
        .header("x-noevia-gate-admin", ADMIN)
        .header("content-type", "application/json")
        .body(json!({"reason": "test"}).to_string());
    let hold = json_of(hold.send().await.unwrap()).await;
    // the model goes away behind an old listing: the holder of the maintenance hold may load it again
    router.configure(|c| c.listing_ms = 3_000);
    router.set_status(CODE, St::Unloaded);
    let holder = ask(&gate, CODE).header("x-noevia-maintenance", hold["hold"].as_str().unwrap());
    assert_eq!(holder.send().await.unwrap().status(), 200);
    assert_eq!(router.status(CODE), St::Loaded);
}

/// A query that the gate and the engine could read differently never loads another model over the owner's,
/// for a named client or any other, in the hold or without one.
#[tokio::test]
async fn an_ambiguous_query_loads_nothing() {
    for query in [
        "autoload=false&autoload=true",
        "autoload=false&autoload=true&autoload=false",
        "autoload=false&%61utoload=1",
        "autoload=",
        "autoload",
        "autoload=false",
    ] {
        for (name, path) in [
            (BEAT, "/v1/chat/completions"),
            ("web", "/v1/chat/completions"),
            (BEAT, "/v1/embeddings"),
            (BEAT, "/tokenize"),
            ("web", "/props"),
        ] {
            let (router, gate, _) = setup_with(&[BEAT], true).await;
            assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
            let request = if path == "/props" {
                client().get(gate.url(&format!("{path}?model={OTHER}&{query}")))
            } else {
                client()
                    .post(gate.url(&format!("{path}?{query}")))
                    .header("content-type", "application/json")
                    .body(
                        json!({"model": OTHER, "content": "a", "input": "a", "messages": []})
                            .to_string(),
                    )
            };
            let request = request
                .header("x-noevia-client", name)
                .header("x-noevia-max-wait-ms", "200");
            let _ = request.send().await.unwrap().bytes().await;
            assert_eq!(router.status(OTHER), St::Unloaded, "{name} {path}?{query}");
            assert_eq!(router.status(CODE), St::Loaded, "{name} {path}?{query}");
        }
    }
}

/// The gate tells the engine itself what a body is, and sends one only where it has read one.
#[tokio::test]
async fn the_gate_labels_what_it_sends() {
    let text = "x&autoload=true&reload=1&model=route-other&x";
    let post = json!({"model": OTHER, "content": text, "input": text, "messages": [{"role": "user", "content": text}]});
    let get = "autoload=true&reload=1&model=route-other";
    for label in [
        "application/x-www-form-urlencoded",
        "Application/X-WWW-Form-Urlencoded ; charset=utf-8",
        "multipart/form-data; boundary=x",
        "text/plain",
    ] {
        for (method, path, body) in [
            (
                "POST",
                "/v1/chat/completions?autoload=false",
                post.to_string(),
            ),
            ("POST", "/v1/embeddings?autoload=false", post.to_string()),
            ("POST", "/tokenize?autoload=false", post.to_string()),
            (
                "GET",
                "/props?model=route-other&autoload=false",
                get.to_owned(),
            ),
            ("GET", "/props", get.to_owned()),
            ("GET", "/metrics", get.to_owned()),
            ("GET", "/models", get.to_owned()),
            ("HEAD", "/v1/models", get.to_owned()),
        ] {
            for name in [BEAT, "web"] {
                let (router, gate, _) = setup_with(&[BEAT], true).await;
                assert_eq!(turn(&gate, 1).send().await.unwrap().status(), 200);
                let from = router.state.lock().unwrap().seen_headers.len();
                let request = client()
                    .request(method.parse().unwrap(), gate.url(path))
                    .header("content-type", label)
                    .header("content-language", "en")
                    .header("x-noevia-client", name)
                    .header("x-noevia-max-wait-ms", "200")
                    .body(body.clone());
                let _ = request.send().await.unwrap().bytes().await;
                let case = format!("{name} {method} {path} {label}");
                assert_eq!(router.status(OTHER), St::Unloaded, "{case}");
                assert_eq!(router.status(CODE), St::Loaded, "{case}");
                assert!(
                    !router.events().iter().any(|e| matches!(e, Event::Reload)),
                    "{case}"
                );
                let seen = router.state.lock().unwrap().seen_headers[from..].to_vec();
                let asked = path.split('?').next().unwrap();
                let sent: Vec<_> = seen.iter().filter(|(p, _)| p == asked).collect();
                assert!(!sent.is_empty(), "{case}: never sent");
                for (_, headers) in sent {
                    assert!(!headers.contains_key("content-language"), "{case}");
                    let told = headers.get("content-type").map(|v| v.to_str().unwrap());
                    let wanted = (method == "POST").then_some("application/json");
                    assert_eq!(told, wanted, "{case}");
                }
            }
        }
    }
}
