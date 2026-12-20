//! Real HTTP through the native front for `POST /api/models/delete` (sbstndalton/noevia#2291, #336, #1660, #1661,
//! #2115, #2219). Every scenario of tests/fixtures/delete-model/delete-model-node.json was first run through Core's
//! own route (record-delete.cjs, Core 76cc868) with scripted fakes; the front must give the same status and body
//! text (key order included), send the engine the same unload and delete requests, the model manager the same
//! section requests, reload the router the same number of times, and leave the same sections.
//! Two recorded scenarios are Core failures the port fixes (`null-body`: a TypeError; `role-cleanup-throws`:
//! an error after the file was gone); their expected answers are pinned below, not recorded.
//! The legacy upstream is a scripted Core (its loopback facts and bridges); no engine is touched.
//! Synthetic QA-named data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::maint_support;
use super::system_one_roles;
use maint_support::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const CASES: &str = include_str!("../fixtures/delete-model/delete-model-node.json");
const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const SECRET: &str = "synthetic-store-token-0123456789abcdef";

/// Core's loopback side: the sidecar facts, the installed facts and the state bridges.
fn scripted_core(sc: &Value) -> Handler {
    let sidecars = sc.get("sidecars").cloned().unwrap_or(json!([]));
    let scan: Vec<Value> = sc["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["file"] == true)
        .map(|m| json!({"modelId": m["name"], "sections": [m["name"]]}))
        .collect();
    let installed_fails = sc["installedFails"] == true;
    Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        if t == "/internal/models/facts" {
            let ask: Value = serde_json::from_str(&req.body).unwrap_or_default();
            // The delete's own sidecar ask names no ids; the installed list names the router's rows.
            if installed_fails && ask["ids"].as_array().is_some_and(|a| !a.is_empty()) {
                return Answer::Reply(503, "{}".into());
            }
            return Answer::Reply(
                200,
                json!({"sidecarNames": sidecars, "sidecarLoaded": [], "scan": scan}).to_string(),
            );
        }
        if t.starts_with("/internal/") {
            return Answer::Reply(200, r#"{"ok":true,"nodeCleared":true}"#.into());
        }
        Answer::Reply(200, "{}".into())
    })
}

fn scripted_reply(list: &Value, n: usize) -> Answer {
    let list = list.as_array().unwrap();
    let r = &list[n.min(list.len() - 1)];
    Answer::Reply(r["status"].as_u64().unwrap() as u16, r["body"].to_string())
}

/// The router (and its gate): one preset row per model, the scripted unload and delete answers.
fn scripted_router(sc: &Value, reloads: Arc<Mutex<usize>>) -> Handler {
    let sc = sc.clone();
    let counts = Arc::new(Mutex::new((0usize, 0usize)));
    Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        if t.starts_with("/gate/v1/") {
            return match (req.method.as_str(), t) {
                ("POST", "/gate/v1/maintenance") if sc["holdRefused"] == true => Answer::Reply(
                    409,
                    json!({"error": {"type": "gate_error", "code": "busy", "message": "busy", "retryable": true}}).to_string(),
                ),
                ("POST", "/gate/v1/maintenance") => Answer::Reply(
                    201,
                    json!({"hold": TOKEN, "idle_ttl_ms": 600_000}).to_string(),
                ),
                ("DELETE", _) => Answer::Reply(204, String::new()),
                _ => Answer::Reply(200, "{}".into()),
            };
        }
        if req.method == "GET" && (t == "/v1/models" || t == "/models") {
            if sc["listing"] == "fail" {
                return Answer::Reply(500, "{}".into());
            }
            let rows: Vec<Value> = sc["models"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| {
                    let name = m["name"].as_str().unwrap();
                    let path = match sc.get("routerPath") {
                        Some(p) if Some(name) == sc["name"].as_str() => p.as_str().unwrap().to_owned(),
                        _ => format!("/models/{name}.gguf"),
                    };
                    let source = if matches!(
                        sc["id"].as_str(),
                        Some("file-missing-section-only" | "file-missing-hold-refused")
                    ) {
                        "preset"
                    } else {
                        "cache"
                    };
                    json!({"id": name, "source": source, "status": {"value": "unloaded", "args": ["--model", path]}})
                })
                .collect();
            return Answer::Reply(200, json!({"data": rows}).to_string());
        }
        if req.method == "POST" && t == "/models/unload" {
            let mut c = counts.lock().unwrap();
            c.0 += 1;
            return scripted_reply(&sc["unload"], c.0 - 1);
        }
        if req.method == "DELETE" && t.starts_with("/models?model=") {
            let mut c = counts.lock().unwrap();
            c.1 += 1;
            return scripted_reply(&sc["delete"], c.1 - 1);
        }
        if t == "/models?reload=1" || t == "/v1/models?reload=1" {
            *reloads.lock().unwrap() += 1;
            return if sc["reloadOk"] == false {
                Answer::Reply(500, "{}".into())
            } else {
                Answer::Reply(200, r#"{"success":true}"#.into())
            };
        }
        Answer::Reply(404, "{}".into())
    })
}

/// The model manager: the sections and their revision-checked delete.
fn scripted_loader(sc: &Value, sections: Arc<Mutex<Vec<(String, bool)>>>) -> Handler {
    let sc = sc.clone();
    Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        let mut now = sections.lock().unwrap();
        if req.method == "GET" && t == "/api/v1/models" {
            let models: Vec<Value> = sc["models"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["file"] == true)
                .map(|m| {
                    let n = m["name"].as_str().unwrap();
                    json!({"key": format!("{n}.gguf"), "file": format!("{n}.gguf"), "modelId": n, "sections": [n], "bytes": 123})
                })
                .collect();
            return Answer::Reply(200, json!({"models": models}).to_string());
        }
        if req.method == "GET" && t == "/api/v1/sections" {
            let rows: Vec<Value> = now
                .iter()
                .map(|(n, h)| json!({"name": n, "hasFile": h}))
                .collect();
            return Answer::Reply(
                200,
                json!({"revision": format!("r{}", now.len()), "sections": rows}).to_string(),
            );
        }
        if req.method == "DELETE" && sc["refuseSection"] != true {
            if let Some(rest) = t.strip_prefix("/api/v1/sections/") {
                let (name, q) = rest.split_once('?').unwrap();
                if q == format!("baseRevision=r{}", now.len()) {
                    now.retain(|(n, _)| n != name);
                    return Answer::Reply(200, "{}".into());
                }
            }
        }
        Answer::Reply(409, "{}".into())
    })
}

struct Ran {
    status: u16,
    body: String,
    loader: Vec<String>,
    engine: Vec<String>,
    reloads: usize,
    after: Vec<String>,
    forgotten: Vec<String>,
}

async fn run(case: &Value, cookie: Option<&str>) -> Ran {
    let sc = &case["scenario"];
    let d = tempfile::tempdir().unwrap();
    let _db = seed_database(d.path());
    let ini = d.path().join("models.ini");
    std::fs::write(&ini, "version = 1\n").unwrap();
    system_one_roles::mark(d.path(), &[case]);
    let reloads = Arc::new(Mutex::new(0usize));
    let sections = Arc::new(Mutex::new(
        sc["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| (m["name"].as_str().unwrap().to_owned(), m["hasFile"] == true))
            .collect::<Vec<_>>(),
    ));
    let (core, core_seen) = engine(scripted_core(sc)).await;
    let (router, router_seen) = engine(scripted_router(sc, Arc::clone(&reloads))).await;
    let (loader, loader_seen) = engine(scripted_loader(sc, Arc::clone(&sections))).await;
    let mut env = vec![
        (
            "NOEVIA_LEGACY_UPSTREAM".to_owned(),
            format!("http://127.0.0.1:{core}"),
        ),
        ("NOEVIA_PROJECT_STORE_TOKEN".to_owned(), SECRET.to_owned()),
        (
            "MODEL_LOADER_URL".to_owned(),
            format!("http://127.0.0.1:{loader}"),
        ),
        (
            "INFERENCE_GATE_ADMIN_TOKEN".to_owned(),
            "synthetic-admin-token".to_owned(),
        ),
        (
            "NOEVIA_FEATURE_NATIVE_CLIENT_AUTH".to_owned(),
            "1".to_owned(),
        ),
    ];
    if let Some(extra) = sc.get("env").and_then(Value::as_object) {
        for (k, v) in extra {
            env.push((k.clone(), v.as_str().unwrap().to_owned()));
        }
    }
    if sc["disabled"] != true {
        env.extend([
            ("MODEL_MANAGER_KIND".to_owned(), "llamacpp".to_owned()),
            (
                "MODEL_MANAGER_BASE_URL".to_owned(),
                format!("http://127.0.0.1:{router}"),
            ),
            ("LLAMACPP_PRESET_PATH".to_owned(), ini.display().to_string()),
        ]);
    }
    let (addr, _stop) = start(d.path(), &env).await;
    let sent = match sc.get("raw") {
        Some(raw) => raw.as_str().unwrap().to_owned(),
        None => sc
            .get("body")
            .cloned()
            .unwrap_or_else(|| {
                let mut b = json!({"name": sc["name"]});
                if sc["confirmSystem"] == true {
                    b["confirmSystem"] = json!(true);
                }
                b
            })
            .to_string(),
    };
    let (status, _h, body) =
        call(addr, "POST", "/api/models/delete", cookie, sent.as_bytes()).await;
    let forgotten: Vec<String> = core_seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.target.contains("/internal/model-state/forget"))
        .map(|r| {
            serde_json::from_str::<Value>(&r.body).unwrap()["name"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    let after = sections
        .lock()
        .unwrap()
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    let reloaded = *reloads.lock().unwrap();
    let loader_lines = loader_seen
        .lock()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.target.trim_start_matches("/api/v1/")))
        .collect();
    let engine_lines = router_seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| {
            r.target == "/models/unload"
                || r.method == "DELETE" && r.target.starts_with("/models?model=")
        })
        .map(|r| format!("{} {}", r.method, r.target))
        .collect();
    Ran {
        status,
        body,
        loader: loader_lines,
        engine: engine_lines,
        reloads: reloaded,
        after,
        forgotten,
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_owned())
        .collect()
}

/// The recorded engine log without the router listing reads (the front reads the list in its own places).
fn recorded_engine(case: &Value) -> Vec<String> {
    strings(&case["engine"])
        .into_iter()
        .filter(|l| !l.starts_with("GET "))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_recorded_scenario_gets_cores_answer_and_side_effects() {
    let recorded: Value = serde_json::from_str(CASES).unwrap();
    for case in recorded["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let ran = run(case, Some(ADMIN)).await;
        let (status, body) = match id {
            // Core threw a TypeError on a null body; the port answers like any body without a name.
            "null-body" => (400, json!({"error": "name required"})),
            // Core threw after the file was gone; the port answers the delete it did.
            "role-cleanup-throws" => (200, case["answer"].clone()),
            _ => (
                case["answer"]["status"].as_u64().unwrap(),
                case["answer"]["body"].clone(),
            ),
        };
        let want = if id == "role-cleanup-throws" {
            json!({"ok": true, "unloaded": true, "rolesCleared": [], "presetRemoved": true, "presetsReloaded": true})
        } else {
            body
        };
        assert_eq!(u64::from(ran.status), status, "{id}: {}", ran.body);
        let got_json: Value = serde_json::from_str(&ran.body).unwrap();
        if ran.status == 200 {
            let mut stripped = got_json.clone();
            let obj = stripped.as_object_mut().unwrap();
            let file_deleted = obj.remove("fileDeleted").expect("fileDeleted present");
            let files = obj.remove("files").expect("files present");
            let freed = obj.remove("freedBytes").expect("freedBytes present");
            let reason = obj.remove("reason");
            if id == "file-missing-section-only" {
                assert_eq!(file_deleted, json!(false), "{id}");
                assert_eq!(files, json!([]), "{id}");
                assert_eq!(freed, json!(0), "{id}");
                assert_eq!(reason, Some(json!("fileNotFound")), "{id}");
            } else {
                assert_eq!(file_deleted, json!(true), "{id}");
                assert_eq!(files, json!([]), "{id}");
                assert_eq!(freed, json!(0), "{id}");
                assert_eq!(reason, None, "{id}");
            }
            assert_eq!(stripped, want, "{id}");
        } else {
            assert_eq!(got_json, want, "{id}");
        }
        // Node's key order (the recorded JSON map is sorted, so it is pinned by name).
        let order: Vec<&str> = match (ran.status, id) {
            (200, _) => vec![
                r#"{"ok":true,"unloaded":"#,
                r#","rolesCleared":["#,
                r#","presetRemoved":"#,
            ],
            (
                _,
                "system-model-refused"
                | "system-model-by-router-path"
                | "system-model-confirm-not-true",
            ) => {
                vec![
                    r#"{"error":"System routing model — not deleted","errorId":"systemModel","service":"decision"}"#,
                ]
            }
            (409, "sidecar-embedding" | "sidecar-reranker") => {
                vec![r#"","errorId":"modelInUse","service":""#]
            }
            (409, "file-missing-hold-refused") => {
                vec![r#"","code":"maintenance_held","retryable":true,"unloaded":false}"#]
            }
            (409, _) if case["answer"]["body"]["code"].is_string() => {
                vec![r#"","code":""#, r#"","retryable":"#, r#","unloaded":"#]
            }
            (502, _) => vec![r#"{"error":"delete failed: 500","unloaded":"#],
            _ => vec![],
        };
        let mut from = 0;
        for piece in order {
            let at = ran.body[from..]
                .find(piece)
                .unwrap_or_else(|| panic!("{id}: key order {piece} in {}", ran.body));
            from += at + piece.len();
        }
        if id == "deletes-everything" {
            assert!(
                ran.body
                    .contains(r#""presetsReloaded":true,"fileDeleted":true"#),
                "{}",
                ran.body
            );
        }
        if id == "deleted-hold-refused" {
            assert!(
                ran.body
                    .contains(r#""presetRemoved":false,"presetBusy":true,"fileDeleted":true"#),
                "{}",
                ran.body
            );
        }
        if matches!(
            id,
            "file-missing-section-only" | "file-missing-hold-refused"
        ) {
            assert!(
                !ran.engine.iter().any(|l| l.starts_with("DELETE ")),
                "{id}: preset missing must not call engine DELETE: {:?}",
                ran.engine
            );
            assert!(
                ran.loader.first().map(String::as_str) == Some("GET models"),
                "{id}: preset missing checks manager scan first: {:?}",
                ran.loader
            );
        } else {
            assert_eq!(ran.engine, recorded_engine(case), "{id}: engine requests");
            assert_eq!(
                ran.loader,
                strings(&case["loader"]),
                "{id}: loader requests"
            );
        }
        assert_eq!(
            ran.reloads as u64,
            case["reloads"].as_u64().unwrap(),
            "{id}: reloads"
        );
        assert_eq!(
            ran.after,
            strings(&case["sectionsAfter"]),
            "{id}: sections left"
        );
        // The model's state is forgotten exactly when the delete went through.
        let went = ran.status == 200;
        let name = case["scenario"]["name"].as_str().unwrap_or_default();
        let forgot: Vec<String> = if went {
            vec![name.to_owned()]
        } else {
            Vec::new()
        };
        assert_eq!(ran.forgotten, forgot, "{id}: last-loaded state forgotten");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_member_is_refused_and_nothing_is_touched() {
    let recorded: Value = serde_json::from_str(CASES).unwrap();
    let case = &recorded["cases"][0];
    let ran = run(case, Some(MEMBER)).await;
    assert_eq!(
        (ran.status, ran.body.as_str()),
        (403, r#"{"error":"administrator required"}"#)
    );
    assert!(ran.engine.is_empty() && ran.loader.is_empty() && ran.reloads == 0);
    assert_eq!(
        ran.after.len(),
        case["scenario"]["models"].as_array().unwrap().len()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_out_request_is_refused_and_nothing_is_touched() {
    let recorded: Value = serde_json::from_str(CASES).unwrap();
    let case = &recorded["cases"][0];
    let ran = run(case, None).await;
    assert_eq!(ran.status, 401, "{}", ran.body);
    assert!(ran.engine.is_empty() && ran.loader.is_empty() && ran.reloads == 0);
}

/// Helper for #3502 scenario tests with real preset rows and configurable loader responses.
#[allow(clippy::too_many_arguments)]
async fn run_3502(
    name: &str,
    source: &str,
    router_model_path: &str,
    ini_extra: &str,
    scan_models: Value,
    manager_delete_status: u16,
    manager_delete_body: Value,
    engine_delete_status: u16,
    engine_delete_body: Value,
    refuse_section: bool,
) -> Ran {
    let d = tempfile::tempdir().unwrap();
    let _db = seed_database(d.path());
    let ini = d.path().join("models.ini");
    std::fs::write(&ini, format!("version = 1\n{ini_extra}")).unwrap();
    let reloads = Arc::new(Mutex::new(0usize));
    let sections = Arc::new(Mutex::new(vec![(name.to_owned(), true)]));
    let model_name = name.to_owned();
    let model_source = source.to_owned();
    let model_path = router_model_path.to_owned();
    let eng_del_body = engine_delete_body.to_string();
    let core_scan = scan_models.clone();

    let (core, core_seen) = engine(Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        if t == "/internal/models/facts" {
            return Answer::Reply(
                200,
                json!({"sidecarNames": [], "sidecarLoaded": [], "scan": core_scan}).to_string(),
            );
        }
        if t.starts_with("/internal/") {
            return Answer::Reply(200, r#"{"ok":true,"nodeCleared":true}"#.into());
        }
        Answer::Reply(200, "{}".into())
    }))
    .await;

    let reloads_c = Arc::clone(&reloads);
    let (router, router_seen) = engine(Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        if t.starts_with("/gate/v1/") {
            return match (req.method.as_str(), t) {
                ("POST", "/gate/v1/maintenance") => Answer::Reply(
                    201,
                    json!({"hold": TOKEN, "idle_ttl_ms": 600_000}).to_string(),
                ),
                ("DELETE", _) => Answer::Reply(204, String::new()),
                _ => Answer::Reply(200, "{}".into()),
            };
        }
        if req.method == "GET" && (t == "/v1/models" || t == "/models") {
            return Answer::Reply(
                200,
                json!({"data": [{"id": model_name, "source": model_source, "status": {"value": "unloaded", "args": ["--model", model_path]}}]}).to_string(),
            );
        }
        if req.method == "POST" && t == "/models/unload" {
            return Answer::Reply(200, "{}".into());
        }
        if req.method == "DELETE" && t.starts_with("/models?model=") {
            return Answer::Reply(engine_delete_status, eng_del_body.clone());
        }
        if t == "/models?reload=1" || t == "/v1/models?reload=1" {
            *reloads_c.lock().unwrap() += 1;
            return Answer::Reply(200, r#"{"success":true}"#.into());
        }
        Answer::Reply(404, "{}".into())
    }))
    .await;

    let sections_c = Arc::clone(&sections);
    let mgr_del_body = manager_delete_body.to_string();
    let (loader, loader_seen) = engine(Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        if req.method == "GET" && t == "/api/v1/models" {
            return Answer::Reply(200, json!({"models": scan_models}).to_string());
        }
        if req.method == "POST" && t == "/api/v1/models/delete" {
            return Answer::Reply(manager_delete_status, mgr_del_body.clone());
        }
        let mut now = sections_c.lock().unwrap();
        if req.method == "GET" && t == "/api/v1/sections" {
            let rows: Vec<Value> = now
                .iter()
                .map(|(n, h)| json!({"name": n, "hasFile": h}))
                .collect();
            return Answer::Reply(
                200,
                json!({"revision": format!("r{}", now.len()), "sections": rows}).to_string(),
            );
        }
        if req.method == "DELETE" && !refuse_section {
            if let Some(rest) = t.strip_prefix("/api/v1/sections/") {
                let (sec, q) = rest.split_once('?').unwrap();
                if q == format!("baseRevision=r{}", now.len()) {
                    now.retain(|(n, _)| n != sec);
                    return Answer::Reply(200, "{}".into());
                }
            }
        }
        Answer::Reply(409, "{}".into())
    }))
    .await;

    let env = vec![
        (
            "NOEVIA_LEGACY_UPSTREAM".to_owned(),
            format!("http://127.0.0.1:{core}"),
        ),
        ("NOEVIA_PROJECT_STORE_TOKEN".to_owned(), SECRET.to_owned()),
        (
            "MODEL_LOADER_URL".to_owned(),
            format!("http://127.0.0.1:{loader}"),
        ),
        (
            "INFERENCE_GATE_ADMIN_TOKEN".to_owned(),
            "synthetic-admin-token".to_owned(),
        ),
        (
            "NOEVIA_FEATURE_NATIVE_CLIENT_AUTH".to_owned(),
            "1".to_owned(),
        ),
        ("MODEL_MANAGER_KIND".to_owned(), "llamacpp".to_owned()),
        (
            "MODEL_MANAGER_BASE_URL".to_owned(),
            format!("http://127.0.0.1:{router}"),
        ),
        ("LLAMACPP_PRESET_PATH".to_owned(), ini.display().to_string()),
    ];
    let (addr, _stop) = start(d.path(), &env).await;
    let body_bytes = json!({"name": name}).to_string();
    let (status, _h, body) = call(
        addr,
        "POST",
        "/api/models/delete",
        Some(ADMIN),
        body_bytes.as_bytes(),
    )
    .await;
    let forgotten = core_seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.target.contains("/internal/model-state/forget"))
        .map(|r| {
            serde_json::from_str::<Value>(&r.body).unwrap()["name"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    let after = sections
        .lock()
        .unwrap()
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    let loader_lines = loader_seen
        .lock()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.target.trim_start_matches("/api/v1/")))
        .collect();
    let engine_lines = router_seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| {
            r.target == "/models/unload"
                || (r.method == "DELETE" && r.target.starts_with("/models?model="))
        })
        .map(|r| format!("{} {}", r.method, r.target))
        .collect();
    let reloaded = *reloads.lock().unwrap();
    Ran {
        status,
        body,
        loader: loader_lines,
        engine: engine_lines,
        reloads: reloaded,
        after,
        forgotten,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_model_deletes_via_model_manager_and_reports_files_and_freed_bytes() {
    let ran = run_3502(
        "qa-folder",
        "preset",
        "/models/sub/qa-folder.gguf",
        "",
        json!([{
            "key": "sub/qa-folder.gguf",
            "file": "sub/qa-folder.gguf",
            "modelId": "qa-folder",
            "sections": ["qa-folder"],
            "bytes": 4096
        }]),
        200,
        json!({"results": [{
            "key": "sub/qa-folder.gguf",
            "ok": true,
            "message": "deleted 2 file(s), removed sub/",
            "freed": 5120,
            "freedH": "5.0 KB",
            "files": [
                {"path": "sub/qa-folder.gguf", "bytes": 4096},
                {"path": "sub/mmproj-qa-folder.gguf", "bytes": 1024}
            ]
        }]}),
        500,
        json!({"error": {"message": "not removable (not from cache)"}}),
        false,
    )
    .await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["unloaded"], true);
    assert_eq!(body["presetRemoved"], true);
    assert_eq!(body["presetsReloaded"], true);
    assert_eq!(body["fileDeleted"], true);
    assert_eq!(body["freedBytes"], 5120);
    assert_eq!(
        body["files"],
        json!([
            {"path": "sub/qa-folder.gguf", "bytes": 4096},
            {"path": "sub/mmproj-qa-folder.gguf", "bytes": 1024}
        ])
    );
    assert!(body.get("reason").is_none());
    assert!(
        !ran.engine.iter().any(|l| l.starts_with("DELETE ")),
        "{:?}",
        ran.engine
    );
    assert!(
        ran.loader.contains(&"POST models/delete".to_owned()),
        "{:?}",
        ran.loader
    );
    assert!(ran.after.is_empty());
    assert_eq!(ran.forgotten, vec!["qa-folder"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_model_with_missing_file_removes_section_and_reports_file_not_found() {
    let ran = run_3502(
        "qa-missing",
        "preset",
        "/models/qa-missing.gguf",
        "",
        json!([]),
        200,
        json!({"results": []}),
        500,
        json!({"error": {"message": "not removable (not from cache)"}}),
        false,
    )
    .await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["presetRemoved"], true);
    assert_eq!(body["fileDeleted"], false);
    assert_eq!(body["files"], json!([]));
    assert_eq!(body["freedBytes"], 0);
    assert_eq!(body["reason"], "fileNotFound");
    assert!(
        !ran.loader.iter().any(|l| l.contains("models/delete")),
        "{:?}",
        ran.loader
    );
    assert!(
        !ran.engine.iter().any(|l| l.starts_with("DELETE ")),
        "{:?}",
        ran.engine
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_model_outside_models_folder_never_deletes_file_and_reports_reason() {
    for outside in ["/library/ext/qa-ext.gguf", "/models/../outside/qa-ext.gguf"] {
        let ran = run_3502(
            "qa-ext",
            "preset",
            outside,
            "",
            json!([{"key": "qa-ext.gguf", "file": "qa-ext.gguf", "modelId": "qa-ext", "sections": ["qa-ext"], "bytes": 100}]),
            200,
            json!({"results": []}),
            500,
            json!({}),
            false,
        )
        .await;
        assert_eq!(ran.status, 200, "{outside}: {}", ran.body);
        let body: Value = serde_json::from_str(&ran.body).unwrap();
        assert_eq!(body["ok"], true, "{outside}");
        assert_eq!(body["presetRemoved"], true, "{outside}");
        assert_eq!(body["fileDeleted"], false, "{outside}");
        assert_eq!(body["files"], json!([]), "{outside}");
        assert_eq!(body["freedBytes"], 0, "{outside}");
        assert_eq!(body["reason"], "outsideModelsFolder", "{outside}");
        assert!(
            !ran.loader.iter().any(|l| l.contains("models/delete")),
            "{outside}: {:?}",
            ran.loader
        );
        assert!(
            !ran.engine.iter().any(|l| l.starts_with("DELETE ")),
            "{outside}: {:?}",
            ran.engine
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_model_outside_models_folder_when_section_refused_returns_409_file_not_deletable() {
    let ran = run_3502(
        "qa-ext-stuck",
        "preset",
        "/library/qa-ext-stuck.gguf",
        "",
        json!([]),
        200,
        json!({"results": []}),
        500,
        json!({}),
        true,
    )
    .await;
    assert_eq!(ran.status, 409, "{}", ran.body);
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["code"], "fileNotDeletable");
    assert_eq!(ran.after, vec!["qa-ext-stuck"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_model_manager_refusal_returns_409_file_not_deletable() {
    let ran = run_3502(
        "qa-locked",
        "preset",
        "/models/qa-locked.gguf",
        "",
        json!([{"key": "qa-locked.gguf", "file": "qa-locked.gguf", "modelId": "qa-locked", "sections": ["qa-locked"], "bytes": 100}]),
        409,
        json!({"detail": "Model is in use by another container"}),
        500,
        json!({}),
        false,
    )
    .await;
    assert_eq!(ran.status, 409, "{}", ran.body);
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["code"], "fileNotDeletable");
    assert_eq!(body["error"], "Model is in use by another container");
    assert_eq!(ran.after, vec!["qa-locked"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_cache_engine_not_removable_returns_409_file_not_deletable() {
    let ran = run_3502(
        "qa-other",
        "other",
        "/other/qa-other.gguf",
        "",
        json!([]),
        200,
        json!({"results": []}),
        500,
        json!({"error": {"message": "model name=qa-other is not removable (not from cache)"}}),
        false,
    )
    .await;
    assert_eq!(ran.status, 409, "{}", ran.body);
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["code"], "fileNotDeletable");
    assert_eq!(body["retryable"], false);
    assert_eq!(ran.after, vec!["qa-other"]);
}

async fn run_3502_capture(
    name: &str,
    source: &str,
    router_model_path: Option<&str>,
    ini_content: Option<&str>,
    scan_models: Value,
    manager_delete_status: u16,
    manager_delete_body: Value,
) -> (Ran, Vec<String>) {
    let d = tempfile::tempdir().unwrap();
    let _db = seed_database(d.path());
    let ini = d.path().join("models.ini");
    if let Some(content) = ini_content {
        std::fs::write(&ini, content).unwrap();
    }
    let reloads = Arc::new(Mutex::new(0usize));
    let sections = Arc::new(Mutex::new(vec![(name.to_owned(), true)]));
    let model_name = name.to_owned();
    let model_source = source.to_owned();
    let model_args = router_model_path
        .map(|p| json!(["--model", p]))
        .unwrap_or_else(|| json!([]));
    let core_scan = scan_models.clone();

    let (core, core_seen) = engine(Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        if t == "/internal/models/facts" {
            return Answer::Reply(
                200,
                json!({"sidecarNames": [], "sidecarLoaded": [], "scan": core_scan}).to_string(),
            );
        }
        if t.starts_with("/internal/") {
            return Answer::Reply(200, r#"{"ok":true,"nodeCleared":true}"#.into());
        }
        Answer::Reply(200, "{}".into())
    }))
    .await;

    let reloads_c = Arc::clone(&reloads);
    let (router, router_seen) = engine(Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        if t.starts_with("/gate/v1/") {
            return match (req.method.as_str(), t) {
                ("POST", "/gate/v1/maintenance") => Answer::Reply(
                    201,
                    json!({"hold": TOKEN, "idle_ttl_ms": 600_000}).to_string(),
                ),
                ("DELETE", _) => Answer::Reply(204, String::new()),
                _ => Answer::Reply(200, "{}".into()),
            };
        }
        if req.method == "GET" && (t == "/v1/models" || t == "/models") {
            return Answer::Reply(
                200,
                json!({"data": [{"id": model_name, "source": model_source, "status": {"value": "unloaded", "args": model_args}}]}).to_string(),
            );
        }
        if req.method == "POST" && t == "/models/unload" {
            return Answer::Reply(200, "{}".into());
        }
        if req.method == "DELETE" && t.starts_with("/models?model=") {
            return Answer::Reply(500, r#"{"error":{"message":"not removable"}}"#.into());
        }
        if t == "/models?reload=1" || t == "/v1/models?reload=1" {
            *reloads_c.lock().unwrap() += 1;
            return Answer::Reply(200, r#"{"success":true}"#.into());
        }
        Answer::Reply(404, "{}".into())
    }))
    .await;

    let sections_c = Arc::clone(&sections);
    let mgr_del_body = manager_delete_body.to_string();
    let delete_bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let delete_bodies_c = Arc::clone(&delete_bodies);
    let (loader, loader_seen) = engine(Arc::new(move |req: &Req| {
        let t = req.target.as_str();
        if req.method == "GET" && t == "/api/v1/models" {
            return Answer::Reply(200, json!({"models": scan_models}).to_string());
        }
        if req.method == "POST" && t == "/api/v1/models/delete" {
            delete_bodies_c.lock().unwrap().push(req.body.clone());
            return Answer::Reply(manager_delete_status, mgr_del_body.clone());
        }
        let mut now = sections_c.lock().unwrap();
        if req.method == "GET" && t == "/api/v1/sections" {
            let rows: Vec<Value> = now
                .iter()
                .map(|(n, h)| json!({"name": n, "hasFile": h}))
                .collect();
            return Answer::Reply(
                200,
                json!({"revision": format!("r{}", now.len()), "sections": rows}).to_string(),
            );
        }
        if req.method == "DELETE" {
            if let Some(rest) = t.strip_prefix("/api/v1/sections/") {
                let (sec, q) = rest.split_once('?').unwrap();
                if q == format!("baseRevision=r{}", now.len()) {
                    now.retain(|(n, _)| n != sec);
                    return Answer::Reply(200, "{}".into());
                }
            }
        }
        Answer::Reply(409, "{}".into())
    }))
    .await;

    let env = vec![
        (
            "NOEVIA_LEGACY_UPSTREAM".to_owned(),
            format!("http://127.0.0.1:{core}"),
        ),
        ("NOEVIA_PROJECT_STORE_TOKEN".to_owned(), SECRET.to_owned()),
        (
            "MODEL_LOADER_URL".to_owned(),
            format!("http://127.0.0.1:{loader}"),
        ),
        (
            "INFERENCE_GATE_ADMIN_TOKEN".to_owned(),
            "synthetic-admin-token".to_owned(),
        ),
        (
            "NOEVIA_FEATURE_NATIVE_CLIENT_AUTH".to_owned(),
            "1".to_owned(),
        ),
        ("MODEL_MANAGER_KIND".to_owned(), "llamacpp".to_owned()),
        (
            "MODEL_MANAGER_BASE_URL".to_owned(),
            format!("http://127.0.0.1:{router}"),
        ),
        ("LLAMACPP_PRESET_PATH".to_owned(), ini.display().to_string()),
    ];
    let (addr, _stop) = start(d.path(), &env).await;
    let body_bytes = json!({"name": name}).to_string();
    let (status, _h, body) = call(
        addr,
        "POST",
        "/api/models/delete",
        Some(ADMIN),
        body_bytes.as_bytes(),
    )
    .await;
    let forgotten = core_seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.target.contains("/internal/model-state/forget"))
        .map(|r| {
            serde_json::from_str::<Value>(&r.body).unwrap()["name"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    let after = sections
        .lock()
        .unwrap()
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    let loader_lines = loader_seen
        .lock()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.target.trim_start_matches("/api/v1/")))
        .collect();
    let engine_lines = router_seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| {
            r.target == "/models/unload"
                || (r.method == "DELETE" && r.target.starts_with("/models?model="))
        })
        .map(|r| format!("{} {}", r.method, r.target))
        .collect();
    let reloaded = *reloads.lock().unwrap();
    let sent_deletes = delete_bodies.lock().unwrap().clone();
    (
        Ran {
            status,
            body,
            loader: loader_lines,
            engine: engine_lines,
            reloads: reloaded,
            after,
            forgotten,
        },
        sent_deletes,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_missing_configured_path_never_deletes_same_stem_model_in_other_folder() {
    let (ran, deletes) = run_3502_capture(
        "qa-foo",
        "preset",
        Some("/models/dir-a/qa-foo-v2.gguf"),
        Some("version = 1\n\n[qa-foo]\nmodel = /models/dir-a/qa-foo-v2.gguf\n"),
        json!([{
            "key": "dir-b/qa-foo.gguf",
            "file": "dir-b/qa-foo.gguf",
            "modelId": "qa-foo",
            "sections": ["qa-foo"],
            "bytes": 2048
        }]),
        200,
        json!({"results": []}),
    )
    .await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["fileDeleted"], false);
    assert_eq!(body["reason"], "fileNotFound");
    assert!(
        deletes.is_empty(),
        "must never delete dir-b/qa-foo.gguf: {deletes:?}"
    );
    assert!(ran.after.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_model_id_collision_deletes_configured_path_not_first_model_id_match() {
    let (ran, deletes) = run_3502_capture(
        "qa-foo",
        "preset",
        Some("/models/b/bar.gguf"),
        Some("version = 1\n\n[qa-foo]\nmodel = /models/b/bar.gguf\n"),
        json!([
            {
                "key": "a/qa-foo.gguf",
                "file": "a/qa-foo.gguf",
                "modelId": "qa-foo",
                "sections": [],
                "bytes": 100
            },
            {
                "key": "b/bar.gguf",
                "file": "b/bar.gguf",
                "modelId": "qa-foo",
                "sections": ["qa-foo"],
                "bytes": 200
            }
        ]),
        200,
        json!({"results": [{
            "key": "b/bar.gguf",
            "ok": true,
            "message": "deleted 1 file(s)",
            "freed": 200,
            "freedH": "200 B",
            "files": [{"path": "b/bar.gguf", "bytes": 200}]
        }]}),
    )
    .await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    assert_eq!(deletes.len(), 1);
    let sent: Value = serde_json::from_str(&deletes[0]).unwrap();
    assert_eq!(sent["models"], json!(["b/bar.gguf"]));
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["fileDeleted"], true);
    assert_eq!(body["files"], json!([{"path": "b/bar.gguf", "bytes": 200}]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_row_path_vs_ini_library_disagreement_never_deletes_file() {
    let (ran, deletes) = run_3502_capture(
        "qa-dis",
        "preset",
        Some("/models/qa-dis.gguf"),
        Some("version = 1\n\n[qa-dis]\nmodel = /library/qa-dis.gguf\n"),
        json!([{
            "key": "qa-dis.gguf",
            "file": "qa-dis.gguf",
            "modelId": "qa-dis",
            "sections": ["qa-dis"],
            "bytes": 512
        }]),
        200,
        json!({"results": []}),
    )
    .await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["fileDeleted"], false);
    assert_eq!(body["reason"], "outsideModelsFolder");
    assert!(deletes.is_empty(), "must never delete file: {deletes:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_row_path_vs_ini_disagreement_inside_models_fails_closed() {
    let (ran, deletes) = run_3502_capture(
        "qa-diff",
        "preset",
        Some("/models/dir-a/qa-diff.gguf"),
        Some("version = 1\n\n[qa-diff]\nmodel = /models/dir-b/qa-diff.gguf\n"),
        json!([
            {"key": "dir-a/qa-diff.gguf", "file": "dir-a/qa-diff.gguf", "modelId": "qa-diff", "sections": [], "bytes": 10},
            {"key": "dir-b/qa-diff.gguf", "file": "dir-b/qa-diff.gguf", "modelId": "qa-diff", "sections": ["qa-diff"], "bytes": 20}
        ]),
        200,
        json!({"results": []}),
    )
    .await;
    assert_eq!(ran.status, 409, "{}", ran.body);
    let body: Value = serde_json::from_str(&ran.body).unwrap();
    assert_eq!(body["code"], "fileNotDeletable");
    assert!(deletes.is_empty(), "must never delete file: {deletes:?}");
    assert_eq!(ran.after, vec!["qa-diff"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preset_with_missing_or_unreadable_path_fails_closed() {
    // Case A: neither router --model nor models.ini section exists.
    let (ran_a, deletes_a) = run_3502_capture(
        "qa-nopath",
        "preset",
        None,
        Some("version = 1\n"),
        json!([{"key": "qa-nopath.gguf", "file": "qa-nopath.gguf", "modelId": "qa-nopath", "sections": ["qa-nopath"], "bytes": 50}]),
        200,
        json!({"results": []}),
    )
    .await;
    assert_eq!(ran_a.status, 409, "{}", ran_a.body);
    assert_eq!(
        serde_json::from_str::<Value>(&ran_a.body).unwrap()["code"],
        "fileNotDeletable"
    );
    assert!(deletes_a.is_empty());
    assert_eq!(ran_a.after, vec!["qa-nopath"]);

    // Case B: models.ini unreadable while router claims /models/qa-unr.gguf.
    let (ran_b, deletes_b) = run_3502_capture(
        "qa-unr",
        "preset",
        Some("/models/qa-unr.gguf"),
        None,
        json!([{"key": "qa-unr.gguf", "file": "qa-unr.gguf", "modelId": "qa-unr", "sections": ["qa-unr"], "bytes": 50}]),
        200,
        json!({"results": []}),
    )
    .await;
    assert_eq!(ran_b.status, 409, "{}", ran_b.body);
    assert_eq!(
        serde_json::from_str::<Value>(&ran_b.body).unwrap()["code"],
        "fileNotDeletable"
    );
    assert!(deletes_b.is_empty());
    assert_eq!(ran_b.after, vec!["qa-unr"]);
}
