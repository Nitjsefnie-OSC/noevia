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
pub(crate) const PINNED_MODEL_CODE: &str = "pinned_model_protected";
const PINNED_MODEL_DELETE_REASON: &str = "The pinned brain model is protected from deletion.";
const PRESETS_BUSY: &str = "Models are busy, so nothing was changed. Try again shortly.";
const NOT_CONFIRMED: &str = "Could not confirm this is not a system model. Try again.";
const FILE_NOT_DELETABLE_CODE: &str = "fileNotDeletable";
const FILE_NOT_DELETABLE_MSG: &str = "This model's file cannot be deleted from here.";
const REASON_FILE_NOT_FOUND: &str = "fileNotFound";
const REASON_OUTSIDE_MODELS_FOLDER: &str = "outsideModelsFolder";
const GATE_CODES: [&str; 13] = [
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
    PINNED_MODEL_CODE,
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

fn pinned_refusal() -> Answer {
    answer(
        409,
        &[
            ("error", json!(PINNED_MODEL_DELETE_REASON)),
            ("code", json!(PINNED_MODEL_CODE)),
            ("retryable", json!(false)),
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

/// Normalize a container `model =` / `--model` path to a models-relative path (for example
/// `sub/model.gguf`). Returns `None` for empty paths, NUL bytes, `..` traversal segments, paths
/// resolving to `/models/` itself, or any root outside `/models/` (such as `/library/` or
/// `/mnt/...`). Relative paths without `..` resolve inside `/models/`
/// (`noevia-model-manager/src/sections/ini.rs`).
pub(crate) fn models_relative_path(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let rest = if trimmed.starts_with('/') {
        trimmed.strip_prefix("/models/")?
    } else {
        trimmed
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => return None,
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Whether a container `model =` / `--model` path strictly stays inside `/models/`.
#[cfg(test)]
pub(crate) fn is_inside_models_folder(path: &str) -> bool {
    models_relative_path(path).is_some()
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

/// Match a scan entry strictly by the preset's normalized models-relative path (`file` or `key`),
/// never by `modelId` or stem fallback. This prevents deleting an unrelated model when a section's
/// configured `model =` path is missing or collides with another file's `modelId`.
fn scan_entry_for_path<'a>(scan: &'a [JValue], expected_rel: &str) -> Option<&'a JValue> {
    scan.iter().find(|f| {
        let file_matches = f
            .get("file")
            .as_str()
            .and_then(models_relative_path)
            .as_deref()
            == Some(expected_rel);
        let key_matches = f
            .get("key")
            .as_str()
            .and_then(models_relative_path)
            .as_deref()
            == Some(expected_rel);
        file_matches || key_matches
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

/// What reading `models.ini` tells us about a preset section's `model =` path.
pub(crate) enum IniPathLookup {
    /// `LLAMACPP_PRESET_PATH` is unset or `models.ini` could not be read.
    Unreadable,
    /// `models.ini` was read, and no section matches `name`.
    SectionMissing,
    /// `models.ini` was read, `[name]` exists, and it has no explicit `model =` line
    /// (default `/models/{name}.gguf` per `noevia-model-manager/src/sections/ini.rs`).
    SectionDefault,
    /// `models.ini` was read, `[name]` exists, and it has an explicit `model = <value>`.
    Explicit(String),
}

/// Resolution of a preset's model path across both router `--model` and `models.ini`.
enum PresetPath {
    /// Both available sources agree (or only one exists and `models.ini` is readable) on this
    /// normalized models-relative path inside `/models/`.
    Inside(String),
    /// At least one source points outside `/models/` (including `..` traversal or `/library/`).
    Outside,
    /// Router and `models.ini` disagree on two different paths inside `/models/`.
    Disagreement,
    /// Neither source could confirm a safe path (or `models.ini` was unreadable).
    Unconfirmed,
}

pub(crate) async fn ini_model_lookup(app: &App, name: &str) -> IniPathLookup {
    let Some(path) = app
        .config
        .sizing
        .presets_path()
        .map(std::path::Path::to_path_buf)
    else {
        return IniPathLookup::Unreadable;
    };
    let name = name.to_owned();
    tokio::task::spawn_blocking(move || {
        let Ok(presets) = crate::model_sizing::read_presets(&path) else {
            return IniPathLookup::Unreadable;
        };
        if let Some(explicit) = presets.files(&name).0 {
            return IniPathLookup::Explicit(explicit);
        }
        if presets.has_section(&name) {
            IniPathLookup::SectionDefault
        } else {
            IniPathLookup::SectionMissing
        }
    })
    .await
    .unwrap_or(IniPathLookup::Unreadable)
}

async fn resolve_preset_path(app: &App, name: &str, row_path: Option<&str>) -> PresetPath {
    let ini = ini_model_lookup(app, name).await;
    let row_rel = match row_path {
        Some(p) => match models_relative_path(p) {
            Some(rel) => Some(rel),
            None => return PresetPath::Outside,
        },
        None => None,
    };
    let ini_rel = match &ini {
        IniPathLookup::Explicit(p) => match models_relative_path(p) {
            Some(rel) => Some(rel),
            None => return PresetPath::Outside,
        },
        IniPathLookup::SectionDefault => {
            match models_relative_path(&format!("/models/{name}.gguf")) {
                Some(rel) => Some(rel),
                None => return PresetPath::Unconfirmed,
            }
        }
        IniPathLookup::SectionMissing | IniPathLookup::Unreadable => None,
    };
    match (row_rel, ini_rel) {
        (Some(r), Some(i)) if r == i => PresetPath::Inside(r),
        (Some(_), Some(_)) => PresetPath::Disagreement,
        (Some(r), None) => match ini {
            // Do not trust router args alone when models.ini cannot be read (models.ini may have
            // been edited to point outside /models/ before the router reloaded).
            IniPathLookup::Unreadable => PresetPath::Unconfirmed,
            IniPathLookup::SectionMissing => PresetPath::Inside(r),
            IniPathLookup::Explicit(_) | IniPathLookup::SectionDefault => PresetPath::Unconfirmed,
        },
        (None, Some(i)) => PresetPath::Inside(i),
        (None, None) => PresetPath::Unconfirmed,
    }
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

/// Strips a trailing `-NNNNN-of-MMMMM.gguf` split-shard suffix so shard 2 matches shard 1
/// in the same directory when checking protected model paths.
fn shard_family_key(rel: &str) -> String {
    let Some(stem) = rel.strip_suffix(".gguf") else {
        return rel.to_owned();
    };
    // Expect `-NNNNN-of-MMMMM` at the end (e.g. `-00002-of-00002`).
    let Some((prefix, right)) = stem.rsplit_once("-of-") else {
        return rel.to_owned();
    };
    if right.is_empty() || !right.bytes().all(|b| b.is_ascii_digit()) {
        return rel.to_owned();
    }
    let Some((base, left)) = prefix.rsplit_once('-') else {
        return rel.to_owned();
    };
    if base.is_empty() || left.is_empty() || !left.bytes().all(|b| b.is_ascii_digit()) {
        return rel.to_owned();
    }
    format!("{base}.gguf")
}

/// Extracts `--model`, `--mmproj`, and `--model-draft` paths from a router row's `status.args`.
fn router_row_file_paths(row: &Value) -> Vec<String> {
    let Some(args) = row
        .get("status")
        .and_then(|s| s.get("args"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < args.len() {
        let flag = args.get(i).and_then(Value::as_str).unwrap_or("");
        if matches!(
            flag,
            "--model" | "-m" | "--mmproj" | "-mm" | "--model-draft" | "-md"
        ) {
            if let Some(val) = args
                .get(i + 1)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
            {
                out.push(val.to_owned());
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

/// Collects normalized relative paths, shard families, and canonical host paths for a set of
/// container paths (e.g. `/models/...`).
struct ProtectedPaths {
    rels: std::collections::HashSet<String>,
    families: std::collections::HashSet<String>,
    canonical: std::collections::HashSet<std::path::PathBuf>,
}

impl ProtectedPaths {
    fn new() -> Self {
        Self {
            rels: std::collections::HashSet::new(),
            families: std::collections::HashSet::new(),
            canonical: std::collections::HashSet::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.rels.is_empty() && self.canonical.is_empty()
    }

    fn insert(&mut self, sizing: &crate::model_sizing::Sizing, container_path: &str) {
        if let Some(rel) = models_relative_path(container_path) {
            self.families.insert(shard_family_key(&rel));
            self.rels.insert(rel);
        }
        if let Some((host_path, _)) = sizing.local_file_path(container_path) {
            if let Ok(canon) = std::fs::canonicalize(&host_path) {
                self.canonical.insert(canon);
            }
        }
    }

    fn matches(&self, sizing: &crate::model_sizing::Sizing, container_path: &str) -> bool {
        if let Some(rel) = models_relative_path(container_path) {
            if self.rels.contains(&rel) || self.families.contains(&shard_family_key(&rel)) {
                return true;
            }
        }
        if let Some((host_path, _)) = sizing.local_file_path(container_path) {
            if let Ok(canon) = std::fs::canonicalize(&host_path) {
                if self.canonical.contains(&canon) {
                    return true;
                }
            }
        }
        false
    }
}

fn scan_entry_names(entry: &JValue) -> Vec<&str> {
    let mut names = Vec::new();
    if let Some(id) = entry
        .get("modelId")
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        names.push(id);
    }
    if let JValue::Arr(sections) = entry.get("sections") {
        for s in sections.iter().filter_map(JValue::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                names.push(t);
            }
        }
    }
    names
}

fn scan_entry_matches_pinned(
    maint: &crate::model_maint::Maint,
    pinned_aliases: &[String],
    entry: &JValue,
) -> bool {
    if maint.pinned_brain_model.is_none() {
        return false;
    }
    scan_entry_names(entry)
        .into_iter()
        .any(|t| maint.is_pinned_brain(t) || pinned_aliases.iter().any(|a| a == t))
}

struct DeleteGuards<'a> {
    pinned_aliases: &'a [String],
    sidecars: &'a std::collections::HashSet<String>,
    roles: &'a std::collections::HashMap<String, String>,
    confirm_system: bool,
    other_loaded: &'a std::collections::HashSet<String>,
}

async fn delete_preset_file(
    app: &App,
    maint: &crate::model_maint::Maint,
    router: &crate::model_maint::router::Router,
    loader: &crate::model_manager_scan::Loader,
    name: &str,
    preset_path: PresetPath,
    guards: &DeleteGuards<'_>,
) -> FileStage {
    let expected_rel = match preset_path {
        PresetPath::Outside => {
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
        PresetPath::Disagreement => {
            return FileStage::Reply(file_not_deletable(
                "This model's configured path disagrees with the running engine; nothing was deleted.",
                false,
                false,
            ));
        }
        PresetPath::Unconfirmed => {
            return FileStage::Reply(file_not_deletable(
                "Could not confirm this model's file path inside the models folder; nothing was deleted.",
                true,
                false,
            ));
        }
        PresetPath::Inside(rel) => rel,
    };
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
    let Some(scan_entry) = scan_entry_for_path(&scan, &expected_rel) else {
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
    if scan_entry_matches_pinned(maint, guards.pinned_aliases, scan_entry) {
        return FileStage::Reply(pinned_refusal());
    }
    for entry_name in scan_entry_names(scan_entry) {
        if guards.sidecars.contains(entry_name) {
            return FileStage::Reply(sidecar_refusal(app, entry_name));
        }
        if !guards.confirm_system && crate::model_kind::is_system_model(guards.roles, entry_name) {
            return FileStage::Reply(system_refusal());
        }
        if guards.other_loaded.contains(entry_name) {
            return FileStage::Reply(file_not_deletable(
                "A loaded model uses this file — unload it first.",
                true,
                false,
            ));
        }
    }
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
        freed_bytes = files
            .iter()
            .fold(0u64, |acc, f| acc.saturating_add(f.bytes));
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
    if app.config.maint.is_pinned_brain(name) {
        return pinned_refusal();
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
    let mut pinned_aliases: Vec<String> = Vec::new();
    if maint.pinned_brain_model.is_some() {
        let matched_rows: Vec<&Value> = rows
            .iter()
            .filter(|m| crate::model_maint::Maint::row_matches_name(m, name))
            .collect();
        if matched_rows.iter().any(|m| maint.is_pinned_brain_row(m)) {
            return pinned_refusal();
        }
        let norm_path = |p: &str| models_relative_path(p).unwrap_or_else(|| p.trim().to_owned());
        let mut pinned_paths: Vec<String> = Vec::new();
        for r in rows {
            if maint.is_pinned_brain_row(r) {
                if let Some(id) = r.get("id").and_then(Value::as_str) {
                    let t = id.trim();
                    if !t.is_empty() {
                        pinned_aliases.push(t.to_owned());
                    }
                }
                if let Some(aliases) = r.get("aliases").and_then(Value::as_array) {
                    for a in aliases.iter().filter_map(Value::as_str) {
                        let t = a.trim();
                        if !t.is_empty() {
                            pinned_aliases.push(t.to_owned());
                        }
                    }
                }
                if let Some(p) = crate::model_state_routes::listing_row_path(r) {
                    pinned_paths.push(norm_path(&p));
                }
            }
        }
        for r in &matched_rows {
            if let Some(p) = crate::model_state_routes::listing_row_path(r) {
                let np = norm_path(&p);
                if pinned_paths.iter().any(|pp| pp == &np) {
                    return pinned_refusal();
                }
            }
        }
    }
    // An unreadable installed list skips the existence check only when the router itself confirmed
    // the row; when `row` is absent, fail closed rather than deleting without confirming protection.
    let installed = crate::model_state_routes::installed_cached(app).await.ok();
    if row.is_none() && installed.is_none() {
        return refuse(409, NOT_CONFIRMED);
    }
    let entry = installed
        .as_ref()
        .and_then(|l| l.iter().find(|m| m.get("name").as_str() == Some(name)));
    let pending_preset =
        row.is_none() && entry.is_some_and(|e| e.get("pendingReload").as_bool() == Some(true));
    let other_loaded: std::collections::HashSet<String> =
        crate::model_maint::reload::live_ids(rows)
            .into_iter()
            .filter(|id| id != name)
            .collect();
    if pending_preset {
        let ini_path = match ini_model_lookup(app, name).await {
            IniPathLookup::Explicit(p) => p,
            IniPathLookup::SectionDefault => format!("/models/{name}.gguf"),
            IniPathLookup::SectionMissing | IniPathLookup::Unreadable => {
                return file_not_deletable(
                    "Could not confirm this model's file path inside the models folder; nothing was deleted.",
                    true,
                    false,
                );
            }
        };
        if !confirm_system
            && crate::model_kind::is_system_model_at(&roles, name, Some(ini_path.as_str()))
        {
            return system_refusal();
        }
        let sizing = Arc::clone(&app.config.sizing);
        let pinned_name = maint.pinned_brain_model.clone();
        let presets_path = sizing.presets_path().map(std::path::Path::to_path_buf);
        let rows_clone = rows.to_vec();
        let sidecars_clone = sidecars.clone();
        let other_loaded_clone = other_loaded.clone();
        let target_path = ini_path.clone();
        let maint_for_check = Arc::clone(&maint);
        let protection = tokio::task::spawn_blocking(move || {
            let presets = presets_path
                .as_deref()
                .and_then(|p| crate::model_sizing::read_presets(p).ok());
            // 1. Pinned brain protection (router rows + models.ini + shards + mmproj + draft).
            if let Some(pinned) = pinned_name.as_deref() {
                let mut pinned_set = ProtectedPaths::new();
                for r in &rows_clone {
                    if maint_for_check.is_pinned_brain_row(r) {
                        for p in router_row_file_paths(r) {
                            pinned_set.insert(&sizing, &p);
                        }
                    }
                }
                if let Some(pr) = presets.as_ref() {
                    let (m, mm) = pr.files(pinned);
                    if let Some(p) = m {
                        pinned_set.insert(&sizing, &p);
                    }
                    if let Some(p) = mm {
                        pinned_set.insert(&sizing, &p);
                    }
                    if let Some(p) = pr.draft_file(pinned) {
                        pinned_set.insert(&sizing, &p);
                    }
                }
                // Fail closed if a pinned brain is configured but none of its paths could be resolved.
                if pinned_set.is_empty() || pinned_set.matches(&sizing, &target_path) {
                    return Some("pinned");
                }
            }
            // 2. Sidecar model file protection.
            let mut sidecar_set = ProtectedPaths::new();
            for r in &rows_clone {
                if r.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| sidecars_clone.contains(id.trim()))
                {
                    for p in router_row_file_paths(r) {
                        sidecar_set.insert(&sizing, &p);
                    }
                }
            }
            if let Some(pr) = presets.as_ref() {
                for sc in &sidecars_clone {
                    let (m, mm) = pr.files(sc);
                    if let Some(p) = m {
                        sidecar_set.insert(&sizing, &p);
                    }
                    if let Some(p) = mm {
                        sidecar_set.insert(&sizing, &p);
                    }
                }
            }
            if sidecar_set.matches(&sizing, &target_path) {
                return Some("sidecar");
            }
            // 3. Loaded non-pinned model file protection.
            let mut loaded_set = ProtectedPaths::new();
            for r in &rows_clone {
                if r.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| other_loaded_clone.contains(id))
                {
                    for p in router_row_file_paths(r) {
                        loaded_set.insert(&sizing, &p);
                    }
                }
            }
            if loaded_set.matches(&sizing, &target_path) {
                return Some("loaded");
            }
            None
        })
        .await
        .unwrap_or(Some("unconfirmed"));
        match protection {
            Some("pinned") => return pinned_refusal(),
            Some("sidecar") => return sidecar_refusal(app, name),
            Some("loaded") => {
                return file_not_deletable(
                    "A loaded model uses this file — unload it first.",
                    true,
                    false,
                );
            }
            Some(_) => return refuse(409, NOT_CONFIRMED),
            None => {}
        }
    }
    if row.is_some()
        && !confirm_system
        && crate::model_kind::is_system_model_at(&roles, name, row_path.as_deref())
    {
        return system_refusal();
    }
    if installed.is_some() && entry.is_none() {
        return refuse(404, &format!("model not found: {name}"));
    }
    let missing_file = entry.is_some_and(|e| e.get("missingFile").as_bool() == Some(true));
    let source = row.and_then(|r| r.get("source").and_then(Value::as_str));
    let is_preset = source == Some("preset") || pending_preset;
    let is_cache = source == Some("cache");

    let guards = DeleteGuards {
        pinned_aliases: &pinned_aliases,
        sidecars: &sidecars,
        roles: &roles,
        confirm_system,
        other_loaded: &other_loaded,
    };
    let stage = if is_preset {
        let preset_path = resolve_preset_path(app, name, row_path.as_deref()).await;
        delete_preset_file(app, &maint, router, loader, name, preset_path, &guards).await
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
    #[allow(clippy::unwrap_used)]
    fn scan_entry_for_path_requires_exact_relative_path_match() {
        let scan = vec![
            js_json::wtf16::parse(
                r#"{"key":"dir-b/foo.gguf","file":"dir-b/foo.gguf","modelId":"foo","sections":["foo"]}"#,
            )
            .unwrap(),
            js_json::wtf16::parse(
                r#"{"key":"dir-c/bar.gguf","file":"dir-c/bar-00001-of-00002.gguf","modelId":"bar","sections":["other"]}"#,
            )
            .unwrap(),
        ];
        // Missing dir-a/foo-v2.gguf must NOT match dir-b/foo.gguf despite matching modelId/sections.
        assert!(scan_entry_for_path(&scan, "dir-a/foo-v2.gguf").is_none());
        // Exact match succeeds.
        assert_eq!(
            scan_entry_for_path(&scan, "dir-b/foo.gguf").and_then(|e| e.get("key").as_str()),
            Some("dir-b/foo.gguf")
        );
        // Sharded model matches by shard-1 file path or key.
        assert_eq!(
            scan_entry_for_path(&scan, "dir-c/bar-00001-of-00002.gguf")
                .and_then(|e| e.get("key").as_str()),
            Some("dir-c/bar.gguf")
        );
        assert_eq!(
            scan_entry_for_path(&scan, "dir-c/bar.gguf").and_then(|e| e.get("key").as_str()),
            Some("dir-c/bar.gguf")
        );
    }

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

    #[tokio::test]
    #[allow(clippy::unwrap_used, clippy::indexing_slicing)]
    async fn delete_model_refuses_pinned_brain_and_leaves_unset_unchanged() {
        use axum::{body::Body, http::Request, http::Response};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let engine_calls = Arc::new(AtomicUsize::new(0));
        let engine_calls_srv = Arc::clone(&engine_calls);
        let engine_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine_base = format!("http://{}", engine_listener.local_addr().unwrap());
        let engine_router = axum::Router::new().fallback(move |req: Request<Body>| {
            let calls = Arc::clone(&engine_calls_srv);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                let path = req.uri().path().to_owned();
                let body = if path == "/models" && req.method() == "GET" {
                    r#"{"data":[{"id":"synthetic-brain","source":"cache","status":{"value":"loaded"}}]}"#
                } else {
                    r#"{"success":true}"#
                };
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap()
            }
        });
        let engine_srv = crate::egress::spawn_in_context(async move {
            axum::serve(engine_listener, engine_router).await.unwrap();
        });

        let core_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let core_base = format!("http://{}", core_listener.local_addr().unwrap());
        let core_router = axum::Router::new().fallback(move |req: Request<Body>| async move {
            let path = req.uri().path().to_owned();
            let body = if path == "/internal/models/facts" {
                r#"{"sidecarNames":[]}"#
            } else {
                r#"{"ok":true}"#
            };
            Response::builder()
                .status(200)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap()
        });
        let core_srv = crate::egress::spawn_in_context(async move {
            axum::serve(core_listener, core_router).await.unwrap();
        });

        let make_app = |pinned: Option<&str>| {
            let dir = tempfile::tempdir().unwrap();
            let db = server_store::rusqlite::Connection::open(server_store::db_path(dir.path()))
                .unwrap();
            db.execute_batch(include_str!(
                "../../../crates/server-store/tests/fixtures/node-schema.sql"
            ))
            .unwrap();
            drop(db);
            let data = dir.path().to_string_lossy().into_owned();
            let cfg = crate::config::Config::from_lookup(|k| match k {
                "NOEVIA_LEGACY_UPSTREAM" => Some(core_base.clone()),
                "NOEVIA_PROJECT_STORE_TOKEN" => {
                    Some("synthetic-store-token-0123456789abcdef".into())
                }
                "UI_DATA_DIR" => Some(data.clone()),
                "MODEL_MANAGER_KIND" => Some("llamacpp".into()),
                "MODEL_MANAGER_BASE_URL" => Some(engine_base.clone()),
                "NOEVIA_PINNED_BRAIN_MODEL" => pinned.map(str::to_owned),
                _ => None,
            })
            .unwrap();
            (dir, App::new(cfg))
        };

        // 1. Pinned brain set: delete is refused 409 pinned_model_protected even if allowPinnedUnload is sent,
        //    with ZERO calls to the engine router (neither unload nor delete).
        let (_dir_pinned, app_pinned) = make_app(Some("  synthetic-brain  "));
        for raw in [
            r#"{"name":"synthetic-brain"}"#,
            r#"{"name":"synthetic-brain","allowPinnedUnload":true}"#,
        ] {
            let reply = run(&app_pinned, "admin-1", raw).await;
            assert_eq!(reply.status, 409);
            let parsed: Value = serde_json::from_str(&reply.body).unwrap();
            assert_eq!(parsed["code"], "pinned_model_protected");
            assert_eq!(parsed["retryable"], false);
        }
        assert_eq!(
            engine_calls.load(Ordering::SeqCst),
            0,
            "pinned delete must never call router unload or delete"
        );

        // 2. Unset NOEVIA_PINNED_BRAIN_MODEL: exact baseline delete behavior proceeds to router.
        let (_dir_unset, app_unset) = make_app(None);
        let reply = run(&app_unset, "admin-1", r#"{"name":"synthetic-brain"}"#).await;
        assert_eq!(reply.status, 200);
        assert!(engine_calls.load(Ordering::SeqCst) > 0);

        engine_srv.abort();
        core_srv.abort();
    }

    #[tokio::test]
    #[allow(clippy::unwrap_used, clippy::indexing_slicing)]
    async fn delete_model_refuses_router_alias_and_shared_gguf_preset() {
        use axum::{body::Body, http::Request, http::Response};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mutating_calls = Arc::new(AtomicUsize::new(0));
        let mutating_engine = Arc::clone(&mutating_calls);
        let engine_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine_base = format!("http://{}", engine_listener.local_addr().unwrap());
        let engine_router = axum::Router::new().fallback(move |req: Request<Body>| {
            let mutating = Arc::clone(&mutating_engine);
            async move {
                let path = req.uri().path().to_owned();
                if path == "/models" && req.method() == "GET" {
                    return Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"data":[
                                {"id":"synthetic-brain","source":"preset","aliases":["brain-alias"],"status":{"value":"loaded","args":["--model","/models/shared-brain.gguf"]}},
                                {"id":"alt-shared","source":"preset","status":{"value":"unloaded","args":["--model","/models/shared-brain.gguf"]}},
                                {"id":"alt-scan-only","source":"preset","status":{"value":"unloaded","args":["--model","/models/scan-brain.gguf"]}}
                            ]}"#,
                        ))
                        .unwrap();
                }
                mutating.fetch_add(1, Ordering::SeqCst);
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"success":true}"#))
                    .unwrap()
            }
        });
        let engine_srv = crate::egress::spawn_in_context(async move {
            axum::serve(engine_listener, engine_router).await.unwrap();
        });

        let mutating_loader = Arc::clone(&mutating_calls);
        let loader_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let loader_base = format!("http://{}", loader_listener.local_addr().unwrap());
        let loader_router = axum::Router::new().fallback(move |req: Request<Body>| {
            let mutating = Arc::clone(&mutating_loader);
            async move {
                if req.method() == "GET" && req.uri().path() == "/api/v1/models" {
                    return Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"models":[{"key":"scan-brain.gguf","file":"scan-brain.gguf","modelId":"synthetic-brain","sections":["synthetic-brain","alt-scan-only"]}]}"#,
                        ))
                        .unwrap();
                }
                mutating.fetch_add(1, Ordering::SeqCst);
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"results":[{"ok":true}]}"#))
                    .unwrap()
            }
        });
        let loader_srv = crate::egress::spawn_in_context(async move {
            axum::serve(loader_listener, loader_router).await.unwrap();
        });

        let core_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let core_base = format!("http://{}", core_listener.local_addr().unwrap());
        let core_router = axum::Router::new().fallback(move |req: Request<Body>| async move {
            let body = if req.uri().path() == "/internal/models/facts" {
                r#"{"sidecarNames":[]}"#
            } else {
                r#"{"ok":true}"#
            };
            Response::builder()
                .status(200)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap()
        });
        let core_srv = crate::egress::spawn_in_context(async move {
            axum::serve(core_listener, core_router).await.unwrap();
        });

        let dir = tempfile::tempdir().unwrap();
        let ini = dir.path().join("models.ini");
        std::fs::write(
            &ini,
            "version = 1\n[synthetic-brain]\nmodel = /models/shared-brain.gguf\n[alt-shared]\nmodel = /models/shared-brain.gguf\n[alt-scan-only]\nmodel = /models/scan-brain.gguf\n",
        )
        .unwrap();
        let db =
            server_store::rusqlite::Connection::open(server_store::db_path(dir.path())).unwrap();
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))
        .unwrap();
        drop(db);
        let data = dir.path().to_string_lossy().into_owned();
        let cfg = crate::config::Config::from_lookup(|k| match k {
            "NOEVIA_LEGACY_UPSTREAM" => Some(core_base.clone()),
            "NOEVIA_PROJECT_STORE_TOKEN" => Some("synthetic-store-token-0123456789abcdef".into()),
            "UI_DATA_DIR" => Some(data.clone()),
            "MODEL_MANAGER_KIND" => Some("llamacpp".into()),
            "MODEL_MANAGER_BASE_URL" => Some(engine_base.clone()),
            "MODEL_LOADER_URL" => Some(loader_base.clone()),
            "LLAMACPP_PRESET_PATH" => Some(ini.display().to_string()),
            "NOEVIA_PINNED_BRAIN_MODEL" => Some("synthetic-brain".into()),
            _ => None,
        })
        .unwrap();
        let app = App::new(cfg);

        // 1. Deleting via router alias -> 409 pinned_model_protected.
        // 2. Deleting alternate preset sharing the same router --model path -> 409 pinned_model_protected.
        // 3. Deleting alternate preset whose scan entry lists synthetic-brain in sections/modelId -> 409 pinned_model_protected.
        for target in ["brain-alias", "alt-shared", "alt-scan-only"] {
            let reply = run(&app, "admin-1", &format!(r#"{{"name":"{target}"}}"#)).await;
            assert_eq!(reply.status, 409, "target {target}: {}", reply.body);
            let parsed: Value = serde_json::from_str(&reply.body).unwrap();
            assert_eq!(parsed["code"], "pinned_model_protected");
            assert_eq!(parsed["retryable"], false);
        }
        assert_eq!(
            mutating_calls.load(Ordering::SeqCst),
            0,
            "neither router unload/delete nor model-loader file delete may fire"
        );

        engine_srv.abort();
        loader_srv.abort();
        core_srv.abort();
    }
}
