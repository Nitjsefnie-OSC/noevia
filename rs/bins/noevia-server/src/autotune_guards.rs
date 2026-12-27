//! Auto-tune hands-off guards (D28 Phase 2): exclude draft helpers and hand-tuned models
//! everywhere a tune scans, starts, queues, resumes, or applies settings.
//!
//! Protected categories:
//! - [`Protection::DraftHelper`] (`"Draft helper model"`):
//!   1. Referenced as another section's draft target in `models.ini` (`model-draft`, `md`,
//!      `LLAMA_ARG_MODEL_DRAFT`, `spec-draft-model`, `draft-model`, `dflash-model`,
//!      `dflash2-model`, or a non-boolean `draft-dflash2` target).
//!   2. Marked with a draft helper role in `models.roles.json` (`draft`, `drafter`,
//!      `draft-helper`, `speculative-draft`, `dflash`, `dspark`).
//!   3. GGUF header metadata identifies a standalone drafter architecture (`dflash`, `dspark`,
//!      `mtp`, `eagle`, `general.type = drafter/draft`, etc.).
//!   4. Model name or filename carries an unambiguous draft-only marker (`dspark`, `dflash`,
//!      `dflash2`, `drafter`, `draft`, `eagle3`, or standalone/leading `mtp` helper token).
//! - [`Protection::HandTuned`] (`"Set up by hand"`):
//!   1. Explicit `autotune = off` (or `false` / `0` / `no`, case-insensitive, trimmed) in the
//!      model's section (or inherited from `[*]` unless explicitly re-enabled in the section).
//!   2. Custom hand-tuned keys in the model's `models.ini` section: `draft-dflash2` (or
//!      `spec-type = draft-dflash2`), `override-tensor` (`ot`, `LLAMA_ARG_OVERRIDE_TENSOR`),
//!      `tensor-split` (`ts`, `LLAMA_ARG_TENSOR_SPLIT`), or any `env.*` key.

use crate::model_header_kind::{self, ModelKind};
use crate::model_maint::Maint;
use crate::model_sizing::Sizing;
use js_json::{wtf16, JValue};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const DRAFT_HELPER_REASON: &str = "Draft helper model";
pub const HAND_TUNED_REASON: &str = "Set up by hand";
const TUNED_REASON: &str = "Current tune already applied";

/// Why a model is off-limits to Auto-Tune.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    DraftHelper,
    HandTuned,
}

impl Protection {
    pub const fn reason(self) -> &'static str {
        match self {
            Protection::DraftHelper => DRAFT_HELPER_REASON,
            Protection::HandTuned => HAND_TUNED_REASON,
        }
    }
}

/// A parsed `models.ini` section keeping every raw `key = value` entry (including non-editable
/// custom keys such as `autotune`, `draft-dflash2`, `override-tensor`, `tensor-split`,
/// `model-draft`, and `env.*`).
#[derive(Debug, Clone)]
pub struct IniSection {
    pub name: String,
    pub entries: Vec<(String, String)>,
}

/// Joins logical lines ending in `\` and strips `\r` while keeping section order intact.
fn logical_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut continuing = false;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed_start = line.trim_start();
        if !continuing && (trimmed_start.starts_with(';') || trimmed_start.starts_with('#')) {
            continue;
        }
        if let Some(prefix) = line.strip_suffix('\\') {
            current.push_str(prefix);
            continuing = true;
        } else {
            if continuing {
                current.push_str(line);
                out.push(std::mem::take(&mut current));
                continuing = false;
            } else {
                out.push(line.to_owned());
            }
        }
    }
    if continuing && !current.is_empty() {
        out.push(current);
    }
    out
}

fn parse_header(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('[')?;
    let end = rest.find(']')?;
    if end == 0 {
        return None;
    }
    let name = rest[..end].trim();
    if name.is_empty() {
        return None;
    }
    let after = rest[end + 1..].trim_start();
    if after.is_empty() || after.starts_with(';') || after.starts_with('#') {
        Some(name)
    } else {
        None
    }
}

fn parse_entry(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
        return None;
    }
    let (k, v) = trimmed.split_once('=')?;
    let key = k.trim();
    if key.is_empty() {
        return None;
    }
    Some((key.to_owned(), v.trim().to_owned()))
}

/// Strips trailing inline `;...` or `#...` comments preceded by whitespace.
fn strip_inline_comment(value: &str) -> &str {
    let bytes = value.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if (b == b';' || b == b'#')
            && (i == 0
                || bytes
                    .get(i.saturating_sub(1))
                    .is_some_and(u8::is_ascii_whitespace))
        {
            return value.get(..i).unwrap_or(value).trim();
        }
    }
    value.trim()
}

fn unquote(value: &str) -> &str {
    let v = value.trim();
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

/// Parses all sections from raw `models.ini` text.
pub fn parse_ini_sections(text: &str) -> Vec<IniSection> {
    let mut sections: Vec<IniSection> = Vec::new();
    for line in logical_lines(text) {
        if let Some(name) = parse_header(&line) {
            sections.push(IniSection {
                name: name.to_owned(),
                entries: Vec::new(),
            });
        } else if let Some(current) = sections.last_mut() {
            if let Some(entry) = parse_entry(&line) {
                current.entries.push(entry);
            }
        }
    }
    sections
}

fn normalized_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.starts_with("env.") {
        return lower;
    }
    lower
        .strip_prefix("--")
        .or_else(|| lower.strip_prefix('-'))
        .unwrap_or(&lower)
        .to_owned()
}

fn is_bool_literal(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "on" | "off" | "true" | "false" | "1" | "0" | "yes" | "no"
    )
}

fn parse_bool(v: &str) -> Option<bool> {
    match strip_inline_comment(v).to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Some(true),
        "off" | "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// Normalizes a POSIX-like model path for draft-target comparisons.
fn normalize_path_key(raw: &str) -> String {
    let clean = unquote(strip_inline_comment(raw)).trim();
    let mut parts = Vec::new();
    for seg in clean.split('/') {
        match seg {
            "" | "." => {}
            s => parts.push(s),
        }
    }
    if clean.starts_with('/') {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

fn strip_mount_prefix(path: &str) -> &str {
    for prefix in ["/models/", "/library/", "/cache/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return rest;
        }
    }
    path.trim_start_matches('/')
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn path_matches_target(target_raw: &str, model_id: &str, model_path: Option<&str>) -> bool {
    let target_clean = unquote(strip_inline_comment(target_raw)).trim();
    if target_clean.is_empty() {
        return false;
    }
    if target_clean == model_id.trim() {
        return true;
    }
    let Some(mpath) = model_path.filter(|p| !p.trim().is_empty()) else {
        return false;
    };
    let t_norm = normalize_path_key(target_clean);
    let m_norm = normalize_path_key(mpath);
    if t_norm.is_empty() || m_norm.is_empty() {
        return false;
    }
    if t_norm == m_norm {
        return true;
    }
    let t_rel = strip_mount_prefix(&t_norm);
    let m_rel = strip_mount_prefix(&m_norm);
    if !t_rel.is_empty() && t_rel == m_rel {
        return true;
    }
    // Bare filename reference matches the model file's basename.
    if !t_norm.contains('/') && basename(&m_norm) == t_norm {
        return true;
    }
    false
}

fn section_model_path(section: &IniSection) -> Option<String> {
    let mut path = None;
    for (k, v) in &section.entries {
        let key = normalized_key(k);
        if matches!(key.as_str(), "model" | "m" | "llama_arg_model") {
            let clean = unquote(strip_inline_comment(v)).trim();
            if !clean.is_empty() {
                path = Some(clean.to_owned());
            }
        }
    }
    path
}

fn is_referenced_draft_helper(
    sections: &[IniSection],
    model_id: &str,
    model_path: Option<&str>,
) -> bool {
    for section in sections {
        if section.name == model_id {
            continue;
        }
        for (k, v) in &section.entries {
            let key = normalized_key(k);
            let is_draft_target_key =
                matches!(
                    key.as_str(),
                    "model-draft"
                        | "md"
                        | "llama_arg_model_draft"
                        | "spec-draft-model"
                        | "draft-model"
                        | "dflash-model"
                        | "dflash2-model"
                ) || (matches!(key.as_str(), "draft-dflash2" | "llama_arg_draft_dflash2")
                    && !is_bool_literal(strip_inline_comment(v)));
            if is_draft_target_key && path_matches_target(v, model_id, model_path) {
                return true;
            }
        }
    }
    false
}

fn is_draft_role(roles: &HashMap<String, String>, model_id: &str) -> bool {
    roles.get(model_id.trim()).is_some_and(|role| {
        matches!(
            role.trim().to_ascii_lowercase().as_str(),
            "draft" | "drafter" | "draft-helper" | "speculative-draft" | "dflash" | "dspark"
        )
    })
}

fn tokens_of(s: &str) -> Vec<String> {
    let stem = s
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or(s)
        .trim_end_matches(".gguf")
        .trim_end_matches(".GGUF");
    stem.split(['-', '_', '.', '/', ' '])
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect()
}

fn has_draft_only_name_marker(text: &str) -> bool {
    let tokens = tokens_of(text);
    if tokens.is_empty() {
        return false;
    }
    if tokens.iter().any(|t| {
        matches!(
            t.as_str(),
            "dspark" | "dflash" | "dflash2" | "drafter" | "draft" | "eagle3"
        )
    }) {
        return true;
    }
    // Standalone or prefix `mtp` draft-helper names (`mtp`, `mtp-*`, `*-mtp-head`, `*-mtp-helper`),
    // without false-positiving on full chat models that merely advertise an embedded MTP head.
    if tokens.first().is_some_and(|t| t == "mtp") {
        return true;
    }
    if tokens.iter().any(|t| t == "mtp")
        && tokens
            .iter()
            .any(|t| matches!(t.as_str(), "head" | "helper" | "speculator"))
    {
        return true;
    }
    false
}

fn section_autotune_flag(section: &IniSection) -> Option<bool> {
    let mut setting = None;
    for (k, v) in &section.entries {
        if normalized_key(k) == "autotune" {
            if let Some(b) = parse_bool(v) {
                setting = Some(b);
            }
        }
    }
    setting
}

fn section_has_hand_tuned_keys(section: &IniSection) -> bool {
    for (k, v) in &section.entries {
        let key = normalized_key(k);
        let val = strip_inline_comment(v).trim();
        if key.starts_with("env.") && key.len() > 4 {
            return true;
        }
        if matches!(
            key.as_str(),
            "draft-dflash2"
                | "llama_arg_draft_dflash2"
                | "override-tensor"
                | "ot"
                | "llama_arg_override_tensor"
                | "tensor-split"
                | "ts"
                | "llama_arg_tensor_split"
        ) && !val.is_empty()
        {
            return true;
        }
        if key == "spec-type" && val.eq_ignore_ascii_case("draft-dflash2") {
            return true;
        }
    }
    false
}

fn section_consumes_drafter(section: &IniSection) -> bool {
    for (k, v) in &section.entries {
        let key = normalized_key(k);
        let val = strip_inline_comment(v).trim();
        if val.is_empty() {
            continue;
        }
        if matches!(
            key.as_str(),
            "model-draft"
                | "md"
                | "llama_arg_model_draft"
                | "spec-draft-model"
                | "draft-model"
                | "dflash-model"
                | "dflash2-model"
                | "draft-dflash2"
                | "llama_arg_draft_dflash2"
        ) {
            return true;
        }
        if key == "spec-type" && val.eq_ignore_ascii_case("draft-dflash2") {
            return true;
        }
    }
    false
}

/// Pure classification of one model given parsed `models.ini` sections, explicit roles,
/// effective model path, and optional GGUF header kind.
pub fn classify_parsed(
    sections: &[IniSection],
    roles: &HashMap<String, String>,
    model_id: &str,
    router_path: Option<&str>,
    gguf_kind: Option<ModelKind>,
) -> Option<Protection> {
    let own = sections.iter().find(|s| s.name == model_id);
    let own_path = own.and_then(section_model_path);
    let effective_path = router_path
        .filter(|p| !p.trim().is_empty())
        .or(own_path.as_deref());

    // 1. Draft helpers always win (never offered or tuned, even if custom keys are also present).
    // Note: name-based draft detection is skipped when the section itself configures a drafter
    // (e.g., a main chat section named `...-dflash2` that sets `draft-dflash2 = ...`), so main
    // models using DFlash2 are classified as `HandTuned` rather than `DraftHelper`.
    let consumes_drafter = own.is_some_and(section_consumes_drafter);
    let name_marks_draft = !consumes_drafter
        && (has_draft_only_name_marker(model_id)
            || effective_path.is_some_and(has_draft_only_name_marker));
    if is_referenced_draft_helper(sections, model_id, effective_path)
        || is_draft_role(roles, model_id)
        || gguf_kind == Some(ModelKind::Drafter)
        || name_marks_draft
    {
        return Some(Protection::DraftHelper);
    }

    // 2. Hand-tuned models: explicit `autotune = off` (section or inherited from `[*]` unless
    //    re-enabled in section) or any custom hand-tuned key in the section.
    let global_flag = sections
        .iter()
        .find(|s| s.name == "*")
        .and_then(section_autotune_flag);
    let own_flag = own.and_then(section_autotune_flag);
    let effective_flag = own_flag.or(global_flag);
    if effective_flag == Some(false) {
        return Some(Protection::HandTuned);
    }
    if own.is_some_and(section_has_hand_tuned_keys) {
        return Some(Protection::HandTuned);
    }

    None
}

/// Resolves a GGUF file's header kind from either `Sizing`'s mounts or `models_root`
/// (strictly regular file, no symlink escape).
fn header_kind_for(
    sizing: &Sizing,
    models_root: Option<&Path>,
    models_prefix: Option<&str>,
    container_path: &str,
) -> Option<ModelKind> {
    if let Some(kind) = model_header_kind::cached_header_kind(sizing, container_path) {
        return Some(kind);
    }
    let root = models_root?;
    let canon_root = std::fs::canonicalize(root).ok()?;
    let rel = match models_prefix {
        Some(prefix) => container_path
            .strip_prefix(prefix)
            .map(|r| r.trim_start_matches('/'))
            .unwrap_or(container_path),
        None => container_path.trim_start_matches('/'),
    };
    if rel.is_empty() || Path::new(rel).is_absolute() || rel.split('/').any(|c| c == "..") {
        return None;
    }
    let full = canon_root.join(rel);
    let meta = std::fs::symlink_metadata(&full).ok()?;
    let inside = std::fs::canonicalize(&full).is_ok_and(|c| c.starts_with(&canon_root));
    if !meta.is_file() || meta.len() == 0 || !inside {
        return None;
    }
    model_header_kind::read_header_kind(&full).ok().flatten()
}

/// Pre-loaded snapshot of `models.ini` and `models.roles.json` for checking one or many models
/// without re-reading disk per model.
pub struct GuardContext {
    sections: Vec<IniSection>,
    roles: HashMap<String, String>,
}

impl GuardContext {
    /// Blocking read of `models.ini` and `models.roles.json` from `maint`.
    pub fn load_blocking(maint: &Maint) -> Self {
        let ini_path = maint
            .ini
            .as_ref()
            .map(|i| i.file().to_path_buf())
            .or_else(|| maint.sizing.presets_path().map(Path::to_path_buf));
        let sections = ini_path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| parse_ini_sections(&t))
            .unwrap_or_default();
        let roles = crate::model_kind::roles_beside(ini_path.as_deref());
        GuardContext { sections, roles }
    }

    pub fn classify(
        &self,
        sizing: &Sizing,
        models_root: Option<&Path>,
        models_prefix: Option<&str>,
        model_id: &str,
        router_path: Option<&str>,
    ) -> Option<Protection> {
        let own_path = self
            .sections
            .iter()
            .find(|s| s.name == model_id)
            .and_then(section_model_path);
        let effective_path = router_path
            .filter(|p| !p.trim().is_empty())
            .or(own_path.as_deref());
        let gguf_kind =
            effective_path.and_then(|p| header_kind_for(sizing, models_root, models_prefix, p));
        classify_parsed(
            &self.sections,
            &self.roles,
            model_id,
            router_path,
            gguf_kind,
        )
    }
}

/// Async helper: loads `models.ini` + `models.roles.json` on Tokio's blocking pool and classifies
/// a single model.
pub async fn check_model(
    maint: &Maint,
    models_root: Option<&Path>,
    models_prefix: Option<&str>,
    model_id: &str,
    router_path: Option<&str>,
) -> Option<Protection> {
    let maint_ini = maint
        .ini
        .as_ref()
        .map(|i| i.file().to_path_buf())
        .or_else(|| maint.sizing.presets_path().map(Path::to_path_buf));
    let root = models_root.map(Path::to_path_buf);
    let prefix = models_prefix.map(str::to_owned);
    let id = model_id.to_owned();
    let rpath = router_path.map(str::to_owned);
    // Keep sizing lookup in-place using a lightweight snapshot read on the blocking pool.
    let (sections, roles, own_path) = tokio::task::spawn_blocking(move || {
        let sections = maint_ini
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| parse_ini_sections(&t))
            .unwrap_or_default();
        let roles = crate::model_kind::roles_beside(maint_ini.as_deref());
        let own_path = sections
            .iter()
            .find(|s| s.name == id)
            .and_then(section_model_path);
        (sections, roles, own_path)
    })
    .await
    .ok()?;
    let effective_path = rpath
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .or(own_path.as_deref());
    let gguf_kind = effective_path
        .and_then(|p| header_kind_for(&maint.sizing, root.as_deref(), prefix.as_deref(), p));
    classify_parsed(&sections, &roles, model_id, rpath.as_deref(), gguf_kind)
}

/// Applies hands-off guards to an `autotune-plan::scan` JSON response (`{ models, skipped }`)
/// for the trial runner (`AUTOTUNE_RUNNER_IMPL=rust`):
/// - removes protected models from `models`,
/// - appends them to `skipped` (or upgrades `"Current tune already applied"` to the protection
///   reason) with zero duplicates and deterministic order,
/// - optionally sets `"skipsHandTuned": true`.
pub fn apply_scan_guards_blocking(maint: &Maint, scan: &mut JValue, emit_skips_hand_tuned: bool) {
    let ctx = GuardContext::load_blocking(maint);
    let mut kept_models = Vec::new();
    let mut skipped_entries: Vec<(String, String)> = Vec::new();
    let mut seen_skipped: HashSet<String> = HashSet::new();

    // Existing skipped entries first (upgrading "Current tune already applied" if now protected).
    if let JValue::Arr(items) = scan.get("skipped") {
        for item in items {
            let Some(model) = item.get("model").as_str() else {
                continue;
            };
            if !seen_skipped.insert(model.to_owned()) {
                continue;
            }
            let existing_reason = item.get("reason").as_str().unwrap_or("").to_owned();
            let reason = if existing_reason.eq_ignore_ascii_case(TUNED_REASON) {
                ctx.classify(&maint.sizing, None, None, model, None)
                    .map(|p| p.reason().to_owned())
                    .unwrap_or(existing_reason)
            } else {
                existing_reason
            };
            skipped_entries.push((model.to_owned(), reason));
        }
    }

    // Filter candidate models; move protected ones into `skipped`.
    if let JValue::Arr(models) = scan.get("models") {
        for item in models {
            let Some(model) = item.as_str() else {
                continue;
            };
            if let Some(p) = ctx.classify(&maint.sizing, None, None, model, None) {
                if seen_skipped.insert(model.to_owned()) {
                    skipped_entries.push((model.to_owned(), p.reason().to_owned()));
                }
            } else {
                kept_models.push(JValue::from(model));
            }
        }
    }

    let skipped_j: Vec<JValue> = skipped_entries
        .into_iter()
        .map(|(m, r)| JValue::obj([("model", JValue::from(m)), ("reason", JValue::from(r))]))
        .collect();
    if let JValue::Obj(fields) = scan {
        wtf16::set(fields, "models", JValue::Arr(kept_models));
        wtf16::set(fields, "skipped", JValue::Arr(skipped_j));
        if emit_skips_hand_tuned {
            wtf16::set(fields, "skipsHandTuned", JValue::Bool(true));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn autotune_off_case_insensitive_and_trimmed_marks_hand_tuned() {
        let ini = r#"
[chat-a]
model = /models/chat-a.gguf
  AutoTune =  OFF  ; leave alone

[chat-b]
model = /models/chat-b.gguf
autotune = off
autotune = on

[chat-c]
model = /models/chat-c.gguf
# autotune = off
; env.GGML_FOO = 1
"#;
        let sections = parse_ini_sections(ini);
        let roles = HashMap::new();
        assert_eq!(
            classify_parsed(&sections, &roles, "chat-a", None, None),
            Some(Protection::HandTuned)
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "chat-b", None, None),
            None
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "chat-c", None, None),
            None
        );
    }

    #[test]
    fn custom_hand_tuned_keys_and_line_continuations_are_detected() {
        let ini = r#"
[m-dflash2-key]
model = /models/a.gguf
draft-dflash2 = /models/helper.gguf

[m-dflash2-spec]
model = /models/b.gguf
spec-type = draft-dflash2

[m-ot]
model = /models/c.gguf
override-tensor = \
  blk\..*\.ffn_.*=CPU

[m-ts]
model = /models/d.gguf
tensor-split = 60,40

[m-env]
model = /models/e.gguf
env.GGML_SYCL_DENSE_ESIMD_MAX_COLS = 0

[m-env-ae]
model = /models/f.gguf
ENV.AE_DFLASH_DRAFT_VOCAB = 1024

[m-normal]
model = /models/g.gguf
ctx-size = 32768
flash-attn = on
"#;
        let sections = parse_ini_sections(ini);
        let roles = HashMap::new();
        for name in [
            "m-dflash2-key",
            "m-dflash2-spec",
            "m-ot",
            "m-ts",
            "m-env",
            "m-env-ae",
        ] {
            assert_eq!(
                classify_parsed(&sections, &roles, name, None, None),
                Some(Protection::HandTuned),
                "{name}"
            );
        }
        assert_eq!(
            classify_parsed(&sections, &roles, "m-normal", None, None),
            None
        );
    }

    #[test]
    fn draft_helpers_detected_by_reference_role_gguf_or_name() {
        let ini = r#"
[main-chat]
model = /models/main-32b.gguf
model-draft = /models/helper-small.gguf

[helper-sec]
model = /models/helper-small.gguf

[plain-chat]
model = /models/plain-7b.gguf
"#;
        let sections = parse_ini_sections(ini);
        let mut roles = HashMap::new();
        roles.insert("role-draft".into(), "drafter".into());

        // Referenced by another section's model-draft -> DraftHelper
        assert_eq!(
            classify_parsed(&sections, &roles, "helper-sec", None, None),
            Some(Protection::DraftHelper)
        );
        // Main chat itself is NOT a draft helper
        assert_eq!(
            classify_parsed(&sections, &roles, "main-chat", None, None),
            None
        );
        // Role-marked draft helper
        assert_eq!(
            classify_parsed(&sections, &roles, "role-draft", None, None),
            Some(Protection::DraftHelper)
        );
        // GGUF header metadata marks Drafter
        assert_eq!(
            classify_parsed(
                &sections,
                &roles,
                "plain-chat",
                None,
                Some(ModelKind::Drafter)
            ),
            Some(Protection::DraftHelper)
        );
        // Name markers
        for name in [
            "dspark-Inkling-2-Mini-Q8_0",
            "Qwen3.8-27B-DFlash2-BF16",
            "mtp-head-q8",
        ] {
            assert_eq!(
                classify_parsed(&sections, &roles, name, None, None),
                Some(Protection::DraftHelper),
                "{name}"
            );
        }
        // Normal chat model is untouched
        assert_eq!(
            classify_parsed(&sections, &roles, "Qwen4-35B-A3B-Q4_K_M", None, None),
            None
        );
    }
}
