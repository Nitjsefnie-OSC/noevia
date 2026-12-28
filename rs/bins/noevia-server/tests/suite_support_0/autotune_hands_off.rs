//! D28 Phase 2: Auto-Tune server hands-off guards, pre-tune snapshots, and "Put back my settings"
//! restore route — end-to-end HTTP integration & planted-fault adversarial tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::calibration_support as cal;
use super::mcp_support as support;
use axum::body::Body;
use axum::http::{Request, Response};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use support::*;

const TUNE: &str = "/api/models/autotune";
const UNTUNED: &str = "/api/models/autotune/untuned";
const QUEUE: &str = "/api/models/autotune/queue";
const RESUME: &str = "/api/models/autotune/resume";
const RESTORE: &str = "/api/models/autotune/restore";
const SNAPSHOTS: &str = "/api/models/autotune/snapshots";
const PLAN: &str =
    include_str!("../../../../crates/autoengine-link/tests/fixtures/dense-mtp-1gpu.json");

fn core_ok(r: &Seen) -> (Duration, String) {
    match r.path.as_str() {
        "/internal/model-maintenance/load-refusal" => reply("200 OK", r#"{"refusal":null}"#),
        "/internal/model-manager-scan/clear" => reply("200 OK", r#"{"cleared":true}"#),
        "/internal/auto-roles/invalidate" => reply("200 OK", r#"{"ok":true}"#),
        "/internal/models/facts" => {
            reply("200 OK", r#"{"budget":{"budgetGib":64},"sidecarNames":[]}"#)
        }
        _ => reply("404 Not Found", r#"{"error":"Not found"}"#),
    }
}

/// Builds a synthetic GGUF v3 header file with the given `general.architecture`.
fn synthetic_gguf_with_arch(arch: &str) -> Vec<u8> {
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes()); // tensor_count = 0
    out.extend(6u64.to_le_bytes()); // kv_count = 6
    let push_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend((s.len() as u64).to_le_bytes());
        buf.extend(s.as_bytes());
    };
    let push_kv_str = |buf: &mut Vec<u8>, k: &str, v: &str| {
        push_str(buf, k);
        buf.extend(8u32.to_le_bytes()); // GGUF_TYPE_STRING
        push_str(buf, v);
    };
    let push_kv_u32 = |buf: &mut Vec<u8>, k: &str, v: u32| {
        push_str(buf, k);
        buf.extend(4u32.to_le_bytes()); // GGUF_TYPE_UINT32
        buf.extend(v.to_le_bytes());
    };
    push_kv_str(&mut out, "general.architecture", arch);
    push_kv_u32(&mut out, &format!("{arch}.context_length"), 32768);
    push_kv_u32(&mut out, &format!("{arch}.embedding_length"), 4096);
    push_kv_u32(&mut out, &format!("{arch}.block_count"), 16);
    push_kv_u32(&mut out, &format!("{arch}.attention.head_count"), 16);
    push_kv_u32(&mut out, &format!("{arch}.attention.head_count_kv"), 4);
    out
}

/// Spawns a synthetic llama-server router + inference gate that dynamically serves every
/// non-`[*]` section currently listed in `ini` (reading `model = ...` from each section).
async fn dynamic_router(ini: PathBuf) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new().fallback(move |req: Request<Body>| {
        let ini = ini.clone();
        async move {
            let (parts, _) = req.into_parts();
            let respond = |code: u16, v: Value| {
                Response::builder()
                    .status(code)
                    .header("content-type", "application/json")
                    .body(Body::from(v.to_string()))
                    .unwrap()
            };
            match (parts.method.as_str(), parts.uri.path()) {
                ("POST", "/gate/v1/maintenance") => respond(
                    201,
                    json!({"hold": "0123456789abcdef0123456789abcdef", "idle_ttl_ms": 60000}),
                ),
                ("GET", "/gate/v1/status") => respond(200, json!({"maintenance": {"held": false}})),
                ("DELETE", _) => Response::builder().status(204).body(Body::empty()).unwrap(),
                (_, p) if p.starts_with("/gate/") => respond(200, json!({})),
                ("POST", "/models/unload") => respond(200, json!({"success": true})),
                ("GET", "/props") => respond(200, json!({"build_info": "b1234"})),
                ("GET", "/models") => {
                    let text = std::fs::read_to_string(&ini).unwrap_or_default();
                    let sections = noevia_server::autotune_guards::parse_ini_sections(&text);
                    let rows: Vec<Value> = sections
                        .into_iter()
                        .filter(|s| s.name != "*")
                        .map(|s| {
                            let model_path = s
                                .entries
                                .iter()
                                .rev()
                                .find(|(k, _)| k.eq_ignore_ascii_case("model"))
                                .map(|(_, v)| v.clone())
                                .unwrap_or_default();
                            json!({
                                "id": s.name,
                                "source": "preset",
                                "status": {
                                    "value": "unloaded",
                                    "args": ["--model", model_path]
                                },
                                "meta": { "n_ctx_train": 32768 }
                            })
                        })
                        .collect();
                    respond(200, json!({ "data": rows }))
                }
                _ => respond(404, json!({"error": "not found"})),
            }
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{addr}")
}

fn write_planner(dir: &Path, body: &str) -> PathBuf {
    let plan = dir.join("plan.json");
    std::fs::write(&plan, PLAN).unwrap();
    let bin = dir.join("ae-plan");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\n{}\n",
            body.replace("$PLAN", &plan.display().to_string())
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

struct Rig {
    dir: tempfile::TempDir,
    front: Front,
    loader: Upstream,
    _core: Upstream,
    router_base: String,
}

async fn rig_with(
    ini_text: &str,
    roles_json: Option<&str>,
    ggufs: &[(&str, Vec<u8>)],
    planner_body: &str,
    queue_sections: &[&str],
    extra_env: &[(&'static str, String)],
    trial_state: Option<&str>,
) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    for (fname, bytes) in ggufs {
        std::fs::write(models.join(fname), bytes).unwrap();
    }
    let ini_path = dir.path().join("models.ini");
    std::fs::write(&ini_path, ini_text).unwrap();
    if let Some(roles) = roles_json {
        std::fs::write(dir.path().join("models.roles.json"), roles).unwrap();
    }

    let router_base = dynamic_router(ini_path.clone()).await;
    if let Some(state_json) = trial_state {
        let hash: String = Sha256::digest(router_base.as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        std::fs::write(
            dir.path().join(format!("native-autotune-{hash}.json")),
            state_json,
        )
        .unwrap();
    }

    let core_up = upstream().await;
    core_up.set(core_ok);

    let items: Vec<Value> = queue_sections
        .iter()
        .map(|s| {
            json!({
                "section": s,
                "repo": "qa-org/test",
                "file": format!("{s}.gguf"),
                "mode": "single-gpu",
                "createdAt": 1,
                "applied": { "fits": true, "problem": null }
            })
        })
        .collect();
    let loader_up = upstream().await;
    loader_up.set(move |r: &Seen| match r.path.as_str() {
        "/api/v1/setups" => reply("200 OK", &json!({ "items": items }).to_string()),
        p if p.starts_with("/api/v1/setups/") && p.ends_with("/card") => reply(
            "200 OK",
            &json!({
                "revision": "0123456789abcdef0123456789abcdef01234567",
                "files": { "generation_config.json": r#"{"temperature": 0.6}"# }
            })
            .to_string(),
        ),
        _ => reply("404 Not Found", r#"{"detail":"Not Found"}"#),
    });

    let bin = write_planner(dir.path(), planner_body);
    std::fs::write(dir.path().join("hw.json"), "{}").unwrap();
    std::fs::write(dir.path().join("rules.json"), "{}").unwrap();

    let mut env = vec![
        ("MODEL_MANAGER_KIND", "llamacpp".into()),
        ("MODEL_MANAGER_BASE_URL", router_base.clone()),
        ("LLAMACPP_PRESET_PATH", ini_path.display().to_string()),
        ("LLAMACPP_MODELS_PATH", models.display().to_string()),
        ("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin".into()),
        ("NOEVIA_RUST_AUTOENGINE_PLAN", bin.display().to_string()),
        (
            "NOEVIA_RUST_AUTOENGINE_HW",
            dir.path().join("hw.json").display().to_string(),
        ),
        (
            "NOEVIA_RUST_AUTOENGINE_RULES",
            dir.path().join("rules.json").display().to_string(),
        ),
        (
            "NOEVIA_RUST_AUTOENGINE_CARDS_DIR",
            dir.path().join("cards").display().to_string(),
        ),
        ("NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX", "/models".into()),
        ("NOEVIA_LEGACY_UPSTREAM", core_up.base()),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ("MODEL_LOADER_URL", loader_up.base()),
        ("MODEL_LOADER_TOKEN", "qa-loader-token".into()),
    ];
    env.extend(extra_env.iter().cloned());
    let front = front_env(dir.path(), true, &env).await;
    Rig {
        dir,
        front,
        loader: loader_up,
        _core: core_up,
        router_base,
    }
}

async fn settle_job(front: &Front, model: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (s, v) = get(front.addr, &format!("{TUNE}?model={model}"), ADMIN).await;
        assert_eq!(s, 200, "{v}");
        if v["job"]["status"] != "running" {
            return v;
        }
        assert!(Instant::now() < deadline, "job still running: {v}");
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

/// Planted-fault (1): `autotune = off` (case-insensitive / trimmed) is excluded from `/untuned`
/// (with `"skipsHandTuned": true`), refused with `409 "Set up by hand"` on START, QUEUE start,
/// and RESUME, and never overwrites `models.ini`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pf1_autotune_off_skipped_in_untuned_and_refused_409_on_start_queue_resume() {
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[hand-off]\n\
model = /models/hand-off.gguf\n\
  AutoTune =  OFF  ; operator pinned\n\
ctx-size = 16384\n\
\n\
[normal-chat]\n\
model = /models/normal-chat.gguf\n\
ctx-size = 4096\n";

    let rig = rig_with(
        ini,
        None,
        &[
            ("hand-off.gguf", cal::gguf()),
            ("normal-chat.gguf", cal::gguf()),
        ],
        "cat '$PLAN'",
        &["hand-off", "normal-chat"],
        &[],
        None,
    )
    .await;

    // 1. /untuned emits skipsHandTuned=true and puts hand-off in skipped with "Set up by hand"
    let (s, v) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["skipsHandTuned"], json!(true), "{v}");
    assert_eq!(v["models"], json!(["normal-chat"]), "{v}");
    assert_eq!(
        v["skipped"],
        json!([{"model": "hand-off", "reason": "Set up by hand"}]),
        "{v}"
    );

    // 2. GET /queue omits hand-off; POST /queue/hand-off/start returns 409 "Set up by hand"
    let (s, q) = get(rig.front.addr, QUEUE, ADMIN).await;
    assert_eq!(s, 200, "{q}");
    assert_eq!(q["items"].as_array().unwrap().len(), 1, "{q}");
    assert_eq!(q["items"][0]["model"], "normal-chat");

    let (s, v) = write(
        rig.front.addr,
        "POST",
        &format!("{QUEUE}/hand-off/start"),
        ADMIN,
        r#"{"confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": "Set up by hand"})));
    assert!(
        !rig.dir.path().join("cards").join("hand-off").exists(),
        "queue start refusal must not store card files"
    );

    // 3. POST /api/models/autotune returns 409 "Set up by hand" and leaves models.ini untouched
    let before = cal::ini(rig.dir.path());
    let (s, v) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"hand-off","confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": "Set up by hand"})));
    assert_eq!(cal::ini(rig.dir.path()), before);

    // 4. Bulk start tunes ONLY normal-chat, leaving hand-off untouched
    let (s, job) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"untuned":true,"confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 202, "{job}");
    assert_eq!(job["models"].as_array().unwrap().len(), 1, "{job}");
    assert_eq!(job["models"][0]["model"], "normal-chat");
    let settled = settle_job(&rig.front, "normal-chat").await;
    assert_eq!(settled["job"]["status"], "passed", "{settled}");
    let after = cal::ini(rig.dir.path());
    assert!(
        after.contains("AutoTune =  OFF  ; operator pinned"),
        "{after}"
    );
    assert!(after.contains("ctx-size = 16384"), "{after}");

    // 5. Trial runner (`AUTOTUNE_RUNNER_IMPL=rust`): POST /resume refuses `autotune=off` with 409
    let rev: String = Sha256::digest(ini.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let interrupted_state = json!({
        "job": {
            "id": "job-1",
            "model": "hand-off",
            "bulk": false,
            "mode": "fast",
            "status": "interrupted",
            "_revision": rev,
            "models": [{
                "model": "hand-off",
                "base": null,
                "mode": "fast",
                "status": "interrupted",
                "kv": ["bf16", "q8_0"],
                "phases": [{ "id": "kv", "label": "KV", "status": "interrupted", "restored": true, "steps": [] }]
            }]
        },
        "history": {},
        "settings": {}
    })
    .to_string();
    let trial = rig_with(
        ini,
        None,
        &[
            ("hand-off.gguf", cal::gguf()),
            ("normal-chat.gguf", cal::gguf()),
        ],
        "cat '$PLAN'",
        &[],
        &[("AUTOTUNE_RUNNER_IMPL", "rust".into())],
        Some(&interrupted_state),
    )
    .await;

    let (s, v) = write(
        trial.front.addr,
        "POST",
        RESUME,
        ADMIN,
        r#"{"confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": "Set up by hand"})));

    let (s, v) = write(
        trial.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"hand-off","confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": "Set up by hand"})));

    let (s, v) = get(trial.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["skipsHandTuned"], json!(true), "{v}");
    assert_eq!(v["models"], json!(["normal-chat"]), "{v}");
    assert!(
        v["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["model"] == "hand-off" && e["reason"] == "Set up by hand"),
        "{v}"
    );
    let _ = trial.router_base;
}

/// Planted-fault (2): Custom `draft-dflash2`, `override-tensor`, `tensor-split`, and `env.*`
/// (`env.GGML_*`, `env.AE_*`) are all excluded from `/untuned` and refused `409 "Set up by hand"`;
/// commented-out keys do NOT trigger false positives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pf2_custom_hand_tuned_keys_skipped_and_refused_409() {
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[m-dflash2]\n\
model = /models/m1.gguf\n\
spec-type = draft-dflash2\n\
\n\
[m-dflash2-key]\n\
model = /models/m2.gguf\n\
draft-dflash2 = on\n\
\n\
[m-override]\n\
model = /models/m3.gguf\n\
override-tensor = blk\\.0\\.ffn_.*=CPU\n\
\n\
[m-split]\n\
model = /models/m4.gguf\n\
tensor-split = 60,40\n\
\n\
[m-env-ggml]\n\
model = /models/m5.gguf\n\
env.GGML_SYCL_DENSE_ESIMD_MAX_COLS = 0\n\
\n\
[m-env-ae]\n\
model = /models/m6.gguf\n\
env.AE_DFLASH_DRAFT_VOCAB = 4096\n\
\n\
[m-commented]\n\
model = /models/m7.gguf\n\
# autotune = off\n\
; tensor-split = 50,50\n\
; env.GGML_TEST = 1\n\
ctx-size = 4096\n";

    let rig = rig_with(
        ini,
        None,
        &[
            ("m1.gguf", cal::gguf()),
            ("m2.gguf", cal::gguf()),
            ("m3.gguf", cal::gguf()),
            ("m4.gguf", cal::gguf()),
            ("m5.gguf", cal::gguf()),
            ("m6.gguf", cal::gguf()),
            ("m7.gguf", cal::gguf()),
        ],
        "cat '$PLAN'",
        &[
            "m-dflash2",
            "m-override",
            "m-split",
            "m-env-ggml",
            "m-commented",
        ],
        &[],
        None,
    )
    .await;

    let (s, v) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["skipsHandTuned"], json!(true), "{v}");
    assert_eq!(v["models"], json!(["m-commented"]), "{v}");

    let hand_models = [
        "m-dflash2",
        "m-dflash2-key",
        "m-override",
        "m-split",
        "m-env-ggml",
        "m-env-ae",
    ];
    let skipped = v["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), hand_models.len(), "{v}");
    for m in hand_models {
        assert!(
            skipped
                .iter()
                .any(|e| e["model"] == m && e["reason"] == "Set up by hand"),
            "missing {m} in skipped: {v}"
        );
        let (st, body) = write(
            rig.front.addr,
            "POST",
            TUNE,
            ADMIN,
            &json!({"model": m, "confirmPause": true}).to_string(),
        )
        .await;
        assert_eq!(
            (st, body),
            (409, json!({"error": "Set up by hand"})),
            "start must refuse {m}"
        );
    }
    // Queue start also refuses with 409
    for m in ["m-dflash2", "m-override", "m-split", "m-env-ggml"] {
        let (st, body) = write(
            rig.front.addr,
            "POST",
            &format!("{QUEUE}/{m}/start"),
            ADMIN,
            r#"{"confirmPause":true}"#,
        )
        .await;
        assert_eq!(
            (st, body),
            (409, json!({"error": "Set up by hand"})),
            "queue start must refuse {m}"
        );
    }
}

/// Planted-fault (3): Draft helpers (`model-draft` target, draft-only GGUF arch `dflash` &
/// `dspark`, and explicit drafter role) are skipped in `/untuned` and refused `409 "Draft helper model"`
/// on start, queue start, and resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pf3_draft_helpers_by_ref_gguf_arch_and_role_skipped_and_refused_409() {
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[primary-chat]\n\
model = /models/primary.gguf\n\
model-draft = /models/side-target.gguf\n\
ctx-size = 4096\n\
\n\
[ref-helper]\n\
model = /models/side-target.gguf\n\
\n\
[opaque-dflash]\n\
model = /models/opaque-a.gguf\n\
\n\
[opaque-dspark]\n\
model = /models/opaque-b.gguf\n\
\n\
[role-helper]\n\
model = /models/role-h.gguf\n";

    let roles = r#"{"role-helper": "drafter"}"#;
    let rig = rig_with(
        ini,
        Some(roles),
        &[
            ("primary.gguf", cal::gguf()),
            ("side-target.gguf", cal::gguf()),
            ("opaque-a.gguf", synthetic_gguf_with_arch("dflash")),
            ("opaque-b.gguf", synthetic_gguf_with_arch("dspark")),
            ("role-h.gguf", cal::gguf()),
        ],
        "cat '$PLAN'",
        &[
            "primary-chat",
            "ref-helper",
            "opaque-dflash",
            "opaque-dspark",
            "role-helper",
        ],
        &[],
        None,
    )
    .await;

    let (s, v) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["skipsHandTuned"], json!(true), "{v}");
    assert_eq!(v["models"], json!(["primary-chat"]), "{v}");

    let helpers = [
        "ref-helper",
        "opaque-dflash",
        "opaque-dspark",
        "role-helper",
    ];
    let skipped = v["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), helpers.len(), "{v}");
    for h in helpers {
        assert!(
            skipped
                .iter()
                .any(|e| e["model"] == h && e["reason"] == "Draft helper model"),
            "missing {h}: {v}"
        );
        let (st, body) = write(
            rig.front.addr,
            "POST",
            TUNE,
            ADMIN,
            &json!({"model": h, "confirmPause": true}).to_string(),
        )
        .await;
        assert_eq!(
            (st, body),
            (409, json!({"error": "Draft helper model"})),
            "start must refuse {h}"
        );
        let (st, body) = write(
            rig.front.addr,
            "POST",
            &format!("{QUEUE}/{h}/start"),
            ADMIN,
            r#"{"confirmPause":true}"#,
        )
        .await;
        assert_eq!(
            (st, body),
            (409, json!({"error": "Draft helper model"})),
            "queue start must refuse {h}"
        );
    }

    // Resume on trial runner refuses a queued draft helper with 409 "Draft helper model"
    let rev: String = Sha256::digest(ini.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let interrupted = json!({
        "job": {
            "id": "job-d",
            "model": "opaque-dflash",
            "bulk": false,
            "mode": "fast",
            "status": "interrupted",
            "_revision": rev,
            "models": [{
                "model": "opaque-dflash",
                "base": null,
                "mode": "fast",
                "status": "interrupted",
                "kv": ["bf16"],
                "phases": [{ "id": "kv", "label": "KV", "status": "interrupted", "restored": true, "steps": [] }]
            }]
        },
        "history": {},
        "settings": {}
    })
    .to_string();
    let trial = rig_with(
        ini,
        Some(roles),
        &[
            ("primary.gguf", cal::gguf()),
            ("side-target.gguf", cal::gguf()),
            ("opaque-a.gguf", synthetic_gguf_with_arch("dflash")),
            ("opaque-b.gguf", synthetic_gguf_with_arch("dspark")),
            ("role-h.gguf", cal::gguf()),
        ],
        "cat '$PLAN'",
        &[],
        &[("AUTOTUNE_RUNNER_IMPL", "rust".into())],
        Some(&interrupted),
    )
    .await;
    let (s, v) = write(
        trial.front.addr,
        "POST",
        RESUME,
        ADMIN,
        r#"{"confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": "Draft helper model"})));
    let _ = trial.loader;
}

/// Planted-fault (4): Pre-tune snapshot is saved atomically before Auto-Tune overwrites a section,
/// preserved across repeated tunes (original never clobbered), exposed via `/snapshots` and
/// `GET /api/models/autotune?model=`, and restored byte-for-byte via `POST /api/models/autotune/restore`
/// while preserving independent edits to sibling sections.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pf4_pretune_snapshot_saved_atomically_preserved_and_restored_byte_for_byte() {
    let original_ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[alpha]\n\
model = /models/alpha.gguf\n\
ctx-size = 4096\n\
# my original alpha comment\n\
\n\
[beta]\n\
model = /models/beta.gguf\n\
ctx-size = 8192\n";

    let rig = rig_with(
        original_ini,
        None,
        &[("alpha.gguf", cal::gguf()), ("beta.gguf", cal::gguf())],
        "cat '$PLAN'",
        &[],
        &[],
        None,
    )
    .await;

    // Before tuning: no snapshots, hasPreTuneSnapshot == false; auth enforced on both routes
    assert_eq!(get(rig.front.addr, SNAPSHOTS, "").await.0, 401);
    assert_eq!(get(rig.front.addr, SNAPSHOTS, MEMBER).await.0, 403);
    assert_eq!(
        write(
            rig.front.addr,
            "POST",
            RESTORE,
            MEMBER,
            r#"{"model":"alpha"}"#
        )
        .await
        .0,
        403
    );
    let (s, snaps) = get(rig.front.addr, SNAPSHOTS, ADMIN).await;
    assert_eq!((s, snaps), (200, json!({"snapshots": []})));
    let (s, st) = get(rig.front.addr, &format!("{TUNE}?model=alpha"), ADMIN).await;
    assert_eq!(s, 200, "{st}");
    assert_eq!(st["hasPreTuneSnapshot"], json!(false), "{st}");

    // First tune runs and overwrites [alpha]
    let (s, _) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"alpha","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 202);
    let settled = settle_job(&rig.front, "alpha").await;
    assert_eq!(settled["job"]["status"], "passed", "{settled}");
    assert_eq!(settled["hasPreTuneSnapshot"], json!(true), "{settled}");
    assert!(settled["preTuneSnapshotSavedAt"].is_number(), "{settled}");

    let tuned_ini = cal::ini(rig.dir.path());
    assert!(tuned_ini.contains("spec-type = draft-mtp"), "{tuned_ini}");
    assert!(tuned_ini.contains("flash-attn = on"), "{tuned_ini}");
    assert!(!tuned_ini.contains("ctx-size = 4096"), "{tuned_ini}");

    // GET /snapshots lists alpha with its original pre-tune iniRevision
    let (s, snaps) = get(rig.front.addr, SNAPSHOTS, ADMIN).await;
    assert_eq!(s, 200, "{snaps}");
    assert_eq!(snaps["snapshots"].as_array().unwrap().len(), 1, "{snaps}");
    assert_eq!(snaps["snapshots"][0]["model"], "alpha");
    let first_saved_at = snaps["snapshots"][0]["savedAt"].as_u64().unwrap();

    // Run a SECOND tune on alpha: original pre-tune snapshot must NOT be clobbered!
    let (s, _) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"alpha","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 202);
    let settled2 = settle_job(&rig.front, "alpha").await;
    assert_eq!(settled2["job"]["status"], "passed", "{settled2}");
    let (s, snaps2) = get(rig.front.addr, SNAPSHOTS, ADMIN).await;
    assert_eq!(s, 200);
    assert_eq!(
        snaps2["snapshots"][0]["savedAt"].as_u64().unwrap(),
        first_saved_at,
        "second tune must preserve original pre-tune snapshot"
    );

    // Independently edit [beta] before restoring [alpha]
    let edited_beta = cal::ini(rig.dir.path()).replace("ctx-size = 8192", "ctx-size = 16384");
    std::fs::write(rig.dir.path().join("models.ini"), &edited_beta).unwrap();

    // Restore [alpha] via POST /api/models/autotune/restore
    let (s, body) = write(
        rig.front.addr,
        "POST",
        RESTORE,
        ADMIN,
        r#"{"model":"alpha"}"#,
    )
    .await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["restored"], json!(true), "{body}");
    assert_eq!(body["model"], "alpha", "{body}");
    assert_eq!(body["savedAt"], json!(first_saved_at), "{body}");

    // [alpha] is back byte-for-byte; [beta]'s independent edit is preserved!
    let expected_ini = original_ini.replace("ctx-size = 8192", "ctx-size = 16384");
    assert_eq!(cal::ini(rig.dir.path()), expected_ini);

    // Snapshot is consumed, hasPreTuneSnapshot is false, and /untuned offers alpha again
    let (s, snaps3) = get(rig.front.addr, SNAPSHOTS, ADMIN).await;
    assert_eq!((s, snaps3), (200, json!({"snapshots": []})));
    let (s, st3) = get(rig.front.addr, &format!("{TUNE}?model=alpha"), ADMIN).await;
    assert_eq!(s, 200);
    assert_eq!(st3["hasPreTuneSnapshot"], json!(false));
    let (s, untuned) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200);
    assert!(
        untuned["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m == "alpha"),
        "restored model should be untuned again: {untuned}"
    );
}

/// Planted-fault (5): Restore is refused with `409` while an active tune is running on that model,
/// `400` on path traversal / invalid model names, `404` on missing snapshot, and fails closed if
/// a snapshot file is replaced by a symlink.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pf5_restore_refuses_active_tune_409_traversal_400_missing_404_and_symlinks() {
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[alpha]\n\
model = /models/alpha.gguf\n\
ctx-size = 4096\n";

    // Slow planner so we can observe an active running tune
    let rig = rig_with(
        ini,
        None,
        &[("alpha.gguf", cal::gguf())],
        "sleep 30; cat '$PLAN'",
        &[],
        &[],
        None,
    )
    .await;

    // 1. Path traversal / invalid model names -> 400 Bad Request
    for bad in [
        "",
        "*",
        ".",
        "..",
        ".hidden",
        "../etc/passwd",
        "foo/bar",
        "foo\\bar",
        "a..b",
    ] {
        let (s, v) = write(
            rig.front.addr,
            "POST",
            RESTORE,
            ADMIN,
            &json!({"model": bad}).to_string(),
        )
        .await;
        assert_eq!(s, 400, "bad model {bad:?} -> {v}");
    }

    // 2. Missing snapshot for valid model name -> 404 Not Found
    let (s, v) = write(
        rig.front.addr,
        "POST",
        RESTORE,
        ADMIN,
        r#"{"model":"no-snapshot-here"}"#,
    )
    .await;
    assert_eq!(s, 404, "{v}");

    // 3. Start slow tune on alpha -> restore while active MUST return 409 Conflict
    let (s, _) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"alpha","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 202);

    let (s, v) = write(
        rig.front.addr,
        "POST",
        RESTORE,
        ADMIN,
        r#"{"model":"alpha"}"#,
    )
    .await;
    assert_eq!(s, 409, "active tune must refuse restore: {v}");

    // Cancel the slow tune cleanly
    let (s, _) = write(
        rig.front.addr,
        "POST",
        "/api/models/autotune/cancel",
        ADMIN,
        "{}",
    )
    .await;
    assert_eq!(s, 202);
    let _ = settle_job(&rig.front, "alpha").await;

    // 4. Planted symlink at snapshot path must fail closed (refused, never followed)
    let hash: String = Sha256::digest(rig.router_base.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    let snap_dir = rig.dir.path().join(format!("autotune-snapshots-{hash}"));
    std::fs::create_dir_all(&snap_dir).unwrap();
    let outside = rig.dir.path().join("outside-secret.json");
    std::fs::write(
        &outside,
        json!({
            "version": 1,
            "model": "alpha",
            "savedAt": 1,
            "iniRevision": "abc",
            "sectionLines": ["[alpha]", "model = /models/alpha.gguf", "ctx-size = 1234"]
        })
        .to_string(),
    )
    .unwrap();
    let file_hash: String = Sha256::digest(b"alpha")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::os::unix::fs::symlink(&outside, snap_dir.join(format!("{file_hash}.json"))).unwrap();

    let (s, v) = write(
        rig.front.addr,
        "POST",
        RESTORE,
        ADMIN,
        r#"{"model":"alpha"}"#,
    )
    .await;
    assert!(s >= 400, "symlinked snapshot must fail closed: {s} {v}");
    assert_eq!(cal::ini(rig.dir.path()), ini);
}

/// Planted-fault (6): Defense-in-depth — a model that is normal at enqueue time but becomes
/// hand-tuned while the planner is running MUST be refused before writing `models.ini`, leaving
/// the operator's hand-tuned settings intact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pf6_defense_in_depth_refuses_model_hand_tuned_between_enqueue_and_apply() {
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[race-chat]\n\
model = /models/race.gguf\n\
ctx-size = 4096\n";

    // The planner script creates a marker file when it starts, waits for a second marker file
    // (created by this test after injecting hand-tuned settings into models.ini), then outputs
    // the plan!
    let rig = rig_with(
        ini,
        None,
        &[("race.gguf", cal::gguf())],
        "DIR=\"$(dirname \"$0\")\"\ntouch \"$DIR/planner-started\"\nwhile [ ! -f \"$DIR/release-planner\" ]; do sleep 0.05; done\ncat '$PLAN'",
        &[],
        &[],
        None,
    )
    .await;

    // 1. /untuned confirms skipsHandTuned=true and race-chat is initially tunable
    let (s, u) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{u}");
    assert_eq!(u["skipsHandTuned"], json!(true), "{u}");
    assert_eq!(u["models"], json!(["race-chat"]), "{u}");

    // 2. Start tune while race-chat is still normal
    let (s, _) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"race-chat","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 202);

    // Wait until the planner process is actually running
    let started_flag = rig.dir.path().join("planner-started");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started_flag.exists() {
        assert!(Instant::now() < deadline, "planner never started");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // 3. Operator hand-tunes [race-chat] in models.ini MID-TUNE (between enqueue and apply)
    let hand_edited = format!("{ini}env.GGML_SYCL_DENSE_ESIMD_MAX_COLS = 0\n");
    std::fs::write(rig.dir.path().join("models.ini"), &hand_edited).unwrap();
    std::fs::write(rig.dir.path().join("release-planner"), "go").unwrap();

    // 4. Job MUST fail with "Set up by hand" and NEVER overwrite models.ini!
    let settled = settle_job(&rig.front, "race-chat").await;
    assert_eq!(settled["job"]["status"], "failed", "{settled}");
    assert_eq!(settled["job"]["error"], "Set up by hand", "{settled}");
    assert_eq!(
        cal::ini(rig.dir.path()),
        hand_edited,
        "defense-in-depth must leave hand-edited models.ini untouched"
    );
}

/// Regression (C1): Guards MUST fail closed (never emit `skipsHandTuned: true`, never start a
/// tune) when `models.ini` is unreadable/missing, contains duplicate sections, `models.roles.json`
/// is corrupt, or a regular local GGUF file fails header parsing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_c1_fail_closed_on_unreadable_ini_duplicate_sections_corrupt_roles_and_corrupt_gguf() {
    let base_ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[alpha]\n\
model = /models/alpha.gguf\n\
ctx-size = 4096\n";

    let rig = rig_with(
        base_ini,
        None,
        &[("alpha.gguf", cal::gguf())],
        "cat '$PLAN'",
        &["alpha"],
        &[],
        None,
    )
    .await;

    // 1. Corrupt `models.roles.json` -> /untuned fails closed (no skipsHandTuned:true) and start refuses
    std::fs::write(rig.dir.path().join("models.roles.json"), "{corrupt json").unwrap();
    let (s, u) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert!(
        s >= 500,
        "corrupt roles must fail closed on /untuned: {s} {u}"
    );
    assert_ne!(u["skipsHandTuned"], json!(true), "{u}");
    let (s, v) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"alpha","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 503, "corrupt roles must fail closed on start: {v}");
    std::fs::remove_file(rig.dir.path().join("models.roles.json")).unwrap();

    // 2. Duplicate sections in `models.ini` -> fail closed (409 on start, non-200 on /untuned)
    let dup_ini = format!("{base_ini}\n[alpha]\nautotune = off\n");
    std::fs::write(rig.dir.path().join("models.ini"), &dup_ini).unwrap();
    let (s, u) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert!(
        s >= 400,
        "duplicate section must fail closed on /untuned: {s} {u}"
    );
    assert_ne!(u["skipsHandTuned"], json!(true), "{u}");
    let (s, v) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"alpha","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 409, "duplicate section must refuse start: {v}");
    std::fs::write(rig.dir.path().join("models.ini"), base_ini).unwrap();

    // 3. Corrupt regular GGUF file -> fail closed (never skipsHandTuned:true, never start)
    std::fs::write(
        rig.dir.path().join("models").join("alpha.gguf"),
        b"NOT_A_GGUF_HEADER",
    )
    .unwrap();
    let (s, u) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert!(
        s >= 500,
        "corrupt GGUF must fail closed on /untuned: {s} {u}"
    );
    assert_ne!(u["skipsHandTuned"], json!(true), "{u}");
    let (s, v) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"alpha","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 503, "corrupt GGUF must fail closed on start: {v}");
    std::fs::write(
        rig.dir.path().join("models").join("alpha.gguf"),
        cal::gguf(),
    )
    .unwrap();

    // 4. Unreadable/missing `models.ini` -> fail closed (never skipsHandTuned:true)
    std::fs::remove_file(rig.dir.path().join("models.ini")).unwrap();
    let (s, u) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert!(
        s >= 500,
        "missing models.ini must fail closed on /untuned: {s} {u}"
    );
    assert_ne!(u["skipsHandTuned"], json!(true), "{u}");
}

/// Regression (C2): Router-path-only draft helper (no `model =` in `models.ini`), quoted values,
/// `LLAMA_ARG_SPEC_TYPE`, `alias`, same-GGUF sibling section, global `[*]` hand-tuned keys, and
/// trial-runner Long-mode `[M-long]` protection are ALL enforced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_c2_router_path_only_global_star_quotes_alias_sibling_and_long_mode() {
    // Part A: Router serves `no-ini-key` with `--model /models/dflash-only.gguf` (no `model =`
    // line in `models.ini`!), plus quoted/alias/sibling sections.
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[quoted-off]\n\
model = /models/q1.gguf\n\
autotune = \"off\" # comment\n\
\n\
[llama-spec]\n\
model = /models/q2.gguf\n\
LLAMA_ARG_SPEC_TYPE = \"draft-dflash2\"\n\
\n\
[aliased-sec]\n\
model = /models/q3.gguf\n\
alias = router-alias\n\
autotune = off\n\
\n\
[sib-hand]\n\
model = /models/shared.gguf\n\
env.GGML_PIN = 1\n\
\n\
[sib-peer]\n\
model = /models/shared.gguf\n\
\n\
[normal]\n\
model = /models/normal.gguf\n\
ctx-size = 4096\n";

    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    for f in [
        "q1.gguf",
        "q2.gguf",
        "q3.gguf",
        "shared.gguf",
        "normal.gguf",
    ] {
        std::fs::write(models.join(f), cal::gguf()).unwrap();
    }
    std::fs::write(
        models.join("dflash-only.gguf"),
        synthetic_gguf_with_arch("dflash"),
    )
    .unwrap();
    let ini_path = dir.path().join("models.ini");
    std::fs::write(&ini_path, ini).unwrap();

    // Custom router serving all INI sections PLUS `no-ini-key` (only via router `--model`)
    // and `router-alias` (served under the section's `alias =`).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let raddr = listener.local_addr().unwrap();
    let router_base = format!("http://{raddr}");
    let app = axum::Router::new().fallback(move |req: Request<Body>| async move {
        let (parts, _) = req.into_parts();
        let respond = |code: u16, v: Value| {
            Response::builder()
                .status(code)
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))
                .unwrap()
        };
        match (parts.method.as_str(), parts.uri.path()) {
            ("POST", "/gate/v1/maintenance") => respond(
                201,
                json!({"hold": "0123456789abcdef0123456789abcdef", "idle_ttl_ms": 60000}),
            ),
            ("DELETE", _) => Response::builder().status(204).body(Body::empty()).unwrap(),
            (_, p) if p.starts_with("/gate/") => respond(200, json!({})),
            ("POST", "/models/unload") => respond(200, json!({"success": true})),
            ("GET", "/models") => respond(
                200,
                json!({
                    "data": [
                        {"id": "no-ini-key", "status": {"value": "unloaded", "args": ["--model", "/models/dflash-only.gguf"]}},
                        {"id": "quoted-off", "status": {"value": "unloaded", "args": ["--model", "/models/q1.gguf"]}},
                        {"id": "llama-spec", "status": {"value": "unloaded", "args": ["--model", "/models/q2.gguf"]}},
                        {"id": "router-alias", "status": {"value": "unloaded", "args": ["--model", "/models/q3.gguf"]}},
                        {"id": "sib-peer", "status": {"value": "unloaded", "args": ["--model", "/models/shared.gguf"]}},
                        {"id": "normal", "status": {"value": "unloaded", "args": ["--model", "/models/normal.gguf"]}}
                    ]
                }),
            ),
            _ => respond(404, json!({})),
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await });

    let core_up = upstream().await;
    core_up.set(core_ok);
    let loader_up = upstream().await;
    loader_up.set(|r: &Seen| match r.path.as_str() {
        "/api/v1/setups" => reply(
            "200 OK",
            &json!({"items": [{"section": "no-ini-key", "repo": "qa/r", "file": "d.gguf", "mode": "single-gpu"}]}).to_string(),
        ),
        p if p.ends_with("/card") => reply(
            "200 OK",
            &json!({"revision": "0123456789abcdef0123456789abcdef01234567", "files": {"generation_config.json": r#"{"temperature": 0.5}"#}}).to_string(),
        ),
        _ => reply("404 Not Found", "{}"),
    });

    let bin = write_planner(dir.path(), "cat '$PLAN'");
    std::fs::write(dir.path().join("hw.json"), "{}").unwrap();
    std::fs::write(dir.path().join("rules.json"), "{}").unwrap();
    let front = front_env(
        dir.path(),
        true,
        &[
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL", router_base),
            ("LLAMACPP_PRESET_PATH", ini_path.display().to_string()),
            ("LLAMACPP_MODELS_PATH", models.display().to_string()),
            ("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin".into()),
            ("NOEVIA_RUST_AUTOENGINE_PLAN", bin.display().to_string()),
            (
                "NOEVIA_RUST_AUTOENGINE_HW",
                dir.path().join("hw.json").display().to_string(),
            ),
            (
                "NOEVIA_RUST_AUTOENGINE_RULES",
                dir.path().join("rules.json").display().to_string(),
            ),
            (
                "NOEVIA_RUST_AUTOENGINE_CARDS_DIR",
                dir.path().join("cards").display().to_string(),
            ),
            ("NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX", "/models".into()),
            ("NOEVIA_LEGACY_UPSTREAM", core_up.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
            ("MODEL_LOADER_URL", loader_up.base()),
            ("MODEL_LOADER_TOKEN", "qa-loader-token".into()),
        ],
    )
    .await;

    // 1. /untuned catches router-path-only dflash helper + quoted/alias/sibling models!
    let (s, u) = get(front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{u}");
    assert_eq!(u["skipsHandTuned"], json!(true), "{u}");
    assert_eq!(u["models"], json!(["normal"]), "{u}");
    let skipped = u["skipped"].as_array().unwrap();
    assert!(
        skipped
            .iter()
            .any(|e| e["model"] == "no-ini-key" && e["reason"] == "Draft helper model"),
        "{u}"
    );
    for m in ["quoted-off", "llama-spec", "router-alias", "sib-peer"] {
        assert!(
            skipped
                .iter()
                .any(|e| e["model"] == m && e["reason"] == "Set up by hand"),
            "missing {m}: {u}"
        );
    }

    // 2. Queue start refuses router-path-only draft helper BEFORE fetching/storing card files!
    let (s, v) = write(
        front.addr,
        "POST",
        &format!("{QUEUE}/no-ini-key/start"),
        ADMIN,
        r#"{"confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": "Draft helper model"})));
    assert!(
        !dir.path().join("cards").join("no-ini-key").exists(),
        "queue start must not store cards for router-path-only draft helper"
    );

    // 3. Global `[*]` hand-tuned key protects `normal` too!
    let global_hand = ini.replace(
        "n-gpu-layers = 99",
        "n-gpu-layers = 99\nenv.GGML_GLOBAL = 1",
    );
    std::fs::write(&ini_path, &global_hand).unwrap();
    let (s, v) = write(
        front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"normal","confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": "Set up by hand"})));

    // Part B: Trial runner Long-mode refuses immediately when `[alpha-long]` has `autotune = off`.
    let long_ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[alpha]\n\
model = /models/alpha.gguf\n\
ctx-size = 4096\n\
\n\
[alpha-long]\n\
model = /models/alpha.gguf\n\
autotune = off\n";
    let trial = rig_with(
        long_ini,
        None,
        &[("alpha.gguf", cal::gguf())],
        "cat '$PLAN'",
        &[],
        &[("AUTOTUNE_RUNNER_IMPL", "rust".into())],
        None,
    )
    .await;
    let (s, v) = write(
        trial.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"alpha","mode":"long","confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": "Set up by hand"})));
}

/// Regression (H1): When Auto-Tune creates a brand-new `[brand-new]` section that did not exist
/// in `models.ini`, an `existed: false` snapshot is saved and `POST /api/models/autotune/restore`
/// cleanly removes the auto-created section, restoring `models.ini` byte-for-byte.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_h1_newly_created_section_is_snapshotted_and_cleanly_removed_on_restore() {
    let original_ini =
        "[*]\nn-gpu-layers = 99\n\n[existing]\nmodel = /models/existing.gguf\nctx-size = 4096\n";
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("existing.gguf"), cal::gguf()).unwrap();
    std::fs::write(models.join("brand-new.gguf"), cal::gguf()).unwrap();
    let ini_path = dir.path().join("models.ini");
    std::fs::write(&ini_path, original_ini).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let raddr = listener.local_addr().unwrap();
    let router_base = format!("http://{raddr}");
    let app = axum::Router::new().fallback(move |req: Request<Body>| async move {
        let (parts, _) = req.into_parts();
        let respond = |code: u16, v: Value| {
            Response::builder()
                .status(code)
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))
                .unwrap()
        };
        match (parts.method.as_str(), parts.uri.path()) {
            ("POST", "/gate/v1/maintenance") => respond(
                201,
                json!({"hold": "0123456789abcdef0123456789abcdef", "idle_ttl_ms": 60000}),
            ),
            ("DELETE", _) => Response::builder().status(204).body(Body::empty()).unwrap(),
            (_, p) if p.starts_with("/gate/") => respond(200, json!({})),
            ("POST", "/models/unload") => respond(200, json!({"success": true})),
            ("GET", "/models") => respond(
                200,
                json!({
                    "data": [
                        {"id": "existing", "status": {"value": "unloaded", "args": ["--model", "/models/existing.gguf"]}},
                        {"id": "brand-new", "status": {"value": "unloaded", "args": ["--model", "/models/brand-new.gguf"]}}
                    ]
                }),
            ),
            _ => respond(404, json!({})),
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await });

    let core_up = upstream().await;
    core_up.set(core_ok);
    let bin = write_planner(dir.path(), "cat '$PLAN'");
    std::fs::write(dir.path().join("hw.json"), "{}").unwrap();
    std::fs::write(dir.path().join("rules.json"), "{}").unwrap();
    let front = front_env(
        dir.path(),
        true,
        &[
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL", router_base),
            ("LLAMACPP_PRESET_PATH", ini_path.display().to_string()),
            ("LLAMACPP_MODELS_PATH", models.display().to_string()),
            ("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin".into()),
            ("NOEVIA_RUST_AUTOENGINE_PLAN", bin.display().to_string()),
            (
                "NOEVIA_RUST_AUTOENGINE_HW",
                dir.path().join("hw.json").display().to_string(),
            ),
            (
                "NOEVIA_RUST_AUTOENGINE_RULES",
                dir.path().join("rules.json").display().to_string(),
            ),
            ("NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX", "/models".into()),
            ("NOEVIA_LEGACY_UPSTREAM", core_up.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ],
    )
    .await;

    let (s, _) = write(
        front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"brand-new","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 202);
    let settled = settle_job(&front, "brand-new").await;
    assert_eq!(settled["job"]["status"], "passed", "{settled}");
    assert_eq!(settled["hasPreTuneSnapshot"], json!(true), "{settled}");
    assert!(cal::ini(dir.path()).contains("[brand-new]"));

    let (s, body) = write(
        front.addr,
        "POST",
        RESTORE,
        ADMIN,
        r#"{"model":"brand-new"}"#,
    )
    .await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["restored"], json!(true));
    assert_eq!(
        cal::ini(dir.path()),
        original_ini,
        "restoring a newly-created section must remove it cleanly"
    );
}

/// Regression (H2, M2): Restore refuses (`409`) when a non-pinned model fails to unload (never
/// modifies `models.ini`), clears trial-runner (`AUTOTUNE_RUNNER_IMPL=rust`) history on restore,
/// and re-invalidates `auto_roles_routes` after committing the restore.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_h2_m2_restore_verifies_unload_clears_trial_history_and_reinvalidates_reads() {
    let original_ini =
        "[*]\nn-gpu-layers = 99\n\n[alpha]\nmodel = /models/alpha.gguf\nctx-size = 4096\n";
    let tuned_ini =
        "[*]\nn-gpu-layers = 99\n\n[alpha]\nmodel = /models/alpha.gguf\nctx-size = 32768\n";
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("alpha.gguf"), cal::gguf()).unwrap();
    let ini_path = dir.path().join("models.ini");
    std::fs::write(&ini_path, tuned_ini).unwrap();

    // Router with controllable unload failure (`stuck = true` keeps `alpha` loaded).
    let stuck = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let stuck_srv = std::sync::Arc::clone(&stuck);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let raddr = listener.local_addr().unwrap();
    let router_base = format!("http://{raddr}");
    let app = axum::Router::new().fallback(move |req: Request<Body>| {
        let stuck = std::sync::Arc::clone(&stuck_srv);
        async move {
            let (parts, _) = req.into_parts();
            let respond = |code: u16, v: Value| {
                Response::builder()
                    .status(code)
                    .header("content-type", "application/json")
                    .body(Body::from(v.to_string()))
                    .unwrap()
            };
            match (parts.method.as_str(), parts.uri.path()) {
                ("POST", "/gate/v1/maintenance") => respond(
                    201,
                    json!({"hold": "0123456789abcdef0123456789abcdef", "idle_ttl_ms": 60000}),
                ),
                ("DELETE", _) => Response::builder().status(204).body(Body::empty()).unwrap(),
                (_, p) if p.starts_with("/gate/") => respond(200, json!({})),
                ("POST", "/models/unload") => {
                    if stuck.load(std::sync::atomic::Ordering::Acquire) {
                        respond(500, json!({"error": "unload failed"}))
                    } else {
                        respond(200, json!({"success": true}))
                    }
                }
                ("GET", "/models") => {
                    let st = if stuck.load(std::sync::atomic::Ordering::Acquire) {
                        "loaded"
                    } else {
                        "unloaded"
                    };
                    respond(
                        200,
                        json!({"data": [{"id": "alpha", "status": {"value": st, "args": ["--model", "/models/alpha.gguf"]}}]}),
                    )
                }
                _ => respond(404, json!({})),
            }
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await });

    // Seed trial runner history + pre-tune snapshot for `alpha`.
    let hash: String = Sha256::digest(router_base.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.path().join(format!("native-autotune-{hash}.json")),
        json!({
            "job": null,
            "history": { "alpha": [{"at": 1, "context": 32768}] },
            "settings": {}
        })
        .to_string(),
    )
    .unwrap();
    let snap_dir = dir.path().join(format!("autotune-snapshots-{hash}"));
    std::fs::create_dir_all(&snap_dir).unwrap();
    let file_hash: String = Sha256::digest(b"alpha")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        snap_dir.join(format!("{file_hash}.json")),
        json!({
            "version": 1,
            "model": "alpha",
            "savedAt": 100,
            "iniRevision": "origrev",
            "existed": true,
            "sectionLines": ["[alpha]", "model = /models/alpha.gguf", "ctx-size = 4096"]
        })
        .to_string(),
    )
    .unwrap();

    let core_up = upstream().await;
    core_up.set(core_ok);
    let front = front_env(
        dir.path(),
        true,
        &[
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL", router_base),
            ("LLAMACPP_PRESET_PATH", ini_path.display().to_string()),
            ("LLAMACPP_MODELS_PATH", models.display().to_string()),
            ("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin".into()),
            ("AUTOTUNE_RUNNER_IMPL", "rust".into()),
            ("NOEVIA_LEGACY_UPSTREAM", core_up.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ],
    )
    .await;

    // 1. Unload failure -> restore refuses with 409 and leaves models.ini untouched!
    let (s, v) = write(front.addr, "POST", RESTORE, ADMIN, r#"{"model":"alpha"}"#).await;
    assert_eq!(s, 409, "failed unload must refuse restore: {v}");
    assert_eq!(cal::ini(dir.path()), tuned_ini);

    // 2. Allow unload -> restore succeeds, clears trial runner history, and re-invalidates reads!
    stuck.store(false, std::sync::atomic::Ordering::Release);
    let inv_before = core_up.count("/internal/auto-roles/invalidate");
    let (s, v) = write(front.addr, "POST", RESTORE, ADMIN, r#"{"model":"alpha"}"#).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(cal::ini(dir.path()), original_ini);
    assert!(
        core_up.count("/internal/auto-roles/invalidate") >= inv_before + 2,
        "auto_roles_routes must be invalidated both before and after restore commit"
    );
    let (s, st) = get(front.addr, &format!("{TUNE}?model=alpha"), ADMIN).await;
    assert_eq!(s, 200, "{st}");
    assert_eq!(
        st["history"],
        json!([]),
        "trial history must be cleared on restore"
    );
    assert_eq!(st["hasPreTuneSnapshot"], json!(false), "{st}");
}

/// Regression (H3, M4, L1):
/// - H3: symlinked snapshot directory fails closed and never unlinks outside files; `linkat`
///   no-clobber preserves original snapshot.
/// - M4: custom `NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX` is honored during under-hold apply re-check.
/// - L1: corrupt/symlinked snapshot surfaces `preTuneSnapshotError: true` in `GET /api/models/autotune?model=`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_h3_m4_l1_symlink_dir_custom_prefix_under_hold_and_corrupt_snapshot_signal() {
    let ini = "[*]\nn-gpu-layers = 99\n\n[custom-chat]\nmodel = /custom-mount/custom.gguf\nctx-size = 4096\n";
    let rig = rig_with(
        ini,
        None,
        &[("custom.gguf", cal::gguf())],
        "DIR=\"$(dirname \"$0\")\"\ntouch \"$DIR/p-started\"\nwhile [ ! -f \"$DIR/p-go\" ]; do sleep 0.05; done\ncat '$PLAN'",
        &[],
        &[("NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX", "/custom-mount".into())],
        None,
    )
    .await;

    // M4: Swap the GGUF under `/custom-mount` to a `dflash` drafter MID-PLAN -> under-hold guard
    // using custom `models_prefix` must catch it and fail with "Draft helper model"!
    let (s, _) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"custom-chat","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 202);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rig.dir.path().join("p-started").exists() {
        assert!(Instant::now() < deadline, "planner did not start");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    std::fs::write(
        rig.dir.path().join("models").join("custom.gguf"),
        synthetic_gguf_with_arch("dflash"),
    )
    .unwrap();
    std::fs::write(rig.dir.path().join("p-go"), "go").unwrap();
    let settled = settle_job(&rig.front, "custom-chat").await;
    assert_eq!(settled["job"]["status"], "failed", "{settled}");
    assert_eq!(settled["job"]["error"], "Draft helper model", "{settled}");
    assert_eq!(cal::ini(rig.dir.path()), ini);

    // H3 + L1: Replace snapshot directory with a symlink pointing outside -> GET status surfaces
    // `preTuneSnapshotError: true` and POST /restore refuses without touching the target directory.
    let hash: String = Sha256::digest(rig.router_base.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    let outside_dir = rig.dir.path().join("outside-target");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let file_hash: String = Sha256::digest(b"custom-chat")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let victim = outside_dir.join(format!("{file_hash}.json"));
    std::fs::write(&victim, "{}").unwrap();
    std::os::unix::fs::symlink(
        &outside_dir,
        rig.dir.path().join(format!("autotune-snapshots-{hash}")),
    )
    .unwrap();

    let (s, st) = get(rig.front.addr, &format!("{TUNE}?model=custom-chat"), ADMIN).await;
    assert_eq!(s, 200, "{st}");
    assert_eq!(st["hasPreTuneSnapshot"], json!(false), "{st}");
    assert_eq!(st["preTuneSnapshotError"], json!(true), "{st}");

    let (s, _) = write(
        rig.front.addr,
        "POST",
        RESTORE,
        ADMIN,
        r#"{"model":"custom-chat"}"#,
    )
    .await;
    assert_eq!(s, 500);
    assert!(
        victim.exists(),
        "symlinked snapshot dir must never be unlinked"
    );
}

/// Builds a synthetic GGUF v3 header file with optional `split.no` (UINT16) placed AFTER
/// `tokenizer.ggml.model` to verify `inspect_header` does not stop before trailing `split.*` keys.
fn synthetic_gguf_with_split_no(split_no: u16) -> Vec<u8> {
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes()); // tensor_count = 0
    out.extend(8u64.to_le_bytes()); // kv_count = 8
    let push_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend((s.len() as u64).to_le_bytes());
        buf.extend(s.as_bytes());
    };
    let push_kv_str = |buf: &mut Vec<u8>, k: &str, v: &str| {
        push_str(buf, k);
        buf.extend(8u32.to_le_bytes());
        push_str(buf, v);
    };
    let push_kv_u32 = |buf: &mut Vec<u8>, k: &str, v: u32| {
        push_str(buf, k);
        buf.extend(4u32.to_le_bytes());
        buf.extend(v.to_le_bytes());
    };
    push_kv_str(&mut out, "general.architecture", "llama");
    push_kv_u32(&mut out, "llama.context_length", 32768);
    push_kv_u32(&mut out, "llama.embedding_length", 4096);
    push_kv_u32(&mut out, "llama.block_count", 16);
    push_kv_u32(&mut out, "llama.attention.head_count", 16);
    push_kv_u32(&mut out, "llama.attention.head_count_kv", 4);
    push_kv_str(&mut out, "tokenizer.ggml.model", "gpt2");
    push_str(&mut out, "split.no");
    out.extend(2u32.to_le_bytes()); // GGUF_TYPE_UINT16
    out.extend(split_no.to_le_bytes());
    out
}

/// Regression (Non-first shard filename): An orphan section with NO hand-tuned keys pointing to
/// `...-00002-of-00002.gguf` (or `-00003-OF-00008.gguf`) is skipped in `/untuned` with
/// `"Not the first shard of a split model"` and refused `409` on start, queue start, resume,
/// and defense-in-depth apply — while shard 1 (`-00001-of-00002.gguf`) and single-file models
/// (e.g. `MiniCPM5`) remain tunable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_non_first_shard_filename_skipped_and_refused_409_everywhere() {
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[Qwen4-35B-A3B-Unbound-Q4_K_M]\n\
model = /models/Qwen4-35B-A3B-Unbound-Q4_K_M-00002-of-00002.gguf\n\
\n\
[orphan-upper]\n\
model = /models/BigModel-00003-OF-00008.gguf\n\
\n\
[valid-shard-1]\n\
model = /models/SplitChat-00001-of-00002.gguf\n\
\n\
[MiniCPM5]\n\
model = /models/MiniCPM5-Q4_K_M.gguf\n";

    let rig = rig_with(
        ini,
        None,
        &[
            (
                "Qwen4-35B-A3B-Unbound-Q4_K_M-00002-of-00002.gguf",
                cal::gguf(),
            ),
            ("BigModel-00003-OF-00008.gguf", cal::gguf()),
            (
                "SplitChat-00001-of-00002.gguf",
                synthetic_gguf_with_split_no(0),
            ),
            (
                "SplitChat-00002-of-00002.gguf",
                synthetic_gguf_with_split_no(1),
            ),
            ("MiniCPM5-Q4_K_M.gguf", cal::gguf()),
        ],
        "cat '$PLAN'",
        &[
            "Qwen4-35B-A3B-Unbound-Q4_K_M",
            "orphan-upper",
            "valid-shard-1",
            "MiniCPM5",
        ],
        &[],
        None,
    )
    .await;

    let reason = "Not the first shard of a split model";
    // 1. /untuned skips both non-first shards; shard 1 and MiniCPM5 stay tunable!
    let (s, u) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{u}");
    assert_eq!(u["skipsHandTuned"], json!(true), "{u}");
    assert_eq!(u["models"], json!(["valid-shard-1", "MiniCPM5"]), "{u}");
    let skipped = u["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 2, "{u}");
    for m in ["Qwen4-35B-A3B-Unbound-Q4_K_M", "orphan-upper"] {
        assert!(
            skipped
                .iter()
                .any(|e| e["model"] == m && e["reason"] == reason),
            "missing {m}: {u}"
        );
        // 2. Single start refuses 409
        let (st, body) = write(
            rig.front.addr,
            "POST",
            TUNE,
            ADMIN,
            &json!({"model": m, "confirmPause": true}).to_string(),
        )
        .await;
        assert_eq!((st, body), (409, json!({"error": reason})), "start {m}");
        // 3. Queue start refuses 409
        let (st, body) = write(
            rig.front.addr,
            "POST",
            &format!("{QUEUE}/{m}/start"),
            ADMIN,
            r#"{"confirmPause":true}"#,
        )
        .await;
        assert_eq!((st, body), (409, json!({"error": reason})), "queue {m}");
    }

    // 4. Trial runner resume refuses non-first shard with 409
    let rev: String = Sha256::digest(ini.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let interrupted = json!({
        "job": {
            "id": "job-shard",
            "model": "Qwen4-35B-A3B-Unbound-Q4_K_M",
            "bulk": false,
            "mode": "fast",
            "status": "interrupted",
            "_revision": rev,
            "models": [{
                "model": "Qwen4-35B-A3B-Unbound-Q4_K_M",
                "base": null,
                "mode": "fast",
                "status": "interrupted",
                "kv": ["bf16"],
                "phases": [{ "id": "kv", "label": "KV", "status": "interrupted", "restored": true, "steps": [] }]
            }]
        },
        "history": {},
        "settings": {}
    })
    .to_string();
    let trial = rig_with(
        ini,
        None,
        &[
            (
                "Qwen4-35B-A3B-Unbound-Q4_K_M-00002-of-00002.gguf",
                cal::gguf(),
            ),
            ("BigModel-00003-OF-00008.gguf", cal::gguf()),
            (
                "SplitChat-00001-of-00002.gguf",
                synthetic_gguf_with_split_no(0),
            ),
            ("MiniCPM5-Q4_K_M.gguf", cal::gguf()),
        ],
        "cat '$PLAN'",
        &[],
        &[("AUTOTUNE_RUNNER_IMPL", "rust".into())],
        Some(&interrupted),
    )
    .await;
    let (s, v) = write(
        trial.front.addr,
        "POST",
        RESUME,
        ADMIN,
        r#"{"confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": reason})));
}

/// Regression (Non-first shard GGUF `split.no > 0`): A file with NO shard suffix in its filename
/// whose GGUF metadata carries `split.no = 1` (after `tokenizer.*`) is skipped and refused `409`,
/// while a `-00001-of-00002.gguf` file with `split.no = 0` remains tunable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_non_first_shard_gguf_split_no_skipped_and_shard_1_stays_tunable() {
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[renamed-shard]\n\
model = /models/plain-renamed-model.gguf\n\
\n\
[shard-one]\n\
model = /models/GoodSplit-00001-of-00002.gguf\n";

    let rig = rig_with(
        ini,
        None,
        &[
            ("plain-renamed-model.gguf", synthetic_gguf_with_split_no(1)),
            (
                "GoodSplit-00001-of-00002.gguf",
                synthetic_gguf_with_split_no(0),
            ),
            (
                "GoodSplit-00002-of-00002.gguf",
                synthetic_gguf_with_split_no(1),
            ),
        ],
        "cat '$PLAN'",
        &["renamed-shard", "shard-one"],
        &[],
        None,
    )
    .await;

    let reason = "Not the first shard of a split model";
    let (s, u) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{u}");
    assert_eq!(u["skipsHandTuned"], json!(true), "{u}");
    assert_eq!(u["models"], json!(["shard-one"]), "{u}");
    assert_eq!(
        u["skipped"],
        json!([{"model": "renamed-shard", "reason": reason}]),
        "{u}"
    );

    let (s, v) = write(
        rig.front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"renamed-shard","confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": reason})));

    let (s, v) = write(
        rig.front.addr,
        "POST",
        &format!("{QUEUE}/renamed-shard/start"),
        ADMIN,
        r#"{"confirmPause":true}"#,
    )
    .await;
    assert_eq!((s, v), (409, json!({"error": reason})));
}

/// Regression (0-byte `models.ini` snapshot): Both autoengine (`preset.rs`) and trial runner
/// (`autotune_deps.rs::FrontDeps::apply_unlocked`) MUST still save an `existed: false` pre-tune
/// snapshot when `models.ini` starts at 0 bytes, and `POST /api/models/autotune/restore` cleanly
/// restores `models.ini` back to 0 bytes (`""`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_zero_byte_models_ini_saves_snapshot_and_restores_to_empty() {
    // Part A: Autoengine (`preset.rs`) on a 0-byte `models.ini`.
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("fresh.gguf"), cal::gguf()).unwrap();
    let ini_path = dir.path().join("models.ini");
    std::fs::write(&ini_path, "").unwrap();
    assert_eq!(std::fs::metadata(&ini_path).unwrap().len(), 0);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let raddr = listener.local_addr().unwrap();
    let router_base = format!("http://{raddr}");
    let app = axum::Router::new().fallback(move |req: Request<Body>| async move {
        let (parts, _) = req.into_parts();
        let respond = |code: u16, v: Value| {
            Response::builder()
                .status(code)
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))
                .unwrap()
        };
        match (parts.method.as_str(), parts.uri.path()) {
            ("POST", "/gate/v1/maintenance") => respond(
                201,
                json!({"hold": "0123456789abcdef0123456789abcdef", "idle_ttl_ms": 60000}),
            ),
            ("DELETE", _) => Response::builder().status(204).body(Body::empty()).unwrap(),
            (_, p) if p.starts_with("/gate/") => respond(200, json!({})),
            ("POST", "/models/unload") => respond(200, json!({"success": true})),
            ("GET", "/models") => respond(
                200,
                json!({"data": [{"id": "fresh-chat", "status": {"value": "unloaded", "args": ["--model", "/models/fresh.gguf"]}}]}),
            ),
            _ => respond(404, json!({})),
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await });

    let core_up = upstream().await;
    core_up.set(core_ok);
    let bin = write_planner(dir.path(), "cat '$PLAN'");
    std::fs::write(dir.path().join("hw.json"), "{}").unwrap();
    std::fs::write(dir.path().join("rules.json"), "{}").unwrap();
    let front = front_env(
        dir.path(),
        true,
        &[
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL", router_base.clone()),
            ("LLAMACPP_PRESET_PATH", ini_path.display().to_string()),
            ("LLAMACPP_MODELS_PATH", models.display().to_string()),
            ("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin".into()),
            ("NOEVIA_RUST_AUTOENGINE_PLAN", bin.display().to_string()),
            (
                "NOEVIA_RUST_AUTOENGINE_HW",
                dir.path().join("hw.json").display().to_string(),
            ),
            (
                "NOEVIA_RUST_AUTOENGINE_RULES",
                dir.path().join("rules.json").display().to_string(),
            ),
            ("NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX", "/models".into()),
            ("NOEVIA_LEGACY_UPSTREAM", core_up.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ],
    )
    .await;

    let (s, _) = write(
        front.addr,
        "POST",
        TUNE,
        ADMIN,
        r#"{"model":"fresh-chat","confirmPause":true}"#,
    )
    .await;
    assert_eq!(s, 202);
    let settled = settle_job(&front, "fresh-chat").await;
    assert_eq!(settled["job"]["status"], "passed", "{settled}");
    assert_eq!(settled["hasPreTuneSnapshot"], json!(true), "{settled}");
    assert!(cal::ini(dir.path()).contains("[fresh-chat]"));

    let (s, body) = write(
        front.addr,
        "POST",
        RESTORE,
        ADMIN,
        r#"{"model":"fresh-chat"}"#,
    )
    .await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(
        cal::ini(dir.path()),
        "",
        "restore must return 0-byte models.ini"
    );

    // Part B: Trial runner (`autotune_deps.rs::FrontDeps::apply_unlocked`) on a 0-byte `models.ini`.
    let dir2 = tempfile::tempdir().unwrap();
    seed(dir2.path());
    let models2 = dir2.path().join("models");
    std::fs::create_dir_all(&models2).unwrap();
    std::fs::write(models2.join("fresh.gguf"), cal::gguf()).unwrap();
    let ini2 = dir2.path().join("models.ini");
    std::fs::write(&ini2, "").unwrap();

    let front2 = front_env(
        dir2.path(),
        true,
        &[
            ("MODEL_MANAGER_KIND", "llamacpp".into()),
            ("MODEL_MANAGER_BASE_URL", router_base),
            ("LLAMACPP_PRESET_PATH", ini2.display().to_string()),
            ("LLAMACPP_MODELS_PATH", models2.display().to_string()),
            ("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin".into()),
            ("AUTOTUNE_RUNNER_IMPL", "rust".into()),
            ("NOEVIA_LEGACY_UPSTREAM", core_up.base()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ],
    )
    .await;

    use autotune_runner::{Deps as _, Release as _};
    let native = front2.app.config.autotune.as_ref().unwrap();
    let deps = native.runner.deps();
    let hold = deps
        .hold_when_idle(
            "test 0-byte snapshot",
            5000,
            autotune_runner::Abort::default(),
        )
        .await
        .unwrap();
    let empty_rev: String = Sha256::digest(b"")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let apply_body = js_json::JValue::obj([
        ("model", js_json::JValue::from("fresh-chat")),
        ("baseRevision", js_json::JValue::from(empty_rev.as_str())),
        (
            "options",
            js_json::JValue::obj([("ctx-size", js_json::JValue::from("8192"))]),
        ),
    ]);
    let applied = deps
        .apply_unlocked(apply_body, js_json::JValue::Obj(Vec::new()))
        .await
        .unwrap();
    assert_eq!(
        applied.get("ok"),
        &js_json::JValue::Bool(true),
        "{applied:?}"
    );
    hold.release();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Pre-tune snapshot MUST exist with `existed == false` even though `models.ini` was 0 bytes!
    let snap = noevia_server::autotune_snapshots::read(&front2.app.config.maint, "fresh-chat")
        .unwrap()
        .expect("0-byte models.ini must still save an existed:false pre-tune snapshot");
    assert!(!snap.existed, "{snap:?}");
    assert!(snap.section_lines.is_empty(), "{snap:?}");
    assert!(cal::ini(dir2.path()).contains("[fresh-chat]"));

    let (s, body) = write(
        front2.addr,
        "POST",
        RESTORE,
        ADMIN,
        r#"{"model":"fresh-chat"}"#,
    )
    .await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(
        cal::ini(dir2.path()),
        "",
        "restore after trial runner 0-byte tune must remove newly created section"
    );
}

fn synthetic_non_chat_gguf(kvs: &[(&str, &str)], u32_kvs: &[(&str, u32)]) -> Vec<u8> {
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(((kvs.len() + u32_kvs.len()) as u64).to_le_bytes());
    let push_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend((s.len() as u64).to_le_bytes());
        buf.extend(s.as_bytes());
    };
    for (k, v) in kvs {
        push_str(&mut out, k);
        out.extend(8u32.to_le_bytes());
        push_str(&mut out, v);
    }
    for (k, v) in u32_kvs {
        push_str(&mut out, k);
        out.extend(4u32.to_le_bytes());
        out.extend(v.to_le_bytes());
    }
    out
}

/// Regression (Non-chat helpers): `controlvector` (matching live
/// `Qwen3.8-Flash-Next-experimental-speed-projection`), `adapter`/`lora`, and `clip` projector
/// GGUF files are skipped in `/untuned` with `"Not a chat model"` and refused `409` on start and
/// queue start, while regular chat models remain tunable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_non_chat_helpers_controlvector_lora_projector_skipped_and_refused_409() {
    let ini = "\
[*]\n\
n-gpu-layers = 99\n\
\n\
[Qwen3.8-Flash-Next-experimental-speed-projection]\n\
model = /models/Qwen3.8-Flash-Next-experimental-speed-projection.gguf\n\
cache-ram = 1024\n\
\n\
[custom-lora-helper]\n\
model = /models/custom-lora-helper.gguf\n\
\n\
[clip-projector-helper]\n\
model = /models/clip-projector-helper.gguf\n\
\n\
[tunable-chat]\n\
model = /models/tunable-chat.gguf\n\
\n\
[vision-chat]\n\
model = /models/vision-chat.gguf\n\
mmproj = /models/clip-projector-helper.gguf\n";

    let controlvector_gguf = synthetic_non_chat_gguf(
        &[
            ("general.architecture", "controlvector"),
            ("controlvector.model_hint", "qwen4exp"),
        ],
        &[("controlvector.layer_count", 47)],
    );
    let lora_gguf = synthetic_non_chat_gguf(
        &[
            ("general.architecture", "llama"),
            ("general.type", "adapter"),
            ("adapter.type", "lora"),
        ],
        &[],
    );
    let clip_gguf = synthetic_non_chat_gguf(&[("general.architecture", "clip")], &[]);

    let rig = rig_with(
        ini,
        None,
        &[
            (
                "Qwen3.8-Flash-Next-experimental-speed-projection.gguf",
                controlvector_gguf,
            ),
            ("custom-lora-helper.gguf", lora_gguf),
            ("clip-projector-helper.gguf", clip_gguf),
            ("tunable-chat.gguf", synthetic_gguf_with_split_no(0)),
            ("vision-chat.gguf", synthetic_gguf_with_split_no(0)),
        ],
        "cat ",
        &[
            "Qwen3.8-Flash-Next-experimental-speed-projection",
            "custom-lora-helper",
            "clip-projector-helper",
            "tunable-chat",
            "vision-chat",
        ],
        &[],
        None,
    )
    .await;

    let reason = "Not a chat model";
    let (s, u) = get(rig.front.addr, UNTUNED, ADMIN).await;
    assert_eq!(s, 200, "{u}");
    assert_eq!(u["skipsHandTuned"], json!(true), "{u}");
    assert_eq!(u["models"], json!(["tunable-chat", "vision-chat"]), "{u}");
    assert_eq!(
        u["skipped"],
        json!([
            {
                "model": "Qwen3.8-Flash-Next-experimental-speed-projection",
                "reason": reason
            },
            {
                "model": "custom-lora-helper",
                "reason": reason
            },
            {
                "model": "clip-projector-helper",
                "reason": reason
            }
        ]),
        "{u}"
    );

    for helper in [
        "Qwen3.8-Flash-Next-experimental-speed-projection",
        "custom-lora-helper",
        "clip-projector-helper",
    ] {
        let (s, v) = write(
            rig.front.addr,
            "POST",
            TUNE,
            ADMIN,
            &format!(r#"{{"model":"{helper}","confirmPause":true}}"#),
        )
        .await;
        assert_eq!((s, v), (409, json!({"error": reason})), "{helper}");

        let (s, v) = write(
            rig.front.addr,
            "POST",
            &format!("{QUEUE}/{helper}/start"),
            ADMIN,
            r#"{"confirmPause":true}"#,
        )
        .await;
        assert_eq!((s, v), (409, json!({"error": reason})), "{helper}");
    }
}
