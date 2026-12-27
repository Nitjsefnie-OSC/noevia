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
