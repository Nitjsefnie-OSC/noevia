//! Work mode over real HTTP: the front and a scripted engine router.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use super::mcp_support as support;
use serde_json::{json, Value};
use support::*;

const ROUTE: &str = "/api/engine/brain-mode";

fn row(id: &str, status: &str, args: &[&str]) -> Value {
    json!({"id": id, "status": {"value": status, "args": args}})
}

/// Like the real engine's listing, where nothing but the file says what a model is: an embedding model and
/// two draft models without a flag (no row names the second draft), another chat model and the chat model.
fn listing(chat_status: &str, layout: &[&str]) -> Value {
    let mut chat = vec![
        "--model",
        "/models/qa-chat.gguf",
        "--ctx-size",
        "262144",
        "--parallel",
        "2",
        "--model-draft",
        "/models/qa-draft.gguf",
    ];
    chat.extend(layout);
    json!({"data": [
        row("qa-embed", "loaded", &["--model", "/models/e.gguf", "--ctx-size", "2048"]),
        row("qa-rerank", "loaded", &["--model", "/models/r.gguf", "--rerank", "--ctx-size", "2048"]),
        row("qa-draft", "loaded", &["--model", "/models/qa-draft.gguf", "--ctx-size", "8192"]),
        row("qa-draft-2", "unloaded", &["--model", "/models/qa-draft-2.gguf", "--ctx-size", "8192"]),
        row("qa-other", "unloaded", &["--model", "/models/o.gguf", "--ctx-size", "65536", "--parallel", "1"]),
        row("qa-chat", chat_status, &chat),
    ]})
}

/// A GGUF header with text and number fields and no tensors.
fn write_gguf(path: &std::path::Path, arch: &str, pooling: Option<u32>) {
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend((1 + u64::from(pooling.is_some())).to_le_bytes());
    let mut text = |t: &str, kind: Option<u32>| {
        out.extend((t.len() as u64).to_le_bytes());
        out.extend(t.as_bytes());
        out.extend(kind.map(u32::to_le_bytes).into_iter().flatten());
    };
    text("general.architecture", Some(8));
    text(arch, None);
    if let Some(n) = pooling {
        text(&format!("{arch}.pooling_type"), Some(4));
        out.extend(n.to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
}

const PRESETS: &str = "[qa-preset]\nmodel = /models/o.gguf\nkv-unified = true\n";

struct Rig {
    _dir: tempfile::TempDir,
    engine: Upstream,
    front: Front,
}

async fn rig(answer: Option<Value>, on: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let files = dir.path().join("models");
    std::fs::create_dir_all(&files).unwrap();
    for (file, arch, pooling) in [
        ("e.gguf", "gemma-embedding2", Some(1)),
        ("r.gguf", "qwen3", None),
        ("qa-draft.gguf", "dflash", None),
        ("qa-draft-2.gguf", "dflash", None),
        ("o.gguf", "gemma3", None),
        ("qa-chat.gguf", "qwen4exp", None),
    ] {
        write_gguf(&files.join(file), arch, pooling);
    }
    let presets = dir.path().join("models.ini");
    std::fs::write(&presets, PRESETS).unwrap();
    let engine = upstream().await;
    let answer = answer.map(|a| a.to_string());
    engine.set(move |r| match (&answer, r.path.as_str()) {
        (Some(body), "/models") => reply("200 OK", body),
        _ => reply("500 Internal Server Error", "{}"),
    });
    let mut env = vec![
        ("MODEL_MANAGER_KIND", "llamacpp".to_owned()),
        ("INFERENCE_BASE_URL", format!("{}/v1", engine.base())),
        ("LLAMACPP_PRESET_PATH", presets.display().to_string()),
        ("LLAMACPP_MODELS_PATH", files.display().to_string()),
    ];
    if on {
        env.push(("NOEVIA_FEATURE_ENGINE_VIEW", "1".to_owned()));
    }
    let front = front_env(dir.path(), true, &env).await;
    Rig {
        _dir: dir,
        engine,
        front,
    }
}

fn split(can: bool, reason: &str, context: u32) -> Value {
    json!({"can": can, "reason": reason, "contextPerSession": context, "shortMiB": null,
        "slowerReadingPct": null, "slowerWritingPct": null})
}

#[tokio::test]
async fn one_shared_memory_is_single_and_each_session_can_use_all_of_it() {
    for status in ["loaded", "loading", "sleeping"] {
        let rig = rig(Some(listing(status, &["--kv-unified"])), true).await;
        let (code, body) = get(rig.front.addr, ROUTE, ADMIN).await;
        assert_eq!(code, 200, "{body}");
        let chat = json!({"id": "qa-chat", "contextPerSession": 262144, "split": split(false, "notMeasured", 262144)});
        assert_eq!(
            body,
            json!({
                "setting": "single", "running": "single", "state": "ready", "pending": null,
                "error": null, "canChange": false, "revision": 0, "model": chat,
                "switchCost": {"reloadSeconds": null, "rereadSeconds": null, "chatsToShorten": 0},
                "models": [
                    {"id": "qa-other", "contextPerSession": 65536, "split": split(false, "notMeasured", 65536)},
                    chat,
                ],
            }),
            "{status}"
        );
        // only the listing was asked: nothing that could load or wake a model
        assert!(rig.engine.seen().iter().all(|s| s.path == "/models"));
    }
}

#[tokio::test]
async fn two_separate_memories_are_split_with_the_context_shared_out() {
    let rig = rig(Some(listing("loaded", &["--no-kv-unified"])), true).await;
    let (_, body) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert_eq!(body["running"], "split");
    assert_eq!(body["model"]["contextPerSession"], 131072);
    assert_eq!(body["model"]["split"], split(true, "measured", 131072));
}

/// The engine's own default is a memory per session; a preset can say otherwise without a flag in the row.
#[tokio::test]
async fn without_a_flag_the_preset_decides_and_then_the_engine_default() {
    for (id, running, context) in [("qa-preset", "single", 65536), ("qa-plain", "split", 32768)] {
        let args = [
            "--model",
            "/models/o.gguf",
            "--ctx-size",
            "65536",
            "--parallel",
            "2",
        ];
        let rig = rig(Some(json!({"data": [row(id, "loaded", &args)]})), true).await;
        let (_, body) = get(rig.front.addr, ROUTE, ADMIN).await;
        assert_eq!(body["running"], running, "{id}");
        assert_eq!(body["model"]["contextPerSession"], context, "{id}");
    }
}

#[tokio::test]
async fn no_chat_model_and_no_engine_are_told_apart() {
    let quiet = rig(Some(listing("unloaded", &["--kv-unified"])), true).await;
    let (_, body) = get(quiet.front.addr, ROUTE, ADMIN).await;
    assert_eq!(
        (&body["state"], &body["running"], &body["model"]),
        (&json!("ready"), &Value::Null, &Value::Null)
    );
    assert_eq!(body["models"].as_array().unwrap().len(), 2);

    for answer in [None, Some(json!({"data": "x"})), Some(json!([]))] {
        let down = rig(answer, true).await;
        let (code, body) = get(down.front.addr, ROUTE, ADMIN).await;
        assert_eq!(code, 200);
        assert_eq!(
            (&body["state"], &body["running"], &body["model"]),
            (&json!("unavailable"), &Value::Null, &Value::Null)
        );
        assert_eq!(body["models"], json!([]));
    }
}

#[tokio::test]
async fn members_get_the_mode_but_not_the_list() {
    let rig = rig(Some(listing("loaded", &["--kv-unified"])), true).await;
    let (code, body) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!(code, 200);
    assert_eq!(body["running"], "single");
    assert_eq!(body["model"]["id"], "qa-chat");
    assert_eq!(body["canChange"], false);
    let fields = body.as_object().unwrap();
    assert!(!fields.contains_key("models") && !fields.contains_key("error"));
}

#[tokio::test]
async fn it_needs_a_sign_in_the_switch_and_a_get() {
    let on = rig(Some(listing("loaded", &["--kv-unified"])), true).await;
    assert_eq!(get(on.front.addr, ROUTE, "").await.0, 401);
    let body = r#"{"mode":"split","revision":0}"#;
    assert_eq!(write(on.front.addr, "PUT", ROUTE, ADMIN, body).await.0, 405);
    let off = rig(Some(listing("loaded", &["--kv-unified"])), false).await;
    assert_eq!(get(off.front.addr, ROUTE, ADMIN).await.0, 404);
}

#[tokio::test]
async fn odd_rows_do_not_break_the_answer() {
    let odd = json!({"data": [
        null, 7, {"id": 5}, {"id": "", "status": {"value": "loaded"}}, {"id": "no-status"},
        {"id": "no-args", "status": {"value": "loaded"}},
        {"id": "x".repeat(300), "status": {"value": "loaded", "args": []}},
    ]});
    let rig = rig(Some(odd), true).await;
    let (code, body) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["running"], "single");
    assert_eq!(body["model"]["id"], "no-args");
    assert!(body["model"]["contextPerSession"].is_null());
    // "no-status" is listed, and it is not the one that runs
    assert_eq!(body["models"].as_array().unwrap().len(), 2);
}
