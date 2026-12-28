//! Auto-tune hands-off guards (D28 Phase 2): exclude draft helpers and hand-tuned models
//! everywhere a tune scans, starts, queues, resumes, or applies settings.
//!
//! Fail-closed: if `models.ini` cannot be read, contains duplicate sections, an existing
//! `models.roles.json` is unreadable/malformed, a local regular GGUF file fails header
//! inspection, or blocking inspection fails, guards return `Err(GuardError)` and Auto-Tune
//! refuses to proceed (and `/untuned` never emits `skipsHandTuned: true`).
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
//! - [`Protection::NonChatHelper`] (`"Not a chat model"`):
//!   1. GGUF header metadata identifies a non-chat structural kind (`controlvector`, `adapter`,
//!      `lora`, `mmproj`/`clip` projector, embedding, reranker, decision, or system).
//!   2. Referenced as another section's `mmproj`, `control-vector`, or `lora` helper in
//!      `models.ini`.
//!   3. Marked with a non-chat role in `models.roles.json` or configured with `embedding`/`rerank`
//!      flags in `models.ini`.
//! - [`Protection::NonFirstShard`] (`"Not the first shard of a split model"`):
//!   1. Resolved GGUF path (`model =` or `router_path`) or section/model name contains a
//!      split-shard suffix `-\d{5}-of-\d{5}` (case-insensitive) whose shard number is `!= 1`
//!      (e.g. `-00002-of-00002.gguf`, `-00003-of-00008`, `-00000-of-00002`).
//!   2. Local GGUF metadata header carries `split.no > 0` (0-indexed: shard 1 is `0`, shard 2 is `1`).
//! - [`Protection::HandTuned`] (`"Set up by hand"`):
//!   1. Explicit `autotune = off` (or `false` / `0` / `no`, quoted or unquoted, case-insensitive,
//!      trimmed) in the model's section (or inherited from `[*]` unless explicitly re-enabled in
//!      the section), or in a matching `alias` / same-GGUF sibling section.
//!   2. Custom hand-tuned keys in the model's section, matching `alias` / same-GGUF sibling
//!      section, or global `[*]`: `draft-dflash2` (or `spec-type` / `LLAMA_ARG_SPEC_TYPE` =
//!      `draft-dflash2`), `override-tensor` (`ot`, `LLAMA_ARG_OVERRIDE_TENSOR`), `tensor-split`
//!      (`ts`, `LLAMA_ARG_TENSOR_SPLIT`), or any `env.*` key.

use crate::model_header_kind::{self, HeaderInspection, ModelKind};
use crate::model_maint::Maint;
use crate::model_sizing::Sizing;
use js_json::{wtf16, JValue};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const DRAFT_HELPER_REASON: &str = "Draft helper model";
pub const NON_CHAT_HELPER_REASON: &str = "Not a chat model";
pub const NON_FIRST_SHARD_REASON: &str = "Not the first shard of a split model";
pub const HAND_TUNED_REASON: &str = "Set up by hand";
const TUNED_REASON: &str = "Current tune already applied";

/// Why a model is off-limits to Auto-Tune.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    DraftHelper,
    NonChatHelper,
    NonFirstShard,
    HandTuned,
}

impl Protection {
    pub const fn reason(self) -> &'static str {
        match self {
            Protection::DraftHelper => DRAFT_HELPER_REASON,
            Protection::NonChatHelper => NON_CHAT_HELPER_REASON,
            Protection::NonFirstShard => NON_FIRST_SHARD_REASON,
            Protection::HandTuned => HAND_TUNED_REASON,
        }
    }
}

/// Fail-closed error when hands-off guard inputs cannot be safely verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardError {
    IniUnreadable,
    DuplicateSection,
    RolesUnreadable,
    GgufUnreadable,
    Blocked,
}

impl GuardError {
    pub const fn status(self) -> u16 {
        match self {
            GuardError::DuplicateSection => 409,
            _ => 503,
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            GuardError::DuplicateSection => "Duplicate preset sections require operator repair",
            GuardError::IniUnreadable
            | GuardError::RolesUnreadable
            | GuardError::GgufUnreadable
            | GuardError::Blocked => {
                "Could not verify auto-tune hands-off guards; nothing was changed."
            }
        }
    }
}

/// A parsed `models.ini` section keeping every raw `key = value` entry (including non-editable
/// custom keys such as `autotune`, `draft-dflash2`, `override-tensor`, `tensor-split`,
/// `model-draft`, `alias`, and `env.*`).
#[derive(Debug, Clone)]
pub struct IniSection {
    pub name: String,
    pub entries: Vec<(String, String)>,
}

/// Returns true if a trimmed line looks like a standalone protected key assignment (e.g.
/// `autotune = off`, `env.FOO = 1`, `override-tensor = ...`) so a preceding trailing `\` can
/// never swallow it into another key's value.
fn looks_like_protected_assignment(line: &str) -> bool {
    let Some((k, _)) = line.trim().split_once('=') else {
        return false;
    };
    let key = normalized_key(k);
    key.starts_with("env.")
        || matches!(
            key.as_str(),
            "autotune"
                | "draft-dflash2"
                | "llama_arg_draft_dflash2"
                | "override-tensor"
                | "ot"
                | "llama_arg_override_tensor"
                | "tensor-split"
                | "ts"
                | "llama_arg_tensor_split"
                | "spec-type"
                | "llama_arg_spec_type"
                | "model-draft"
                | "md"
                | "llama_arg_model_draft"
                | "spec-draft-model"
                | "draft-model"
                | "dflash-model"
                | "dflash2-model"
                | "model"
                | "m"
                | "llama_arg_model"
                | "alias"
                | "aliases"
                | "llama_arg_alias"
        )
}

/// Joins logical continuation lines ending in `\` and strips `\r` while refusing to let a
/// trailing `\` swallow a section header or protected key assignment on the next line.
fn logical_lines(text: &str) -> Vec<String> {
    let raw_lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut continuing = false;
    for (idx, &line) in raw_lines.iter().enumerate() {
        let trimmed_start = line.trim_start();
        if !continuing && (trimmed_start.starts_with(';') || trimmed_start.starts_with('#')) {
            continue;
        }
        if continuing {
            // Never swallow a `[section]` header or a protected key line into a prior value.
            if parse_header(line).is_some() || looks_like_protected_assignment(line) {
                out.push(std::mem::take(&mut current));
                continuing = false;
                if trimmed_start.starts_with(';') || trimmed_start.starts_with('#') {
                    continue;
                }
            } else if let Some(prefix) = line.strip_suffix('\\') {
                current.push_str(prefix);
                continue;
            } else {
                current.push_str(line);
                out.push(std::mem::take(&mut current));
                continuing = false;
                continue;
            }
        }
        if let Some(prefix) = line.strip_suffix('\\') {
            let next_is_boundary = raw_lines.get(idx + 1).is_some_and(|next| {
                parse_header(next).is_some() || looks_like_protected_assignment(next)
            });
            if next_is_boundary {
                out.push(line.to_owned());
            } else {
                current.push_str(prefix);
                continuing = true;
            }
        } else {
            out.push(line.to_owned());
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
    let name = rest.get(..end)?.trim();
    if name.is_empty() {
        return None;
    }
    let after = rest.get(end + 1..)?.trim_start();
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

/// Quote-aware stripping of trailing inline `;...` or `#...` comments preceded by whitespace.
/// Never truncates `;` or `#` appearing inside single- or double-quoted strings.
fn strip_inline_comment(value: &str) -> &str {
    let bytes = value.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if (in_single || in_double) && b == b'\\' {
            escaped = true;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if !in_single
            && !in_double
            && (b == b';' || b == b'#')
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
        v.get(1..v.len() - 1).unwrap_or(v).trim()
    } else {
        v
    }
}

fn clean_value(raw: &str) -> &str {
    unquote(strip_inline_comment(raw))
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

fn has_duplicate_sections(sections: &[IniSection]) -> bool {
    let mut seen = HashSet::with_capacity(sections.len());
    for s in sections {
        if !seen.insert(s.name.as_str()) {
            return true;
        }
    }
    false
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
        clean_value(v).to_ascii_lowercase().as_str(),
        "on" | "off" | "true" | "false" | "1" | "0" | "yes" | "no"
    )
}

fn parse_bool(v: &str) -> Option<bool> {
    match clean_value(v).to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Some(true),
        "off" | "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// Normalizes a POSIX-like model path for draft-target and sibling-model comparisons.
fn normalize_path_key(raw: &str) -> String {
    let clean = clean_value(raw);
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

fn paths_match(a_raw: &str, b_raw: &str) -> bool {
    let a = normalize_path_key(a_raw);
    let b = normalize_path_key(b_raw);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let a_rel = strip_mount_prefix(&a);
    let b_rel = strip_mount_prefix(&b);
    !a_rel.is_empty() && a_rel == b_rel
}

fn path_matches_target(target_raw: &str, model_id: &str, model_path: Option<&str>) -> bool {
    let target_clean = clean_value(target_raw);
    if target_clean.is_empty() {
        return false;
    }
    if target_clean == model_id.trim() {
        return true;
    }
    let Some(mpath) = model_path.filter(|p| !p.trim().is_empty()) else {
        return false;
    };
    if paths_match(target_clean, mpath) {
        return true;
    }
    let t_norm = normalize_path_key(target_clean);
    let m_norm = normalize_path_key(mpath);
    // Bare filename reference matches the model file's basename.
    !t_norm.is_empty() && !t_norm.contains('/') && basename(&m_norm) == t_norm
}

fn section_model_path(section: &IniSection) -> Option<String> {
    let mut path = None;
    for (k, v) in &section.entries {
        let key = normalized_key(k);
        if matches!(key.as_str(), "model" | "m" | "llama_arg_model") {
            let clean = clean_value(v);
            if !clean.is_empty() {
                path = Some(clean.to_owned());
            }
        }
    }
    path
}

fn section_aliases(section: &IniSection) -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in &section.entries {
        let key = normalized_key(k);
        if matches!(key.as_str(), "alias" | "aliases" | "llama_arg_alias") {
            for part in clean_value(v).split(',') {
                let alias = unquote(part).trim();
                if !alias.is_empty() {
                    out.push(alias.to_owned());
                }
            }
        }
    }
    out
}

fn section_matches_id(section: &IniSection, model_id: &str) -> bool {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    section.name == trimmed || section_aliases(section).iter().any(|a| a == trimmed)
}

fn is_referenced_draft_helper(
    sections: &[IniSection],
    model_id: &str,
    model_path: Option<&str>,
) -> bool {
    for section in sections {
        if section_matches_id(section, model_id) {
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
                    && !is_bool_literal(v));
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

fn split_comma_respecting_quotes(raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    for (idx, ch) in raw.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == ',' => {
                if let Some(piece) = raw.get(start..idx) {
                    out.push(piece);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if let Some(tail) = raw.get(start..) {
        out.push(tail);
    }
    out
}

fn strip_optional_scale(entry: &str) -> &str {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return "";
    }
    let unquoted_if_full = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        });
    if let Some(inner) = unquoted_if_full {
        return inner.trim();
    }
    if let Some((head, tail)) = trimmed.rsplit_once(char::is_whitespace) {
        if tail.parse::<f64>().is_ok_and(f64::is_finite) {
            let head = head.trim();
            if !head.is_empty() {
                return head
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| head.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                    .unwrap_or(head)
                    .trim();
            }
        }
    }
    if let Some((head, tail)) = trimmed.rsplit_once(':') {
        if !head.is_empty() && tail.parse::<f64>().is_ok_and(f64::is_finite) {
            return head
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| head.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(head)
                .trim();
        }
    }
    trimmed
}

fn extract_helper_target_paths<'a>(key: &str, raw: &'a str) -> Vec<&'a str> {
    let multi_or_scaled = !matches!(key, "mmproj" | "mm" | "llama_arg_mmproj");
    let parts = if multi_or_scaled {
        split_comma_respecting_quotes(raw)
    } else {
        vec![raw]
    };
    parts
        .into_iter()
        .map(|part| {
            if multi_or_scaled {
                strip_optional_scale(part)
            } else {
                part.trim()
            }
        })
        .filter(|p| !p.is_empty())
        .collect()
}

fn is_referenced_non_chat_helper(
    sections: &[IniSection],
    model_id: &str,
    model_path: Option<&str>,
) -> bool {
    for section in sections {
        if section_matches_id(section, model_id) {
            continue;
        }
        for (k, v) in &section.entries {
            let key = normalized_key(k);
            let is_helper_target_key = matches!(
                key.as_str(),
                "mmproj"
                    | "mm"
                    | "llama_arg_mmproj"
                    | "control-vector"
                    | "control_vector"
                    | "control-vector-scaled"
                    | "control_vector_scaled"
                    | "llama_arg_control_vector"
                    | "llama_arg_control_vector_scaled"
                    | "lora"
                    | "lora-scaled"
                    | "lora_scaled"
                    | "llama_arg_lora"
                    | "llama_arg_lora_scaled"
            );
            if is_helper_target_key
                && extract_helper_target_paths(&key, v)
                    .into_iter()
                    .any(|candidate| path_matches_target(candidate, model_id, model_path))
            {
                return true;
            }
        }
    }
    false
}

fn is_non_chat_role(roles: &HashMap<String, String>, model_id: &str) -> bool {
    roles.get(model_id.trim()).is_some_and(|role| {
        matches!(
            role.trim().to_ascii_lowercase().as_str(),
            "control"
                | "controlvector"
                | "control-vector"
                | "control_vector"
                | "adapter"
                | "lora"
                | "projector"
                | "mmproj"
                | "clip"
                | "embedding"
                | "embeddings"
                | "embed"
                | "rerank"
                | "reranker"
                | "reranking"
                | "decision"
                | "system"
        )
    })
}

fn is_truthy_ini_value(raw: &str) -> bool {
    let v = raw
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_ascii_lowercase();
    matches!(v.as_str(), "1" | "true" | "yes" | "on")
}

fn section_has_non_chat_flag(section: &IniSection) -> bool {
    section.entries.iter().any(|(k, v)| {
        matches!(
            normalized_key(k).as_str(),
            "embedding"
                | "embeddings"
                | "llama_arg_embedding"
                | "llama_arg_embeddings"
                | "rerank"
                | "reranking"
                | "llama_arg_rerank"
                | "llama_arg_reranking"
        ) && is_truthy_ini_value(v)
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
        let val = clean_value(v);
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
        if matches!(key.as_str(), "spec-type" | "llama_arg_spec_type")
            && val.eq_ignore_ascii_case("draft-dflash2")
        {
            return true;
        }
    }
    false
}

fn section_consumes_drafter(section: &IniSection) -> bool {
    for (k, v) in &section.entries {
        let key = normalized_key(k);
        let val = clean_value(v);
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
        if matches!(key.as_str(), "spec-type" | "llama_arg_spec_type")
            && val.eq_ignore_ascii_case("draft-dflash2")
        {
            return true;
        }
    }
    false
}

/// Returns `true` if `text` contains a split-GGUF shard suffix `-\d{5}-of-\d{5}`
/// (case-insensitive) whose 1-indexed shard number is `!= 1` (e.g. `0`, `2`, `3`, ...).
/// Shard 1 (`-00001-of-00002`) and ordinary single-file names return `false`.
pub fn has_non_first_shard_pattern(text: &str) -> bool {
    const PATTERN_LEN: usize = 15; // "-00002-of-00002"
    let bytes = text.as_bytes();
    if bytes.len() < PATTERN_LEN {
        return false;
    }
    for i in 0..=bytes.len() - PATTERN_LEN {
        let Some(chunk) = bytes.get(i..i + PATTERN_LEN) else {
            continue;
        };
        let (
            Some(&b'-'),
            Some(shard_bytes),
            Some(&b'-'),
            Some(o),
            Some(f),
            Some(&b'-'),
            Some(total_bytes),
        ) = (
            chunk.first(),
            chunk.get(1..6),
            chunk.get(6),
            chunk.get(7),
            chunk.get(8),
            chunk.get(9),
            chunk.get(10..15),
        )
        else {
            continue;
        };
        if !o.eq_ignore_ascii_case(&b'o') || !f.eq_ignore_ascii_case(&b'f') {
            continue;
        }
        if !shard_bytes.iter().all(u8::is_ascii_digit)
            || !total_bytes.iter().all(u8::is_ascii_digit)
        {
            continue;
        }
        // Reject partial matches when a 6th digit follows the total (e.g. `-00002-of-000029`).
        if bytes.get(i + PATTERN_LEN).is_some_and(u8::is_ascii_digit) {
            continue;
        }
        if let Ok(shard_str) = std::str::from_utf8(shard_bytes) {
            if let Ok(shard_num) = shard_str.parse::<u32>() {
                if shard_num != 1 {
                    return true;
                }
            }
        }
    }
    false
}

/// Pure classification of one model given parsed `models.ini` sections, explicit roles,
/// effective model path, and optional GGUF header inspection (`kind` + `split.no`).
pub fn classify_parsed(
    sections: &[IniSection],
    roles: &HashMap<String, String>,
    model_id: &str,
    router_path: Option<&str>,
    gguf_header: Option<HeaderInspection>,
) -> Option<Protection> {
    let gguf_kind = gguf_header.and_then(|h| h.kind);
    let gguf_split_no = gguf_header.and_then(|h| h.split_no);
    let matching_own: Vec<&IniSection> = sections
        .iter()
        .filter(|s| section_matches_id(s, model_id))
        .collect();
    let own_path = matching_own
        .iter()
        .rev()
        .find_map(|s| section_model_path(s));
    let effective_path = router_path
        .filter(|p| !p.trim().is_empty())
        .or(own_path.as_deref());

    // 1. Draft helpers always win (never offered or tuned, even if custom keys are also present).
    // Note: name-based draft detection is skipped when the section itself configures a drafter
    // (e.g., a main chat section named `...-dflash2` that sets `draft-dflash2 = ...`), so main
    // models using DFlash2 are classified as `HandTuned` rather than `DraftHelper`.
    let consumes_drafter = matching_own.iter().any(|s| section_consumes_drafter(s));
    let name_marks_draft = !consumes_drafter
        && (has_draft_only_name_marker(model_id)
            || effective_path.is_some_and(has_draft_only_name_marker));
    let any_alias_draft_role = matching_own.iter().any(|s| {
        is_draft_role(roles, &s.name) || section_aliases(s).iter().any(|a| is_draft_role(roles, a))
    });
    if is_referenced_draft_helper(sections, model_id, effective_path)
        || is_draft_role(roles, model_id)
        || any_alias_draft_role
        || gguf_kind == Some(ModelKind::Drafter)
        || name_marks_draft
    {
        return Some(Protection::DraftHelper);
    }

    // 1b. Non-chat helpers (controlvector, adapter/lora, mmproj/clip projector, embedding,
    //     reranker, decision, or system models): never tunable as chat models.
    let any_alias_non_chat_role = matching_own.iter().any(|s| {
        is_non_chat_role(roles, &s.name)
            || section_aliases(s)
                .iter()
                .any(|a| is_non_chat_role(roles, a))
    });
    if gguf_kind.is_some_and(|k| !k.is_chat_capable())
        || is_referenced_non_chat_helper(sections, model_id, effective_path)
        || is_non_chat_role(roles, model_id)
        || any_alias_non_chat_role
        || matching_own.iter().copied().any(section_has_non_chat_flag)
    {
        return Some(Protection::NonChatHelper);
    }

    // 2. Non-first shard of a split GGUF model (`-00002-of-00002`, etc., or GGUF `split.no > 0`).
    let own_section_has_non_first_shard = matching_own
        .iter()
        .filter_map(|s| section_model_path(s))
        .any(|p| has_non_first_shard_pattern(&p));
    if has_non_first_shard_pattern(model_id)
        || effective_path.is_some_and(has_non_first_shard_pattern)
        || own_section_has_non_first_shard
        || gguf_split_no.is_some_and(|n| n > 0)
    {
        return Some(Protection::NonFirstShard);
    }

    // 3. Hand-tuned models:
    //    - global `[*]` `autotune = off` (unless re-enabled in section) or global `[*]` custom
    //      hand-tuned keys;
    //    - section's own (or alias-matched) `autotune = off` or custom hand-tuned keys;
    //    - any sibling section sharing the same GGUF `model =` path that is hand-tuned.
    let global_sections: Vec<&IniSection> = sections.iter().filter(|s| s.name == "*").collect();
    let mut global_flag = None;
    for gs in &global_sections {
        if let Some(f) = section_autotune_flag(gs) {
            global_flag = Some(f);
        }
        if section_has_hand_tuned_keys(gs) {
            return Some(Protection::HandTuned);
        }
    }
    let mut own_flag = None;
    for s in &matching_own {
        if let Some(f) = section_autotune_flag(s) {
            own_flag = Some(f);
        }
        if section_has_hand_tuned_keys(s) {
            return Some(Protection::HandTuned);
        }
    }
    if own_flag.or(global_flag) == Some(false) {
        return Some(Protection::HandTuned);
    }

    // Sibling sections sharing the same GGUF `model =` path (e.g. an alias section pointing to
    // the same file that the operator marked `autotune = off` or hand-tuned).
    if let Some(eff_path) = effective_path {
        for sib in sections {
            if sib.name == "*" || section_matches_id(sib, model_id) {
                continue;
            }
            if let Some(sib_path) = section_model_path(sib) {
                if paths_match(&sib_path, eff_path)
                    && (section_autotune_flag(sib) == Some(false)
                        || section_has_hand_tuned_keys(sib))
                {
                    return Some(Protection::HandTuned);
                }
            }
        }
    }

    None
}

/// Strictly loads `models.roles.json` beside `presets_path`.
/// Missing file (`ErrorKind::NotFound`) returns an empty map; permission errors, non-file
/// entries, or invalid/non-object JSON fail closed with [`GuardError::RolesUnreadable`].
fn load_roles_strict(presets_path: Option<&Path>) -> Result<HashMap<String, String>, GuardError> {
    let Some(file) = presets_path
        .and_then(Path::parent)
        .map(|d| d.join("models.roles.json"))
    else {
        return Ok(HashMap::new());
    };
    let meta = match std::fs::symlink_metadata(&file) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(_) => return Err(GuardError::RolesUnreadable),
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(GuardError::RolesUnreadable);
    }
    let bytes = std::fs::read(&file).map_err(|_| GuardError::RolesUnreadable)?;
    let parsed: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| GuardError::RolesUnreadable)?;
    if !parsed.is_object() {
        return Err(GuardError::RolesUnreadable);
    }
    Ok(crate::model_kind::roles_of(&String::from_utf8_lossy(
        &bytes,
    )))
}

/// Resolves a GGUF file's header inspection (`kind` + `split.no`) from either `Sizing`'s mounts
/// or `models_root`. Fails closed with [`GuardError::GgufUnreadable`] when a regular file exists
/// inside the mount but cannot be opened or fails GGUF header parsing.
fn header_inspection_for(
    sizing: &Sizing,
    models_root: Option<&Path>,
    models_prefix: Option<&str>,
    container_path: &str,
) -> Result<Option<HeaderInspection>, GuardError> {
    let local_from_sizing = sizing.local_file_path(container_path).map(|(p, _)| p);
    let local_path = match local_from_sizing {
        Some(p) => Some(p),
        None => resolve_under_models_root(models_root, models_prefix, container_path)?,
    };
    let Some(full) = local_path else {
        return Ok(None);
    };
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(GuardError::GgufUnreadable),
    };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() == 0 {
        return Err(GuardError::GgufUnreadable);
    }
    model_header_kind::inspect_header(&full)
        .map(Some)
        .map_err(|_| GuardError::GgufUnreadable)
}

fn resolve_under_models_root(
    models_root: Option<&Path>,
    models_prefix: Option<&str>,
    container_path: &str,
) -> Result<Option<PathBuf>, GuardError> {
    let Some(root) = models_root else {
        return Ok(None);
    };
    let canon_root = match std::fs::canonicalize(root) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(GuardError::GgufUnreadable),
    };
    let rel = match models_prefix {
        Some(prefix) => container_path
            .strip_prefix(prefix)
            .map(|r| r.trim_start_matches('/'))
            .unwrap_or(container_path),
        None => container_path.trim_start_matches('/'),
    };
    if rel.is_empty() || Path::new(rel).is_absolute() || rel.split('/').any(|c| c == "..") {
        return Ok(None);
    }
    let full = canon_root.join(rel);
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(GuardError::GgufUnreadable),
    };
    // A symlink escaping `models_root` is rejected downstream by `contained_gguf`; do not treat it
    // as a readable local file here.
    if meta.file_type().is_symlink() {
        return Ok(None);
    }
    let inside = std::fs::canonicalize(&full).is_ok_and(|c| c.starts_with(&canon_root));
    if !inside {
        return Ok(None);
    }
    Ok(Some(full))
}

/// Pre-loaded snapshot of `models.ini` and `models.roles.json` for checking one or many models
/// without re-reading disk per model.
pub struct GuardContext {
    sections: Vec<IniSection>,
    roles: HashMap<String, String>,
}

impl GuardContext {
    /// Fail-closed blocking read of `models.ini` and `models.roles.json` from `maint`.
    pub fn load_blocking(maint: &Maint) -> Result<Self, GuardError> {
        let ini_path = maint
            .ini
            .as_ref()
            .map(|i| i.file().to_path_buf())
            .or_else(|| maint.sizing.presets_path().map(Path::to_path_buf))
            .ok_or(GuardError::IniUnreadable)?;
        let meta = std::fs::symlink_metadata(&ini_path).map_err(|_| GuardError::IniUnreadable)?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(GuardError::IniUnreadable);
        }
        let text = std::fs::read_to_string(&ini_path).map_err(|_| GuardError::IniUnreadable)?;
        Self::from_ini_text_blocking(maint, &text)
    }

    /// Fail-closed construction from already-read `models.ini` text (used under a maintenance
    /// hold so the guard evaluates the exact snapshot already read).
    pub fn from_ini_text_blocking(maint: &Maint, ini_text: &str) -> Result<Self, GuardError> {
        let ini_path = maint
            .ini
            .as_ref()
            .map(|i| i.file().to_path_buf())
            .or_else(|| maint.sizing.presets_path().map(Path::to_path_buf));
        let sections = parse_ini_sections(ini_text);
        if has_duplicate_sections(&sections) {
            return Err(GuardError::DuplicateSection);
        }
        let roles = load_roles_strict(ini_path.as_deref())?;
        Ok(GuardContext { sections, roles })
    }

    pub fn classify_blocking(
        &self,
        sizing: &Sizing,
        models_root: Option<&Path>,
        models_prefix: Option<&str>,
        model_id: &str,
        router_path: Option<&str>,
    ) -> Result<Option<Protection>, GuardError> {
        let own_path = self
            .sections
            .iter()
            .rev()
            .filter(|s| section_matches_id(s, model_id))
            .find_map(section_model_path);
        let effective_path = router_path
            .filter(|p| !p.trim().is_empty())
            .or(own_path.as_deref());
        let gguf_header = match effective_path {
            Some(p) => header_inspection_for(sizing, models_root, models_prefix, p)?,
            None => None,
        };
        Ok(classify_parsed(
            &self.sections,
            &self.roles,
            model_id,
            router_path,
            gguf_header,
        ))
    }
}

/// Resolves all router-served model paths (`id` / `aliases` -> `--model` path) from the router's
/// `/models` listing.
pub async fn resolve_router_paths(maint: &Maint, token: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(router) = maint.router.as_ref() else {
        return map;
    };
    let Ok(reply) = router.models(token).await else {
        return map;
    };
    let Some(rows) = reply
        .body
        .as_ref()
        .and_then(|b| b.get("data"))
        .and_then(serde_json::Value::as_array)
    else {
        return map;
    };
    for row in rows {
        let args = row
            .get("status")
            .and_then(|s| s.get("args"))
            .map(|a| wtf16::parse(&a.to_string()).unwrap_or(JValue::Null))
            .unwrap_or(JValue::Null);
        let Some(path) = autotune_runner::model_path_from_args(&args).filter(|p| !p.is_empty())
        else {
            continue;
        };
        if let Some(id) = row.get("id").and_then(serde_json::Value::as_str) {
            map.insert(id.to_owned(), path.clone());
        }
        if let Some(aliases) = row.get("aliases").and_then(serde_json::Value::as_array) {
            for alias in aliases.iter().filter_map(serde_json::Value::as_str) {
                map.entry(alias.to_owned()).or_insert_with(|| path.clone());
            }
        }
    }
    map
}

/// Resolves a single model's `--model` path from the router's `/models` listing (matching `id` or
/// `aliases`).
pub async fn resolve_router_path(
    maint: &Maint,
    token: Option<&str>,
    model: &str,
) -> Option<String> {
    let router = maint.router.as_ref()?;
    let reply = router.models(token).await.ok()?;
    let rows = reply
        .body
        .as_ref()
        .and_then(|b| b.get("data"))
        .and_then(serde_json::Value::as_array)?;
    for row in rows {
        if !Maint::row_matches_name(row, model) {
            continue;
        }
        let args = row
            .get("status")
            .and_then(|s| s.get("args"))
            .map(|a| wtf16::parse(&a.to_string()).unwrap_or(JValue::Null))
            .unwrap_or(JValue::Null);
        if let Some(path) = autotune_runner::model_path_from_args(&args).filter(|p| !p.is_empty()) {
            return Some(path);
        }
    }
    None
}

/// Extracts `id -> --model path` from an `autotune-untuned` `facts.rows` array.
pub fn router_paths_from_scan_rows(rows: &JValue) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let JValue::Arr(items) = rows else {
        return map;
    };
    for row in items {
        let Some(id) = row.get("id").as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if let Some(path) =
            autotune_runner::model_path_from_args(row.get("args")).filter(|p| !p.is_empty())
        {
            map.insert(id.to_owned(), path);
        }
    }
    map
}

/// Async helper: loads `models.ini`, `models.roles.json`, and GGUF headers entirely on Tokio's
/// blocking pool and classifies a single model (fail-closed).
pub async fn check_model(
    maint: &Arc<Maint>,
    models_root: Option<PathBuf>,
    models_prefix: Option<String>,
    model_id: &str,
    router_path: Option<&str>,
) -> Result<Option<Protection>, GuardError> {
    let maint = Arc::clone(maint);
    let id = model_id.to_owned();
    let rpath = router_path.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let ctx = GuardContext::load_blocking(&maint)?;
        ctx.classify_blocking(
            &maint.sizing,
            models_root.as_deref(),
            models_prefix.as_deref(),
            &id,
            rpath.as_deref(),
        )
    })
    .await
    .map_err(|_| GuardError::Blocked)?
}

/// Async helper: evaluates hands-off guards against already-read `models.ini` text (under a
/// maintenance hold), performing all role/GGUF I/O on Tokio's blocking pool (fail-closed).
pub async fn check_model_with_ini(
    maint: &Arc<Maint>,
    ini_text: &str,
    models_root: Option<PathBuf>,
    models_prefix: Option<String>,
    model_id: &str,
    router_path: Option<&str>,
) -> Result<Option<Protection>, GuardError> {
    let maint = Arc::clone(maint);
    let ini = ini_text.to_owned();
    let id = model_id.to_owned();
    let rpath = router_path.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let ctx = GuardContext::from_ini_text_blocking(&maint, &ini)?;
        ctx.classify_blocking(
            &maint.sizing,
            models_root.as_deref(),
            models_prefix.as_deref(),
            &id,
            rpath.as_deref(),
        )
    })
    .await
    .map_err(|_| GuardError::Blocked)?
}

/// Async batch helper: loads `models.ini` & `models.roles.json` once and classifies every
/// `(model_id, router_path)` on Tokio's blocking pool (fail-closed).
pub async fn check_models_batch(
    maint: &Arc<Maint>,
    models_root: Option<PathBuf>,
    models_prefix: Option<String>,
    items: Vec<(String, Option<String>)>,
) -> Result<Vec<(String, Option<Protection>)>, GuardError> {
    let maint = Arc::clone(maint);
    tokio::task::spawn_blocking(move || {
        let ctx = GuardContext::load_blocking(&maint)?;
        let mut out = Vec::with_capacity(items.len());
        for (id, rpath) in items {
            let p = ctx.classify_blocking(
                &maint.sizing,
                models_root.as_deref(),
                models_prefix.as_deref(),
                &id,
                rpath.as_deref(),
            )?;
            out.push((id, p));
        }
        Ok(out)
    })
    .await
    .map_err(|_| GuardError::Blocked)?
}

/// Applies hands-off guards to an `autotune-plan::scan` JSON response (`{ models, skipped }`)
/// for the trial runner (`AUTOTUNE_RUNNER_IMPL=rust`):
/// - fails closed with `Err(GuardError)` if `models.ini`, `models.roles.json`, or a local GGUF
///   header cannot be verified (never emitting `skipsHandTuned: true` on error),
/// - removes protected models from `models`,
/// - appends them to `skipped` (or upgrades `"Current tune already applied"` to the protection
///   reason) with zero duplicates and deterministic order,
/// - sets `"skipsHandTuned": true` only after all guards succeed.
pub fn apply_scan_guards_blocking(
    maint: &Maint,
    router_paths: &HashMap<String, String>,
    scan: &mut JValue,
    emit_skips_hand_tuned: bool,
) -> Result<(), GuardError> {
    let ctx = GuardContext::load_blocking(maint)?;
    let mut kept_models = Vec::new();
    let mut skipped_entries: Vec<(String, String)> = Vec::new();
    let mut seen_skipped: HashSet<String> = HashSet::new();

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
                let rpath = router_paths.get(model).map(String::as_str);
                ctx.classify_blocking(&maint.sizing, None, None, model, rpath)?
                    .map(|p| p.reason().to_owned())
                    .unwrap_or(existing_reason)
            } else {
                existing_reason
            };
            skipped_entries.push((model.to_owned(), reason));
        }
    }

    if let JValue::Arr(models) = scan.get("models") {
        for item in models {
            let Some(model) = item.as_str() else {
                continue;
            };
            let rpath = router_paths.get(model).map(String::as_str);
            if let Some(p) = ctx.classify_blocking(&maint.sizing, None, None, model, rpath)? {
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
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn autotune_off_quoted_case_insensitive_and_trimmed_marks_hand_tuned() {
        let ini = r#"
[chat-a]
model = /models/chat-a.gguf
  AutoTune =  OFF  ; leave alone

[chat-quoted]
model = /models/chat-q.gguf
autotune = "off" # inline comment

[chat-single-quoted]
model = /models/chat-sq.gguf
autotune = 'False'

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
        for name in ["chat-a", "chat-quoted", "chat-single-quoted"] {
            assert_eq!(
                classify_parsed(&sections, &roles, name, None, None),
                Some(Protection::HandTuned),
                "{name}"
            );
        }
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
    fn custom_hand_tuned_keys_quotes_global_alias_sibling_and_continuations() {
        let ini = r#"
[m-dflash2-key]
model = /models/a.gguf
draft-dflash2 = /models/helper.gguf

[m-dflash2-spec-quoted]
model = /models/b.gguf
spec-type = "draft-dflash2" ; comment

[m-dflash2-llama-arg]
model = /models/b2.gguf
LLAMA_ARG_SPEC_TYPE = draft-dflash2

[m-ot]
model = /models/c.gguf
override-tensor = \
  blk\..*\.ffn_.*=CPU

[m-trailing-slash-no-swallow]
model = /models/slash.gguf
custom-note = foo\
autotune = off

[m-ts]
model = /models/d.gguf
tensor-split = 60,40

[m-env]
model = /models/e.gguf
env.GGML_SYCL_DENSE_ESIMD_MAX_COLS = 0

[m-env-ae]
model = /models/f.gguf
ENV.AE_DFLASH_DRAFT_VOCAB = "a;b#c"

[m-aliased]
model = /models/aliased.gguf
alias = router-alias-name
autotune = off

[m-sibling-base]
model = /models/shared-weight.gguf
env.GGML_CUSTOM = 1

[m-sibling-peer]
model = /models/shared-weight.gguf

[m-normal]
model = /models/g.gguf
ctx-size = 32768
flash-attn = on
"#;
        let sections = parse_ini_sections(ini);
        let roles = HashMap::new();
        for name in [
            "m-dflash2-key",
            "m-dflash2-spec-quoted",
            "m-dflash2-llama-arg",
            "m-ot",
            "m-trailing-slash-no-swallow",
            "m-ts",
            "m-env",
            "m-env-ae",
            "router-alias-name",
            "m-sibling-peer",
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

        // Global `[*]` hand-tuned keys protect every section.
        let global_ini = "[*]\nenv.GGML_GLOBAL = 1\n\n[plain]\nmodel = /models/p.gguf\n";
        let g_sections = parse_ini_sections(global_ini);
        assert_eq!(
            classify_parsed(&g_sections, &roles, "plain", None, None),
            Some(Protection::HandTuned)
        );

        // Duplicate sections are detected and rejected fail-closed.
        let dup_ini = "[dup]\nmodel = /models/a.gguf\n\n[dup]\nautotune = off\n";
        let d_sections = parse_ini_sections(dup_ini);
        assert!(has_duplicate_sections(&d_sections));
        assert_eq!(
            classify_parsed(&d_sections, &roles, "dup", None, None),
            Some(Protection::HandTuned)
        );
    }

    #[test]
    fn strip_inline_comment_preserves_semicolons_and_hashes_inside_quotes() {
        assert_eq!(
            strip_inline_comment("\"foo ; bar # baz\" ; real comment"),
            "\"foo ; bar # baz\""
        );
        assert_eq!(
            clean_value("\"foo ; bar # baz\" ; real comment"),
            "foo ; bar # baz"
        );
        assert_eq!(clean_value("'a # b' # trailing"), "a # b");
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

        assert_eq!(
            classify_parsed(&sections, &roles, "helper-sec", None, None),
            Some(Protection::DraftHelper)
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "main-chat", None, None),
            None
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "role-draft", None, None),
            Some(Protection::DraftHelper)
        );
        assert_eq!(
            classify_parsed(
                &sections,
                &roles,
                "plain-chat",
                None,
                Some(HeaderInspection {
                    kind: Some(ModelKind::Drafter),
                    split_no: None,
                })
            ),
            Some(Protection::DraftHelper)
        );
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
        assert_eq!(
            classify_parsed(&sections, &roles, "Qwen4-35B-A3B-Q4_K_M", None, None),
            None
        );
    }

    #[test]
    fn non_first_shard_pattern_and_split_no_block_shards_2_plus_while_keeping_shard_1_tunable() {
        // Non-first shard filenames / section names (case-insensitive)
        for bad in [
            "/models/Qwen4-35B-A3B-Unbound-Q4_K_M-00002-of-00002.gguf",
            "/models/model-00003-OF-00008.gguf",
            "/models/model-00000-of-00002.gguf",
            "Qwen4-35B-00002-of-00002",
        ] {
            assert!(has_non_first_shard_pattern(bad), "expected match: {bad}");
        }
        // Shard 1 and ordinary single-file models must NOT match
        for ok in [
            "/models/Qwen4-35B-A3B-Unbound-Q4_K_M-00001-of-00002.gguf",
            "/models/MiniCPM5-8B-Q4_K_M.gguf",
            "Qwen4-35B-A3B-Q4_K_M",
            "/models/weird-00002-of-000029.gguf",
        ] {
            assert!(
                !has_non_first_shard_pattern(ok),
                "unexpected false positive: {ok}"
            );
        }

        let ini = r#"
[orphan-shard2]
model = /models/Qwen4-35B-A3B-Unbound-Q4_K_M-00002-of-00002.gguf

[valid-shard1]
model = /models/Qwen4-35B-A3B-Unbound-Q4_K_M-00001-of-00002.gguf

[single-file]
model = /models/MiniCPM5-Q4_K_M.gguf
"#;
        let sections = parse_ini_sections(ini);
        let roles = HashMap::new();
        assert_eq!(
            classify_parsed(&sections, &roles, "orphan-shard2", None, None),
            Some(Protection::NonFirstShard)
        );
        assert_eq!(
            classify_parsed(
                &sections,
                &roles,
                "valid-shard1",
                None,
                Some(HeaderInspection {
                    kind: None,
                    split_no: Some(0),
                })
            ),
            None
        );
        assert_eq!(
            classify_parsed(
                &sections,
                &roles,
                "single-file",
                None,
                Some(HeaderInspection {
                    kind: None,
                    split_no: Some(1),
                })
            ),
            Some(Protection::NonFirstShard)
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "single-file", None, None),
            None
        );
    }

    #[test]
    fn non_chat_helpers_blocked_by_header_reference_role_or_flag() {
        let ini = r#"
[main-chat]
model = /models/Main.gguf
mmproj = /models/mmproj-BF16.gguf
control-vector = /models/Qwen3.8-Flash-Next-experimental-speed-projection/Qwen3.8-Flash-Next-experimental-speed-projection.gguf
control-vector-scaled = /models/cv-scaled.gguf 0.5
lora-scaled = /models/lora-a.gguf:0.5, "/models/my lora b.gguf" 0.8

[Qwen3.8-Flash-Next-experimental-speed-projection]
model = /models/Qwen3.8-Flash-Next-experimental-speed-projection/Qwen3.8-Flash-Next-experimental-speed-projection.gguf
cache-ram = 1024

[cv-scaled]
model = /models/cv-scaled.gguf

[lora-a]
model = /models/lora-a.gguf

[my-lora-b]
model = /models/my lora b.gguf

[mmproj-alone]
model = /models/mmproj-BF16.gguf

[embed-model]
model = /models/embed.gguf
embedding = true

[chat-with-falsy-flags]
model = /models/chat-falsy.gguf
embedding = false
rerank = 0

[plain-chat]
model = /models/plain-chat.gguf
"#;
        let sections = parse_ini_sections(ini);
        let mut roles = HashMap::new();
        roles.insert("role-control".to_string(), "control_vector".to_string());

        // Consumer referencing mmproj, control-vector, and lora MUST remain tunable!
        assert_eq!(
            classify_parsed(&sections, &roles, "main-chat", None, None),
            None
        );
        // Falsy embedding/rerank flags MUST NOT false-positive a chat model.
        assert_eq!(
            classify_parsed(&sections, &roles, "chat-with-falsy-flags", None, None),
            None
        );
        // Referenced control-vector, scaled control-vector, and comma-separated/quoted LoRAs are blocked.
        assert_eq!(
            classify_parsed(
                &sections,
                &roles,
                "Qwen3.8-Flash-Next-experimental-speed-projection",
                None,
                None
            ),
            Some(Protection::NonChatHelper)
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "cv-scaled", None, None),
            Some(Protection::NonChatHelper)
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "lora-a", None, None),
            Some(Protection::NonChatHelper)
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "my-lora-b", None, None),
            Some(Protection::NonChatHelper)
        );

        for kind in [
            ModelKind::Control,
            ModelKind::Projector,
            ModelKind::Embedding,
            ModelKind::Reranker,
            ModelKind::Decision,
            ModelKind::System,
        ] {
            assert_eq!(
                classify_parsed(
                    &sections,
                    &roles,
                    "plain-chat",
                    None,
                    Some(HeaderInspection {
                        kind: Some(kind),
                        split_no: None,
                    })
                ),
                Some(Protection::NonChatHelper),
                "{kind:?}"
            );
        }
        assert_eq!(
            classify_parsed(
                &sections,
                &roles,
                "plain-chat",
                None,
                Some(HeaderInspection {
                    kind: Some(ModelKind::Chat),
                    split_no: None,
                })
            ),
            None
        );
        assert_eq!(
            classify_parsed(
                &sections,
                &roles,
                "plain-chat",
                None,
                Some(HeaderInspection {
                    kind: Some(ModelKind::Vision),
                    split_no: None,
                })
            ),
            None
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "mmproj-alone", None, None),
            Some(Protection::NonChatHelper)
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "embed-model", None, None),
            Some(Protection::NonChatHelper)
        );
        assert_eq!(
            classify_parsed(&sections, &roles, "role-control", None, None),
            Some(Protection::NonChatHelper)
        );
    }
}
