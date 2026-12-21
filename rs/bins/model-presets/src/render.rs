//! Render derived `models.ini` sections and Hermes config values, compute diffs,
//! and apply updates atomically with non-clobbering backups, mode preservation,
//! symlink refusal, directory fsync, post-write validation, and multi-file rollback.
//! Never restarts services.

use crate::registry::{
    escape_control_chars, has_control_or_bom, has_ini_control_or_bom, is_safe_ini_token,
    is_safe_ini_value_field, is_tiered_kv_allowed, is_tiered_kv_env_key, is_valid_env_key,
    is_valid_section_id, is_valid_threshold_key, parse_split_mode, Capabilities, ModelPreset,
    PresetStatus, Registry,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::File;
#[cfg(not(unix))]
use std::fs::{self, OpenOptions};
#[cfg(not(unix))]
use std::io::ErrorKind;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use rustix::fs::{
    fchmod, fstat, fsync, openat, renameat, statat, unlinkat, AtFlags, FileType, Mode, OFlags,
    Stat, CWD,
};
#[cfg(unix)]
use std::os::fd::OwnedFd;

/// Maximum bytes read from a target `models.ini` or Hermes `config.yaml` (16 MiB).
pub const MAX_CONFIG_FILE_BYTES: u64 = 16 * 1024 * 1024;

static UNIQUE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Context windows strictly below 512_000 trigger unpatched Hermes' raise-only 0.75 compression floor
/// (matches Hermes `agent/context_compressor.py`, constant `_SMALL_CTX_WINDOW_LIMIT = 512_000`).
pub const HERMES_SMALL_CTX_THRESHOLD_LIMIT: u64 = 512_000;
/// Unpatched Hermes raise-only compression floor for context windows below 512K.
pub const HERMES_SMALL_CTX_FLOOR: f64 = 0.75;

#[derive(Debug, Clone, Serialize)]
pub struct HermesValues {
    pub model_default: String,
    pub context_length: u64,
    pub threshold_key: String,
    pub compression_threshold: f64,
    pub slot_pin: Option<u32>,
    pub nv_lane_slot_map: Option<String>,
    pub hermes_threshold_honoured: bool,
    pub hermes_threshold_warning: Option<String>,
}

/// Derive a render-only `NV_LANE_SLOT_MAP` entry from `engine.slot_pin` and `parallel`.
/// Returns `None` for single-slot presets or when `slot_pin` is omitted / out of range.
pub fn derive_nv_lane_slot_map(preset: &ModelPreset) -> Option<String> {
    if !is_valid_section_id(&preset.id) || has_control_or_bom(&preset.id) {
        return None;
    }
    if preset.engine.parallel <= 1 {
        return None;
    }
    let pin = preset.engine.slot_pin?;
    if pin >= preset.engine.parallel {
        return None;
    }
    Some(format!("{}={pin}", preset.id))
}

pub fn derive_hermes_values(preset: &ModelPreset) -> HermesValues {
    let ctx = preset.hermes.context_length;
    let thr = preset.hermes.compression_threshold;
    let honoured = ctx >= HERMES_SMALL_CTX_THRESHOLD_LIMIT || thr >= HERMES_SMALL_CTX_FLOOR;
    let warning = if honoured {
        None
    } else {
        let floor_tok = ((ctx as f64) * HERMES_SMALL_CTX_FLOOR).round() as u64;
        let req_tok = ((ctx as f64) * thr).round() as u64;
        Some(format!(
            "hermes_threshold_honoured: false (context_length={ctx} < {HERMES_SMALL_CTX_THRESHOLD_LIMIT}; unpatched Hermes applies raise-only {HERMES_SMALL_CTX_FLOOR:.2} floor (~{floor_tok} tokens), so requested {} (~{req_tok} tokens) is not yet honoured until the per-model model_threshold_tokens patch exists)",
            format_threshold(thr)
        ))
    };
    HermesValues {
        model_default: preset.id.clone(),
        context_length: ctx,
        threshold_key: preset.hermes.threshold_key.clone(),
        compression_threshold: thr,
        slot_pin: preset.engine.slot_pin,
        nv_lane_slot_map: derive_nv_lane_slot_map(preset),
        hermes_threshold_honoured: honoured,
        hermes_threshold_warning: warning,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HermesMismatch {
    pub kind: String,
    pub field: String,
    pub preset_id: Option<String>,
    pub expected: String,
    pub actual: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HermesCheckReport {
    pub ok: bool,
    pub model_default: Option<String>,
    pub model_context_length: Option<u64>,
    pub checked_thresholds: usize,
    pub mismatches: Vec<HermesMismatch>,
    pub warnings: Vec<String>,
}

/// Maximum nesting depth allowed by the strict Hermes YAML parser.
pub const MAX_HERMES_YAML_DEPTH: usize = 32;

/// Exact equivalent of Hermes `agent/context_compressor.py`, function `_model_threshold_key_rank`.
///
/// Returns `Some((substr_char_len, scoped))` where `scoped` is `0` for bare keys and `1` for
/// `"<provider>:<substr>"` keys, or `None` when the key does not match.
///
/// Matches Python semantics exactly:
/// - `key.partition(":")` splits on the first `:` (`split_once(':')`).
/// - Substring matching on `model` is case-sensitive (`model.contains(substr)`).
/// - Provider/scope comparison trims whitespace and lowercases (`scope.trim().to_ascii_lowercase() == provider`).
/// - Length uses Unicode scalar value count (`.chars().count()`, matching Python `len()`).
pub fn model_threshold_key_rank(key: &str, model: &str, provider: &str) -> Option<(usize, u8)> {
    let prov_norm = provider.trim().to_ascii_lowercase();
    match key.split_once(':') {
        None => {
            if model.contains(key) {
                Some((key.chars().count(), 0))
            } else {
                None
            }
        }
        Some((scope, substr)) => {
            if scope.trim().to_ascii_lowercase() == prov_norm && model.contains(substr) {
                Some((substr.chars().count(), 1))
            } else {
                None
            }
        }
    }
}

/// Strip a trailing `.gguf` extension (case-insensitive) without panicking on non-ASCII inputs.
fn strip_gguf_ext(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 5
        && bytes
            .get(bytes.len() - 5..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(b".gguf"))
    {
        s.get(..bytes.len() - 5).unwrap_or(s)
    } else {
        s
    }
}

/// Find a preset matching `name` (or its `.gguf`-stripped stem) case-insensitively by id or alias.
fn find_preset_by_name<'a>(reg: &'a Registry, name: &str) -> Option<&'a ModelPreset> {
    let stem = strip_gguf_ext(name);
    reg.models.iter().find(|m| {
        m.id.eq_ignore_ascii_case(name)
            || m.id.eq_ignore_ascii_case(stem)
            || m.aliases
                .iter()
                .any(|a| a.eq_ignore_ascii_case(name) || a.eq_ignore_ascii_case(stem))
    })
}

/// Exact equivalent of Hermes `agent/context_compressor.py`, function `resolve_model_threshold`
/// winner selection: picks `max(((rank, key) for rank, key in ranked if rank is not None))`,
/// breaking `(substr_char_len, scoped)` ties by lexicographically largest key.
pub fn resolve_model_threshold_winner<'a>(
    model: &str,
    model_thresholds: &'a BTreeMap<String, f64>,
    provider: &str,
) -> Option<(&'a String, f64, (usize, u8))> {
    if model_thresholds.is_empty() || model.is_empty() {
        return None;
    }
    let prov_norm = provider.trim().to_ascii_lowercase();
    model_thresholds
        .iter()
        .filter_map(|(k, &v)| {
            let rank = model_threshold_key_rank(k, model, &prov_norm)?;
            Some((k, v, rank))
        })
        .max_by(|(ka, _, ra), (kb, _, rb)| (ra, ka).cmp(&(rb, kb)))
}

fn is_canonical_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'+' | b'-')
}

/// Detect YAML 1.1 sexagesimal scalars (e.g. `1:30`, `12:00:00`, `01:30.5`) that PyYAML
/// `safe_load` converts to ints/floats while YAML 1.2 (`ruamel.yaml`) keeps as strings.
fn is_yaml_sexagesimal(s: &str) -> bool {
    if !s.contains(':') {
        return false;
    }
    let stripped = s
        .strip_prefix('+')
        .or_else(|| s.strip_prefix('-'))
        .unwrap_or(s);
    if stripped.is_empty() {
        return false;
    }
    let mut parts = stripped.split(':');
    let mut count = 0usize;
    let mut saw_digit = false;
    for part in &mut parts {
        if part.is_empty() {
            return false;
        }
        if !part
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'_' || b == b'.')
        {
            return false;
        }
        if part.bytes().any(|b| b.is_ascii_digit()) {
            saw_digit = true;
        }
        count += 1;
    }
    count >= 2 && saw_digit
}

/// Return true if an unquoted YAML token is a non-string scalar (null, bool, `=`,
/// numeric, sexagesimal, or ISO date-like) per YAML 1.1/1.2 core schema.
fn is_non_string_yaml_scalar(unquoted: &str) -> bool {
    let s = unquoted.trim();
    if s.is_empty() || s == "~" || s == "=" {
        return true;
    }
    if is_yaml_sexagesimal(s) {
        return true;
    }
    let lc = s.to_ascii_lowercase();
    if matches!(
        lc.as_str(),
        "null"
            | "true"
            | "false"
            | "yes"
            | "no"
            | "on"
            | "off"
            | "y"
            | "n"
            | "nan"
            | ".nan"
            | "inf"
            | ".inf"
            | "+inf"
            | "-inf"
            | "+.inf"
            | "-.inf"
            | "---"
            | "..."
    ) {
        return true;
    }
    // Plain number (int, float, hex/oct/bin, scientific, optional leading sign).
    let stripped = s
        .strip_prefix('+')
        .or_else(|| s.strip_prefix('-'))
        .unwrap_or(s);
    if let Some(&first) = stripped.as_bytes().first() {
        if first.is_ascii_digit() || first == b'.' {
            if stripped.starts_with("0x")
                || stripped.starts_with("0X")
                || stripped.starts_with("0o")
                || stripped.starts_with("0O")
                || stripped.starts_with("0b")
                || stripped.starts_with("0B")
            {
                return true;
            }
            if stripped
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'e' | b'E' | b'+' | b'-'))
                && stripped.bytes().any(|b| b.is_ascii_digit())
            {
                return true;
            }
            // ISO-style date/timestamp prefix YYYY-MM-DD
            if stripped.len() >= 10
                && stripped.as_bytes().get(4) == Some(&b'-')
                && stripped.as_bytes().get(7) == Some(&b'-')
                && stripped.bytes().take(4).all(|b| b.is_ascii_digit())
            {
                return true;
            }
        }
    }
    false
}

/// Parse a simple quoted YAML scalar (`"..."` or `'...'`) with NO escape sequences,
/// NO `#` characters, NO interior quote chars, and NO control/format chars.
fn parse_simple_quoted_scalar(raw: &str) -> Option<&str> {
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        if inner.contains('\\') || inner.contains('"') || inner.contains('#') {
            return None;
        }
        return Some(inner);
    }
    if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        if inner.contains('\\') || inner.contains('\'') || inner.contains('#') {
            return None;
        }
        return Some(inner);
    }
    None
}

/// Positive whitelist for canonical model identifiers (`model.default`).
/// Accepts either plain scalars matching `^[A-Za-z0-9][A-Za-z0-9._:/+-]*$` (not YAML 1.1/1.2
/// reserved/non-string/sexagesimal scalars and not ending in `:`), or simple quoted scalars
/// `"..."`/`'...'` with no escapes, no `#`, and non-empty body matching `^[A-Za-z0-9._:/+-]+$`.
fn parse_canonical_id(raw: &str) -> Option<&str> {
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with('"') || raw.starts_with('\'') {
        let inner = parse_simple_quoted_scalar(raw)?;
        if inner.is_empty() || !inner.bytes().all(is_canonical_id_byte) {
            return None;
        }
        return Some(inner);
    }
    if raw.ends_with('"') || raw.ends_with('\'') {
        return None;
    }
    let first = *raw.as_bytes().first()?;
    if !first.is_ascii_alphanumeric()
        || raw.ends_with(':')
        || !raw.bytes().all(is_canonical_id_byte)
        || is_non_string_yaml_scalar(raw)
    {
        return None;
    }
    Some(raw)
}

/// Positive whitelist for `model.provider` (same as `parse_canonical_id`, plus allows empty
/// quoted `""` / `''` to indicate unset provider).
fn parse_canonical_provider(raw: &str) -> Option<&str> {
    if raw == "\"\"" || raw == "''" {
        return Some("");
    }
    parse_canonical_id(raw)
}

/// Positive whitelist for canonical positive base-10 integers (`^[1-9][0-9]*$`).
/// Rejects quotes, `0`, leading zeros (`0262144`), `_`, `0x`/`0o`/`0b`, signs, exponents,
/// floats, `.inf`/`.nan`, sexagesimal `1:30`, booleans/nulls, and inline `#`.
fn parse_canonical_pos_int(raw: &str) -> Option<u64> {
    let first = *raw.as_bytes().first()?;
    if !matches!(first, b'1'..=b'9') || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>().ok()
}

/// Positive whitelist for canonical decimal thresholds (`^(0|[1-9][0-9]*)\.[0-9]+$|^[01]$`).
/// Rejects quotes, leading zeros (`00.50`, `01`), `.5`, `0.`, `_`, signs, exponents,
/// `.inf`/`.nan`, sexagesimal `1:30`, booleans/nulls, and inline `#`.
fn parse_canonical_threshold(raw: &str) -> Option<f64> {
    if raw == "0" {
        return Some(0.0);
    }
    if raw == "1" {
        return Some(1.0);
    }
    let (int_part, frac_part) = raw.split_once('.')?;
    if frac_part.is_empty() || !frac_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let valid_int = int_part == "0"
        || (int_part
            .as_bytes()
            .first()
            .is_some_and(|b| matches!(b, b'1'..=b'9'))
            && int_part.bytes().all(|b| b.is_ascii_digit()));
    if !valid_int {
        return None;
    }
    let v = raw.parse::<f64>().ok()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

/// Positive whitelist for keys inside `compression.model_thresholds` and
/// `compression.model_threshold_tokens`. Returns `(unquoted_key, was_quoted)`.
fn parse_canonical_threshold_key(raw_key: &str) -> Option<(&str, bool)> {
    if raw_key.is_empty() {
        return None;
    }
    if raw_key.starts_with('"') || raw_key.starts_with('\'') {
        let inner = parse_simple_quoted_scalar(raw_key)?;
        if inner.is_empty() || !inner.bytes().all(is_canonical_id_byte) {
            return None;
        }
        return Some((inner, true));
    }
    if raw_key.ends_with('"') || raw_key.ends_with('\'') {
        return None;
    }
    let first = *raw_key.as_bytes().first()?;
    if !first.is_ascii_alphanumeric()
        || raw_key.ends_with(':')
        || !raw_key.bytes().all(is_canonical_id_byte)
        || is_non_string_yaml_scalar(raw_key)
    {
        return None;
    }
    Some((raw_key, false))
}

/// Positive whitelist for unrelated YAML mapping keys.
fn parse_canonical_unrelated_key(raw_key: &str) -> Option<&str> {
    if raw_key.is_empty() {
        return None;
    }
    if raw_key.starts_with('"') || raw_key.starts_with('\'') {
        let inner = parse_simple_quoted_scalar(raw_key)?;
        if inner.is_empty() || !inner.bytes().all(is_canonical_id_byte) {
            return None;
        }
        return Some(inner);
    }
    if raw_key.ends_with('"') || raw_key.ends_with('\'') {
        return None;
    }
    let first = *raw_key.as_bytes().first()?;
    if !(first.is_ascii_alphanumeric() || first == b'_')
        || raw_key.ends_with(':')
        || !raw_key.bytes().all(is_canonical_id_byte)
        || is_non_string_yaml_scalar(raw_key)
    {
        return None;
    }
    Some(raw_key)
}

/// Positive whitelist for unrelated YAML scalar or flat flow-sequence values.
/// Block scalars (`|`, `>`), flow mappings (`{...}`), anchors/aliases/tags, escapes,
/// unspaced `#`, and multi-word plain scalars are rejected.
fn is_canonical_unrelated_val(val: &str) -> bool {
    if val.is_empty() {
        return true;
    }
    if val.starts_with('"') || val.starts_with('\'') {
        return parse_simple_quoted_scalar(val).is_some();
    }
    if val.starts_with('[') {
        let Some(rest) = val.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
            return false;
        };
        let inner = rest.trim();
        if inner.is_empty() {
            return true;
        }
        for raw_item in inner.split(',') {
            let item = raw_item.trim();
            if item.is_empty() {
                return false;
            }
            if item.starts_with('"') || item.starts_with('\'') {
                if parse_simple_quoted_scalar(item).is_none() {
                    return false;
                }
            } else if !is_canonical_plain_scalar_val(item) {
                return false;
            }
        }
        return true;
    }
    is_canonical_plain_scalar_val(val)
}

fn is_canonical_plain_scalar_val(val: &str) -> bool {
    if val.is_empty()
        || !val.bytes().all(is_canonical_id_byte)
        || val.ends_with(':')
        || val.starts_with(':')
        || val.starts_with("---")
        || val.starts_with("...")
        || matches!(val, "-" | "+" | "." | "=" | ":")
        || is_yaml_sexagesimal(val)
    {
        return false;
    }
    true
}

/// Strict canonical `key: value` splitter matching YAML block mapping syntax:
/// - Quoted keys (`"..."` / `'...'`) allow no escapes, no `#`, no interior quote, and must be
///   followed immediately by `:` and then either end-of-line or an ASCII space (`' '`).
/// - Unquoted keys split on the first `:` followed by end-of-line or an ASCII space (`' '`),
///   allowing internal `:` inside provider-scoped keys like `local:Qwen4-35B: 0.90`.
fn split_yaml_key_val_strict(trimmed: &str) -> Option<(&str, &str)> {
    if trimmed.is_empty() || trimmed.starts_with('?') || trimmed.starts_with(':') {
        return None;
    }
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        let quote = trimmed.chars().next()?;
        let mut close_idx: Option<usize> = None;
        for (idx, ch) in trimmed.char_indices().skip(1) {
            if ch == '\\' || ch == '#' {
                return None;
            }
            if ch == quote {
                close_idx = Some(idx);
                break;
            }
        }
        let end_q = close_idx?;
        let after_q = trimmed.get(end_q + 1..)?;
        let rest = after_q.strip_prefix(':')?;
        let val = if rest.is_empty() {
            ""
        } else {
            let v = rest.strip_prefix(' ')?;
            v.trim_start()
        };
        if val.contains('\t') {
            return None;
        }
        let raw_key = trimmed.get(..=end_q)?;
        return Some((raw_key, val));
    }

    let bytes = trimmed.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':' {
            let next = bytes.get(idx + 1).copied();
            if next.is_none() || next == Some(b' ') {
                let raw_key = trimmed.get(..idx)?;
                if raw_key.is_empty() || raw_key.bytes().any(|c| c.is_ascii_whitespace()) {
                    return None;
                }
                let val = trimmed.get(idx + 1..).unwrap_or("").trim_start();
                if val.contains('\t') {
                    return None;
                }
                return Some((raw_key, val));
            }
        }
    }
    None
}

/// Strict YAML key/value parser frame for tracking duplicate keys at every nesting level.
struct YamlFrame {
    indent: usize,
    is_seq: bool,
    keys: BTreeSet<String>,
}

/// Read-only strict comparison of a Hermes `config.yaml` against the preset registry.
///
/// Uses **positive whitelisting of canonical line shapes** and fails closed (returns `Err`,
/// CLI exit code 2) on ANY line that does not match:
/// - control/format/bidi/line-separator/NBSP/VS/Hangul-filler/PUA/BOM chars or tab indentation
/// - multi-document markers (`---`, `...`) or directives (`%YAML`, `%TAG`)
/// - inline `#` comments unless preceded by at least one ASCII space (`' '`) or at column 0
///   (YAML §6.6: an unspaced `#` stays part of the scalar and fails the whitelist)
/// - quoted scalars containing escapes (`\`), `#`, or interior quotes
/// - nesting depth exceeding `MAX_HERMES_YAML_DEPTH`
/// - duplicate keys at ANY nesting level (including quoted vs unquoted spellings)
/// - anchors (`&`), aliases (`*`), merge keys (`<<`), tags (`!`), or complex keys (`?`)
/// - block scalars (`|`, `>`) and flow mappings (`{...}`), including on unrelated keys
/// - non-canonical integers (rejects leading zeros like `0262144`, `0`, `_`, `0x`/`0o`/`0b`,
///   signs, exponents, `.inf`/`.nan`, sexagesimal `1:30`, booleans/nulls, quotes)
/// - non-canonical thresholds (accepts only `^(0|[1-9][0-9]*)\.[0-9]+$|^[01]$`)
/// - degenerate provider-scoped threshold keys with empty scope or empty substring
///   (`"Qwen4-35B:"`, `":Qwen4-35B"`, `":"`)
/// - missing required sections (`model`, `compression`, `compression.model_thresholds`) or
///   missing required keys (`model.default`, `model.context_length`)
///
/// Also validates `model.provider`, `compression.threshold`, and
/// `compression.model_threshold_tokens` if present.
///
/// Rules enforced (exit code 1 mismatch, never OK):
/// - **Case-sensitive registry key check:** evaluates Hermes' exact `_model_threshold_key_rank`
///   / `resolve_model_threshold` ranking across every active preset's id, aliases, and matching
///   `model.default` (case-insensitive, with optional `.gguf` suffix). If `reg_rank` is `None`
///   for any of those names, emits `threshold_key_unmatched`; any bare or provider-scoped key
///   that outranks or ties the registry key emits `threshold_override_mismatch`.
/// - **`--model` vs `model.default` rule:** when `--model` is supplied, `config.yaml`'s
///   `model.default` is still verified — if `model.default` resolves to a superseded preset
///   (without `--allow-superseded`) emits `superseded_model`, and if `model.default` resolves
///   to a different preset (or non-matching unknown name) than `--model` emits
///   `model_default_mismatch` (`rc=1`, not `rc=2`, because the YAML is valid and readable).
/// - **`model.provider: auto`:** matches Hermes (`hermes_cli/runtime_provider.py`,
///   `hermes_cli/main.py`), where `"auto"` is the unresolved sentinel rather than a concrete
///   provider slug — treated identically to absent/empty so `""` and every scope in
///   `compression.model_thresholds` are evaluated.
///
/// Never writes any file.
pub fn compare_hermes_config(
    yaml_text: &str,
    reg: &Registry,
    model_hint: Option<&str>,
    allow_superseded: bool,
) -> Result<HermesCheckReport, String> {
    if let Some(hint) = model_hint {
        if has_control_or_bom(hint) {
            return Err(
                "invalid --model value: contains forbidden control or format character".into(),
            );
        }
    }

    let mut stack: Vec<YamlFrame> = Vec::new();
    let mut model_sections = 0usize;
    let mut comp_sections = 0usize;
    let mut mt_sections = 0usize;
    let mut mtt_sections = 0usize;

    let mut in_model = false;
    let mut model_child_indent: Option<usize> = None;
    let mut in_comp = false;
    let mut comp_child_indent: Option<usize> = None;
    let mut mt_indent: Option<usize> = None;
    let mut mt_child_indent: Option<usize> = None;
    let mut mtt_indent: Option<usize> = None;
    let mut mtt_child_indent: Option<usize> = None;

    let mut expect_mapping_for: Option<(String, usize)> = None;
    let mut forbid_children_under: Option<(String, usize)> = None;

    let mut found_default: Option<String> = None;
    let mut found_provider: Option<String> = None;
    let mut found_ctx: Option<u64> = None;
    let mut found_global_threshold: Option<f64> = None;
    let mut found_thresholds: BTreeMap<String, f64> = BTreeMap::new();
    let mut found_threshold_tokens: BTreeMap<String, u64> = BTreeMap::new();

    for (idx, raw_line) in yaml_text.split('\n').enumerate() {
        let line_no = idx + 1;
        if has_control_or_bom(raw_line) {
            return Err(format!(
                "Hermes YAML line {line_no}: contains forbidden control, line-separator, bidi, or format character"
            ));
        }
        if has_yaml_tab_indent(raw_line) || raw_line.starts_with('\t') {
            return Err(format!(
                "Hermes YAML line {line_no}: tab indentation is forbidden in YAML"
            ));
        }
        if let Some(first_non_space) = raw_line.find(|c| c != ' ') {
            let ch = raw_line
                .get(first_non_space..)
                .and_then(|s| s.chars().next())
                .unwrap_or(' ');
            if ch.is_whitespace() && ch != ' ' {
                return Err(format!(
                    "Hermes YAML line {line_no}: non-space leading whitespace is forbidden"
                ));
            }
        }
        let stripped = strip_yaml_inline_comment(raw_line);
        let indent = stripped.bytes().take_while(|b| *b == b' ').count();
        let trimmed = stripped.get(indent..).unwrap_or("").trim_end();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if indent == 0
            && (trimmed == "---"
                || trimmed.starts_with("--- ")
                || trimmed == "..."
                || trimmed.starts_with("... ")
                || trimmed.starts_with('%'))
        {
            return Err(format!(
                "Hermes YAML line {line_no}: multi-document markers and YAML directives are forbidden"
            ));
        }

        if let Some((ref path, parent_ind)) = forbid_children_under {
            if indent > parent_ind {
                return Err(format!(
                    "Hermes YAML line {line_no}: unexpected nested content under scalar '{path}'"
                ));
            }
            forbid_children_under = None;
        }
        if let Some((ref path, parent_ind)) = expect_mapping_for {
            if indent <= parent_ind {
                return Err(format!(
                    "Hermes YAML line {line_no}: section '{path}' is empty or not a mapping"
                ));
            }
            expect_mapping_for = None;
        }

        if trimmed == "-" || trimmed.starts_with("- ") {
            if in_model && model_child_indent.is_none() && indent > 0 {
                return Err(format!(
                    "Hermes YAML line {line_no}: 'model' must be a mapping, not a sequence"
                ));
            }
            if in_comp && comp_child_indent.is_none() && indent > 0 {
                return Err(format!(
                    "Hermes YAML line {line_no}: 'compression' must be a mapping, not a sequence"
                ));
            }
            if mt_indent.is_some_and(|mti| indent > mti) {
                return Err(format!(
                    "Hermes YAML line {line_no}: 'compression.model_thresholds' must be a mapping, not a sequence"
                ));
            }
            if mtt_indent.is_some_and(|mtti| indent > mtti) {
                return Err(format!(
                    "Hermes YAML line {line_no}: 'compression.model_threshold_tokens' must be a mapping, not a sequence"
                ));
            }
            let item_rest = trimmed.strip_prefix('-').unwrap_or("").trim();
            while stack.last().is_some_and(|f| f.indent > indent) {
                stack.pop();
            }
            if stack.len() + 1 > MAX_HERMES_YAML_DEPTH {
                return Err(format!(
                    "Hermes YAML line {line_no}: nesting depth exceeds maximum ({MAX_HERMES_YAML_DEPTH})"
                ));
            }
            match stack.last() {
                Some(f) if f.indent == indent && f.is_seq => {}
                Some(f) if f.indent < indent => {
                    stack.push(YamlFrame {
                        indent,
                        is_seq: true,
                        keys: BTreeSet::new(),
                    });
                }
                None => {
                    stack.push(YamlFrame {
                        indent,
                        is_seq: true,
                        keys: BTreeSet::new(),
                    });
                }
                _ => {
                    return Err(format!(
                        "Hermes YAML line {line_no}: unexpected sequence indentation"
                    ));
                }
            }
            if let Some((ik, iv)) = split_yaml_key_val_strict(item_rest) {
                let Some(unq) = parse_canonical_unrelated_key(ik) else {
                    return Err(format!(
                        "Hermes YAML line {line_no}: non-canonical key '{}'",
                        escape_control_chars(ik)
                    ));
                };
                if unq == "<<" {
                    return Err(format!(
                        "Hermes YAML line {line_no}: YAML merge key '<<' is forbidden"
                    ));
                }
                if !is_canonical_unrelated_val(iv) {
                    return Err(format!(
                        "Hermes YAML line {line_no}: non-canonical value for '{}'",
                        escape_control_chars(unq)
                    ));
                }
                let mut keys = BTreeSet::new();
                keys.insert(unq.to_owned());
                stack.push(YamlFrame {
                    indent: indent + 2,
                    is_seq: false,
                    keys,
                });
            } else if !is_canonical_unrelated_val(item_rest) {
                return Err(format!(
                    "Hermes YAML line {line_no}: non-canonical sequence item '{}'",
                    escape_control_chars(item_rest)
                ));
            }
            continue;
        }

        let Some((raw_key, val)) = split_yaml_key_val_strict(trimmed) else {
            return Err(format!(
                "Hermes YAML line {line_no}: unsupported or non-canonical YAML line (expected 'key: value')"
            ));
        };

        // Determine active section context before validating the key so threshold/token keys
        // use their dedicated positive whitelist (which permits `scope:substr`).
        let in_mt_entry = in_comp && mt_indent.is_some_and(|mti| indent > mti);
        let in_mtt_entry = in_comp && mtt_indent.is_some_and(|mtti| indent > mtti);

        let key_str: &str = if in_mt_entry || in_mtt_entry {
            let Some((k, _was_quoted)) = parse_canonical_threshold_key(raw_key) else {
                return Err(format!(
                    "Hermes YAML line {line_no}: non-canonical threshold key '{}'",
                    escape_control_chars(raw_key)
                ));
            };
            if let Some((scope, substr)) = k.split_once(':') {
                if scope.is_empty() || substr.is_empty() || substr == ":" {
                    return Err(format!(
                        "Hermes YAML line {line_no}: degenerate provider-scoped threshold key '{}'",
                        escape_control_chars(k)
                    ));
                }
            }
            k
        } else {
            let Some(k) = parse_canonical_unrelated_key(raw_key) else {
                return Err(format!(
                    "Hermes YAML line {line_no}: non-canonical YAML key '{}'",
                    escape_control_chars(raw_key)
                ));
            };
            k
        };
        if key_str == "<<" {
            return Err(format!(
                "Hermes YAML line {line_no}: YAML merge key '<<' is forbidden"
            ));
        }

        while stack.last().is_some_and(|f| f.indent > indent) {
            stack.pop();
        }
        match stack.last_mut() {
            Some(f) if f.indent == indent && !f.is_seq => {
                if !f.keys.insert(key_str.to_owned()) {
                    return Err(format!(
                        "Hermes YAML line {line_no}: duplicate key '{}'",
                        escape_control_chars(key_str)
                    ));
                }
            }
            Some(f) if f.indent < indent => {
                if stack.len() + 1 > MAX_HERMES_YAML_DEPTH {
                    return Err(format!(
                        "Hermes YAML line {line_no}: nesting depth exceeds maximum ({MAX_HERMES_YAML_DEPTH})"
                    ));
                }
                let mut keys = BTreeSet::new();
                keys.insert(key_str.to_owned());
                stack.push(YamlFrame {
                    indent,
                    is_seq: false,
                    keys,
                });
            }
            None => {
                if indent != 0 {
                    return Err(format!(
                        "Hermes YAML line {line_no}: unexpected leading indentation"
                    ));
                }
                let mut keys = BTreeSet::new();
                keys.insert(key_str.to_owned());
                stack.push(YamlFrame {
                    indent: 0,
                    is_seq: false,
                    keys,
                });
            }
            Some(_) => {
                return Err(format!(
                    "Hermes YAML line {line_no}: inconsistent indentation"
                ));
            }
        }

        if indent == 0 {
            in_model = false;
            model_child_indent = None;
            in_comp = false;
            comp_child_indent = None;
            mt_indent = None;
            mt_child_indent = None;
            mtt_indent = None;
            mtt_child_indent = None;
            if key_str == "model" {
                if !val.is_empty() {
                    return Err(format!(
                        "Hermes YAML line {line_no}: 'model' must be a block mapping, not '{}'",
                        escape_control_chars(val)
                    ));
                }
                model_sections += 1;
                if model_sections > 1 {
                    return Err("Hermes YAML contains duplicate top-level 'model:' blocks".into());
                }
                in_model = true;
                expect_mapping_for = Some(("model".into(), 0));
            } else if key_str == "compression" {
                if !val.is_empty() {
                    return Err(format!(
                        "Hermes YAML line {line_no}: 'compression' must be a block mapping, not '{}'",
                        escape_control_chars(val)
                    ));
                }
                comp_sections += 1;
                if comp_sections > 1 {
                    return Err(
                        "Hermes YAML contains duplicate top-level 'compression:' blocks".into(),
                    );
                }
                in_comp = true;
                expect_mapping_for = Some(("compression".into(), 0));
            } else if !is_canonical_unrelated_val(val) {
                return Err(format!(
                    "Hermes YAML line {line_no}: non-canonical value for '{}'",
                    escape_control_chars(key_str)
                ));
            }
            continue;
        }

        if in_model {
            let child_ind = *model_child_indent.get_or_insert(indent);
            if indent == child_ind && key_str == "default" {
                let Some(clean_val) = parse_canonical_id(val) else {
                    return Err(format!(
                        "Hermes YAML line {line_no}: 'model.default' value '{}' fails canonical id whitelist",
                        escape_control_chars(val)
                    ));
                };
                if found_default.replace(clean_val.to_owned()).is_some() {
                    return Err("Hermes YAML contains duplicate model.default".into());
                }
                forbid_children_under = Some(("model.default".into(), indent));
            } else if indent == child_ind && key_str == "provider" {
                let Some(clean_prov) = parse_canonical_provider(val) else {
                    return Err(format!(
                        "Hermes YAML line {line_no}: 'model.provider' value '{}' fails canonical id whitelist",
                        escape_control_chars(val)
                    ));
                };
                if found_provider
                    .replace(clean_prov.to_ascii_lowercase())
                    .is_some()
                {
                    return Err("Hermes YAML contains duplicate model.provider".into());
                }
                forbid_children_under = Some(("model.provider".into(), indent));
            } else if indent == child_ind && key_str == "context_length" {
                let Some(parsed) = parse_canonical_pos_int(val) else {
                    return Err(format!(
                        "Hermes YAML line {line_no}: model.context_length '{}' fails canonical integer whitelist (^[1-9][0-9]*$)",
                        escape_control_chars(val)
                    ));
                };
                if found_ctx.replace(parsed).is_some() {
                    return Err("Hermes YAML contains duplicate model.context_length".into());
                }
                forbid_children_under = Some(("model.context_length".into(), indent));
            } else if !is_canonical_unrelated_val(val) {
                return Err(format!(
                    "Hermes YAML line {line_no}: non-canonical value for 'model.{}'",
                    escape_control_chars(key_str)
                ));
            }
        } else if in_comp {
            if let Some(mti) = mt_indent {
                if indent <= mti {
                    mt_indent = None;
                    mt_child_indent = None;
                } else {
                    let child_ind = *mt_child_indent.get_or_insert(indent);
                    if indent != child_ind {
                        return Err(format!(
                            "Hermes YAML line {line_no}: unexpected indentation inside compression.model_thresholds"
                        ));
                    }
                    let Some(parsed) = parse_canonical_threshold(val) else {
                        return Err(format!(
                            "Hermes YAML line {line_no}: compression.model_thresholds.{} '{}' fails canonical threshold whitelist (^(0|[1-9][0-9]*)\\.[0-9]+$|^[01]$)",
                            escape_control_chars(key_str),
                            escape_control_chars(val)
                        ));
                    };
                    if found_thresholds
                        .insert(key_str.to_owned(), parsed)
                        .is_some()
                    {
                        return Err(format!(
                            "Hermes YAML contains duplicate compression.model_thresholds.{}",
                            escape_control_chars(key_str)
                        ));
                    }
                    forbid_children_under =
                        Some((format!("compression.model_thresholds.{key_str}"), indent));
                    continue;
                }
            }
            if let Some(mtti) = mtt_indent {
                if indent <= mtti {
                    mtt_indent = None;
                    mtt_child_indent = None;
                } else {
                    let child_ind = *mtt_child_indent.get_or_insert(indent);
                    if indent != child_ind {
                        return Err(format!(
                            "Hermes YAML line {line_no}: unexpected indentation inside compression.model_threshold_tokens"
                        ));
                    }
                    let Some(parsed) = parse_canonical_pos_int(val) else {
                        return Err(format!(
                            "Hermes YAML line {line_no}: compression.model_threshold_tokens.{} '{}' fails canonical integer whitelist (^[1-9][0-9]*$)",
                            escape_control_chars(key_str),
                            escape_control_chars(val)
                        ));
                    };
                    if found_threshold_tokens
                        .insert(key_str.to_owned(), parsed)
                        .is_some()
                    {
                        return Err(format!(
                            "Hermes YAML contains duplicate compression.model_threshold_tokens.{}",
                            escape_control_chars(key_str)
                        ));
                    }
                    forbid_children_under = Some((
                        format!("compression.model_threshold_tokens.{key_str}"),
                        indent,
                    ));
                    continue;
                }
            }
            let comp_ind = *comp_child_indent.get_or_insert(indent);
            if indent == comp_ind && key_str == "threshold" {
                let Some(parsed) = parse_canonical_threshold(val) else {
                    return Err(format!(
                        "Hermes YAML line {line_no}: compression.threshold '{}' fails canonical threshold whitelist (^(0|[1-9][0-9]*)\\.[0-9]+$|^[01]$)",
                        escape_control_chars(val)
                    ));
                };
                if found_global_threshold.replace(parsed).is_some() {
                    return Err("Hermes YAML contains duplicate compression.threshold".into());
                }
                forbid_children_under = Some(("compression.threshold".into(), indent));
            } else if indent == comp_ind && key_str == "model_thresholds" {
                if !val.is_empty() {
                    return Err(format!(
                        "Hermes YAML line {line_no}: 'compression.model_thresholds' must be a block mapping, not '{}'",
                        escape_control_chars(val)
                    ));
                }
                mt_sections += 1;
                // Deliberate defense-in-depth (R3_REV_M10): the `YamlFrame` duplicate-key stack
                // check above already rejects repeated `model_thresholds` keys at the same indent;
                // this counter independently enforces at most one section block.
                if mt_sections > 1 {
                    return Err(
                        "Hermes YAML contains duplicate 'compression.model_thresholds' blocks"
                            .into(),
                    );
                }
                mt_indent = Some(indent);
                mt_child_indent = None;
                expect_mapping_for = Some(("compression.model_thresholds".into(), indent));
            } else if indent == comp_ind && key_str == "model_threshold_tokens" {
                if !val.is_empty() {
                    return Err(format!(
                        "Hermes YAML line {line_no}: 'compression.model_threshold_tokens' must be a block mapping, not '{}'",
                        escape_control_chars(val)
                    ));
                }
                mtt_sections += 1;
                if mtt_sections > 1 {
                    return Err(
                        "Hermes YAML contains duplicate 'compression.model_threshold_tokens' blocks"
                            .into(),
                    );
                }
                mtt_indent = Some(indent);
                mtt_child_indent = None;
                expect_mapping_for = Some(("compression.model_threshold_tokens".into(), indent));
            } else if !is_canonical_unrelated_val(val) {
                return Err(format!(
                    "Hermes YAML line {line_no}: non-canonical value for 'compression.{}'",
                    escape_control_chars(key_str)
                ));
            }
        } else if !is_canonical_unrelated_val(val) {
            return Err(format!(
                "Hermes YAML line {line_no}: non-canonical value for '{}'",
                escape_control_chars(key_str)
            ));
        }
    }

    if let Some((path, _)) = expect_mapping_for {
        return Err(format!(
            "Hermes YAML section '{path}' is empty or missing child mapping"
        ));
    }
    if model_sections != 1 {
        return Err(format!(
            "Hermes YAML expected exactly 1 top-level 'model:' block, found {model_sections}"
        ));
    }
    if comp_sections != 1 {
        return Err(format!(
            "Hermes YAML expected exactly 1 top-level 'compression:' block, found {comp_sections}"
        ));
    }
    if mt_sections != 1 {
        return Err(format!(
            "Hermes YAML expected exactly 1 'compression.model_thresholds:' block, found {mt_sections}"
        ));
    }
    let Some(actual_default) = found_default.clone() else {
        return Err("Hermes YAML missing required key 'model.default'".into());
    };
    let Some(actual_ctx) = found_ctx else {
        return Err("Hermes YAML missing required key 'model.context_length'".into());
    };

    let mut mismatches = Vec::new();
    let mut warnings = Vec::new();
    if let Some(gt) = found_global_threshold {
        if !(0.0..=1.0).contains(&gt) {
            warnings.push(format!("compression.threshold={gt} is outside [0.0, 1.0]"));
        }
    }
    if !found_threshold_tokens.is_empty() {
        warnings.push(format!(
            "compression.model_threshold_tokens present ({} entries); validated syntactically",
            found_threshold_tokens.len()
        ));
    }

    // Compare model.context_length against selected --model or model.default.
    let trimmed_hint = model_hint.map(str::trim).filter(|s| !s.is_empty());
    let lookup_name = trimmed_hint.unwrap_or(actual_default.as_str());
    let lookup_preset = find_preset_by_name(reg, lookup_name);
    if let Some(preset) = lookup_preset {
        if preset.status == PresetStatus::Superseded && !allow_superseded {
            let by = preset
                .superseded_by
                .as_deref()
                .map(|s| format!(" by '{s}'"))
                .unwrap_or_default();
            mismatches.push(HermesMismatch {
                kind: "superseded_model".into(),
                field: "model.default".into(),
                preset_id: Some(preset.id.clone()),
                expected: preset
                    .superseded_by
                    .clone()
                    .unwrap_or_else(|| "active preset".into()),
                actual: Some(lookup_name.to_owned()),
                message: format!(
                    "model '{lookup_name}' matches superseded preset '{}' (superseded{by})",
                    preset.id
                ),
            });
        }
        let expected_ctx = if preset.status == PresetStatus::Superseded && !allow_superseded {
            preset
                .superseded_by
                .as_deref()
                .and_then(|sid| reg.models.iter().find(|m| m.id.eq_ignore_ascii_case(sid)))
                .map(|p| (p.id.clone(), p.hermes.context_length))
                .unwrap_or_else(|| (preset.id.clone(), preset.hermes.context_length))
        } else {
            (preset.id.clone(), preset.hermes.context_length)
        };
        if actual_ctx != expected_ctx.1 {
            mismatches.push(HermesMismatch {
                kind: "context_length_mismatch".into(),
                field: "model.context_length".into(),
                preset_id: Some(expected_ctx.0.clone()),
                expected: expected_ctx.1.to_string(),
                actual: Some(actual_ctx.to_string()),
                message: format!(
                    "model.context_length mismatch for '{}': config={actual_ctx} vs registry={}",
                    expected_ctx.0, expected_ctx.1
                ),
            });
        }
    } else {
        warnings.push(format!(
            "model '{lookup_name}' is not in the preset registry; checking context_length against active presets"
        ));
        let active_ctxs: BTreeSet<u64> = reg
            .models
            .iter()
            .filter(|m| m.status == PresetStatus::Active)
            .map(|m| m.hermes.context_length)
            .collect();
        if !active_ctxs.contains(&actual_ctx) {
            let expected = active_ctxs
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(" | ");
            mismatches.push(HermesMismatch {
                kind: "context_length_mismatch".into(),
                field: "model.context_length".into(),
                preset_id: None,
                expected: expected.clone(),
                actual: Some(actual_ctx.to_string()),
                message: format!(
                    "model.context_length={actual_ctx} does not match any active registry preset ({expected})"
                ),
            });
        }
    }

    // M1: When --model is supplied, still verify config.yaml's actual model.default so a
    // superseded or different preset in model.default is never silently masked as OK.
    if let Some(req_model) = trimmed_hint {
        let default_preset = find_preset_by_name(reg, &actual_default);
        let same_model = match (lookup_preset, default_preset) {
            (Some(lp), Some(dp)) => lp.id == dp.id,
            (None, None) => {
                actual_default.eq_ignore_ascii_case(req_model)
                    || strip_gguf_ext(&actual_default)
                        .eq_ignore_ascii_case(strip_gguf_ext(req_model))
            }
            _ => false,
        };
        if let Some(dp) = default_preset {
            if dp.status == PresetStatus::Superseded && !allow_superseded && !same_model {
                let by = dp
                    .superseded_by
                    .as_deref()
                    .map(|s| format!(" by '{s}'"))
                    .unwrap_or_default();
                mismatches.push(HermesMismatch {
                    kind: "superseded_model".into(),
                    field: "model.default".into(),
                    preset_id: Some(dp.id.clone()),
                    expected: dp
                        .superseded_by
                        .clone()
                        .unwrap_or_else(|| "active preset".into()),
                    actual: Some(actual_default.clone()),
                    message: format!(
                        "model.default '{actual_default}' matches superseded preset '{}' (superseded{by})",
                        dp.id
                    ),
                });
            }
        }
        if !same_model {
            let expected_label = lookup_preset.map(|p| p.id.as_str()).unwrap_or(req_model);
            mismatches.push(HermesMismatch {
                kind: "model_default_mismatch".into(),
                field: "model.default".into(),
                preset_id: lookup_preset.map(|p| p.id.clone()),
                expected: expected_label.to_owned(),
                actual: Some(actual_default.clone()),
                message: format!(
                    "model.default '{actual_default}' does not match requested --model '{req_model}'"
                ),
            });
        }
    }

    // Build candidate providers for Hermes `_model_threshold_key_rank`:
    // - When `model.provider` is explicitly configured to a concrete provider (non-empty and not
    //   `"auto"`), evaluate that exact provider (and warn about scoped keys targeting other
    //   providers).
    // - When `model.provider` is absent, empty, or `"auto"` (Hermes' unresolved sentinel in
    //   `hermes_cli/runtime_provider.py` and `hermes_cli/main.py`), runtime routing or
    //   `HERMES_INFERENCE_PROVIDER` may supply any provider, so evaluate `""` plus every scope
    //   appearing in `model_thresholds`.
    let mut candidate_providers: BTreeSet<String> = BTreeSet::new();
    match found_provider.as_deref() {
        Some(p) if !p.is_empty() && p != "auto" => {
            candidate_providers.insert(p.to_owned());
            for k in found_thresholds.keys() {
                if let Some((scope, _)) = k.split_once(':') {
                    let s_norm = scope.trim().to_ascii_lowercase();
                    if s_norm != p {
                        warnings.push(format!(
                            "scoped threshold key '{k}' targets provider '{s_norm}' (active model.provider is '{p}'); ignored unless runtime provider changes"
                        ));
                    }
                }
            }
        }
        _ => {
            candidate_providers.insert(String::new());
            for k in found_thresholds.keys() {
                if let Some((scope, _)) = k.split_once(':') {
                    candidate_providers.insert(scope.trim().to_ascii_lowercase());
                }
            }
        }
    }

    // Compare compression.model_thresholds.<key> for every active preset, and evaluate Hermes'
    // exact `_model_threshold_key_rank` across each preset's id, aliases, and matching
    // `model.default` so bare or provider-scoped override keys (including rank ties) are caught.
    let mut seen_threshold_keys: BTreeSet<String> = BTreeSet::new();
    let mut seen_unmatched: BTreeSet<(String, String)> = BTreeSet::new();
    let mut seen_overrides: BTreeSet<(String, String)> = BTreeSet::new();
    for preset in reg
        .models
        .iter()
        .filter(|m| m.status == PresetStatus::Active)
    {
        let h = derive_hermes_values(preset);
        if let Some(w) = h.hermes_threshold_warning {
            warnings.push(format!("[{}] {w}", preset.id));
        }
        if seen_threshold_keys.insert(h.threshold_key.clone()) {
            let field = format!("compression.model_thresholds.{}", h.threshold_key);
            match found_thresholds.get(&h.threshold_key) {
                Some(&actual_thr) if (actual_thr - h.compression_threshold).abs() <= 1e-12 => {}
                Some(&actual_thr) => {
                    mismatches.push(HermesMismatch {
                        kind: "threshold_mismatch".into(),
                        field,
                        preset_id: Some(preset.id.clone()),
                        expected: format_threshold(h.compression_threshold),
                        actual: Some(format_threshold(actual_thr)),
                        message: format!(
                            "compression.model_thresholds.{} mismatch: config={} vs registry={}",
                            h.threshold_key,
                            format_threshold(actual_thr),
                            format_threshold(h.compression_threshold)
                        ),
                    });
                }
                None => {
                    mismatches.push(HermesMismatch {
                        kind: "missing_threshold".into(),
                        field,
                        preset_id: Some(preset.id.clone()),
                        expected: format_threshold(h.compression_threshold),
                        actual: None,
                        message: format!(
                            "compression.model_thresholds.{} missing: registry expects {}",
                            h.threshold_key,
                            format_threshold(h.compression_threshold)
                        ),
                    });
                }
            }
        }

        let mut names_to_check: Vec<&str> = vec![preset.id.as_str()];
        for alias in &preset.aliases {
            if !names_to_check.contains(&alias.as_str()) {
                names_to_check.push(alias.as_str());
            }
        }
        let default_stem = strip_gguf_ext(&actual_default);
        let default_matches_preset = actual_default.eq_ignore_ascii_case(&preset.id)
            || default_stem.eq_ignore_ascii_case(&preset.id)
            || preset.aliases.iter().any(|a| {
                a.eq_ignore_ascii_case(&actual_default) || a.eq_ignore_ascii_case(default_stem)
            });
        if default_matches_preset && !names_to_check.contains(&actual_default.as_str()) {
            names_to_check.push(actual_default.as_str());
        }

        for target_name in names_to_check {
            for prov in &candidate_providers {
                let reg_rank = model_threshold_key_rank(&h.threshold_key, target_name, prov);
                if reg_rank.is_none()
                    && seen_unmatched.insert((preset.id.clone(), target_name.to_owned()))
                {
                    mismatches.push(HermesMismatch {
                        kind: "threshold_key_unmatched".into(),
                        field: format!("compression.model_thresholds.{}", h.threshold_key),
                        preset_id: Some(preset.id.clone()),
                        expected: format!(
                            "{}={}",
                            h.threshold_key,
                            format_threshold(h.compression_threshold)
                        ),
                        actual: Some(target_name.to_owned()),
                        message: format!(
                            "registry threshold_key '{}' does not match '{target_name}' (Hermes matching is case-sensitive; falls back to compression.threshold)",
                            h.threshold_key
                        ),
                    });
                }
                for (cand_key, &cand_val) in &found_thresholds {
                    if cand_key == &h.threshold_key {
                        continue;
                    }
                    let Some(cand_rank) = model_threshold_key_rank(cand_key, target_name, prov)
                    else {
                        continue;
                    };
                    let outranks_or_ties = match reg_rank {
                        Some(rr) => cand_rank >= rr,
                        None => true,
                    };
                    if outranks_or_ties
                        && seen_overrides.insert((preset.id.clone(), cand_key.clone()))
                    {
                        let scope_note = if cand_key.contains(':') {
                            format!("provider='{prov}' ")
                        } else {
                            String::new()
                        };
                        mismatches.push(HermesMismatch {
                            kind: "threshold_override_mismatch".into(),
                            field: format!("compression.model_thresholds.{cand_key}"),
                            preset_id: Some(preset.id.clone()),
                            expected: format!(
                                "{}={}",
                                h.threshold_key,
                                format_threshold(h.compression_threshold)
                            ),
                            actual: Some(format!("{cand_key}={}", format_threshold(cand_val))),
                            message: format!(
                                "compression.model_thresholds.{cand_key}={} overrides registry key '{}' ({}) ({scope_note}rank={cand_rank:?} vs reg_rank={reg_rank:?}) for '{target_name}'",
                                format_threshold(cand_val),
                                h.threshold_key,
                                format_threshold(h.compression_threshold),
                            ),
                        });
                    }
                }
            }
        }
    }

    Ok(HermesCheckReport {
        ok: mismatches.is_empty(),
        model_default: found_default,
        model_context_length: found_ctx,
        checked_thresholds: seen_threshold_keys.len(),
        mismatches,
        warnings,
    })
}

/// Format a compression threshold without truncating precision (e.g. `0.5` -> `"0.50"`,
/// `0.38` -> `"0.38"`, `0.375` -> `"0.375"`).
pub fn format_threshold(v: f64) -> String {
    let raw = format!("{v}");
    match raw.split_once('.') {
        Some((_int_part, frac)) if frac.len() < 2 => format!("{v:.2}"),
        None => format!("{v:.2}"),
        Some(_) => raw,
    }
}

fn check_clean_value(field: &str, val: &str) -> Result<(), String> {
    if val.is_empty() || has_control_or_bom(val) {
        return Err(format!(
            "INVALID_VALUE: field '{field}' is empty or contains forbidden control/format/bidi/BOM characters"
        ));
    }
    Ok(())
}

fn check_token_field(field: &str, val: &str) -> Result<(), String> {
    if !is_safe_ini_token(val) {
        return Err(format!(
            "INVALID_VALUE: field '{field}'='{}' is not a valid token",
            escape_control_chars(val)
        ));
    }
    Ok(())
}

fn check_value_field(field: &str, val: &str) -> Result<(), String> {
    if !is_safe_ini_value_field(val) {
        return Err(format!(
            "INVALID_VALUE: field '{field}' contains forbidden control/format/comment character or edge whitespace"
        ));
    }
    Ok(())
}

/// Render an env value safely: bare when free of whitespace/comment/quote characters
/// (preserving compatibility with llama.cpp router), double-quoted with backslash escaping
/// otherwise. Control characters and BOM are always refused.
pub fn format_ini_env_value(key: &str, val: &str) -> Result<String, String> {
    check_clean_value(key, val)?;
    let needs_quote = val
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '#' | ';' | '"' | '\'' | '\\'));
    if !needs_quote {
        return Ok(val.to_owned());
    }
    let mut out = String::with_capacity(val.len() + 2);
    out.push('"');
    for c in val.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out.push('"');
    Ok(out)
}

fn push_opt_token(out: &mut String, key: &str, val: Option<&str>) -> Result<(), String> {
    if let Some(v) = val {
        check_token_field(key, v)?;
        let _ = writeln!(out, "{key} = {v}");
    }
    Ok(())
}

fn push_opt_value(out: &mut String, key: &str, val: Option<&str>) -> Result<(), String> {
    if let Some(v) = val {
        check_value_field(key, v)?;
        let _ = writeln!(out, "{key} = {v}");
    }
    Ok(())
}

fn push_opt_u32(out: &mut String, key: &str, val: Option<u32>) {
    if let Some(v) = val {
        let _ = writeln!(out, "{key} = {v}");
    }
}

fn push_opt_f64(out: &mut String, key: &str, val: Option<f64>) -> Result<(), String> {
    if let Some(v) = val {
        if !v.is_finite() {
            return Err(format!("INVALID_VALUE: field '{key}' must be finite"));
        }
        let _ = writeln!(out, "{key} = {v}");
    }
    Ok(())
}

fn push_opt_bool(out: &mut String, key: &str, val: Option<bool>) {
    if let Some(v) = val {
        let _ = writeln!(out, "{key} = {v}");
    }
}

fn format_u32_csv(vals: &[u32]) -> String {
    vals.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn format_u64_csv(vals: &[u64]) -> String {
    vals.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// Render a single `models.ini` section from a validated preset.
///
/// Runs all allow/deny checks on the parsed `ModelPreset` structure (never on rendered text):
/// - Rejects invalid section IDs and control characters/BOM in any rendered field.
/// - Rejects invalid env keys and reserved tiered-KV env keys inside `engine.env`
///   (case-insensitive).
/// - Re-checks tiered-KV architecture safety so callers cannot emit tiered flags for an
///   unvalidated architecture even if they construct a `ModelPreset` in memory.
pub fn render_models_ini_section(
    preset: &ModelPreset,
    caps: &Capabilities,
) -> Result<String, String> {
    if !is_valid_section_id(&preset.id) || has_control_or_bom(&preset.id) {
        return Err(format!(
            "INVALID_SECTION_ID: preset id '{}' contains forbidden characters",
            preset.id
        ));
    }

    let e = &preset.engine;
    let mut seen_env_keys = BTreeSet::new();
    for (k, v) in &e.env {
        if has_control_or_bom(k) || !is_valid_env_key(k) {
            return Err(format!(
                "INVALID_ENV_KEY: env key '{}' contains forbidden characters",
                escape_control_chars(k)
            ));
        }
        if !seen_env_keys.insert(k.trim().to_ascii_lowercase()) {
            return Err(format!(
                "INVALID_ENV_KEY: duplicate env key '{}' differing only by case",
                escape_control_chars(k)
            ));
        }
        if is_tiered_kv_env_key(k) {
            return Err(format!(
                "TIERED_KV_REFUSED: reserved tiered-KV env key '{}' is forbidden in raw engine.env",
                escape_control_chars(k)
            ));
        }
        check_clean_value(k, v)?;
    }

    if let Some(tkv) = &e.tiered_kv {
        if tkv.indexer_chunk_q == Some(0) {
            return Err("INVALID_VALUE: tiered_kv.indexer_chunk_q must be >= 1".into());
        }
        if !is_tiered_kv_allowed(
            caps,
            &preset.match_spec.arch,
            &preset.match_spec.head_count_kv,
        ) {
            return Err(format!(
                "TIERED_KV_REFUSED: architecture '{}' with head_count_kv={:?} is not validated for tiered KV",
                escape_control_chars(&preset.match_spec.arch),
                preset.match_spec.head_count_kv
            ));
        }
    }

    check_value_field("model", &e.model)?;
    let split_mode = parse_split_mode(&e.split_mode).ok_or_else(|| {
        format!(
            "INVALID_VALUE: split-mode='{}' is invalid (expected none, layer, or tensor)",
            escape_control_chars(&e.split_mode)
        )
    })?;
    check_token_field("cache-type-k", &e.cache_type_k)?;
    check_token_field("cache-type-v", &e.cache_type_v)?;

    let mut out = String::new();
    let _ = writeln!(out, "[{}]", preset.id);
    let _ = writeln!(out, "model = {}", e.model);
    push_opt_value(&mut out, "mmproj", e.mmproj.as_deref())?;
    push_opt_bool(&mut out, "no-mmproj-offload", e.no_mmproj_offload);
    push_opt_bool(&mut out, "jinja", e.jinja);
    push_opt_token(&mut out, "reasoning", e.reasoning.as_deref())?;
    push_opt_token(&mut out, "reasoning-format", e.reasoning_format.as_deref())?;
    let _ = writeln!(out, "parallel = {}", e.parallel);
    if e.kv_unified {
        let _ = writeln!(out, "kv-unified = true");
    }
    let _ = writeln!(out, "ctx-size = {}", e.ctx_size);
    push_opt_token(&mut out, "fit", e.fit.as_deref())?;
    push_opt_token(&mut out, "load-mode", e.load_mode.as_deref())?;
    push_opt_u32(&mut out, "n-gpu-layers", e.n_gpu_layers);
    push_opt_bool(&mut out, "no-warmup", e.no_warmup);
    push_opt_bool(&mut out, "cpu-moe", e.cpu_moe);
    push_opt_u32(&mut out, "moe-cache-mib", e.moe_cache_mib);
    if let Some(dev) = &e.moe_cache_dev_mib {
        let _ = writeln!(out, "moe-cache-dev-mib = {}", format_u32_csv(dev));
    }
    push_opt_value(&mut out, "moe-cache-seed", e.moe_cache_seed.as_deref())?;
    push_opt_f64(&mut out, "moe-cache-cpu-share", e.moe_cache_cpu_share)?;
    push_opt_value(&mut out, "override-tensor", e.override_tensor.as_deref())?;
    let _ = writeln!(out, "split-mode = {}", split_mode.as_str());
    if let Some(ts) = &e.tensor_split {
        let _ = writeln!(out, "tensor-split = {}", format_u32_csv(ts));
    }
    push_opt_token(&mut out, "flash-attn", e.flash_attn.as_deref())?;
    let _ = writeln!(out, "cache-type-k = {}", e.cache_type_k);
    let _ = writeln!(out, "cache-type-v = {}", e.cache_type_v);
    push_opt_token(
        &mut out,
        "cache-type-k-draft",
        e.cache_type_k_draft.as_deref(),
    )?;
    push_opt_token(
        &mut out,
        "cache-type-v-draft",
        e.cache_type_v_draft.as_deref(),
    )?;
    push_opt_token(&mut out, "spec-type", e.spec_type.as_deref())?;
    push_opt_u32(&mut out, "spec-draft-n-max", e.spec_draft_n_max);
    push_opt_value(&mut out, "model-draft", e.model_draft.as_deref())?;
    push_opt_f64(&mut out, "spec-draft-p-min", e.spec_draft_p_min)?;
    push_opt_token(
        &mut out,
        "spec-draft-device",
        e.spec_draft_device.as_deref(),
    )?;
    push_opt_token(
        &mut out,
        "spec-draft-sampling",
        e.spec_draft_sampling.as_deref(),
    )?;
    push_opt_u32(&mut out, "mtp-draft-vocab", e.mtp_draft_vocab);
    push_opt_u32(&mut out, "batch-size", e.batch_size);
    let _ = writeln!(out, "ubatch-size = {}", e.ubatch_size);
    push_opt_u32(&mut out, "threads", e.threads);
    push_opt_u32(&mut out, "threads-batch", e.threads_batch);
    push_opt_u32(&mut out, "cache-ram", e.cache_ram);
    push_opt_u32(&mut out, "log-verbosity", e.log_verbosity);
    push_opt_f64(&mut out, "temp", e.temp)?;
    push_opt_f64(&mut out, "top-p", e.top_p)?;
    push_opt_u32(&mut out, "top-k", e.top_k);
    push_opt_f64(&mut out, "min-p", e.min_p)?;
    push_opt_f64(&mut out, "presence-penalty", e.presence_penalty)?;
    push_opt_f64(&mut out, "repeat-penalty", e.repeat_penalty)?;

    for (k, v) in &e.env {
        let rendered_val = format_ini_env_value(k, v)?;
        let _ = writeln!(out, "env.{k} = {rendered_val}");
    }
    if let Some(tkv) = &e.tiered_kv {
        let _ = writeln!(
            out,
            "env.LLAMA_KV_TIERED_HOT_CELLS = {}",
            format_u64_csv(&tkv.hot_cells)
        );
        if let Some(cq) = tkv.indexer_chunk_q {
            let _ = writeln!(out, "env.LLAMA_INDEXER_CHUNK_Q = {cq}");
        }
        if tkv.paged_sparse_fa == Some(true) {
            let _ = writeln!(out, "env.GGML_SYCL_PAGED_SPARSE_FA = 1");
        }
        if tkv.indexer_q8_f32 == Some(true) {
            let _ = writeln!(out, "env.GGML_SYCL_INDEXER_Q8_F32 = 1");
        }
    }
    Ok(out)
}

fn is_valid_ini_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 120
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Extract the trimmed section name from an INI header line (allowing optional trailing comment).
/// Returns `Some(Ok(name))` for a well-formed header, `Some(Err(msg))` for a malformed one,
/// or `None` if the line does not start with `[`.
fn parse_ini_section_header(trimmed: &str) -> Option<Result<&str, &'static str>> {
    let rest = trimmed.strip_prefix('[')?;
    let Some(close_idx) = rest.find(']') else {
        return Some(Err("malformed section header (missing ']')"));
    };
    let name = rest.get(..close_idx)?.trim();
    let tail = rest.get(close_idx + 1..).unwrap_or("").trim();
    if !tail.is_empty() && !tail.starts_with('#') && !tail.starts_with(';') {
        return Some(Err("malformed section header (unexpected trailing text)"));
    }
    if name.is_empty() {
        return Some(Err("empty section header"));
    }
    Some(Ok(name))
}

/// Fold llama.cpp flag aliases identically to `deploy/tools/check-models-ini.py`.
fn fold_ini_key(key_lc: &str) -> &str {
    match key_lc {
        "m" => "model",
        "c" | "llama_arg_ctx_size" => "ctx-size",
        "np" | "llama_arg_n_parallel" => "parallel",
        "ngl" | "gpu-layers" | "llama_arg_n_gpu_layers" => "n-gpu-layers",
        "ctk" | "llama_arg_cache_type_k" => "cache-type-k",
        "ctv" | "llama_arg_cache_type_v" => "cache-type-v",
        "fa" | "llama_arg_flash_attn" => "flash-attn",
        "b" | "llama_arg_batch" => "batch-size",
        "ub" | "llama_arg_ubatch" => "ubatch-size",
        "cram" | "llama_arg_cache_ram" => "cache-ram",
        "llama_arg_image_max_tokens" => "image-max-tokens",
        "llama_arg_spec_type" => "spec-type",
        "llama_arg_spec_draft_n_max" => "spec-draft-n-max",
        "llama_arg_spec_draft_p_min" => "spec-draft-p-min",
        "llama_arg_top_k" => "top-k",
        "ncmoe" | "llama_arg_n_cpu_moe" => "n-cpu-moe",
        "ts" | "llama_arg_tensor_split" => "tensor-split",
        "mg" | "llama_arg_main_gpu" => "main-gpu",
        "sm" | "llama_arg_split_mode" => "split-mode",
        "t" | "llama_arg_threads" => "threads",
        other => other,
    }
}

/// Validate a `models.ini` document following `deploy/tools/check-models-ini.py`:
/// - Allows `\t` as whitespace / inside comments / values while forbidding all other control,
///   line-separator (`U+2028`/`U+2029`), bidi, zero-width, format, and BOM characters.
/// - Allows empty values (`key =`, meaning inherit).
/// - Rejects duplicate sections (case-insensitive), duplicate keys/aliases within a section
///   (case-insensitive), invalid section/key charsets, and keys outside sections (except one
///   `version = <digits>` line before the first section).
pub fn validate_models_ini(text: &str) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    let mut seen_sections = BTreeSet::new();
    let mut seen_keys: BTreeMap<String, usize> = BTreeMap::new();
    let mut current_section: Option<String> = None;
    let mut seen_version = false;

    for (idx, raw_line) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        if has_ini_control_or_bom(raw_line) {
            errs.push(format!(
                "line {line_no}: contains forbidden control, line-separator, bidi, or format character"
            ));
            continue;
        }
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(parsed) = parse_ini_section_header(line) {
            match parsed {
                Ok(sec) => {
                    if !is_valid_section_id(sec) {
                        errs.push(format!("line {line_no}: invalid section name '[{sec}]'"));
                        current_section = None;
                        seen_keys.clear();
                        continue;
                    }
                    if !seen_sections.insert(sec.to_ascii_lowercase()) {
                        errs.push(format!("line {line_no}: duplicate section '[{sec}]'"));
                    }
                    current_section = Some(sec.to_owned());
                    seen_keys.clear();
                }
                Err(msg) => {
                    errs.push(format!("line {line_no}: {msg}"));
                    current_section = None;
                    seen_keys.clear();
                }
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if key.is_empty() || !is_valid_ini_key(key) {
                errs.push(format!("line {line_no}: invalid key '{key}'"));
                continue;
            }
            if current_section.is_none() {
                if key == "version"
                    && !seen_version
                    && (1..=6).contains(&val.len())
                    && val.bytes().all(|b| b.is_ascii_digit())
                {
                    seen_version = true;
                } else {
                    errs.push(format!("line {line_no}: key '{key}' outside any section"));
                }
                continue;
            }
            let key_lc = key.to_ascii_lowercase();
            let folded = fold_ini_key(&key_lc).to_owned();
            if let Some(prev_line) = seen_keys.insert(folded.clone(), line_no) {
                let alias_note = if folded == key_lc {
                    String::new()
                } else {
                    format!(" (alias of '{folded}')")
                };
                errs.push(format!(
                    "line {line_no}: duplicate key '{key}'{alias_note} in section {:?} (first at line {prev_line})",
                    current_section.as_deref().unwrap_or("<root>")
                ));
            }
        } else {
            errs.push(format!("line {line_no}: malformed line (missing '=')"));
        }
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs)
    }
}

/// Replace only `[section_name]` in an existing `models.ini` (or append it if absent).
/// Matches trimmed section names case-insensitively to stay consistent with `validate_models_ini`.
pub fn update_models_ini(
    existing: &str,
    section_name: &str,
    new_section: &str,
) -> Result<String, Vec<String>> {
    validate_models_ini(existing)?;
    if !is_valid_section_id(section_name) || has_control_or_bom(section_name) {
        return Err(vec![format!("invalid section name '{section_name}'")]);
    }
    validate_models_ini(new_section)?;

    let new_block = new_section.trim_end_matches('\n');
    let mut lines: Vec<&str> = existing.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len() + 40);
    let mut in_target = false;
    let mut replaced = false;

    for line in &lines {
        let trimmed = line.trim();
        if let Some(Ok(sec_name)) = parse_ini_section_header(trimmed) {
            if in_target {
                in_target = false;
                out_lines.push(String::new());
            }
            if sec_name.eq_ignore_ascii_case(section_name) {
                in_target = true;
                replaced = true;
                for nl in new_block.split('\n') {
                    out_lines.push(nl.to_owned());
                }
                continue;
            }
        }
        if !in_target {
            out_lines.push((*line).to_owned());
        }
    }

    if !replaced {
        if !out_lines.is_empty() && !out_lines.last().is_some_and(String::is_empty) {
            out_lines.push(String::new());
        }
        for nl in new_block.split('\n') {
            out_lines.push(nl.to_owned());
        }
    }

    let mut rendered = out_lines.join("\n");
    rendered.push('\n');
    validate_models_ini(&rendered)?;
    Ok(rendered)
}

/// Strip an inline YAML `#` comment per YAML §6.6: `#` starts a comment ONLY at
/// start-of-line (column 0) or when immediately preceded by an ASCII space (`' '`),
/// and only outside single/double quotes. An unspaced `#` remains part of the scalar
/// so positive whitelists reject it instead of truncating it away.
fn strip_yaml_inline_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_backslash = false;
    let mut prev_char: Option<char> = None;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\\' if in_double => {
                prev_backslash = !prev_backslash;
                prev_char = Some(ch);
                continue;
            }
            '"' if !in_single && !prev_backslash => {
                in_double = !in_double;
            }
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '#' if !in_single && !in_double && (idx == 0 || prev_char == Some(' ')) => {
                return line.get(..idx).unwrap_or("").trim_end();
            }
            _ => {}
        }
        prev_backslash = false;
        prev_char = Some(ch);
    }
    line.trim_end()
}

/// Return true if a non-blank, non-comment YAML line uses tab characters for indentation.
fn has_yaml_tab_indent(raw_line: &str) -> bool {
    let lead_end = raw_line
        .find(|c| c != ' ' && c != '\t')
        .unwrap_or(raw_line.len());
    let rest = raw_line.get(lead_end..).unwrap_or("").trim();
    if rest.is_empty() || rest.starts_with('#') {
        return false;
    }
    raw_line
        .get(..lead_end)
        .is_some_and(|lead| lead.contains('\t'))
}

/// Split a trimmed YAML mapping entry on the first unquoted `:` delimiter.
fn split_yaml_key_val(trimmed: &str) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_backslash = false;
    for (idx, ch) in trimmed.char_indices() {
        match ch {
            '\\' if in_double => {
                prev_backslash = !prev_backslash;
                continue;
            }
            '"' if !in_single && !prev_backslash => {
                in_double = !in_double;
            }
            '\'' if !in_double => {
                in_single = !in_single;
            }
            ':' if !in_single && !in_double => {
                let key = trimmed.get(..idx)?.trim();
                let val = trimmed.get(idx + 1..)?.trim();
                return Some((key, val));
            }
            _ => {}
        }
        prev_backslash = false;
    }
    None
}

/// Strip matching surrounding single or double quotes from a simple YAML key.
/// Returns `None` for unbalanced quotes or escape sequences inside double-quoted keys.
fn unquote_yaml_key(raw_key: &str) -> Option<&str> {
    let k = raw_key.trim();
    if let Some(inner) = k.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        if inner.contains('\\') || inner.contains('"') {
            return None;
        }
        return Some(inner);
    }
    if let Some(inner) = k.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        if inner.contains('\'') {
            return None;
        }
        return Some(inner);
    }
    if k.starts_with('"') || k.starts_with('\'') || k.ends_with('"') || k.ends_with('\'') {
        return None;
    }
    Some(k)
}

/// Split a YAML mapping line into `(indent_spaces, raw_key, unquoted_key, value_after_colon)`.
/// Rejects tab-indented lines (returns `None`).
fn parse_yaml_kv(raw_line: &str) -> Option<(usize, &str, &str, &str)> {
    if has_yaml_tab_indent(raw_line) {
        return None;
    }
    let stripped = strip_yaml_inline_comment(raw_line);
    let trimmed = stripped.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let indent = stripped.bytes().take_while(|b| *b == b' ').count();
    let (raw_key, val) = split_yaml_key_val(trimmed)?;
    if raw_key.is_empty() {
        return None;
    }
    let unquoted = unquote_yaml_key(raw_key)?;
    if unquoted.is_empty() {
        return None;
    }
    Some((indent, raw_key, unquoted, val))
}

/// Validate that a Hermes `config.yaml` text contains no control/format/bidi/BOM characters,
/// no tab indentation, no duplicate top-level `model:`/`compression:` blocks, and holds the
/// exact expected direct child `model.context_length` and
/// `compression.model_thresholds.<key>` values (matching quoted or unquoted keys).
pub fn validate_hermes_yaml(text: &str, expected: &HermesValues) -> Result<(), String> {
    if !is_valid_threshold_key(&expected.threshold_key)
        || has_control_or_bom(&expected.threshold_key)
    {
        return Err(format!(
            "invalid Hermes threshold_key '{}'",
            escape_control_chars(&expected.threshold_key)
        ));
    }
    if !expected.compression_threshold.is_finite() {
        return Err("expected compression_threshold must be finite".into());
    }
    for (idx, raw_line) in text.split('\n').enumerate() {
        if has_control_or_bom(raw_line) {
            return Err(format!(
                "Hermes YAML line {}: contains forbidden control, line-separator, bidi, or format character",
                idx + 1
            ));
        }
        if has_yaml_tab_indent(raw_line) {
            return Err(format!(
                "Hermes YAML line {}: tab indentation is forbidden in YAML",
                idx + 1
            ));
        }
    }

    let mut model_sections = 0usize;
    let mut comp_sections = 0usize;
    let mut in_model = false;
    let mut model_child_indent: Option<usize> = None;
    let mut in_comp = false;
    let mut mt_indent: Option<usize> = None;
    let mut mt_child_indent: Option<usize> = None;

    let mut found_ctx: Option<u64> = None;
    let mut found_thr: Option<f64> = None;

    for raw_line in text.split('\n') {
        let Some((indent, _raw_key, key, val)) = parse_yaml_kv(raw_line) else {
            continue;
        };
        if indent == 0 {
            in_model = false;
            model_child_indent = None;
            in_comp = false;
            mt_indent = None;
            mt_child_indent = None;
            if key == "model" {
                model_sections += 1;
                in_model = true;
            } else if key == "compression" {
                comp_sections += 1;
                in_comp = true;
            }
            continue;
        }

        if in_model {
            let child_ind = *model_child_indent.get_or_insert(indent);
            if indent == child_ind && key == "context_length" {
                let parsed = val.parse::<u64>().map_err(|_| {
                    format!("Hermes YAML model.context_length '{val}' is not a valid integer")
                })?;
                if found_ctx.replace(parsed).is_some() {
                    return Err("Hermes YAML contains duplicate model.context_length".into());
                }
            }
        } else if in_comp {
            if let Some(mti) = mt_indent {
                if indent <= mti {
                    mt_indent = None;
                    mt_child_indent = None;
                } else {
                    let child_ind = *mt_child_indent.get_or_insert(indent);
                    if indent == child_ind && key == expected.threshold_key {
                        let parsed = val.parse::<f64>().map_err(|_| {
                            format!(
                                "Hermes YAML compression.model_thresholds.{} '{val}' is not a valid float",
                                expected.threshold_key
                            )
                        })?;
                        if !parsed.is_finite() {
                            return Err(format!(
                                "Hermes YAML compression.model_thresholds.{} is non-finite",
                                expected.threshold_key
                            ));
                        }
                        if found_thr.replace(parsed).is_some() {
                            return Err(format!(
                                "Hermes YAML contains duplicate compression.model_thresholds.{}",
                                expected.threshold_key
                            ));
                        }
                    }
                }
            }
            if mt_indent.is_none() && key == "model_thresholds" && val.is_empty() {
                mt_indent = Some(indent);
                mt_child_indent = None;
            }
        }
    }

    if model_sections != 1 {
        return Err(format!(
            "Hermes YAML expected exactly 1 top-level 'model:' block, found {model_sections}"
        ));
    }
    if comp_sections != 1 {
        return Err(format!(
            "Hermes YAML expected exactly 1 top-level 'compression:' block, found {comp_sections}"
        ));
    }
    match found_ctx {
        Some(v) if v == expected.context_length => {}
        other => {
            return Err(format!(
                "Hermes YAML model.context_length mismatch: expected {}, got {other:?}",
                expected.context_length
            ));
        }
    }
    match found_thr {
        Some(v) if (v - expected.compression_threshold).abs() <= 1e-12 => {}
        other => {
            return Err(format!(
                "Hermes YAML compression.model_thresholds.{} mismatch: expected {}, got {other:?}",
                expected.threshold_key,
                format_threshold(expected.compression_threshold)
            ));
        }
    }
    Ok(())
}

/// Surgically update direct `model.context_length` and `compression.model_thresholds.<key>`
/// in a Hermes `config.yaml` while preserving comments and unrelated/nested keys.
/// - Handles inline comments on section headers (`model: # owner config`).
/// - Tracks direct child indentation so nested keys (e.g. `model.fallback.context_length`)
///   are never clobbered.
/// - Matches quoted YAML keys (`"NemoChonk"` / `'NemoChonk'`) without creating duplicates.
/// - Ignores tab-indented lines rather than treating them as indent 0 (and
///   `validate_hermes_yaml` rejects tab indentation).
/// - Preserves threshold precision (>2 decimal places).
pub fn update_hermes_yaml(existing: &str, values: &HermesValues) -> String {
    let mut lines: Vec<String> = existing.split('\n').map(str::to_owned).collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    // 1. Update or insert direct child `model.context_length`.
    let model_start = lines
        .iter()
        .position(|l| matches!(parse_yaml_kv(l), Some((0, _, "model", ""))));
    if let Some(ms) = model_start {
        let mut me = lines.len();
        let mut ctx_idx = None;
        let mut ctx_indent = "  ".to_owned();
        let mut model_child_indent: Option<usize> = None;
        for (i, line) in lines.iter().enumerate().skip(ms + 1) {
            let trimmed = line.trim();
            if !trimmed.is_empty()
                && !trimmed.starts_with('#')
                && !line.starts_with(' ')
                && !line.starts_with('\t')
            {
                me = i;
                break;
            }
            if let Some((ind, _raw_key, key, _val)) = parse_yaml_kv(line) {
                let child_ind = *model_child_indent.get_or_insert(ind);
                if ind == child_ind && key == "context_length" {
                    ctx_idx = Some(i);
                    ctx_indent = " ".repeat(child_ind);
                }
            }
        }
        let insert_indent = model_child_indent.map_or_else(|| "  ".into(), |n| " ".repeat(n));
        let new_line = format!(
            "{}context_length: {}",
            if ctx_idx.is_some() {
                &ctx_indent
            } else {
                &insert_indent
            },
            values.context_length
        );
        if let Some(ci) = ctx_idx {
            if let Some(slot) = lines.get_mut(ci) {
                *slot = new_line;
            }
        } else {
            lines.insert(me, new_line);
        }
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(String::is_empty) {
            lines.push(String::new());
        }
        lines.push("model:".into());
        lines.push(format!("  context_length: {}", values.context_length));
    }

    // 2. Update or insert direct child `compression.model_thresholds.<threshold_key>`.
    let default_threshold_line = format!(
        "    {}: {}",
        values.threshold_key,
        format_threshold(values.compression_threshold)
    );
    let comp_start = lines
        .iter()
        .position(|l| matches!(parse_yaml_kv(l), Some((0, _, "compression", ""))));
    if let Some(cs) = comp_start {
        let mut ce = lines.len();
        let mut comp_child_indent: Option<usize> = None;
        let mut mt_start = None;
        let mut mt_indent = 2usize;
        for (i, line) in lines.iter().enumerate().skip(cs + 1) {
            let trimmed = line.trim();
            if !trimmed.is_empty()
                && !trimmed.starts_with('#')
                && !line.starts_with(' ')
                && !line.starts_with('\t')
            {
                ce = i;
                break;
            }
            if let Some((ind, _raw_key, key, val)) = parse_yaml_kv(line) {
                let child_ind = *comp_child_indent.get_or_insert(ind);
                if ind == child_ind && key == "model_thresholds" && val.is_empty() {
                    mt_start = Some(i);
                    mt_indent = ind;
                }
            }
        }
        if let Some(mts) = mt_start {
            let mut mte = ce;
            let mut key_idx = None;
            let mut key_line = default_threshold_line.clone();
            let mut mt_child_indent: Option<usize> = None;
            for (i, line) in lines.iter().enumerate().take(ce).skip(mts + 1) {
                let Some((indent, raw_key, key, _val)) = parse_yaml_kv(line) else {
                    continue;
                };
                if indent <= mt_indent {
                    mte = i;
                    break;
                }
                let child_ind = *mt_child_indent.get_or_insert(indent);
                if indent == child_ind && key == values.threshold_key {
                    key_idx = Some(i);
                    key_line = format!(
                        "{}{raw_key}: {}",
                        " ".repeat(child_ind),
                        format_threshold(values.compression_threshold)
                    );
                }
            }
            if let Some(ki) = key_idx {
                if let Some(slot) = lines.get_mut(ki) {
                    *slot = key_line;
                }
            } else {
                let insert_ind = mt_child_indent.unwrap_or(mt_indent + 2);
                lines.insert(
                    mte,
                    format!(
                        "{}{}: {}",
                        " ".repeat(insert_ind),
                        values.threshold_key,
                        format_threshold(values.compression_threshold)
                    ),
                );
            }
        } else {
            lines.insert(ce, "  model_thresholds:".into());
            lines.insert(ce + 1, default_threshold_line);
        }
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(String::is_empty) {
            lines.push(String::new());
        }
        lines.push("compression:".into());
        lines.push("  model_thresholds:".into());
        lines.push(default_threshold_line);
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Produce a readable line-level diff between `before` and `after`.
pub fn simple_diff(label: &str, before: &str, after: &str) -> String {
    if before == after {
        return format!("--- {label}\n+++ {label}\n(no changes)\n");
    }
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines.get(prefix) == new_lines.get(prefix)
    {
        prefix += 1;
    }

    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix
        && new_end > prefix
        && old_lines.get(old_end - 1) == new_lines.get(new_end - 1)
    {
        old_end -= 1;
        new_end -= 1;
    }

    let mut out = String::new();
    let _ = writeln!(out, "--- {label} (before)");
    let _ = writeln!(out, "+++ {label} (after)");
    let _ = writeln!(
        out,
        "@@ -{},{} +{},{} @@",
        prefix + 1,
        old_end - prefix,
        prefix + 1,
        new_end - prefix
    );
    for line in old_lines.get(prefix..old_end).unwrap_or(&[]) {
        let _ = writeln!(out, "-{line}");
    }
    for line in new_lines.get(prefix..new_end).unwrap_or(&[]) {
        let _ = writeln!(out, "+{line}");
    }
    out
}

/// Distinguish policy refusals (symlink, non-regular, hardlink, oversized) from generic I/O errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadTargetError {
    Refused(String),
    Io(String),
}

impl std::fmt::Display for ReadTargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(msg) | Self::Io(msg) => f.write_str(msg),
        }
    }
}

/// Verified regular file metadata captured from `fstat` on an opened `O_NOFOLLOW | O_NONBLOCK` fd.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
}

#[cfg(unix)]
fn raw_mode(mode: u32) -> Mode {
    Mode::from_bits_truncate(mode as _)
}

#[cfg(unix)]
#[allow(clippy::useless_conversion)] // needed for macOS/non-x86_64 integer widths
fn stat_mode(st: &Stat) -> u32 {
    u32::from(st.st_mode) & 0o777
}

#[cfg(unix)]
#[allow(clippy::useless_conversion)] // needed for macOS/non-x86_64 integer widths
fn stat_identity(st: &Stat) -> FileIdentity {
    FileIdentity {
        dev: u64::from(st.st_dev),
        ino: u64::from(st.st_ino),
        mode: stat_mode(st),
    }
}

#[cfg(unix)]
#[allow(clippy::useless_conversion)] // needed for macOS/non-x86_64 integer widths
fn verify_regular_stat(st: &Stat, display_path: &Path) -> Result<FileIdentity, ReadTargetError> {
    let ft = FileType::from_raw_mode(st.st_mode);
    if ft == FileType::Symlink {
        return Err(ReadTargetError::Refused(format!(
            "refusing symlink target '{}' (symlink targets are rejected)",
            display_path.display()
        )));
    }
    if ft != FileType::RegularFile {
        return Err(ReadTargetError::Refused(format!(
            "refusing non-regular target '{}' (must be a regular file)",
            display_path.display()
        )));
    }
    let nlink = u64::from(st.st_nlink);
    if nlink != 1 {
        return Err(ReadTargetError::Refused(format!(
            "refusing hardlinked target '{}' (nlink={nlink}; expected 1)",
            display_path.display()
        )));
    }
    if st.st_size < 0 || u64::try_from(st.st_size).unwrap_or(u64::MAX) > MAX_CONFIG_FILE_BYTES {
        return Err(ReadTargetError::Refused(format!(
            "refusing oversized target '{}' (size {} exceeds {} byte limit)",
            display_path.display(),
            st.st_size,
            MAX_CONFIG_FILE_BYTES
        )));
    }
    Ok(stat_identity(st))
}

#[cfg(unix)]
fn split_parent_and_leaf(path: &Path) -> Result<(Vec<OsString>, OsString, bool), ReadTargetError> {
    let mut is_abs = false;
    let mut parts: Vec<OsString> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => {
                is_abs = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(ReadTargetError::Refused(format!(
                    "refusing target path '{}' containing '..' component",
                    path.display()
                )));
            }
            Component::Prefix(_) => {
                return Err(ReadTargetError::Refused(format!(
                    "unsupported path prefix in '{}'",
                    path.display()
                )));
            }
            Component::Normal(name) => {
                parts.push(name.to_os_string());
            }
        }
    }
    let leaf = parts.pop().ok_or_else(|| {
        ReadTargetError::Refused(format!(
            "refusing target path '{}' with no regular file name",
            path.display()
        ))
    })?;
    Ok((parts, leaf, is_abs))
}

/// Walk every parent directory component from `/` (or `.` for relative paths) with
/// `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`, refusing any symlinked parent directory.
#[cfg(unix)]
fn open_parent_dir_nofollow(path: &Path) -> Result<(OwnedFd, OsString), ReadTargetError> {
    let (parent_parts, leaf, is_abs) = split_parent_and_leaf(path)?;
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir_fd = if is_abs {
        openat(
            CWD,
            "/",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| ReadTargetError::Io(format!("cannot open '/': {e}")))?
    } else {
        openat(
            CWD,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| ReadTargetError::Io(format!("cannot open '.': {e}")))?
    };
    let mut walked = PathBuf::from(if is_abs { "/" } else { "." });
    for part in parent_parts {
        walked.push(&part);
        match openat(&dir_fd, part.as_os_str(), dir_flags, Mode::empty()) {
            Ok(next) => {
                dir_fd = next;
            }
            Err(e) if e == rustix::io::Errno::LOOP => {
                return Err(ReadTargetError::Refused(format!(
                    "refusing symlinked parent directory '{}' for target '{}'",
                    walked.display(),
                    path.display()
                )));
            }
            Err(e) => {
                if e == rustix::io::Errno::NOTDIR
                    && statat(&dir_fd, part.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
                        .is_ok_and(|st| FileType::from_raw_mode(st.st_mode) == FileType::Symlink)
                {
                    return Err(ReadTargetError::Refused(format!(
                        "refusing symlinked parent directory '{}' for target '{}'",
                        walked.display(),
                        path.display()
                    )));
                }
                return Err(ReadTargetError::Io(format!(
                    "cannot open parent directory '{}' for '{}': {e}",
                    walked.display(),
                    path.display()
                )));
            }
        }
    }
    Ok((dir_fd, leaf))
}

#[cfg(unix)]
fn read_bounded_from_file(
    file: &mut File,
    display_path: &Path,
) -> Result<Vec<u8>, ReadTargetError> {
    let mut buf = Vec::new();
    let limit = MAX_CONFIG_FILE_BYTES.saturating_add(1);
    file.take(limit).read_to_end(&mut buf).map_err(|e| {
        ReadTargetError::Io(format!("cannot read '{}': {e}", display_path.display()))
    })?;
    if (buf.len() as u64) > MAX_CONFIG_FILE_BYTES {
        return Err(ReadTargetError::Refused(format!(
            "refusing oversized target '{}' (exceeds {} byte limit)",
            display_path.display(),
            MAX_CONFIG_FILE_BYTES
        )));
    }
    Ok(buf)
}

#[cfg(unix)]
fn open_verified_regular_in_dir(
    dir_fd: &OwnedFd,
    leaf: &OsStr,
    display_path: &Path,
) -> Result<(File, FileIdentity), ReadTargetError> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(dir_fd, leaf, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(e) if e == rustix::io::Errno::LOOP => {
            return Err(ReadTargetError::Refused(format!(
                "refusing symlink target '{}' (symlink targets are rejected)",
                display_path.display()
            )));
        }
        Err(e) => {
            return Err(ReadTargetError::Io(format!(
                "cannot open '{}': {e}",
                display_path.display()
            )));
        }
    };
    let st = fstat(&fd).map_err(|e| {
        ReadTargetError::Io(format!("cannot fstat '{}': {e}", display_path.display()))
    })?;
    let id = verify_regular_stat(&st, display_path)?;
    Ok((File::from(fd), id))
}

#[cfg(unix)]
fn read_regular_bytes_in_dir(
    dir_fd: &OwnedFd,
    leaf: &OsStr,
    display_path: &Path,
) -> Result<(Vec<u8>, FileIdentity), ReadTargetError> {
    let (mut file, id) = open_verified_regular_in_dir(dir_fd, leaf, display_path)?;
    let bytes = read_bounded_from_file(&mut file, display_path)?;
    Ok((bytes, id))
}

/// Safely open and read a UTF-8 config file without blocking on FIFOs, without following
/// symlinks (target or any parent directory component), refusing hardlinks (`nlink != 1`),
/// and enforcing `MAX_CONFIG_FILE_BYTES`.
pub fn read_regular_file_utf8(path: &Path) -> Result<(String, FileIdentity), ReadTargetError> {
    #[cfg(unix)]
    {
        let (dir_fd, leaf) = open_parent_dir_nofollow(path)?;
        let (bytes, id) = read_regular_bytes_in_dir(&dir_fd, &leaf, path)?;
        let text = String::from_utf8(bytes).map_err(|e| {
            ReadTargetError::Io(format!("invalid UTF-8 in '{}': {e}", path.display()))
        })?;
        Ok((text, id))
    }
    #[cfg(not(unix))]
    {
        let meta = fs::symlink_metadata(path)
            .map_err(|e| ReadTargetError::Io(format!("cannot stat '{}': {e}", path.display())))?;
        if meta.file_type().is_symlink() {
            return Err(ReadTargetError::Refused(format!(
                "refusing symlink target '{}' (symlink targets are rejected)",
                path.display()
            )));
        }
        if !meta.file_type().is_file() {
            return Err(ReadTargetError::Refused(format!(
                "refusing non-regular target '{}' (must be a regular file)",
                path.display()
            )));
        }
        if meta.len() > MAX_CONFIG_FILE_BYTES {
            return Err(ReadTargetError::Refused(format!(
                "refusing oversized target '{}' (exceeds {} byte limit)",
                path.display(),
                MAX_CONFIG_FILE_BYTES
            )));
        }
        let mut f = File::open(path)
            .map_err(|e| ReadTargetError::Io(format!("cannot open '{}': {e}", path.display())))?;
        let mut buf = Vec::new();
        f.take(MAX_CONFIG_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| ReadTargetError::Io(format!("cannot read '{}': {e}", path.display())))?;
        if (buf.len() as u64) > MAX_CONFIG_FILE_BYTES {
            return Err(ReadTargetError::Refused(format!(
                "refusing oversized target '{}' (exceeds {} byte limit)",
                path.display(),
                MAX_CONFIG_FILE_BYTES
            )));
        }
        let text = String::from_utf8(buf).map_err(|e| {
            ReadTargetError::Io(format!("invalid UTF-8 in '{}': {e}", path.display()))
        })?;
        Ok((
            text,
            FileIdentity {
                dev: 0,
                ino: 0,
                mode: 0o600,
            },
        ))
    }
}

/// RAII guard that removes a file inside a verified directory fd on any early return or error path.
#[cfg(unix)]
struct DirFileGuard<'a> {
    dir_fd: &'a OwnedFd,
    name: OsString,
    armed: bool,
}

#[cfg(unix)]
impl<'a> DirFileGuard<'a> {
    fn new(dir_fd: &'a OwnedFd, name: OsString) -> Self {
        Self {
            dir_fd,
            name,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(unix)]
impl Drop for DirFileGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = unlinkat(self.dir_fd, self.name.as_os_str(), AtFlags::empty());
        }
    }
}

/// RAII guard holding its own cloned directory fd so staged temp/backup files are unlinked
/// via `unlinkat` on the verified directory even if parent paths change.
#[cfg(unix)]
struct OwnedDirFileGuard {
    dir_fd: OwnedFd,
    name: OsString,
    armed: bool,
}

#[cfg(unix)]
impl OwnedDirFileGuard {
    fn new(dir_fd: OwnedFd, name: OsString) -> Self {
        Self {
            dir_fd,
            name,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(unix)]
impl Drop for OwnedDirFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = unlinkat(&self.dir_fd, self.name.as_os_str(), AtFlags::empty());
        }
    }
}

#[cfg(not(unix))]
struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

#[cfg(not(unix))]
impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(not(unix))]
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn unique_timestamp() -> Result<(u64, u32), String> {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    Ok((dur.as_secs(), dur.subsec_nanos()))
}

#[cfg(unix)]
fn create_unique_synced_at(
    dir_fd: &OwnedFd,
    parent_display: &Path,
    make_name: impl Fn(u64, u32, u64) -> String,
    bytes: &[u8],
    mode: u32,
) -> Result<(OsString, FileIdentity), String> {
    let (secs, nanos) = unique_timestamp()?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let create_mode = raw_mode(mode);
    for attempt in 0..1000u64 {
        let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate_str = make_name(secs, nanos, seq.wrapping_add(attempt));
        let candidate_os = OsString::from(&candidate_str);
        match openat(dir_fd, candidate_os.as_os_str(), flags, create_mode) {
            Ok(fd) => {
                let mut guard = DirFileGuard::new(dir_fd, candidate_os.clone());
                // Apply exact mode on the fd (umask may have cleared bits on open), never widening.
                fchmod(&fd, create_mode).map_err(|e| {
                    format!(
                        "fchmod({mode:#o}) failed ({}/{}): {e}",
                        parent_display.display(),
                        candidate_str
                    )
                })?;
                let st = fstat(&fd).map_err(|e| {
                    format!(
                        "fstat failed ({}/{}): {e}",
                        parent_display.display(),
                        candidate_str
                    )
                })?;
                let id = stat_identity(&st);
                let mut f = File::from(fd);
                f.write_all(bytes).map_err(|e| {
                    format!(
                        "write failed ({}/{}): {e}",
                        parent_display.display(),
                        candidate_str
                    )
                })?;
                f.sync_all().map_err(|e| {
                    format!(
                        "fsync failed ({}/{}): {e}",
                        parent_display.display(),
                        candidate_str
                    )
                })?;
                drop(f);
                guard.disarm();
                return Ok((candidate_os, id));
            }
            Err(e) if e == rustix::io::Errno::EXIST => continue,
            Err(e) => {
                return Err(format!(
                    "create failed ({}/{}): {e}",
                    parent_display.display(),
                    candidate_str
                ));
            }
        }
    }
    Err(format!(
        "could not allocate unique file name in '{}'",
        parent_display.display()
    ))
}

#[cfg(unix)]
fn restore_from_backup_at(
    dir_fd: &OwnedFd,
    parent_display: &Path,
    leaf: &OsStr,
    backup_name: &OsStr,
    target_display: &Path,
    mode: u32,
    expected_current: FileIdentity,
) -> Result<(), String> {
    let bak_display = parent_display.join(backup_name);
    let (orig_bytes, _bak_id) = read_regular_bytes_in_dir(dir_fd, backup_name, &bak_display)
        .map_err(|e| {
            format!(
                "rollback read backup failed ({}): {e}",
                bak_display.display()
            )
        })?;
    let file_name = leaf.to_string_lossy().into_owned();
    let pid = std::process::id();
    let (tmp_name, _tmp_id) = create_unique_synced_at(
        dir_fd,
        parent_display,
        |s, n, a| format!(".{file_name}.rollback-{pid}-{s}-{n:09}-{a}"),
        &orig_bytes,
        mode,
    )?;
    let mut guard = DirFileGuard::new(dir_fd, tmp_name.clone());

    // Refuse to overwrite if the target was swapped externally during failure handling.
    let cur_stat = statat(dir_fd, leaf, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|e| format!("rollback stat failed ({}): {e}", target_display.display()))?;
    let cur_id = verify_regular_stat(&cur_stat, target_display).map_err(|e| e.to_string())?;
    if cur_id.dev != expected_current.dev || cur_id.ino != expected_current.ino {
        return Err(format!(
            "rollback refused on '{}': target identity changed externally",
            target_display.display()
        ));
    }

    renameat(dir_fd, tmp_name.as_os_str(), dir_fd, leaf).map_err(|e| {
        format!(
            "rollback renameat failed ({} -> {}): {e}",
            parent_display.join(&tmp_name).display(),
            target_display.display()
        )
    })?;
    guard.disarm();
    fsync(dir_fd).map_err(|e| {
        format!(
            "rollback directory fsync failed ({}): {e}",
            parent_display.display()
        )
    })
}

/// One file mutation inside an all-or-nothing multi-file apply batch.
pub struct ApplyItem<'a> {
    pub target: &'a Path,
    pub content: &'a str,
    pub validator: &'a dyn Fn(&str) -> Result<(), String>,
}

/// Apply one or more file updates all-or-nothing.
///
/// On Unix:
/// 1. Preflight-validate all new contents, walk every parent directory with `O_NOFOLLOW`,
///    open each target with `O_NOFOLLOW | O_NONBLOCK`, verify via `fstat` (regular file,
///    `nlink == 1`, size `<= MAX_CONFIG_FILE_BYTES`), read original bytes from that same fd,
///    and deduplicate by `(dev, ino)`.
/// 2. Create non-clobbering (`O_CREAT | O_EXCL | O_NOFOLLOW`, nanosecond + counter suffix)
///    backups and staged temp files inside the **same verified directory fd**, preserving
///    exact source mode via `fchmod` and `fsync`ing both files and parent dir. Any failure
///    here removes all earlier backups and staged temp files via `unlinkat`.
/// 3. Re-verify target identity (`statat(SYMLINK_NOFOLLOW)` matches original `(dev, ino)`,
///    regular file, `nlink == 1`), commit via `renameat` inside the verified dir fd, `fsync`
///    the dir fd, reopen with `O_NOFOLLOW | O_NONBLOCK`, verify `(dev, ino)` matches the
///    staged temp file and mode matches, bounded-read, and re-validate. On any failure, roll
///    back every committed target from its backup and return a clear error.
///
/// Residual note (`SIGXFSZ`): Under `RLIMIT_FSIZE` with default `SIGXFSZ` disposition, the
/// kernel terminates the process before Rust `Drop` runs (original targets remain intact).
/// Callers running under tight `RLIMIT_FSIZE` should ignore `SIGXFSZ` so writes return
/// `EFBIG` and trigger RAII cleanup. Because this workspace enforces `#![forbid(unsafe_code)]`,
/// `model-presets` does not install a process-wide signal handler.
///
/// Never restarts any service.
pub fn apply_files_with_backup(items: &[ApplyItem<'_>]) -> Result<Vec<PathBuf>, String> {
    apply_files_with_backup_pinned(items, &[])
}

/// Same as `apply_files_with_backup`, additionally asserting each target's `(dev, ino)`
/// matches `expected_ids[i]` (when provided) to close any pre-apply read→apply TOCTOU gap.
pub fn apply_files_with_backup_pinned(
    items: &[ApplyItem<'_>],
    expected_ids: &[Option<FileIdentity>],
) -> Result<Vec<PathBuf>, String> {
    if items.is_empty() {
        return Err("no target files provided for apply".into());
    }

    #[cfg(unix)]
    {
        struct VerifiedInput {
            target: PathBuf,
            parent_display: PathBuf,
            dir_fd: OwnedFd,
            leaf: OsString,
            id: FileIdentity,
            orig_bytes: Vec<u8>,
        }
        struct PreparedItem {
            target: PathBuf,
            parent_display: PathBuf,
            dir_fd: OwnedFd,
            leaf: OsString,
            orig_id: FileIdentity,
            tmp_id: FileIdentity,
            backup_name: OsString,
            backup_guard: OwnedDirFileGuard,
            tmp_name: OsString,
            tmp_guard: OwnedDirFileGuard,
            committed: bool,
        }

        // Phase 1: preflight validation + fd-based inspection + bounded read (zero writes).
        let mut verified: Vec<VerifiedInput> = Vec::with_capacity(items.len());
        let mut seen_ids: BTreeSet<(u64, u64)> = BTreeSet::new();
        for (idx, item) in items.iter().enumerate() {
            (item.validator)(item.content)?;
            let (dir_fd, leaf) =
                open_parent_dir_nofollow(item.target).map_err(|e| e.to_string())?;
            let (orig_bytes, id) = read_regular_bytes_in_dir(&dir_fd, &leaf, item.target)
                .map_err(|e| e.to_string())?;
            if let Some(Some(exp)) = expected_ids.get(idx) {
                if id.dev != exp.dev || id.ino != exp.ino {
                    return Err(format!(
                        "refusing apply on '{}': target changed between read and apply (TOCTOU)",
                        item.target.display()
                    ));
                }
            }
            if !seen_ids.insert((id.dev, id.ino)) {
                return Err(format!(
                    "duplicate target path '{}' in apply batch",
                    item.target.display()
                ));
            }
            let parent_display = match item.target.parent() {
                Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                _ => PathBuf::from("."),
            };
            verified.push(VerifiedInput {
                target: item.target.to_path_buf(),
                parent_display,
                dir_fd,
                leaf,
                id,
                orig_bytes,
            });
        }

        // Phase 2: prepare backups and staged temp files inside the verified directory fds.
        let mut prepared: Vec<PreparedItem> = Vec::with_capacity(verified.len());
        let pid = std::process::id();
        for v in verified {
            let file_name = v.leaf.to_string_lossy().into_owned();
            let fname_bak = file_name.clone();
            let (backup_name, _bak_id) = create_unique_synced_at(
                &v.dir_fd,
                &v.parent_display,
                move |s, n, a| format!("{fname_bak}.bak-{s}-{n:09}-{a}"),
                &v.orig_bytes,
                v.id.mode,
            )
            .map_err(|e| format!("backup failed for '{}': {e}", v.target.display()))?;
            let bak_dir_clone = v.dir_fd.try_clone().map_err(|e| {
                let _ = unlinkat(&v.dir_fd, backup_name.as_os_str(), AtFlags::empty());
                format!("dirfd clone failed for '{}': {e}", v.target.display())
            })?;
            let backup_guard = OwnedDirFileGuard::new(bak_dir_clone, backup_name.clone());

            fsync(&v.dir_fd).map_err(|e| {
                format!("backup dir fsync failed for '{}': {e}", v.target.display())
            })?;

            let idx_content = items
                .get(prepared.len())
                .map(|it| it.content.as_bytes())
                .ok_or_else(|| "internal error: item count mismatch".to_owned())?;
            let fname_tmp = file_name.clone();
            let (tmp_name, tmp_id) = create_unique_synced_at(
                &v.dir_fd,
                &v.parent_display,
                move |s, n, a| format!(".{fname_tmp}.tmp-{pid}-{s}-{n:09}-{a}"),
                idx_content,
                v.id.mode,
            )
            .map_err(|e| format!("temp file prepare failed for '{}': {e}", v.target.display()))?;
            let tmp_dir_clone = v.dir_fd.try_clone().map_err(|e| {
                let _ = unlinkat(&v.dir_fd, tmp_name.as_os_str(), AtFlags::empty());
                format!("dirfd clone failed for '{}': {e}", v.target.display())
            })?;
            let tmp_guard = OwnedDirFileGuard::new(tmp_dir_clone, tmp_name.clone());

            prepared.push(PreparedItem {
                target: v.target,
                parent_display: v.parent_display,
                dir_fd: v.dir_fd,
                leaf: v.leaf,
                orig_id: v.id,
                tmp_id,
                backup_name,
                backup_guard,
                tmp_name,
                tmp_guard,
                committed: false,
            });
        }

        // Phase 3: verify identity, renameat, fsync dir, reopen & re-validate on fd; rollback all on failure.
        for idx in 0..prepared.len() {
            let Some(item) = items.get(idx) else {
                break;
            };
            let commit_res = (|| -> Result<(), String> {
                let p = prepared
                    .get_mut(idx)
                    .ok_or_else(|| "internal error: missing prepared item".to_owned())?;
                // Re-verify target has not been swapped, symlinked, or hardlinked since Phase 1.
                let cur_stat = statat(&p.dir_fd, p.leaf.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|e| format!("pre-rename stat failed ({}): {e}", p.target.display()))?;
                let cur_id =
                    verify_regular_stat(&cur_stat, &p.target).map_err(|e| e.to_string())?;
                if cur_id.dev != p.orig_id.dev || cur_id.ino != p.orig_id.ino {
                    return Err(format!(
                        "pre-rename identity mismatch on '{}': target changed concurrently (TOCTOU)",
                        p.target.display()
                    ));
                }

                renameat(
                    &p.dir_fd,
                    p.tmp_name.as_os_str(),
                    &p.dir_fd,
                    p.leaf.as_os_str(),
                )
                .map_err(|e| {
                    format!(
                        "atomic renameat failed ({} -> {}): {e}",
                        p.parent_display.join(&p.tmp_name).display(),
                        p.target.display()
                    )
                })?;
                p.tmp_guard.disarm();
                p.committed = true;

                fsync(&p.dir_fd).map_err(|e| {
                    format!(
                        "directory fsync failed ({}): {e}",
                        p.parent_display.display()
                    )
                })?;

                let (reread_bytes, post_id) =
                    read_regular_bytes_in_dir(&p.dir_fd, p.leaf.as_os_str(), &p.target).map_err(
                        |e| format!("post-write reopen failed ({}): {e}", p.target.display()),
                    )?;
                if post_id.dev != p.tmp_id.dev || post_id.ino != p.tmp_id.ino {
                    return Err(format!(
                        "post-write identity mismatch on '{}': target swapped after rename",
                        p.target.display()
                    ));
                }
                if post_id.mode != p.orig_id.mode {
                    return Err(format!(
                        "post-write mode mismatch on '{}': expected {:#o}, got {:#o}",
                        p.target.display(),
                        p.orig_id.mode,
                        post_id.mode
                    ));
                }
                let reread = String::from_utf8(reread_bytes)
                    .map_err(|e| format!("post-write UTF-8 error ({}): {e}", p.target.display()))?;
                (item.validator)(&reread).map_err(|e| {
                    format!("post-write validation failed ({}): {e}", p.target.display())
                })?;
                Ok(())
            })();

            if let Err(err) = commit_res {
                let mut rollback_notes = Vec::new();
                for p in prepared.iter().rev() {
                    if p.committed {
                        let bak_display = p.parent_display.join(&p.backup_name);
                        match restore_from_backup_at(
                            &p.dir_fd,
                            &p.parent_display,
                            p.leaf.as_os_str(),
                            p.backup_name.as_os_str(),
                            &p.target,
                            p.orig_id.mode,
                            p.tmp_id,
                        ) {
                            Ok(()) => rollback_notes.push(format!(
                                "rolled back '{}' from '{}'",
                                p.target.display(),
                                bak_display.display()
                            )),
                            Err(re) => rollback_notes.push(format!(
                                "ROLLBACK FAILED for '{}': {re}",
                                p.target.display()
                            )),
                        }
                    }
                }
                for p in &mut prepared {
                    if p.committed {
                        p.backup_guard.disarm();
                    }
                }
                return Err(format!("{err} ({})", rollback_notes.join("; ")));
            }
        }

        let mut backups = Vec::with_capacity(prepared.len());
        for mut p in prepared {
            p.backup_guard.disarm();
            backups.push(p.parent_display.join(p.backup_name));
        }
        Ok(backups)
    }

    #[cfg(not(unix))]
    {
        let _ = expected_ids;
        fn target_parent_dir(target: &Path) -> &Path {
            match target.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            }
        }
        fn write_unique_synced(
            parent: &Path,
            make_name: impl Fn(u64, u32, u64) -> String,
            bytes: &[u8],
        ) -> Result<PathBuf, String> {
            let (secs, nanos) = unique_timestamp()?;
            for attempt in 0..1000u64 {
                let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
                let candidate = parent.join(make_name(secs, nanos, seq.wrapping_add(attempt)));
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(mut f) => {
                        let mut guard = TempFileGuard::new(candidate.clone());
                        f.write_all(bytes)
                            .map_err(|e| format!("write failed ({}): {e}", candidate.display()))?;
                        f.sync_all()
                            .map_err(|e| format!("fsync failed ({}): {e}", candidate.display()))?;
                        drop(f);
                        guard.disarm();
                        return Ok(candidate);
                    }
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => {
                        return Err(format!("create failed ({}): {e}", candidate.display()));
                    }
                }
            }
            Err(format!(
                "could not allocate unique file name in '{}'",
                parent.display()
            ))
        }

        let mut backups = Vec::with_capacity(items.len());
        let mut prepared = Vec::with_capacity(items.len());
        let mut seen_canon = BTreeSet::new();
        for item in items {
            (item.validator)(item.content)?;
            let (orig_text, _) = read_regular_file_utf8(item.target).map_err(|e| e.to_string())?;
            let canon = fs::canonicalize(item.target)
                .map_err(|e| format!("cannot canonicalize '{}': {e}", item.target.display()))?;
            if !seen_canon.insert(canon) {
                return Err(format!(
                    "duplicate target path '{}' in apply batch",
                    item.target.display()
                ));
            }
            prepared.push((item, orig_text.into_bytes()));
        }
        let mut staged: Vec<(PathBuf, PathBuf, TempFileGuard)> = Vec::new();
        for (item, orig_bytes) in prepared {
            let parent = target_parent_dir(item.target);
            let file_name = item
                .target
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| format!("invalid target path '{}'", item.target.display()))?
                .to_owned();
            let fb = file_name.clone();
            let backup = write_unique_synced(
                parent,
                move |s, n, a| format!("{fb}.bak-{s}-{n:09}-{a}"),
                &orig_bytes,
            )?;
            let ft = file_name.clone();
            let pid = std::process::id();
            let tmp = write_unique_synced(
                parent,
                move |s, n, a| format!(".{ft}.tmp-{pid}-{s}-{n:09}-{a}"),
                item.content.as_bytes(),
            )?;
            backups.push(backup.clone());
            staged.push((item.target.to_path_buf(), backup, TempFileGuard::new(tmp)));
        }
        for (idx, (target, _bak, guard)) in staged.iter_mut().enumerate() {
            fs::rename(&guard.path, target).map_err(|e| {
                format!(
                    "atomic rename failed ({} -> {}): {e}",
                    guard.path.display(),
                    target.display()
                )
            })?;
            guard.disarm();
            let (reread, _) = read_regular_file_utf8(target).map_err(|e| e.to_string())?;
            if let Some(it) = items.get(idx) {
                (it.validator)(&reread)?;
            }
        }
        Ok(backups)
    }
}

/// Write `content` to `target` atomically after creating a unique mode-preserving backup,
/// `fsync`ing the temp file and parent directory, and re-reading + validating with `validator`
/// (rolling back from backup on failure). Refuses symlinks (target and parent directories)
/// and hardlinks. Never restarts any service.
pub fn apply_with_backup<F>(target: &Path, content: &str, validator: F) -> Result<PathBuf, String>
where
    F: Fn(&str) -> Result<(), String>,
{
    let items = [ApplyItem {
        target,
        content,
        validator: &validator,
    }];
    let mut backups = apply_files_with_backup(&items)?;
    backups
        .pop()
        .ok_or_else(|| "internal error: missing backup path".into())
}

#[cfg(test)]
mod tests {
    use super::{
        is_non_string_yaml_scalar, parse_canonical_threshold_key, parse_simple_quoted_scalar,
        strip_gguf_ext,
    };

    /// Direct unit test for `parse_canonical_threshold_key` (layered-defense survivor P2A_M7).
    #[test]
    fn canonical_threshold_key_rejects_escapes_and_hash_in_isolation() {
        assert_eq!(
            parse_canonical_threshold_key("Qwen4-35B"),
            Some(("Qwen4-35B", false))
        );
        assert_eq!(
            parse_canonical_threshold_key("\"local:Qwen4-35B\""),
            Some(("local:Qwen4-35B", true))
        );
        assert_eq!(
            parse_canonical_threshold_key("'local:Qwen4-35B'"),
            Some(("local:Qwen4-35B", true))
        );
        for bad in [
            "\"Qwen4\\u002d35B\"",
            "\"Qwen4#35B\"",
            "'Qwen4\\u002d35B'",
            "'Qwen4#35B'",
            "\"Qwen4\"35B\"",
            "'Qwen4'35B'",
            "\"\"",
            "''",
            "Qwen4#35B",
            "Qwen4:",
            "yes",
            "123",
            "1:30",
        ] {
            assert_eq!(
                parse_canonical_threshold_key(bad),
                None,
                "expected None for '{bad}'"
            );
        }
    }

    /// Direct unit test for `is_non_string_yaml_scalar` (layered-defense survivor R2_NEW_M1).
    #[test]
    fn non_string_yaml_scalar_detects_all_yaml_core_classes_in_isolation() {
        for non_str in [
            "",
            "~",
            "=",
            "null",
            "NULL",
            "true",
            "False",
            "yes",
            "NO",
            "on",
            "off",
            "y",
            "n",
            "nan",
            ".nan",
            "inf",
            ".inf",
            "+.inf",
            "-.inf",
            "---",
            "...",
            "123",
            "0x10",
            "0o77",
            "0b101",
            "1.5",
            "1e5",
            "1:30",
            "12:00:00",
            "2026-12-21",
        ] {
            assert!(
                is_non_string_yaml_scalar(non_str),
                "expected non-string for '{non_str}'"
            );
        }
        for valid_str in ["Qwen4-35B", "NemoChonk", "Flash-Next", "auto", "local"] {
            assert!(
                !is_non_string_yaml_scalar(valid_str),
                "expected string for '{valid_str}'"
            );
        }
    }

    /// Direct unit test for `parse_simple_quoted_scalar` (layered-defense survivor R2_M2).
    #[test]
    fn simple_quoted_scalar_rejects_escapes_hash_and_interior_quotes_in_isolation() {
        assert_eq!(parse_simple_quoted_scalar("\"hello\""), Some("hello"));
        assert_eq!(parse_simple_quoted_scalar("'hello'"), Some("hello"));
        assert_eq!(parse_simple_quoted_scalar("\"\""), Some(""));
        assert_eq!(parse_simple_quoted_scalar("''"), Some(""));
        for bad in [
            "\"a\\nb\"",
            "\"a\"b\"",
            "\"a#b\"",
            "'a\\nb'",
            "'a'b'",
            "'a#b'",
            "unquoted",
            "\"mismatched'",
            "'mismatched\"",
        ] {
            assert_eq!(
                parse_simple_quoted_scalar(bad),
                None,
                "expected None for '{bad}'"
            );
        }
    }

    #[test]
    fn strip_gguf_ext_handles_case_and_multibyte() {
        assert_eq!(strip_gguf_ext("model.gguf"), "model");
        assert_eq!(strip_gguf_ext("model.GGUF"), "model");
        assert_eq!(strip_gguf_ext("model"), "model");
        assert_eq!(strip_gguf_ext("a"), "a");
        assert_eq!(strip_gguf_ext("モデル"), "モデル");
        assert_eq!(strip_gguf_ext("éé.gguf"), "éé");
    }
}
