//! `POST /api/models/delete` (core `routes/models.cjs`, #336, #1660, #1661, #1695, #2115, #2219, #3502):
//! unload a model, delete its file (preset/folder models through the model manager's file delete, cache models
//! through the engine's `DELETE /models`), remove its models.ini section, and forget it everywhere.
//!
//! Order: the body (400), the system-model refusal (400 `systemModel`), the sidecar refusal (409 `modelInUse`),
//! management disabled (404), the router's own listing as a second system/sidecar check, the existence check
//! against the installed list (404, skipped when the list cannot be read), then unload + file delete (or
//! section-only removal when the file is already missing or outside the models folder), then the section removal
//! and the router re-read under one hold (#2219). Only once the file is gone (or was already missing / outside
//! the models folder) does the section go. After a delete the model's role references, last-loaded entry and
//! identity cache are cleared.
//!
//! Differences from Core, on purpose: a body of JSON `null` is `name required` (Core threw a TypeError); a
//! failure of the role clean-up after the file is gone is not an answer (Core answered an error and a retry then
//! got 404); a name that is not a string is `name required`; preset models route through the model manager's file
//! delete server-side, responses report `fileDeleted`, `files`, `freedBytes` (and `reason` when `fileDeleted` is
//! `false`), and non-cache engine refusals answer `409` with `code: "fileNotDeletable"` (#3502).
use crate::App;
use js_json::JValue;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const PATH: &str = "/api/models/delete";

const SYSTEM_MODEL_DELETE_REASON: &str = "System routing model — not deleted";
const SIDECAR_MODEL_DELETE_REASON: &str =
    "A running sidecar (embedding or reranking) depends on this model — not deleted";
const PRESETS_BUSY: &str = "Models are busy, so nothing was changed. Try again shortly.";
const NOT_CONFIRMED: &str = "Could not confirm this is not a system model. Try again.";
const FILE_NOT_DELETABLE_CODE: &str = "fileNotDeletable";
const FILE_NOT_DELETABLE_MSG: &str = "This model's file cannot be deleted from here.";
const REASON_FILE_NOT_FOUND: &str = "fileNotFound";
const REASON_OUTSIDE_MODELS_FOLDER: &str = "outsideModelsFolder";
const GATE_CODES: [&str; 12] = [
    "inference_queue_full",
    "inference_queue_timeout",
    "engine_unavailable",
    "engine_switch_stuck",
    "lease_unknown",
    "model_in_use",
    "engine_busy",
    "gate_busy",
    "model_not_found",
    "admin_required",
    "maintenance_held",
    "automated_load_denied",
];
const ENGINE_WAIT: Duration = Duration::from_secs(60);

/// The answer: status and JSON text, in Node's key order.
pub struct Answer {
    pub status: u16,
    pub body: String,
}

/// A single deleted file reported in the success response (path relative to the models folder).
struct DeletedFile {
    path: String,
    bytes: u64,
}

/// An object in the order given (serde's map would sort the keys).
fn object(pairs: &[(&str, Value)]) -> String {
    let fields: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}:{v}", json!(k)))
        .collect();
    format!("{{{}}}", fields.join(","))
}

pub(crate) fn answer(status: u16, pairs: &[(&str, Value)]) -> Answer {
    Answer {
        status,
        body: object(pairs),
    }
}

pub(crate) fn refuse(status: u16, error: &str) -> Answer {
    answer(status, &[("error", json!(error))])
}

fn system_refusal() -> Answer {
    answer(
        400,
        &[
            ("error", json!(SYSTEM_MODEL_DELETE_REASON)),
            ("errorId", json!("systemModel")),
            ("service", json!("decision")),
        ],
    )
}

fn sidecar_refusal(app: &App, name: &str) -> Answer {
    answer(
        409,
        &[
            ("error", json!(SIDECAR_MODEL_DELETE_REASON)),
            ("errorId", json!("modelInUse")),
            ("service", json!(service_of(app, name))),
        ],
    )
}

fn file_not_deletable(error: &str, retryable: bool, unloaded: bool) -> Answer {
    answer(
        409,
        &[
            ("error", json!(error)),
            ("code", json!(FILE_NOT_DELETABLE_CODE)),
            ("retryable", json!(retryable)),
            ("unloaded", json!(unloaded)),
        ],
    )
}

/// Whether a container `model =` / `--model` path strictly stays inside `/models/`.
/// Rejects empty paths, NUL bytes, `..` traversal segments, and any root outside `/models/`
/// (such as `/library/` or `/mnt/...`). Relative paths without `..` resolve inside `/models/`
/// (`noevia-model-manager/src/sections/ini.rs`).
pub(crate) fn is_inside_models_folder(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return false;
    }
    let rest = if trimmed.starts_with('/') {
        let Some(r) = trimmed.strip_prefix("/models/") else {
            return false;
        };
        r
    } else {
        trimmed
    };
    let mut depth = 0usize;
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => return false,
            _ => depth += 1,
        }
    }
    depth > 0
}

fn is_safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// `sidecarServiceOf`: the reranker when the deployment's reranker model is this one, else the embedding service.
pub(crate) fn service_of(app: &App, name: &str) -> &'static str {
    let env = &app.config.reranker.0;
    let on = env
        .get("NOEVIA_FEATURE_RAG_RERANK")
        .map(|v| v.trim().to_ascii_lowercase())
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "on"));
    let model = env.get("RERANK_MODEL").map(|m| m.trim()).unwrap_or("");
    if on && !model.is_empty() && model == name.trim() {
        "reranker"
    } else {
        "embedding"
    }
}

fn slice300(text: &str) -> String {
    text.chars().take(300).collect()
}

/// `refusalOf`: a refusal from the inference gate as (status, code, error, retryable), or `None`.
pub(crate) fn refusal_of(status: u16, body: &Option<Value>) -> Option<(u16, String, String, bool)> {
    if !(400..=599).contains(&status) {
        return None;
    }
    let body = body.as_ref()?;
    let err = body.get("error");
    if let Some(e) = err.filter(|e| e.is_object()) {
        let code = e.get("code").and_then(Value::as_str)?;
        if e.get("type").and_then(Value::as_str) == Some("gate_error") && GATE_CODES.contains(&code)
        {
            let message = e
                .get("message")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty())
                .unwrap_or("The model engine refused the request.");
            return Some((
                status,
                code.to_owned(),
                slice300(message),
                e.get("retryable") == Some(&Value::Bool(true)),
            ));
        }
        return None;
    }
    let code = body.get("code").and_then(Value::as_str)?;
    let text = err.and_then(Value::as_str)?;
    GATE_CODES.contains(&code).then(|| {
        (
            status,
            code.to_owned(),
            slice300(text),
            body.get("retryable") == Some(&Value::Bool(true)),
        )
    })
}

fn body_mentions_not_removable(body: &Option<Value>) -> bool {
    let text = match body {
        Some(Value::String(s)) => s.as_str(),
        Some(Value::Object(map)) => map
            .get("error")
            .and_then(|e| {
                e.as_str()
                    .or_else(|| e.get("message").and_then(Value::as_str))
            })
            .or_else(|| map.get("message").and_then(Value::as_str))
            .unwrap_or(""),
        _ => "",
    };
    let lower = text.to_ascii_lowercase();
    lower.contains("not removable") || lower.contains("not from cache")
}

fn non_negative_u64(v: &JValue) -> Option<u64> {
    let n = v.as_num()?;
    if !n.is_finite() || n < 0.0 || n > u64::MAX as f64 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(n.round() as u64)
}

fn value_freed_bytes(body: &Option<Value>) -> u64 {
    let Some(Value::Object(map)) = body else {
        return 0;
    };
    map.get("freedBytes")
        .or_else(|| map.get("freed"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn scan_entry_for<'a>(scan: &'a [JValue], name: &str) -> Option<&'a JValue> {
    scan.iter().find(|f| {
        f.get("modelId").as_str() == Some(name)
            || matches!(f.get("sections"), JValue::Arr(s) if s.iter().any(|x| x.as_str() == Some(name)))
    })
}

fn parse_deleted_files(result: &JValue, scan_entry: &JValue, freed_bytes: u64) -> Vec<DeletedFile> {
    if let JValue::Arr(items) = result.get("files") {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let Some(path) = item
                .get("path")
                .as_str()
                .filter(|p| is_safe_relative_path(p))
            else {
                continue;
            };
            let bytes = non_negative_u64(item.get("bytes")).unwrap_or(0);
            out.push(DeletedFile {
                path: path.to_owned(),
                bytes,
            });
        }
        return out;
    }
    // Compatibility fallback for an older model manager that omits `files`.
    if let Some(rel) = scan_entry
        .get("file")
        .as_str()
        .filter(|p| is_safe_relative_path(p))
    {
        return vec![DeletedFile {
            path: rel.to_owned(),
            bytes: freed_bytes,
        }];
    }
    Vec::new()
}

fn files_json(files: &[DeletedFile]) -> Value {
    Value::Array(
        files
            .iter()
            .map(|f| json!({ "path": f.path, "bytes": f.bytes }))
            .collect(),
    )
}

async fn ini_model_path(app: &App, name: &str) -> Option<String> {
    let path = app.config.sizing.presets_path()?.to_path_buf();
    let name = name.to_owned();
    tokio::task::spawn_blocking(move || {
        crate::model_sizing::read_presets(&path)
            .ok()
            .and_then(|p| p.files(&name).0)
    })
    .await
    .ok()
    .flatten()
}

/// `removeModel`: unload, then delete; a refused delete unloads once more and tries again.
struct Removed {
    ok: bool,
    status: u16,
    body: Option<Value>,
    unloaded: bool,
}

async fn remove_model(router: &crate::model_maint::router::Router, name: &str) -> Removed {
    let path = format!(
        "/models?model={}",
        crate::model_manager_scan::encode_component(name)
    );
    let delete = || async {
        router
            .request(reqwest::Method::DELETE, &path, None, None, ENGINE_WAIT)
            .await
    };
    let mut unloaded = router
        .unload(name, None)
        .await
        .map(|r| r.ok)
        .unwrap_or(false);
    let mut del = delete().await;
    if !matches!(&del, Ok(r) if r.ok) {
        if router
            .unload(name, None)
            .await
            .map(|r| r.ok)
            .unwrap_or(false)
        {
            unloaded = true;
        }
        del = delete().await;
    }
    match del {
        Ok(r) => Removed {
            ok: r.ok,
            status: r.status,
            body: r.body,
            unloaded,
        },
        Err(_) => Removed {
            ok: false,
            status: 502,
            body: None,
            unloaded,
        },
    }
}

/// Outcome of the file-deletion stage before removing the `models.ini` section.
enum FileStage {
    Deleted {
        unloaded: bool,
        files: Vec<DeletedFile>,
        freed_bytes: u64,
    },
    SectionOnly {
        unloaded: bool,
        reason: &'static str,
    },
    Reply(Answer),
}

async fn delete_preset_file(
    router: &crate::model_maint::router::Router,
    loader: &crate::model_manager_scan::Loader,
    name: &str,
    outside_models_folder: bool,
) -> FileStage {
    if outside_models_folder {
        let unloaded = router
            .unload(name, None)
            .await
            .map(|r| r.ok)
            .unwrap_or(false);
        return FileStage::SectionOnly {
            unloaded,
            reason: REASON_OUTSIDE_MODELS_FOLDER,
        };
    }
    if !loader.configured() {
        return FileStage::Reply(file_not_deletable(
            "This model's file cannot be deleted because the model manager is not configured.",
            false,
            false,
        ));
    }
    let Some(scan) = loader.fresh_scan().await else {
        return FileStage::Reply(file_not_deletable(
            "Could not reach the model manager to confirm this model's file. Try again shortly.",
            true,
            false,
        ));
    };
    let Some(scan_entry) = scan_entry_for(&scan, name) else {
        let unloaded = router
            .unload(name, None)
            .await
            .map(|r| r.ok)
            .unwrap_or(false);
        return FileStage::SectionOnly {
            unloaded,
            reason: REASON_FILE_NOT_FOUND,
        };
    };
    let Some(key) = scan_entry
        .get("key")
        .as_str()
        .filter(|k| is_safe_relative_path(k))
    else {
        return FileStage::Reply(file_not_deletable(FILE_NOT_DELETABLE_MSG, false, false));
    };
    let unloaded = router
        .unload(name, None)
        .await
        .map(|r| r.ok)
        .unwrap_or(false);
    let Some((status, body)) = loader.delete_files(key).await else {
        return FileStage::Reply(answer(
            502,
            &[
                ("error", json!("delete failed: model manager unreachable")),
                ("unloaded", json!(unloaded)),
            ],
        ));
    };
    if status.as_u16() == 409 {
        let detail = body
            .as_ref()
            .and_then(|b| b.get("detail").as_str().or_else(|| b.get("error").as_str()))
            .filter(|m| !m.is_empty())
            .map(slice300)
            .unwrap_or_else(|| FILE_NOT_DELETABLE_MSG.to_owned());
        return FileStage::Reply(file_not_deletable(&detail, true, unloaded));
    }
    if !status.is_success() {
        return FileStage::Reply(answer(
            502,
            &[
                (
                    "error",
                    json!(format!("delete failed: {}", status.as_u16())),
                ),
                ("unloaded", json!(unloaded)),
            ],
        ));
    }
    let Some(first) = body.as_ref().and_then(|b| match b.get("results") {
        JValue::Arr(items) => items.first(),
        _ => None,
    }) else {
        return FileStage::Reply(answer(
            502,
            &[
                ("error", json!("delete failed: unreadable response")),
                ("unloaded", json!(unloaded)),
            ],
        ));
    };
    if first.get("ok").as_bool() != Some(true) {
        let msg = first
            .get("message")
            .as_str()
            .filter(|m| !m.is_empty())
            .map(slice300)
            .unwrap_or_else(|| FILE_NOT_DELETABLE_MSG.to_owned());
        let lower = msg.to_ascii_lowercase();
        if lower.starts_with("not found") || lower == "model not found" {
            return FileStage::SectionOnly {
                unloaded,
                reason: REASON_FILE_NOT_FOUND,
            };
        }
        return FileStage::Reply(file_not_deletable(&msg, false, unloaded));
    }
    let mut freed_bytes = non_negative_u64(first.get("freed")).unwrap_or(0);
    let files = parse_deleted_files(first, scan_entry, freed_bytes);
    if freed_bytes == 0 && !files.is_empty() {
        freed_bytes = files.iter().map(|f| f.bytes).sum();
    }
    FileStage::Deleted {
        unloaded,
        files,
        freed_bytes,
    }
}

/// `user` is the signed-in administrator (the roles cleared for that account are the ones reported).
pub async fn run(app: &Arc<App>, user: &str, raw: &str) -> Answer {
    // Core: JSON.parse, then `!body.name`. A `null` body threw there; here it is `name required` like any
    // other body without a name.
    let Ok(body) = serde_json::from_str::<Value>(raw) else {
        return refuse(400, "invalid JSON");
    };
    let Some(name) = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
    else {
        return refuse(400, "name required");
    };
    let confirm_system = body.get("confirmSystem") == Some(&Value::Bool(true));
    let roles = crate::model_kind::roles_beside(app.config.sizing.presets_path());
    if crate::model_kind::is_system_model(&roles, name) && !confirm_system {
        return system_refusal();
    }
    // The sidecar names are Core's; when it cannot say, nothing is deleted.
    let Some(sidecars) = crate::model_state_routes::sidecar_names(app).await else {
        return sidecar_refusal(app, name);
    };
    if sidecars.contains(name.trim()) {
        return sidecar_refusal(app, name);
    }
    let maint = Arc::clone(&app.config.maint);
    let loader = &app.config.model_manager_scan;
    let (true, Some(router)) = (
        app.config.sizing.kind() == server_stats::Kind::LlamaCpp,
        maint.router.as_ref(),
    ) else {
        return refuse(404, "model management is disabled");
    };
    // A neutral id can still point at Laya's weights: the router's --model path as well.
    let listing = router.models(None).await.ok().filter(|l| l.ok);
    let Some(rows) = listing
        .as_ref()
        .and_then(|l| crate::model_maint::router::rows(&l.body))
    else {
        return refuse(409, NOT_CONFIRMED);
    };
    let row = rows
        .iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some(name));
    let row_path = row.and_then(crate::model_state_routes::listing_row_path);
    if row.is_some()
        && !confirm_system
        && crate::model_kind::is_system_model_at(&roles, name, row_path.as_deref())
    {
        return system_refusal();
    }
    // An unreadable installed list skips the existence check; the delete is attempted anyway.
    let installed = crate::model_state_routes::installed_cached(app).await.ok();
    let entry = installed
        .as_ref()
        .and_then(|l| l.iter().find(|m| m.get("name").as_str() == Some(name)));
    if installed.is_some() && entry.is_none() {
        return refuse(404, &format!("model not found: {name}"));
    }
    let missing_file = entry.is_some_and(|e| e.get("missingFile").as_bool() == Some(true));
    let source = row.and_then(|r| r.get("source").and_then(Value::as_str));
    let is_preset = source == Some("preset");
    let is_cache = source == Some("cache");

    let stage = if is_preset {
        let model_path = match row_path {
            Some(p) => Some(p),
            None => ini_model_path(app, name).await,
        };
        let outside = model_path
            .as_deref()
            .is_some_and(|p| !is_inside_models_folder(p));
        delete_preset_file(router, loader, name, outside).await
    } else {
        let removed = remove_model(router, name).await;
        if removed.ok {
            FileStage::Deleted {
                unloaded: removed.unloaded,
                files: Vec::new(),
                freed_bytes: value_freed_bytes(&removed.body),
            }
        } else if missing_file {
            FileStage::SectionOnly {
                unloaded: removed.unloaded,
                reason: REASON_FILE_NOT_FOUND,
            }
        } else if let Some((status, code, error, retryable)) =
            refusal_of(removed.status, &removed.body)
        {
            return answer(
                status,
                &[
                    ("error", json!(error)),
                    ("code", json!(code)),
                    ("retryable", json!(retryable)),
                    ("unloaded", json!(removed.unloaded)),
                ],
            );
        } else if body_mentions_not_removable(&removed.body)
            || (!is_cache && matches!(removed.status, 400 | 409 | 500))
        {
            return file_not_deletable(FILE_NOT_DELETABLE_MSG, false, removed.unloaded);
        } else {
            return answer(
                502,
                &[
                    ("error", json!(format!("delete failed: {}", removed.status))),
                    ("unloaded", json!(removed.unloaded)),
                ],
            );
        }
    };

    let (unloaded, file_deleted, files, freed_bytes, reason) = match stage {
        FileStage::Deleted {
            unloaded,
            files,
            freed_bytes,
        } => (unloaded, true, files, freed_bytes, None),
        FileStage::SectionOnly { unloaded, reason } => {
            (unloaded, false, Vec::new(), 0, Some(reason))
        }
        FileStage::Reply(reply) => return reply,
    };

    // The section goes only once the file is gone (or was already missing / outside the models folder),
    // with the router's re-read under the same hold.
    let mut refused = false;
    let mut preset_removed = false;
    let mut reloaded = false;
    if loader.configured() {
        let held = maint
            .write_presets_held(
                || async { loader.remove_section(name, false).await },
                |w| w.removed,
            )
            .await;
        match held {
            Ok((w, r)) => {
                preset_removed = w.removed;
                reloaded = r;
            }
            Err(_) => refused = true,
        }
    }
    if refused && !file_deleted {
        return answer(
            409,
            &[
                ("error", json!(PRESETS_BUSY)),
                ("code", json!("maintenance_held")),
                ("retryable", json!(true)),
                ("unloaded", json!(unloaded)),
            ],
        );
    }
    if !file_deleted && !preset_removed {
        let msg = if reason == Some(REASON_OUTSIDE_MODELS_FOLDER) {
            "This model's file is outside the models folder and its list entry could not be removed."
        } else {
            FILE_NOT_DELETABLE_MSG
        };
        return file_not_deletable(msg, false, unloaded);
    }
    // The model is gone: every auto-role that named it, the last-loaded default and the identity cache. A
    // failure here is not an answer (the file and/or section are already gone).
    let cleared = match app.config.data_dir.as_deref() {
        Some(dir) => crate::auto_roles_routes::clear_role_references(app, dir, user, name)
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };
    crate::auto_roles_routes::forget_model(app, name).await;
    if app.config.model_manager_scan_native {
        app.model_scan_cache.clear();
    }
    let mut pairs = vec![
        ("ok", json!(true)),
        ("unloaded", json!(unloaded)),
        ("rolesCleared", json!(cleared)),
        ("presetRemoved", json!(preset_removed)),
    ];
    if refused {
        pairs.push(("presetBusy", json!(true)));
    }
    if preset_removed {
        pairs.push(("presetsReloaded", json!(reloaded)));
    }
    pairs.push(("fileDeleted", json!(file_deleted)));
    pairs.push(("files", files_json(&files)));
    pairs.push(("freedBytes", json!(freed_bytes)));
    if let Some(reason) = reason {
        pairs.push(("reason", json!(reason)));
    }
    answer(200, &pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_models_folder_accepts_contained_and_rejects_escapes() {
        assert!(is_inside_models_folder("/models/a.gguf"));
        assert!(is_inside_models_folder("/models/sub/a.gguf"));
        assert!(is_inside_models_folder("a.gguf"));
        assert!(is_inside_models_folder("sub/a.gguf"));
        assert!(!is_inside_models_folder(""));
        assert!(!is_inside_models_folder("/models/"));
        assert!(!is_inside_models_folder("/models/."));
        assert!(!is_inside_models_folder("/models/../a.gguf"));
        assert!(!is_inside_models_folder("/models/sub/../a.gguf"));
        assert!(!is_inside_models_folder("/models-other/a.gguf"));
        assert!(!is_inside_models_folder("/library/a.gguf"));
        assert!(!is_inside_models_folder("/library/sub/a.gguf"));
        assert!(!is_inside_models_folder("/cache/models--o--r/a.gguf"));
        assert!(!is_inside_models_folder("../a.gguf"));
        assert!(!is_inside_models_folder("/models/a\0.gguf"));
    }

    #[test]
    fn detects_engine_not_removable_messages() {
        let nested = Some(json!({
            "error": { "message": "model name=foo is not removable (not from cache)" }
        }));
        assert!(body_mentions_not_removable(&nested));
        let flat = Some(json!({ "error": "model not from cache" }));
        assert!(body_mentions_not_removable(&flat));
        let other = Some(json!({ "error": "internal failure" }));
        assert!(!body_mentions_not_removable(&other));
        assert!(!body_mentions_not_removable(&None));
    }
}
