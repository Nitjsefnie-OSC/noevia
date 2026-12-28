//! End-to-end integration tests for preset reload baseline recovery (after engine/gate restart
//! while a model stays loaded) and `pending-reload` visibility/deletion in `/api/models/installed`
//! and `POST /api/models/delete`. Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

#[path = "maint_support/mod.rs"]
mod support;

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use support::{call, engine, seed_database, start, suffix, Answer, Req, ADMIN};

const INI_BASE: &str = "\
version = 1

[*]
sleep-idle-seconds = 1800
threads = 16
threads-batch = 16

[Synthetic-Brain]
model = /models/brain/brain-00001-of-00002.gguf
mmproj = /models/brain/mmproj-BF16.gguf
no-mmproj-offload = true
jinja = true
reasoning = on
parallel = 2
kv-unified = true
ctx-size = 262144
fit = off
ngl = 999
spec-draft-p-min = 0.6
spec-draft-device = DEV1
temp = 1.0
threads = 8
cache-ram = 16384
env.SAMPLE_FLAG = 1
env.SAMPLE_MODE = active
";

const NEW_SECTION: &str =
    "\n[Synthetic-Small-0.6B]\nmodel = /models/small/small.gguf\nctx-size = 8192\n";

const ROUTER_BRAIN_PRESET: &str = "\
[Synthetic-Brain]
jinja = true
log-colors = off
metrics = 1
mmproj-offload = false
sleep-idle-seconds = 1800
device-draft = DEV1
draft-p-min = 0.6
temperature = 1.0
ctx-size = 262144
cache-ram = 16384
fit = off
kv-unified = true
model = /models/brain/brain-00001-of-00002.gguf
mmproj = /models/brain/mmproj-BF16.gguf
n-gpu-layers = 999
parallel = 2
reasoning = on
threads = 8
threads-batch = 16
env.SAMPLE_FLAG = 1
env.SAMPLE_MODE = active

";

const ROUTER_SMALL_PRESET: &str = "\
[Synthetic-Small-0.6B]
log-colors = off
metrics = 1
sleep-idle-seconds = 1800
ctx-size = 8192
model = /models/small/small.gguf
threads = 16
threads-batch = 16

";

fn router_listing(reloaded: bool) -> String {
    let mut rows = vec![json!({
        "id": "Synthetic-Brain",
        "aliases": [],
        "tags": [],
        "source": "preset",
        "status": {
            "value": "loaded",
            "args": [
                "/app/llama-server",
                "--model", "/models/brain/brain-00001-of-00002.gguf",
                "--ctx-size", "262144"
            ],
            "preset": ROUTER_BRAIN_PRESET
        },
        "architecture": { "input_modalities": ["text", "image"], "output_modalities": ["text"] }
    })];
    if reloaded {
        rows.push(json!({
            "id": "Synthetic-Small-0.6B",
            "aliases": [],
            "tags": [],
            "source": "preset",
            "status": {
                "value": "unloaded",
                "args": [
                    "/app/llama-server",
                    "--model", "/models/small/small.gguf",
                    "--ctx-size", "8192"
                ],
                "preset": ROUTER_SMALL_PRESET
            },
            "architecture": { "input_modalities": ["text"], "output_modalities": ["text"] }
        }));
    }
    json!({ "data": rows }).to_string()
}

fn gate_and_router(reloaded: Arc<AtomicBool>) -> support::Handler {
    Arc::new(move |req: &Req| {
        if req.method == "POST" && req.target == "/gate/v1/maintenance" {
            return Answer::Reply(
                201,
                json!({ "hold": "0123456789abcdef0123456789abcdef", "idle_ttl_ms": 60_000 })
                    .to_string(),
            );
        }
        if req.method == "DELETE" && req.target.starts_with("/gate/v1/maintenance") {
            return Answer::Reply(200, json!({ "released": true }).to_string());
        }
        if req.method == "GET" && req.target == "/models?reload=1" {
            reloaded.store(true, Ordering::SeqCst);
            return Answer::Reply(200, router_listing(true));
        }
        if req.method == "GET" && req.target == "/models" {
            return Answer::Reply(200, router_listing(reloaded.load(Ordering::SeqCst)));
        }
        Answer::Reply(404, json!({ "error": "not found" }).to_string())
    })
}

fn model_loader_mock(
    scan_json: Arc<Mutex<Value>>,
    deleted_keys: Arc<Mutex<Vec<String>>>,
    removed_sections: Arc<Mutex<Vec<String>>>,
) -> support::Handler {
    Arc::new(move |req: &Req| {
        if req.method == "GET"
            && (req.target == "/api/v1/backends" || req.target == "/api/v1/embedding-service")
        {
            return Answer::Reply(200, "{}".to_owned());
        }
        if req.method == "GET" && req.target == "/api/v1/sections" {
            return Answer::Reply(
                200,
                json!({
                    "revision": "rev-1",
                    "sections": [
                        { "name": "Synthetic-Brain", "hasFile": true },
                        { "name": "Synthetic-Small-0.6B", "hasFile": false },
                        { "name": "Synthetic-Pinned-Alias", "hasFile": true }
                    ]
                })
                .to_string(),
            );
        }
        if req.method == "GET" && req.target.starts_with("/api/v1/models") {
            let body = scan_json.lock().unwrap().to_string();
            return Answer::Reply(200, body);
        }
        if req.method == "POST" && req.target == "/api/v1/models/delete" {
            let v: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
            if let Some(arr) = v.get("models").and_then(Value::as_array) {
                for item in arr {
                    if let Some(k) = item.as_str() {
                        deleted_keys.lock().unwrap().push(k.to_owned());
                    }
                }
            }
            return Answer::Reply(
                200,
                json!({
                    "results": [{
                        "ok": true,
                        "freed": 500_000_000u64,
                        "files": [{ "path": "small/small.gguf", "bytes": 500_000_000u64 }]
                    }]
                })
                .to_string(),
            );
        }
        if req.method == "DELETE" && req.target.starts_with("/api/v1/sections/") {
            let sec = req
                .target
                .trim_start_matches("/api/v1/sections/")
                .split('?')
                .next()
                .unwrap_or("")
                .to_owned();
            removed_sections.lock().unwrap().push(sec);
            return Answer::Reply(200, json!({ "removed": true }).to_string());
        }
        Answer::Reply(404, json!({ "error": "not found" }).to_string())
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_recovers_from_engine_moved_and_lists_pending_reload_before_reload() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed_database(dir.path());

    let ini_path = dir.path().join("models.ini");
    std::fs::write(&ini_path, format!("{INI_BASE}{NEW_SECTION}")).unwrap();

    let reloaded = Arc::new(AtomicBool::new(false));
    let (eng_port, eng_log) = engine(gate_and_router(Arc::clone(&reloaded))).await;
    let base = format!("http://127.0.0.1:{eng_port}");

    // Seed a stale baseline whose view does NOT match the restarted router (`engine_moved`).
    let baseline_file = dir
        .path()
        .join(format!("native-preset-reload-{}.json", suffix(&base)));
    std::fs::write(
        &baseline_file,
        json!({ "text": INI_BASE, "view": r#"[["Synthetic-Brain","stale-view"]]"# }).to_string(),
    )
    .unwrap();

    let scan = Arc::new(Mutex::new(json!({
        "models": [
            {
                "key": "brain/brain-00001-of-00002.gguf",
                "file": "brain/brain-00001-of-00002.gguf",
                "modelId": "Synthetic-Brain",
                "sections": ["Synthetic-Brain"],
                "bytes": 18_000_000_000u64,
                "shape": { "arch": "qwen" }
            },
            {
                "key": "small/small.gguf",
                "file": "small/small.gguf",
                "modelId": "Synthetic-Small-0.6B",
                "sections": ["Synthetic-Small-0.6B"],
                "bytes": 500_000_000u64,
                "shape": { "arch": "qwen3" }
            }
        ]
    })));
    let (loader_port, _) = engine(model_loader_mock(
        Arc::clone(&scan),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    ))
    .await;

    let (addr, _stop) = start(
        dir.path(),
        &[
            ("MODEL_MANAGER_KIND".into(), "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL".into(), base.clone()),
            (
                "LLAMACPP_PRESET_PATH".into(),
                ini_path.display().to_string(),
            ),
            ("INFERENCE_GATE_ADMIN_TOKEN".into(), "gate-admin".into()),
            ("LLAMACPP_ROUTER_CLI_OVERLAYS".into(), "metrics=1".into()),
            (
                "MODEL_LOADER_URL".into(),
                format!("http://127.0.0.1:{loader_port}"),
            ),
            ("MODEL_LOADER_TOKEN".into(), "loader-token".into()),
            ("NOEVIA_RUST_MODEL_FACTS".into(), "1".into()),
        ],
    )
    .await;

    // 1. Before reload: Synthetic-Small-0.6B is visible as `pending-reload` (not servable yet).
    let (status, _, body) = call(addr, "GET", "/api/models/installed", Some(ADMIN), b"").await;
    assert_eq!(status, 200, "{body}");
    let list: Vec<Value> = serde_json::from_str(&body).unwrap();
    let pending = list
        .iter()
        .find(|m| m.get("name").and_then(Value::as_str) == Some("Synthetic-Small-0.6B"))
        .expect("new model must appear as pending-reload before reload");
    assert_eq!(pending["status"], "pending-reload");
    assert_eq!(pending["pendingReload"], true);
    assert_eq!(pending["loaded"], false);
    assert_eq!(pending["servable"], false);
    assert_eq!(pending["source"], "preset");
    assert_eq!(pending["sizeGB"], 0.5);

    // 2. Reload with unload:false succeeds despite stale baseline (`engine_moved`), keeping Brain loaded.
    let (status, _, body) = call(
        addr,
        "POST",
        "/api/models/presets/reload",
        Some(ADMIN),
        br#"{"unload":false}"#,
    )
    .await;
    assert_eq!(
        status, 200,
        "expected 200 after router-verified recovery: {body}"
    );
    let reply: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(reply["reloaded"], true);
    assert_eq!(reply["unloaded"], json!([]));
    assert_eq!(reply["kept"], json!(["Synthetic-Brain"]));

    // Verify router received reload=1 and ZERO unload requests.
    let log = eng_log.lock().unwrap();
    assert!(log
        .iter()
        .any(|r| r.method == "GET" && r.target == "/models?reload=1"));
    assert!(
        !log.iter().any(|r| r.target == "/models/unload"),
        "loaded model must never be unloaded during safe reload"
    );
    drop(log);

    // 3. After reload: Synthetic-Small-0.6B is listed by the router as normal `unloaded` & `servable`.
    let (status, _, body) = call(addr, "GET", "/api/models/installed", Some(ADMIN), b"").await;
    assert_eq!(status, 200, "{body}");
    let list: Vec<Value> = serde_json::from_str(&body).unwrap();
    let listed = list
        .iter()
        .find(|m| m.get("name").and_then(Value::as_str) == Some("Synthetic-Small-0.6B"))
        .expect("new model must appear after reload");
    assert_eq!(listed["status"], "unloaded");
    assert!(listed.get("pendingReload").is_none());
    assert_eq!(listed["servable"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_still_refuses_409_when_loaded_model_changed_without_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed_database(dir.path());

    // Edit loaded model's ctx-size with no baseline file on disk (`unknown`).
    let ini_path = dir.path().join("models.ini");
    let edited = INI_BASE.replace("ctx-size = 262144", "ctx-size = 131072");
    std::fs::write(&ini_path, format!("{edited}{NEW_SECTION}")).unwrap();

    let reloaded = Arc::new(AtomicBool::new(false));
    let (eng_port, eng_log) = engine(gate_and_router(Arc::clone(&reloaded))).await;
    let base = format!("http://127.0.0.1:{eng_port}");

    let (addr, _stop) = start(
        dir.path(),
        &[
            ("MODEL_MANAGER_KIND".into(), "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL".into(), base),
            (
                "LLAMACPP_PRESET_PATH".into(),
                ini_path.display().to_string(),
            ),
            ("INFERENCE_GATE_ADMIN_TOKEN".into(), "gate-admin".into()),
            ("LLAMACPP_ROUTER_CLI_OVERLAYS".into(), "metrics=1".into()),
        ],
    )
    .await;

    let (status, _, body) = call(
        addr,
        "POST",
        "/api/models/presets/reload",
        Some(ADMIN),
        br#"{"unload":false}"#,
    )
    .await;
    assert_eq!(status, 409, "changed loaded model must refuse 409: {body}");
    assert!(!reloaded.load(Ordering::SeqCst));
    let log = eng_log.lock().unwrap();
    assert!(!log.iter().any(|r| r.target == "/models?reload=1"));
    assert!(!log.iter().any(|r| r.target == "/models/unload"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_reload_model_can_be_deleted_and_pinned_brain_alias_is_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed_database(dir.path());

    let ini_path = dir.path().join("models.ini");
    let ini = format!(
        "{INI_BASE}{NEW_SECTION}\n[Synthetic-Pinned-Alias]\nmodel = /models/brain/brain-00002-of-00002.gguf\n\n[Synthetic-Pinned-Mmproj]\nmodel = /models/brain/mmproj-BF16.gguf\n"
    );
    std::fs::write(&ini_path, ini).unwrap();

    let reloaded = Arc::new(AtomicBool::new(false));
    let (eng_port, _) = engine(gate_and_router(Arc::clone(&reloaded))).await;
    let base = format!("http://127.0.0.1:{eng_port}");

    let scan = Arc::new(Mutex::new(json!({
        "models": [
            {
                "key": "brain/brain-00001-of-00002.gguf",
                "file": "brain/brain-00001-of-00002.gguf",
                "modelId": "Synthetic-Brain",
                "sections": ["Synthetic-Brain"],
                "bytes": 18_000_000_000u64,
                "shape": { "arch": "qwen" }
            },
            {
                "key": "brain/brain-00002-of-00002.gguf",
                "file": "brain/brain-00002-of-00002.gguf",
                "modelId": "Synthetic-Pinned-Alias",
                "sections": ["Synthetic-Pinned-Alias"],
                "bytes": 18_000_000_000u64,
                "shape": { "arch": "qwen" }
            },
            {
                "key": "brain/mmproj-BF16.gguf",
                "file": "brain/mmproj-BF16.gguf",
                "modelId": "Synthetic-Pinned-Mmproj",
                "sections": ["Synthetic-Pinned-Mmproj"],
                "bytes": 800_000_000u64,
                "shape": { "arch": "clip" }
            },
            {
                "key": "small/small.gguf",
                "file": "small/small.gguf",
                "modelId": "Synthetic-Small-0.6B",
                "sections": ["Synthetic-Small-0.6B"],
                "bytes": 500_000_000u64,
                "shape": { "arch": "qwen3" }
            }
        ]
    })));
    let deleted_keys = Arc::new(Mutex::new(Vec::new()));
    let removed_sections = Arc::new(Mutex::new(Vec::new()));
    let (loader_port, _) = engine(model_loader_mock(
        Arc::clone(&scan),
        Arc::clone(&deleted_keys),
        Arc::clone(&removed_sections),
    ))
    .await;

    let (addr, _stop) = start(
        dir.path(),
        &[
            ("MODEL_MANAGER_KIND".into(), "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL".into(), base),
            (
                "LLAMACPP_PRESET_PATH".into(),
                ini_path.display().to_string(),
            ),
            ("INFERENCE_GATE_ADMIN_TOKEN".into(), "gate-admin".into()),
            ("LLAMACPP_ROUTER_CLI_OVERLAYS".into(), "metrics=1".into()),
            ("NOEVIA_PINNED_BRAIN_MODEL".into(), "Synthetic-Brain".into()),
            (
                "MODEL_LOADER_URL".into(),
                format!("http://127.0.0.1:{loader_port}"),
            ),
            ("MODEL_LOADER_TOKEN".into(), "loader-token".into()),
            ("NOEVIA_RUST_MODEL_FACTS".into(), "1".into()),
        ],
    )
    .await;

    // 1. Adversarial pending-reload section pointing at the pinned brain file MUST be refused 409.
    let (status, _, body) = call(
        addr,
        "POST",
        "/api/models/delete",
        Some(ADMIN),
        br#"{"name":"Synthetic-Pinned-Alias"}"#,
    )
    .await;
    assert_eq!(
        status, 409,
        "pinned brain shard-2 alias must be blocked: {body}"
    );
    assert!(body.contains("pinned_model_protected"), "{body}");
    let (status, _, body) = call(
        addr,
        "POST",
        "/api/models/delete",
        Some(ADMIN),
        br#"{"name":"Synthetic-Pinned-Mmproj"}"#,
    )
    .await;
    assert_eq!(
        status, 409,
        "pinned brain mmproj alias must be blocked: {body}"
    );
    assert!(body.contains("pinned_model_protected"), "{body}");
    assert!(deleted_keys.lock().unwrap().is_empty());

    // 2. Normal pending-reload model deletes both file and models.ini section cleanly.
    let (status, _, body) = call(
        addr,
        "POST",
        "/api/models/delete",
        Some(ADMIN),
        br#"{"name":"Synthetic-Small-0.6B"}"#,
    )
    .await;
    assert_eq!(
        status, 200,
        "pending-reload model should delete cleanly: {body}"
    );
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["fileDeleted"], true);
    assert_eq!(v["presetRemoved"], true);
    assert_eq!(*deleted_keys.lock().unwrap(), vec!["small/small.gguf"]);
    assert_eq!(
        *removed_sections.lock().unwrap(),
        vec!["Synthetic-Small-0.6B"]
    );
}
