//! End-to-end tests for S1-BE:
//! - noevia-rs#802 (1.2-BE): `kind` on every installed model row from GGUF headers, preset flags
//!   and sidecar assignments (never names), derived `chatCapable = kind in {chat, vision}`, and
//!   409 `chat_model_not_chat` refusal for unlabelled draft models (noevia#3569/#3571).
//! - noevia-rs#803 (1.3-BE): splitting `"local"` into built-in `web` (`kind:"server"`) and
//!   `engine` (`kind:"engine"`) hosts, merging `engine` with a matching added MODELHOST record,
//!   preferring model-loader self-reported hostname, editable `web` label, and explicit `host`
//!   and `where` per service row.
//!
//! Uses only public HTTP routes and `mcp_support` so this same file compiles and FAILS on
//! unmodified `origin/main` before our fix and PASSES after.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::mcp_support as support;

use serde_json::{json, Value};
use std::path::Path;
use support::*;

/// Builds a minimal GGUF v3 binary header with string, u32, and bool metadata (no tensors).
fn gguf_bytes(strings: &[(&str, &str)], ints: &[(&str, u32)], bools: &[(&str, bool)]) -> Vec<u8> {
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes()); // tensor_count
    out.extend(((strings.len() + ints.len() + bools.len()) as u64).to_le_bytes());
    let push_key = |buf: &mut Vec<u8>, k: &str| {
        buf.extend((k.len() as u64).to_le_bytes());
        buf.extend(k.as_bytes());
    };
    for (k, v) in strings {
        push_key(&mut out, k);
        out.extend(8u32.to_le_bytes()); // GGUF_TYPE_STRING
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    for (k, v) in ints {
        push_key(&mut out, k);
        out.extend(4u32.to_le_bytes()); // GGUF_TYPE_UINT32
        out.extend(v.to_le_bytes());
    }
    for (k, v) in bools {
        push_key(&mut out, k);
        out.extend(7u32.to_le_bytes()); // GGUF_TYPE_BOOL
        out.push(u8::from(*v));
    }
    out
}

fn write_gguf(
    dir: &Path,
    file: &str,
    strings: &[(&str, &str)],
    ints: &[(&str, u32)],
    bools: &[(&str, bool)],
) {
    let full = dir.join(file);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(full, gguf_bytes(strings, ints, bools)).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn installed_rows_emit_kind_and_chat_capable_from_gguf_headers_flags_and_sidecars() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let models_dir = dir.path().join("models");
    let cfg_dir = dir.path().join("config");
    std::fs::create_dir_all(&models_dir).unwrap();
    std::fs::create_dir_all(&cfg_dir).unwrap();

    // Fixture GGUF headers with intentionally misleading names to prove names never decide kind.
    write_gguf(
        &models_dir,
        "embed-looks-like-chat.gguf",
        &[
            ("general.architecture", "gemma-embedding2"),
            ("general.type", "model"),
        ],
        &[("gemma-embedding2.pooling_type", 1)],
        &[],
    );
    write_gguf(
        &models_dir,
        "rerank-looks-like-chat.gguf",
        &[("general.architecture", "qwen3"), ("general.type", "model")],
        &[("qwen3.pooling_type", 4)],
        &[],
    );
    write_gguf(
        &models_dir,
        "dspark-unlabelled.gguf",
        &[
            ("general.architecture", "dflash"),
            ("general.type", "model"),
        ],
        &[("dflash.block_size", 8)],
        &[],
    );
    write_gguf(
        &models_dir,
        "mtp-unlabelled.gguf",
        &[("general.architecture", "qwen3_mtp")],
        &[],
        &[],
    );
    write_gguf(
        &models_dir,
        "eagle-unlabelled.gguf",
        &[("general.architecture", "eagle3")],
        &[],
        &[],
    );
    write_gguf(
        &models_dir,
        "proj-only.gguf",
        &[
            ("general.architecture", "clip"),
            ("general.type", "mmproj"),
            ("clip.projector_type", "qwen3vl_merger"),
        ],
        &[],
        &[("clip.has_vision_encoder", true)],
    );
    write_gguf(
        &models_dir,
        "ctrl-only.gguf",
        &[
            ("general.architecture", "controlvector"),
            ("controlvector.model_hint", "qwen4exp"),
        ],
        &[("controlvector.layer_count", 47)],
        &[],
    );
    write_gguf(
        &models_dir,
        "chat-gemma.gguf",
        &[
            ("general.architecture", "gemma4"),
            ("general.type", "model"),
        ],
        &[],
        &[],
    );
    write_gguf(
        &models_dir,
        "decision-sidecar.gguf",
        &[("general.architecture", "qwen3"), ("general.type", "model")],
        &[],
        &[],
    );

    let ini_path = cfg_dir.join("models.ini");
    std::fs::write(
        &ini_path,
        "\
[chat-super-embed-fake-name]
model = /models/chat-gemma.gguf

[vision-chat-model]
model = /models/chat-gemma.gguf
mmproj = /models/proj-only.gguf

[my-chat-embeddinggemma]
model = /models/embed-looks-like-chat.gguf
mmproj = /models/proj-only.gguf

[my-chat-reranker]
model = /models/rerank-looks-like-chat.gguf

[my-chat-dflash-drafter]
model = /models/dspark-unlabelled.gguf

[my-chat-mtp-drafter]
model = /models/mtp-unlabelled.gguf

[my-chat-eagle-drafter]
model = /models/eagle-unlabelled.gguf

[my-chat-projector]
model = /models/proj-only.gguf

[my-chat-control]
model = /models/ctrl-only.gguf

[my-decision-sidecar]
model = /models/decision-sidecar.gguf

[my-system-model]
model = /models/chat-gemma.gguf
",
    )
    .unwrap();

    std::fs::write(
        cfg_dir.join("models.roles.json"),
        r#"{"my-system-model":"system-routing"}"#,
    )
    .unwrap();

    let router = upstream().await;
    router.set(|_| {
        reply(
            "200 OK",
            &json!({
                "data": [
                    {"id":"chat-super-embed-fake-name","source":"preset","status":{"value":"loaded","args":["-m","/models/chat-gemma.gguf"]}},
                    {"id":"vision-chat-model","source":"preset","status":{"value":"unloaded","args":["-m","/models/chat-gemma.gguf","--mmproj","/models/proj-only.gguf"]},"architecture":{"input_modalities":["text","image"]}},
                    {"id":"my-chat-embeddinggemma","source":"preset","status":{"value":"unloaded","args":["-m","/models/embed-looks-like-chat.gguf","--mmproj","/models/proj-only.gguf"]},"architecture":{"input_modalities":["text","image"]}},
                    {"id":"my-chat-reranker","source":"preset","status":{"value":"unloaded","args":["-m","/models/rerank-looks-like-chat.gguf"]}},
                    {"id":"my-chat-dflash-drafter","source":"preset","status":{"value":"unloaded","args":["-m","/models/dspark-unlabelled.gguf"]}},
                    {"id":"my-chat-mtp-drafter","source":"preset","status":{"value":"unloaded","args":["-m","/models/mtp-unlabelled.gguf"]}},
                    {"id":"my-chat-eagle-drafter","source":"preset","status":{"value":"unloaded","args":["-m","/models/eagle-unlabelled.gguf"]}},
                    {"id":"my-chat-projector","source":"preset","status":{"value":"unloaded","args":["-m","/models/proj-only.gguf"]}},
                    {"id":"my-chat-control","source":"preset","status":{"value":"unloaded","args":["-m","/models/ctrl-only.gguf"]}},
                    {"id":"my-decision-sidecar","source":"preset","status":{"value":"unloaded","args":["-m","/models/decision-sidecar.gguf"]}},
                    {"id":"my-system-model","source":"preset","status":{"value":"unloaded","args":["-m","/models/chat-gemma.gguf"]}}
                ]
            })
            .to_string(),
        )
    });

    let node = upstream().await;
    node.set(|_| {
        reply(
            "200 OK",
            &json!({"sidecarNames":[],"sidecarLoaded":[],"scan":null}).to_string(),
        )
    });

    let front = front_env(
        dir.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL", router.base()),
            ("LLAMACPP_PRESET_PATH", ini_path.display().to_string()),
            ("LLAMACPP_MODELS_PATH", models_dir.display().to_string()),
            ("COWORK_DECISION_MODEL", "my-decision-sidecar".into()),
        ],
    )
    .await;

    let (status, body) = get(front.addr, "/api/models/installed", ADMIN).await;
    assert_eq!(status, 200, "{body}");
    let rows = body.as_array().unwrap();
    let check = |name: &str, want_kind: &str, want_chat: bool| {
        let row = rows
            .iter()
            .find(|r| r["name"] == name)
            .unwrap_or_else(|| panic!("missing row {name}: {body}"));
        assert_eq!(
            row["kind"], want_kind,
            "{name}: expected kind={want_kind}, got {row}"
        );
        assert_eq!(
            row["chatCapable"], want_chat,
            "{name}: expected chatCapable={want_chat}, got {row}"
        );
    };

    check("chat-super-embed-fake-name", "chat", true);
    check("vision-chat-model", "vision", true);
    check("my-chat-embeddinggemma", "embedding", false);
    check("my-chat-reranker", "reranker", false);
    check("my-chat-dflash-drafter", "drafter", false);
    check("my-chat-mtp-drafter", "drafter", false);
    check("my-chat-eagle-drafter", "drafter", false);
    check("my-chat-projector", "projector", false);
    check("my-chat-control", "control", false);
    check("my-decision-sidecar", "decision", false);
    check("my-system-model", "system", false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_chat_pick_of_unlabelled_draft_model_is_refused_with_409_chat_model_not_chat() {
    draft_model_refusal().await;
}

async fn draft_model_refusal() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    std::fs::create_dir_all(server_projects::store::user_dir(dir.path(), A).unwrap()).unwrap();
    let models_dir = dir.path().join("models");
    let cfg_dir = dir.path().join("config");
    std::fs::create_dir_all(&models_dir).unwrap();
    std::fs::create_dir_all(&cfg_dir).unwrap();

    write_gguf(
        &models_dir,
        "good-chat.gguf",
        &[
            ("general.architecture", "gemma4"),
            ("general.type", "model"),
        ],
        &[],
        &[],
    );
    write_gguf(
        &models_dir,
        "dspark-draft.gguf",
        &[
            ("general.architecture", "dflash"),
            ("general.type", "model"),
        ],
        &[("dflash.block_size", 8)],
        &[],
    );

    let ini_path = cfg_dir.join("models.ini");
    std::fs::write(
        &ini_path,
        "\
[good-chat]
model = /models/good-chat.gguf

[dspark-unlabelled-draft]
model = /models/dspark-draft.gguf
",
    )
    .unwrap();

    let engine = upstream().await;
    engine.set(|r| {
        if r.path == "/models" || r.path == "/v1/models" {
            return reply(
                "200 OK",
                &json!({
                    "data": [
                        {"id":"good-chat","source":"preset","status":{"value":"loaded","args":["-m","/models/good-chat.gguf"]}},
                        {"id":"dspark-unlabelled-draft","source":"preset","status":{"value":"unloaded","args":["-m","/models/dspark-draft.gguf"]}}
                    ]
                })
                .to_string(),
            );
        }
        reply(
            "500 Internal Server Error",
            r#"{"error":"engine must not be asked to run a draft model"}"#,
        )
    });

    let node = upstream().await;
    node.set(|_| {
        reply(
            "500 Internal Server Error",
            r#"{"error":"node should not run"}"#,
        )
    });

    let front = front_env(
        dir.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("INFERENCE_BASE_URL", engine.base()),
            ("MODEL_MANAGER_BASE_URL", engine.base()),
            ("LLAMACPP_PRESET_PATH", ini_path.display().to_string()),
            ("LLAMACPP_PRESETS_PATH", ini_path.display().to_string()),
            ("LLAMACPP_MODELS_PATH", models_dir.display().to_string()),
            ("NOEVIA_CHAT_EXECUTOR", "native".into()),
            ("NOEVIA_RUST_CHAT_PREPARE", "1".into()),
            ("NOEVIA_RUST_ADMISSION_LATCH", "rust".into()),
            ("NOEVIA_RUST_LOAD_REFUSAL", "rust".into()),
            ("NOEVIA_RUST_INFERENCE_BUDGET", "1".into()),
            ("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".into()),
        ],
    )
    .await;
    ensure_shared_latch();

    let (status, body) = write(
        front.addr,
        "POST",
        "/api/chat",
        ADMIN,
        &json!({
            "chatId": "qa-draft-refusal",
            "message": "hello",
            "history": [],
            "model": "dspark-unlabelled-draft"
        })
        .to_string(),
    )
    .await;

    assert_eq!(
        status, 409,
        "unlabelled draft model must be refused: {body}"
    );
    assert_eq!(body["code"], "chat_model_not_chat", "{body}");
    assert_eq!(
        engine.count("/models/load"),
        0,
        "engine must not be asked to load a non-chat draft model"
    );
    assert_eq!(
        engine.count("/v1/chat/completions"),
        0,
        "engine must not be called for a non-chat draft model"
    );

    // #3557 + #3571: a project whose own manual model is a non-chat draft model (chatCapable=false)
    // must still refuse with 409 chat_model_not_chat rather than falling back to Auto.
    let user_dir = dir.path().join("users").join(A);
    std::fs::create_dir_all(&user_dir).unwrap();
    std::fs::write(
        user_dir.join("auto-roles.json"),
        r#"{"fast":"good-chat","smart":"good-chat"}"#,
    )
    .unwrap();
    std::fs::write(
        user_dir.join(server_projects::store::PROJECTS_FILE),
        r#"{"projects":[{"id":"p-draft","name":"Draft","routing":"manual","model":"dspark-unlabelled-draft","files":[]}]}"#,
    )
    .unwrap();
    let (ps, pb) = write(
        front.addr,
        "POST",
        "/api/chat",
        ADMIN,
        &json!({
            "projectId": "p-draft",
            "chatId": "qa-proj-draft-refusal",
            "message": "hello",
            "history": []
        })
        .to_string(),
    )
    .await;
    assert_eq!(
        ps, 409,
        "project unlabelled draft model must be refused: {pb}"
    );
    assert_eq!(pb["code"], "chat_model_not_chat", "{pb}");
    assert_eq!(engine.count("/models/load"), 0);
    assert_eq!(engine.count("/v1/chat/completions"), 0);
}

/// The stand-in engine: `good-chat` is loaded, loads again on request and streams one reply.
fn engine_reply(r: &Seen) -> (std::time::Duration, String) {
    if r.path == "/models" || r.path == "/v1/models" {
        return reply(
            "200 OK",
            &json!({"data": [{"id":"good-chat","source":"preset","status":{"value":"loaded","args":["-m","/models/good-chat.gguf"]}}]})
                .to_string(),
        );
    }
    if r.path == "/models/load" {
        return reply("200 OK", r#"{"success":true}"#);
    }
    if r.path.starts_with("/props") {
        return reply(
            "200 OK",
            r#"{"n_ctx":16384,"default_generation_settings":{"n_ctx":16384},"total_slots":2,"build_info":"qa-stub"}"#,
        );
    }
    if r.path == "/v1/chat/completions" {
        let sse = "data: {\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"good-chat\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello from the latch test.\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"qa-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"good-chat\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        return (
            std::time::Duration::ZERO,
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len()),
        );
    }
    reply("404 Not Found", r#"{"error":"not found"}"#)
}

/// The stand-in Node: it grants the native turn fence and is off for everything else.
fn node_reply(r: &Seen) -> (std::time::Duration, String) {
    if r.path == "/internal/chat/native/turn-fence" {
        return reply("200 OK", r#"{"token":"0f0e0d0c0b0a09080706050403020100"}"#);
    }
    reply(
        "503 Service Unavailable",
        r#"{"error":"node off","code":"QA_NODE_OFF"}"#,
    )
}

/// noevia-rs#899: the admission latch is process-wide and the first `install` wins. Installed from
/// one test's front, it kept that test's engine and Node, which end with that test's runtime, and a
/// later turn in this process found its lease unavailable. So the one latch is installed from its
/// own engine, Node and data dir, on a thread and runtime that live as long as the process.
fn ensure_shared_latch() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("shared-latch".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let dir = tempfile::tempdir().unwrap();
                    let ini = dir.path().join("models.ini");
                    std::fs::write(
                        &ini,
                        "[good-chat]\nmodel = /models/good-chat.gguf\nctx-size = 16384\n",
                    )
                    .unwrap();
                    let engine = upstream().await;
                    engine.set(engine_reply);
                    let node = upstream().await;
                    node.set(node_reply);
                    let env = std::collections::HashMap::from([
                        ("NOEVIA_LEGACY_UPSTREAM", node.base()),
                        ("PUBLIC_ORIGIN", "http://latch.test".to_owned()),
                        ("UI_DATA_DIR", dir.path().display().to_string()),
                        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_owned()),
                        ("MODEL_MANAGER_KIND", "llamacpp".to_owned()),
                        ("INFERENCE_BASE_URL", engine.base()),
                        ("MODEL_MANAGER_BASE_URL", engine.base()),
                        ("LLAMACPP_PRESETS_PATH", ini.display().to_string()),
                        ("NOEVIA_RUST_ADMISSION_LATCH", "rust".to_owned()),
                        ("NOEVIA_RUST_LOAD_REFUSAL", "rust".to_owned()),
                        ("NOEVIA_RUST_INFERENCE_BUDGET", "1".to_owned()),
                    ]);
                    let config =
                        noevia_server::config::Config::from_lookup(|k| env.get(k).cloned())
                            .unwrap();
                    let _ = noevia_server::model_maint::admission_latch::install(
                        &config.maint,
                        config.autotune.as_ref(),
                        false,
                    );
                    tx.send(()).unwrap();
                    // Keep the engine, Node, settings and data dir alive for the whole process.
                    let _keep = (dir, engine, node, config);
                    std::future::pending::<()>().await;
                });
            })
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(30))
            .expect("shared latch did not start");
    });
}

/// noevia-rs#899: a test that installs the latch, run on a runtime that has ended, must not take
/// the latch down with it: a later native turn in this process still gets its lease and streams.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_after_the_latch_installer_has_ended_still_gets_its_lease() {
    std::thread::spawn(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
            .block_on(draft_model_refusal());
    })
    .join()
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    std::fs::create_dir_all(server_projects::store::user_dir(dir.path(), A).unwrap()).unwrap();
    let models_dir = dir.path().join("models");
    std::fs::create_dir_all(&models_dir).unwrap();
    write_gguf(
        &models_dir,
        "good-chat.gguf",
        &[
            ("general.architecture", "gemma4"),
            ("general.type", "model"),
        ],
        &[],
        &[],
    );
    let ini_path = dir.path().join("models.ini");
    std::fs::write(
        &ini_path,
        "[good-chat]\nmodel = /models/good-chat.gguf\nctx-size = 16384\n",
    )
    .unwrap();
    let engine = upstream().await;
    engine.set(engine_reply);
    let node = upstream().await;
    node.set(node_reply);
    let front = front_env(
        dir.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("INFERENCE_BASE_URL", engine.base()),
            ("MODEL_MANAGER_BASE_URL", engine.base()),
            ("LLAMACPP_PRESET_PATH", ini_path.display().to_string()),
            ("LLAMACPP_PRESETS_PATH", ini_path.display().to_string()),
            ("LLAMACPP_MODELS_PATH", models_dir.display().to_string()),
            ("NOEVIA_CHAT_EXECUTOR", "native".into()),
            ("NOEVIA_RUST_CHAT_PREPARE", "1".into()),
            ("NOEVIA_RUST_ADMISSION_LATCH", "rust".into()),
            ("NOEVIA_RUST_LOAD_REFUSAL", "rust".into()),
            ("NOEVIA_RUST_INFERENCE_BUDGET", "1".into()),
            ("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".into()),
        ],
    )
    .await;
    write_snapshot(&front, dir.path(), json!({}));
    ensure_shared_latch();
    let csrf = format!("Origin: http://{}\r\nX-CSRF-Token: csrf\r\n", front.addr);
    let body = json!({
        "chatId": "qa-latch-lifetime",
        "message": "hello",
        "history": [],
        "model": "good-chat"
    })
    .to_string();
    let (status, _, sse) = raw_text(
        front.addr,
        "POST",
        "/api/chat",
        ADMIN,
        &csrf,
        body.as_bytes(),
    )
    .await;
    assert_eq!(status, 200, "{sse}");
    assert!(sse.contains("Hello from the latch test."), "{sse}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn machines_split_local_into_web_and_engine_merge_ms02_and_emit_host_and_where() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());

    // Seed an added MODELHOST machine record owning decision & sensitivity, plus embedding-config.json on MODELHOST.
    let db = server_store::rusqlite::Connection::open(dir.path().join("cowork.db")).unwrap();
    let machines_row = json!({
        "version": 1,
        "machines": [
            { "id": "m_ms02", "name": "MODELHOST", "address": "http://10.250.0.133" }
        ],
        "assignments": {
            "decision": { "machine": "m_ms02", "port": 11435 },
            "sensitivity": { "machine": "m_ms02", "port": 18040 }
        }
    });
    db.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('inference:machines', ?1)",
        [machines_row.to_string()],
    )
    .unwrap();
    drop(db);

    std::fs::write(
        dir.path().join("embedding-config.json"),
        json!({
            "version": 1,
            "active": {
                "baseUrl": "http://10.250.0.133:18080/v1",
                "model": "embeddinggemma-2-Q8_0",
                "profile": "embeddinggemma-2"
            },
            "next": null,
            "coverage": {}
        })
        .to_string(),
    )
    .unwrap();

    // Mock model-loader self-reporting its hostname on GET /api/v1/host.
    let loader = upstream().await;
    loader.set(|r| {
        if r.path == "/api/v1/host" {
            reply(
                "200 OK",
                r#"{"current":null,"history":[],"hostname":"modelhost-loader"}"#,
            )
        } else if r.path == "/api/v1/health" {
            reply("200 OK", r#"{"ok":true}"#)
        } else {
            reply("404 Not Found", "{}")
        }
    });

    let node = upstream().await;
    node.set(|_| {
        reply(
            "500 Internal Server Error",
            r#"{"error":"node must not be called"}"#,
        )
    });

    let front = front_env(
        dir.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("NOEVIA_RUST_MACHINE_PROBES", "1".into()),
            ("NOEVIA_WEB_NAME", "Apphost".into()),
            ("INFERENCE_BASE_URL", "http://llama:8080/v1".into()),
            ("NOEVIA_ENGINE_ADDRESS", "10.250.0.133".into()),
            ("NOEVIA_ENGINE_NAME", "MODELHOST-Env".into()),
            ("MODEL_LOADER_URL", loader.base()),
            ("NOEVIA_FEATURE_RAG_RERANK", "1".into()),
            ("RERANK_BACKEND", "tei".into()),
            ("RERANK_BASE_URL", "http://10.250.0.133:18091".into()),
            ("OCR_BASE_URL", "http://ocr:8030".into()),
            ("DOCLING_BASE_URL", "http://docling:8031".into()),
        ],
    )
    .await;

    let (status, body) = get(front.addr, "/api/models/machines", ADMIN).await;
    assert_eq!(status, 200, "{body}");

    let machines = body["machines"].as_array().unwrap();
    // Merged: ONE web host (Apphost) + ONE MODELHOST machine. No "local" and no duplicate "engine".
    assert_eq!(machines.len(), 2, "{body}");
    assert!(!machines.iter().any(|m| m["id"] == "local"), "{body}");
    assert!(!machines.iter().any(|m| m["id"] == "engine"), "{body}");

    // Engine-view backend addendum: exactly ONE machine with kind:"server".
    let server_machines: Vec<&Value> = machines.iter().filter(|m| m["kind"] == "server").collect();
    assert_eq!(server_machines.len(), 1, "{body}");
    assert_eq!(server_machines[0]["id"], "web");
    assert_eq!(server_machines[0]["name"], "Apphost");
    assert_eq!(server_machines[0]["services"], json!(["ocr", "documents"]));

    let modelhost = machines.iter().find(|m| m["id"] == "m_ms02").unwrap();
    assert_eq!(modelhost["name"], "MODELHOST");
    assert_eq!(modelhost["kind"], "engine");
    assert_eq!(modelhost["engineHost"], true);
    assert_eq!(modelhost["hostname"], "modelhost-loader");
    let ms02_svcs: Vec<&str> = modelhost["services"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for expected in [
        "chatFast",
        "chatSmart",
        "chatCode",
        "chatCreative",
        "vision",
        "decision",
        "sensitivity",
        "embedding",
        "reranker",
    ] {
        assert!(
            ms02_svcs.contains(&expected),
            "MODELHOST missing {expected}: {modelhost}"
        );
    }

    let svc = |id: &str| {
        body["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap()
    };
    assert_eq!(svc("chatFast")["host"], "m_ms02");
    assert_eq!(svc("chatFast")["where"], "10.250.0.133");
    assert_eq!(svc("chatCode")["host"], "m_ms02");
    assert_eq!(svc("chatCode")["where"], "10.250.0.133");
    assert_eq!(svc("decision")["host"], "m_ms02");
    assert_eq!(svc("decision")["where"], "10.250.0.133");
    assert_eq!(svc("embedding")["host"], "m_ms02");
    assert_eq!(svc("embedding")["where"], "10.250.0.133");
    assert_eq!(svc("reranker")["host"], "m_ms02");
    assert_eq!(svc("reranker")["where"], "10.250.0.133");
    assert_eq!(svc("ocr")["host"], "web");
    assert_eq!(svc("ocr")["where"], "ocr");
    assert_eq!(svc("documents")["host"], "web");
    assert_eq!(svc("documents")["where"], "docling");

    // Merged MODELHOST machine cannot be removed while hosting services (409 inUse).
    let (rm_status, rm_body) = write(
        front.addr,
        "POST",
        "/api/models/machines",
        ADMIN,
        r#"{"action":"remove","id":"m_ms02"}"#,
    )
    .await;
    assert_eq!(rm_status, 409, "{rm_body}");
    assert_eq!(rm_body["code"], "inUse", "{rm_body}");

    // Built-in `web` host label is editable via action:"update".
    let (upd_status, upd_body) = write(
        front.addr,
        "POST",
        "/api/models/machines",
        ADMIN,
        r#"{"action":"update","id":"web","name":"Apphost-Primary"}"#,
    )
    .await;
    assert_eq!(upd_status, 200, "{upd_body}");
    assert_eq!(upd_body["machines"][0]["id"], "web");
    assert_eq!(upd_body["machines"][0]["name"], "Apphost-Primary");

    // Without an added MODELHOST record, standalone built-in `engine` prefers model-loader hostname over env.
    let dir2 = tempfile::tempdir().unwrap();
    seed(dir2.path());
    let front2 = front_env(
        dir2.path(),
        true,
        &[
            ("NOEVIA_LEGACY_UPSTREAM", node.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("NOEVIA_RUST_MACHINE_PROBES", "1".into()),
            ("NOEVIA_WEB_NAME", "Apphost".into()),
            ("INFERENCE_BASE_URL", "http://llama:8080/v1".into()),
            ("NOEVIA_ENGINE_ADDRESS", "10.250.0.133".into()),
            ("NOEVIA_ENGINE_NAME", "MODELHOST-Env-Fallback".into()),
            ("MODEL_LOADER_URL", loader.base()),
        ],
    )
    .await;
    let (s2, b2) = get(front2.addr, "/api/models/machines", ADMIN).await;
    assert_eq!(s2, 200, "{b2}");
    let eng = b2["machines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "engine")
        .unwrap();
    assert_eq!(
        eng["name"], "modelhost-loader",
        "loader hostname must win: {b2}"
    );
    assert_eq!(eng["address"], "http://10.250.0.133");
    assert_eq!(eng["kind"], "engine");
}
