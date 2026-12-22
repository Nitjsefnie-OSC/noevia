//! `POST /api/mods/describe` through the real HTTP front with a pretend engine: who may ask, what is refused,
//! that only the loaded model is asked and nothing is ever loaded, and that only listed values come back.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use crate::agents_feed::{call, seed_database, send, start, COOKIE_A, ON};
use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const ROUTE: &str = "/api/mods/describe";

#[derive(Default)]
struct Engine {
    loaded: bool,
    says: String,
    seen: Mutex<Vec<(String, Value)>>,
    lanes: Mutex<Vec<[String; 3]>>,
    /// The gate's refusal, when it is to refuse.
    refuses: Option<u16>,
}

async fn engine_answer(
    State(engine): State<Arc<Engine>>,
    req: Request,
) -> axum::response::Response {
    let line = format!("{} {}", req.method(), req.uri());
    if line.starts_with("POST /v1/chat/completions") {
        let get = |name: &str| {
            let value = req.headers().get(name).and_then(|v| v.to_str().ok());
            value.unwrap_or_default().to_owned()
        };
        engine.lanes.lock().unwrap().push([
            get("x-noevia-class"),
            get("x-noevia-class-token"),
            get("x-noevia-max-wait-ms"),
        ]);
        if let Some(code) = engine.refuses {
            return StatusCode::from_u16(code).unwrap().into_response();
        }
    }
    let bytes = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    engine.seen.lock().unwrap().push((line.clone(), body));
    if line.starts_with("GET /models") {
        let state = if engine.loaded { "loaded" } else { "unloaded" };
        return Json(json!({"data": [{"id": "qa-chat", "status": {"value": state, "args": []}}]}))
            .into_response();
    }
    if line.starts_with("POST /v1/chat/completions") {
        return Json(
            json!({"choices": [{"message": {"role": "assistant", "content": engine.says}}]}),
        )
        .into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

struct Rig {
    addr: std::net::SocketAddr,
    engine: Arc<Engine>,
    _stop: tokio::sync::oneshot::Sender<()>,
    _dir: tempfile::TempDir,
}

async fn rig(loaded: bool, says: &str) -> Rig {
    rig_with(loaded, says, None).await
}

async fn rig_with(loaded: bool, says: &str, refuses: Option<u16>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    seed_database(dir.path());
    let engine = Arc::new(Engine {
        loaded,
        says: says.to_owned(),
        refuses,
        ..Engine::default()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let stub = axum::Router::new()
        .fallback(engine_answer)
        .with_state(Arc::clone(&engine));
    tokio::spawn(async move { axum::serve(listener, stub).await });
    let ini = dir.path().join("models.ini");
    std::fs::write(&ini, "[qa-chat]\n").unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    let (addr, stop) = start(
        dir.path(),
        &[
            ON,
            ("MODEL_MANAGER_KIND", "llamacpp"),
            ("MODEL_MANAGER_BASE_URL", &base),
            ("LLAMACPP_PRESET_PATH", &ini.display().to_string()),
            ("LLAMACPP_MODELS_PATH", &models.display().to_string()),
            ("INFERENCE_GATE_USER_TOKEN", "synthetic-user-lane-token"),
        ],
    )
    .await;
    Rig {
        addr,
        engine,
        _stop: stop,
        _dir: dir,
    }
}

fn ask(text: &str) -> String {
    json!({"text": text, "mode": "dark", "current":
        {"bg": "#000000", "surface": "#111111", "text": "#eeeeee", "accent": "#c94a6a"}})
    .to_string()
}

/// What the engine was sent that could change which model is loaded.
fn completions(rig: &Rig) -> Vec<(String, Value)> {
    let seen = rig.engine.seen.lock().unwrap();
    for (line, _) in seen.iter() {
        assert!(!line.contains("/load"), "nothing is loaded: {line}");
    }
    seen.iter()
        .filter(|(l, _)| l.starts_with("POST /v1/chat/completions"))
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_described_look_comes_back_as_listed_values_from_the_loaded_model() {
    let r = rig(
        true,
        r##"{"name":"Deep <i>Sea</i>","theme":{"bg":"#001122","radius":"soft","css":"x","accent":"url(#a)"}}"##,
    )
    .await;
    let (status, body) = call(
        r.addr,
        "POST",
        ROUTE,
        COOKIE_A,
        &ask("deep sea, round corners"),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({"mod": {"name": "Deep i Sea i", "version": "1.0.0", "theme":
            {"bg": "#001122", "surface": "#111111", "text": "#eeeeee", "radius": "soft"}}})
    );
    let sent = completions(&r);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].0.contains("autoload=false"), "{}", sent[0].0);
    assert_eq!(sent[0].1["model"], "qa-chat");
    let user: Value =
        serde_json::from_str(sent[0].1["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(user["request"], "deep sea, round corners");
    // A person is waiting: the gate's user lane, not behind the background work, and only a short wait there.
    assert_eq!(
        r.engine.lanes.lock().unwrap().as_slice(),
        [["user", "synthetic-user-lane-token", "1000"].map(str::to_owned)]
    );
}

#[tokio::test]
async fn a_gate_that_has_no_place_now_reads_as_busy_and_is_asked_once() {
    for (refusal, code, want) in [
        (409, "busy", 409),
        (429, "busy", 409),
        (503, "busy", 409),
        (500, "no_answer", 502),
    ] {
        let r = rig_with(true, "{}", Some(refusal)).await;
        let (status, v) = call(r.addr, "POST", ROUTE, COOKIE_A, &ask("x")).await;
        assert_eq!((status, &v["code"]), (want, &json!(code)), "{refusal}");
        // A refused request is noted by its lane headers only.
        assert_eq!(r.engine.lanes.lock().unwrap().len(), 1, "{refusal}");
    }
}

#[tokio::test]
async fn a_stranger_a_forged_request_and_a_bad_body_never_reach_the_engine() {
    let r = rig(true, "{}").await;
    let (status, _) = call(r.addr, "POST", ROUTE, "", &ask("x")).await;
    assert_eq!(status, 401);
    let (status, _) = send(r.addr, "POST", ROUTE, COOKIE_A, &ask("x"), false).await;
    assert_eq!(status, 403, "no CSRF header");
    let (status, _) = call(r.addr, "GET", ROUTE, COOKIE_A, "").await;
    assert_eq!(status, 405);
    let long = ask(&"x".repeat(301));
    let huge = ask(&"x".repeat(9000));
    for body in ["", "{}", "[1]", long.as_str(), huge.as_str()] {
        let (status, v) = call(r.addr, "POST", ROUTE, COOKIE_A, body).await;
        assert_eq!((status, &v["code"]), (400, &json!("bad_request")), "{v}");
    }
    assert!(completions(&r).is_empty());
}

#[tokio::test]
async fn no_loaded_model_no_usable_answer_and_no_agents_feed_each_say_so() {
    let r = rig(false, "{}").await;
    let (status, v) = call(r.addr, "POST", ROUTE, COOKIE_A, &ask("x")).await;
    assert_eq!((status, &v["code"]), (503, &json!("no_model")));
    assert!(completions(&r).is_empty(), "an unloaded model is not asked");

    for (says, code, want) in [
        ("Sure, a dark theme!", "no_answer", 502),
        (r#"{"name":"x","theme":{}}"#, "nothing", 422),
        (r#"{"name":"x","theme":{"bg":"red"}}"#, "nothing", 422),
    ] {
        let r = rig(true, says).await;
        let (status, v) = call(r.addr, "POST", ROUTE, COOKIE_A, &ask("x")).await;
        assert_eq!((status, &v["code"]), (want, &json!(code)), "{says}");
        assert!(
            !v.to_string().contains("Sure"),
            "the model's text stays here"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    seed_database(dir.path());
    let (addr, _stop) = start(dir.path(), &[]).await;
    let (status, v) = call(addr, "POST", ROUTE, COOKIE_A, &ask("x")).await;
    assert_eq!((status, &v["code"]), (404, &json!("not_available")));
}
