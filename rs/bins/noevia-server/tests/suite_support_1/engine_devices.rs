//! Engine Live over real HTTP: the front, a scripted engine router and a scripted model manager.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use super::mcp_support as support;
use serde_json::json;
use std::time::Duration;
use support::*;

const ROUTE: &str = "/api/engine/devices";

fn manager(r: &Seen) -> (Duration, String) {
    match r.path.as_str() {
        "/api/v1/host" => reply("200 OK", r#"{"hostname":"qa-real-host"}"#),
        "/api/v1/devices" => reply(
            "200 OK",
            &json!({"windowMs": 2000, "devices": [
                {"id": "gpu0", "kind": "gpu", "name": "Some Vendor Card", "utilPct": 75.5,
                 "memUsedBytes": null, "memTotalBytes": null, "tempC": 59, "powerW": 75.0,
                 "clockMhz": 2400, "inference": null, "pci": "0000:04:00.0"},
                {"id": "ram", "kind": "ram", "name": null, "memUsedBytes": 614400,
                 "memTotalBytes": 1024000},
                {"id": "/sys/x", "kind": "gpu"}
            ]})
            .to_string(),
        ),
        _ => reply("404 Not Found", "{}"),
    }
}

/// A router with one model working, one idle, one asleep, one not loaded and one whose counters
/// cannot be read.
fn engine(r: &Seen) -> (Duration, String) {
    let path = r.path.as_str();
    if path == "/models" {
        let model = |id: &str, status: &str| json!({"id": id, "status": {"value": status}});
        return reply(
            "200 OK",
            &json!({"data": [
                model("qa-busy", "loaded"),
                model("qa-idle", "loaded"),
                model("qa-asleep", "sleeping"),
                model("qa-off", "unloaded"),
                model("qa-mute", "loaded"),
            ]})
            .to_string(),
        );
    }
    let metrics = |n: u8| reply("200 OK", &format!("llamacpp:requests_processing {n}\n"));
    match path {
        "/metrics?model=qa-busy&autoload=false" => metrics(1),
        "/metrics?model=qa-idle&autoload=false" => metrics(0),
        "/slots?model=qa-busy&autoload=false" => reply(
            "200 OK",
            &json!([{"id": 0, "id_task": 3, "is_processing": true,
                "prompt": "synthetic private words", "next_token": [{"n_decoded": 12}]}])
            .to_string(),
        ),
        _ => reply("500 Internal Server Error", "{}"),
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    engine: Upstream,
    manager: Upstream,
    front: Front,
}

async fn rig(on: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    rig_in(dir, on, &[]).await
}

/// A [`rig`] on a data dir that is already there, with more settings.
async fn rig_in(dir: tempfile::TempDir, on: bool, extra: &[(&'static str, String)]) -> Rig {
    let (llama, loader) = (upstream().await, upstream().await);
    llama.set(engine);
    loader.set(manager);
    let mut env = vec![
        ("MODEL_MANAGER_KIND", "llamacpp".to_owned()),
        ("INFERENCE_BASE_URL", format!("{}/v1", llama.base())),
        ("MODEL_LOADER_URL", loader.base()),
        ("NOEVIA_ENGINE_NAME", "qa-engine-box".to_owned()),
    ];
    if on {
        env.push(("NOEVIA_FEATURE_ENGINE_VIEW", "1".to_owned()));
    }
    env.extend(extra.iter().cloned());
    let front = front_env(dir.path(), true, &env).await;
    Rig {
        _dir: dir,
        engine: llama,
        manager: loader,
        front,
    }
}

#[tokio::test]
async fn an_administrator_sees_readings_and_what_each_model_is_doing() {
    let rig = rig(true).await;
    let (status, body) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert_eq!(status, 200, "{body}");
    assert!(body["measuredAt"].as_str().unwrap().ends_with('Z'));
    let machine = &body["machines"][0];
    assert_eq!(machine["machineId"], "engine");
    assert_eq!(machine["kind"], "engine");
    assert_eq!(machine["source"], "agent");
    assert!(machine["reason"].is_null());
    assert_eq!(machine["windowMs"], 2000);
    assert_eq!(
        machine["devices"],
        json!([
            {"id": "gpu0", "kind": "gpu", "name": null, "memUsedBytes": null,
             "memTotalBytes": null, "inference": null, "utilPct": 75.5, "tempC": 59,
             "powerW": 75, "clockMhz": 2400},
            {"id": "ram", "kind": "ram", "name": null, "memUsedBytes": 614400,
             "memTotalBytes": 1024000, "inference": null, "utilPct": null, "tempC": null,
             "powerW": null, "clockMhz": null},
        ])
    );
    let state = |model: &str, state: &str| json!({"model": model, "machineId": "engine", "state": state, "tokensPerSecond": null});
    // The model whose counters cannot be read stays, as unknown: never called idle.
    assert_eq!(
        body["activity"],
        json!([
            state("qa-busy", "busy"),
            state("qa-idle", "idle"),
            state("qa-asleep", "idle"),
            state("qa-mute", "unknown"),
        ])
    );
    let text = body.to_string();
    for private in ["synthetic private words", "Vendor", "0000:", "127.0.0.1"] {
        assert!(!text.contains(private), "{private}: {text}");
    }
    // `/slots` wakes a model and restarts its idle timer: never asked, busy or not.
    assert_eq!(rig.engine.count("/slots"), 0);
    assert!(rig
        .engine
        .seen()
        .iter()
        .all(|s| !s.path.contains("qa-asleep") && !s.path.contains("qa-off")));
}

#[tokio::test]
async fn members_get_less_and_never_the_hosts_own_name() {
    let rig = rig(true).await;
    let admin = get(rig.front.addr, ROUTE, ADMIN).await.1;
    assert_eq!(admin["machines"][0]["name"], "qa-real-host", "{admin}");
    let (status, body) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["machines"][0]["devices"][0],
        json!({"id": "gpu0", "kind": "gpu", "name": null, "memUsedBytes": null,
            "memTotalBytes": null, "inference": null})
    );
    assert_eq!(body["machines"][0]["name"], "qa-engine-box");
    assert!(!body.to_string().contains("qa-real-host"), "{body}");
    assert_eq!(body["activity"][0]["machineId"], "engine");
    assert_eq!(rig.engine.count("/slots"), 0);
}

/// An added machine that is the engine goes by its registry id for administrators, whose machine settings list it so,
/// and by the id of `/api/ai/machines` for members: never one that reads as an address.
#[tokio::test]
async fn members_see_an_added_engine_machine_by_its_shown_id() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path())
        .execute(
            "INSERT OR REPLACE INTO settings(key, value) VALUES('inference:machines', ?1)",
            [r#"{"version":1,"machines":[{"id":"192.0.2.26","name":"Spare","address":"http://192.0.2.26"}],"assignments":{}}"#],
        )
        .unwrap();
    let extra = [
        ("NOEVIA_ENGINE_ADDRESS", "http://192.0.2.26".to_owned()),
        ("NOEVIA_FEATURE_AI_PROVIDERS", "1".to_owned()),
    ];
    let rig = rig_in(dir, true, &extra).await;
    let admin = get(rig.front.addr, ROUTE, ADMIN).await.1;
    assert_eq!(admin["machines"][0]["machineId"], "192.0.2.26", "{admin}");
    let (st, machines) = get(rig.front.addr, "/api/ai/machines", MEMBER).await;
    assert_eq!(st, 200, "{machines}");
    let listed = machines["machines"].as_array().unwrap();
    let shown = &listed.iter().find(|m| m["name"] == "Spare").unwrap()["id"];
    let body = get(rig.front.addr, ROUTE, MEMBER).await.1;
    assert_eq!(&body["machines"][0]["machineId"], shown, "{body}");
    assert_eq!(&body["activity"][0]["machineId"], shown, "{body}");
    assert!(!body.to_string().contains("192.0.2.26"), "{body}");
}

/// Two models that each take most of the deadline are read side by side, one that takes longer
/// than all of it is `unknown`, and the answer does not wait for it.
#[tokio::test]
async fn models_are_read_together_under_one_deadline() {
    let rig = rig(true).await;
    rig.engine.set(|r| {
        let slow = |millis| {
            (
                Duration::from_millis(millis),
                reply("200 OK", "llamacpp:requests_processing 0\n").1,
            )
        };
        match r.path.as_str() {
            "/models" => reply(
                "200 OK",
                &json!({"data": [
                    {"id": "qa-a", "status": {"value": "loaded"}},
                    {"id": "qa-b", "status": {"value": "loaded"}},
                    {"id": "qa-stuck", "status": {"value": "loaded"}},
                ]})
                .to_string(),
            ),
            path if path.contains("qa-stuck") => slow(20_000),
            _ => slow(1_200),
        }
    });
    let started = std::time::Instant::now();
    let (status, body) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert!(started.elapsed() < Duration::from_secs(10), "{body}");
    assert_eq!(status, 200, "{body}");
    let states: Vec<&str> = body["activity"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["idle", "idle", "unknown"], "{body}");
    assert_eq!(rig.engine.count("/slots"), 0);
}

#[tokio::test]
async fn finished_replies_give_a_speed_and_a_silent_router_keeps_its_rows() {
    let rig = rig(true).await;
    let reads = std::sync::atomic::AtomicU32::new(0);
    rig.engine.set(move |r| match r.path.as_str() {
        "/models" if reads.load(std::sync::atomic::Ordering::SeqCst) < 2 => reply(
            "200 OK",
            &json!({"data": [{"id": "qa-a", "status": {"value": "loaded"}}]}).to_string(),
        ),
        "/metrics?model=qa-a&autoload=false" => {
            let later = reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0;
            let (tokens, seconds) = if later { (150, 12) } else { (100, 10) };
            reply(
                "200 OK",
                &format!(
                    "llamacpp:requests_processing 1\nllamacpp:tokens_predicted_total {tokens}\n\
                     llamacpp:tokens_predicted_seconds_total {seconds}\n"
                ),
            )
        }
        _ => reply("500 Internal Server Error", "{}"),
    });
    let mut rows = Vec::new();
    for round in 0..3 {
        // Past the one-second shared answer.
        if round > 0 {
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }
        rows.push(get(rig.front.addr, ROUTE, ADMIN).await.1["activity"].clone());
    }
    let row = |state: &str, speed: serde_json::Value| {
        json!([{"model": "qa-a", "machineId": "engine", "state": state,
            "tokensPerSecond": speed}])
    };
    assert_eq!(rows[0], row("busy", json!(null)));
    assert_eq!(rows[1], row("busy", json!(25.0)));
    assert_eq!(rows[2], row("unknown", json!(null)));
    assert_eq!(rig.engine.count("/slots"), 0);
}

#[tokio::test]
async fn a_machine_that_reports_nothing_says_so() {
    let rig = rig(true).await;
    rig.manager.set(|_| reply("404 Not Found", "{}"));
    let (status, body) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["machines"][0]["source"], "none");
    assert_eq!(body["machines"][0]["reason"], "noExporter");
    assert_eq!(body["machines"][0]["devices"], json!([]));
}

#[tokio::test]
async fn off_or_signed_out_asks_nothing() {
    let off = rig(false).await;
    assert_eq!(get(off.front.addr, ROUTE, ADMIN).await.0, 404);
    assert_eq!(get(off.front.addr, ROUTE, MEMBER).await.0, 404);
    let on = rig(true).await;
    assert_eq!(get(on.front.addr, ROUTE, "").await.0, 401);
    for rig in [&off, &on] {
        assert_eq!(rig.manager.count("/api/v1/devices"), 0);
        assert_eq!(rig.engine.count("/metrics"), 0);
        assert_eq!(rig.engine.count("/slots"), 0);
    }
}

/// While nothing is working, the reader never asks `/slots`, however often it is polled: that
/// read would wake a model or restart its idle-sleep timer.
#[tokio::test]
async fn an_idle_engine_is_never_asked_for_its_slots() {
    let rig = rig(true).await;
    rig.engine.set(|r| match r.path.as_str() {
        "/models" => reply(
            "200 OK",
            &json!({"data": [
                {"id": "qa-idle", "status": {"value": "loaded"}},
                {"id": "qa-asleep", "status": {"value": "sleeping"}},
            ]})
            .to_string(),
        ),
        "/metrics?model=qa-idle&autoload=false" => {
            reply("200 OK", "llamacpp:requests_processing 0\n")
        }
        _ => reply("500 Internal Server Error", "{}"),
    });
    for round in 0..3 {
        // Past the one-second shared answer, so every round reads the engine again.
        if round > 0 {
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }
        let (status, body) = get(rig.front.addr, ROUTE, ADMIN).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["activity"][0]["state"], "idle", "{body}");
        assert_eq!(body["activity"][1]["state"], "idle", "{body}");
    }
    assert_eq!(rig.engine.count("/metrics?model=qa-idle"), 3);
    assert_eq!(rig.engine.count("/slots"), 0);
    assert_eq!(rig.engine.count("/metrics?model=qa-asleep"), 0);
}

/// sbstndalton/noevia#3621: `/api/engine/devices` emits additive `phase` (`prompt` / `generating`)
/// and live `tokensPerSecond` when the engine publishes the 4 timer-neutral live `/metrics` fields,
/// omits `phase` for idle and legacy engines, keeps `state` backward compatible (`busy` / `idle`),
/// and never queries `/slots`.
#[tokio::test]
async fn live_metrics_expose_phase_and_speed_without_querying_slots() {
    let rig = rig(true).await;
    rig.engine.set(|r| match r.path.as_str() {
        "/models" => reply(
            "200 OK",
            &json!({"data": [
                {"id": "qa-prompt", "status": {"value": "loaded"}},
                {"id": "qa-gen", "status": {"value": "loaded"}},
                {"id": "qa-mixed", "status": {"value": "loaded"}},
                {"id": "qa-idle", "status": {"value": "loaded"}},
                {"id": "qa-legacy", "status": {"value": "loaded"}},
            ]})
            .to_string(),
        ),
        "/metrics?model=qa-prompt&autoload=false" => reply(
            "200 OK",
            "llamacpp:requests_processing 1\n\
             llamacpp:requests_prompt 1\n\
             llamacpp:requests_generating 0\n\
             llamacpp:predicted_tokens_seconds_live 0\n",
        ),
        "/metrics?model=qa-gen&autoload=false" => reply(
            "200 OK",
            "llamacpp:requests_processing 1\n\
             llamacpp:requests_prompt 0\n\
             llamacpp:requests_generating 1\n\
             llamacpp:tokens_predicted_live_total 33\n\
             llamacpp:predicted_tokens_seconds_live 42.5\n",
        ),
        "/metrics?model=qa-mixed&autoload=false" => reply(
            "200 OK",
            "llamacpp:requests_processing 2\n\
             llamacpp:requests_prompt 1\n\
             llamacpp:requests_generating 1\n\
             llamacpp:predicted_tokens_seconds_live 91.5\n",
        ),
        "/metrics?model=qa-idle&autoload=false" => reply(
            "200 OK",
            "llamacpp:requests_processing 0\n\
             llamacpp:requests_prompt 0\n\
             llamacpp:requests_generating 0\n\
             llamacpp:predicted_tokens_seconds_live 0\n",
        ),
        "/metrics?model=qa-legacy&autoload=false" => {
            reply("200 OK", "llamacpp:requests_processing 1\n")
        }
        _ => reply("500 Internal Server Error", "{}"),
    });
    let (status, body) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["activity"],
        json!([
            {"model": "qa-prompt", "machineId": "engine", "state": "busy", "tokensPerSecond": null, "phase": "prompt"},
            {"model": "qa-gen", "machineId": "engine", "state": "busy", "tokensPerSecond": 42.5, "phase": "generating"},
            {"model": "qa-mixed", "machineId": "engine", "state": "busy", "tokensPerSecond": 91.5, "phase": "generating"},
            {"model": "qa-idle", "machineId": "engine", "state": "idle", "tokensPerSecond": null},
            {"model": "qa-legacy", "machineId": "engine", "state": "busy", "tokensPerSecond": null},
        ])
    );
    assert_eq!(rig.engine.count("/slots"), 0);
}

/// The engine's slots reach an administrator with their numbers only, joined to the model by the port
/// the router started it on; a member's answer, a sleeping model and an unknown process have none.
#[tokio::test]
async fn an_administrator_sees_how_full_each_slot_is() {
    let rig = rig(true).await;
    rig.engine.set(|r| match r.path.as_str() {
        "/models" => {
            let args = |port: &str| {
                json!([
                    "llama-server",
                    "--port",
                    port,
                    "--ctx-size",
                    "262144",
                    "--parallel",
                    "2",
                    "--kv-unified"
                ])
            };
            reply(
                "200 OK",
                &json!({"data": [
                    {"id": "qa-chat", "status": {"value": "loaded", "args": args("40001")}},
                    {"id": "qa-asleep", "status": {"value": "sleeping", "args": args("40002")}},
                    {"id": "qa-other", "status": {"value": "loaded", "args": args("40003")}},
                    {"id": "qa-bare", "status": {"value": "loaded"}},
                ]})
                .to_string(),
            )
        }
        _ => reply("200 OK", "llamacpp:requests_processing 0\n"),
    });
    rig.manager.set(|r| match r.path.as_str() {
        "/api/v1/engine-slots" => reply(
            "200 OK",
            &json!({"engines": [
                {"port": 40001, "sharedContext": true, "slots": [
                    {"id": 0, "working": true, "contextUsed": 9000, "contextSize": 262144,
                     "draftAccepted": 95, "draftGenerated": 190, "draftReplies": 20,
                     "text": "synthetic private words"}]},
                {"port": 40002, "sharedContext": true, "slots": [{"id": 0, "contextUsed": 1}]},
            ]})
            .to_string(),
        ),
        _ => manager(r),
    });
    let (status, body) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert_eq!(status, 200, "{body}");
    let rows = &body["activity"];
    assert_eq!(rows[0]["sharedContext"], true, "{body}");
    assert_eq!(
        rows[0]["slots"],
        json!([
            {"id": 0, "working": true, "contextUsed": 9000, "contextSize": 262144,
             "draftAccepted": 95, "draftGenerated": 190, "draftReplies": 20},
            // The engine has it, and its log says nothing about it: not measured, never zero.
            {"id": 1, "working": null, "contextUsed": null, "contextSize": 262144,
             "draftAccepted": null, "draftGenerated": null, "draftReplies": null},
        ])
    );
    for (n, model) in ["qa-asleep", "qa-other", "qa-bare"].iter().enumerate() {
        assert_eq!(rows[n + 1]["model"], *model);
        assert!(rows[n + 1].get("slots").is_none(), "{body}");
    }
    assert!(!body.to_string().contains("synthetic private words"));
    let (status, body) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["activity"][0]["model"], "qa-chat");
    assert!(!body.to_string().contains("contextUsed"), "{body}");
    assert_eq!(rig.engine.count("/slots"), 0);
}
