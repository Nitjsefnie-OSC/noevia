//! Render derived `models.ini` sections and Hermes config values, compute diffs,
//! and apply updates atomically with non-clobbering backups, mode preservation,
//! symlink refusal, directory fsync, post-write validation, and multi-file rollback.
//! Never restarts services.

use crate::registry::{
    has_control_or_bom, is_tiered_kv_allowed, is_tiered_kv_env_key, is_valid_env_key,
    is_valid_section_id, is_valid_threshold_key, Capabilities, ModelPreset,
};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

static UNIQUE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize)]
pub struct HermesValues {
    pub model_default: String,
    pub context_length: u64,
    pub threshold_key: String,
    pub compression_threshold: f64,
    pub slot_pin: Option<u32>,
}

pub fn derive_hermes_values(preset: &ModelPreset) -> HermesValues {
    HermesValues {
        model_default: preset.id.clone(),
        context_length: preset.hermes.context_length,
        threshold_key: preset.hermes.threshold_key.clone(),
        compression_threshold: preset.hermes.compression_threshold,
        slot_pin: preset.engine.slot_pin,
    }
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
            "INVALID_VALUE: field '{field}' is empty or contains control characters/BOM"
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

fn push_opt_str(out: &mut String, key: &str, val: Option<&str>) -> Result<(), String> {
    if let Some(v) = val {
        check_clean_value(key, v)?;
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
    for (k, v) in &e.env {
        if has_control_or_bom(k) || !is_valid_env_key(k) {
            return Err(format!(
                "INVALID_ENV_KEY: env key '{k}' contains forbidden characters"
            ));
        }
        if is_tiered_kv_env_key(k) {
            return Err(format!(
                "TIERED_KV_REFUSED: reserved tiered-KV env key '{k}' is forbidden in raw engine.env"
            ));
        }
        check_clean_value(k, v)?;
    }

    if e.tiered_kv.is_some()
        && !is_tiered_kv_allowed(
            caps,
            &preset.match_spec.arch,
            &preset.match_spec.head_count_kv,
        )
    {
        return Err(format!(
            "TIERED_KV_REFUSED: architecture '{}' with head_count_kv={:?} is not validated for tiered KV",
            preset.match_spec.arch, preset.match_spec.head_count_kv
        ));
    }

    check_clean_value("model", &e.model)?;
    check_clean_value("split-mode", &e.split_mode)?;
    check_clean_value("cache-type-k", &e.cache_type_k)?;
    check_clean_value("cache-type-v", &e.cache_type_v)?;

    let mut out = String::new();
    let _ = writeln!(out, "[{}]", preset.id);
    let _ = writeln!(out, "model = {}", e.model);
    push_opt_str(&mut out, "mmproj", e.mmproj.as_deref())?;
    push_opt_bool(&mut out, "no-mmproj-offload", e.no_mmproj_offload);
    push_opt_bool(&mut out, "jinja", e.jinja);
    push_opt_str(&mut out, "reasoning", e.reasoning.as_deref())?;
    push_opt_str(&mut out, "reasoning-format", e.reasoning_format.as_deref())?;
    let _ = writeln!(out, "parallel = {}", e.parallel);
    if e.kv_unified {
        let _ = writeln!(out, "kv-unified = true");
    }
    let _ = writeln!(out, "ctx-size = {}", e.ctx_size);
    push_opt_str(&mut out, "fit", e.fit.as_deref())?;
    push_opt_str(&mut out, "load-mode", e.load_mode.as_deref())?;
    push_opt_u32(&mut out, "n-gpu-layers", e.n_gpu_layers);
    push_opt_bool(&mut out, "no-warmup", e.no_warmup);
    push_opt_bool(&mut out, "cpu-moe", e.cpu_moe);
    push_opt_u32(&mut out, "moe-cache-mib", e.moe_cache_mib);
    if let Some(dev) = &e.moe_cache_dev_mib {
        let _ = writeln!(out, "moe-cache-dev-mib = {}", format_u32_csv(dev));
    }
    push_opt_str(&mut out, "moe-cache-seed", e.moe_cache_seed.as_deref())?;
    push_opt_f64(&mut out, "moe-cache-cpu-share", e.moe_cache_cpu_share)?;
    push_opt_str(&mut out, "override-tensor", e.override_tensor.as_deref())?;
    let _ = writeln!(out, "split-mode = {}", e.split_mode);
    if let Some(ts) = &e.tensor_split {
        let _ = writeln!(out, "tensor-split = {}", format_u32_csv(ts));
    }
    push_opt_str(&mut out, "flash-attn", e.flash_attn.as_deref())?;
    let _ = writeln!(out, "cache-type-k = {}", e.cache_type_k);
    let _ = writeln!(out, "cache-type-v = {}", e.cache_type_v);
    push_opt_str(
        &mut out,
        "cache-type-k-draft",
        e.cache_type_k_draft.as_deref(),
    )?;
    push_opt_str(
        &mut out,
        "cache-type-v-draft",
        e.cache_type_v_draft.as_deref(),
    )?;
    push_opt_str(&mut out, "spec-type", e.spec_type.as_deref())?;
    push_opt_u32(&mut out, "spec-draft-n-max", e.spec_draft_n_max);
    push_opt_str(&mut out, "model-draft", e.model_draft.as_deref())?;
    push_opt_f64(&mut out, "spec-draft-p-min", e.spec_draft_p_min)?;
    push_opt_str(
        &mut out,
        "spec-draft-device",
        e.spec_draft_device.as_deref(),
    )?;
    push_opt_str(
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

/// Validate a `models.ini` document for duplicate sections (case-insensitive), duplicate keys
/// within a section (case-insensitive), invalid section/key charsets, keys outside sections,
/// empty values, or control characters / BOM.
pub fn validate_models_ini(text: &str) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    let mut seen_sections = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut current_section: Option<String> = None;

    for (idx, raw_line) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        if has_control_or_bom(raw_line) {
            errs.push(format!("line {line_no}: contains control character or BOM"));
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
                }
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if !is_valid_ini_key(key) {
                errs.push(format!("line {line_no}: invalid key '{key}'"));
            }
            if current_section.is_none() && key != "version" {
                errs.push(format!("line {line_no}: key '{key}' outside any section"));
            }
            if key.is_empty() || val.is_empty() {
                errs.push(format!("line {line_no}: empty key or value"));
            }
            if !seen_keys.insert(key.to_ascii_lowercase()) {
                errs.push(format!(
                    "line {line_no}: duplicate key '{key}' in section {:?}",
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

/// Strip an unquoted inline `#` comment from a YAML line and trim trailing whitespace.
fn strip_yaml_inline_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_backslash = false;
    for (idx, ch) in line.char_indices() {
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
            '#' if !in_single && !in_double => {
                return line.get(..idx).unwrap_or("").trim_end();
            }
            _ => {}
        }
        prev_backslash = false;
    }
    line.trim_end()
}

/// Split a YAML mapping line into `(indent_spaces, key, value_after_colon)`.
fn parse_yaml_kv(raw_line: &str) -> Option<(usize, &str, &str)> {
    let stripped = strip_yaml_inline_comment(raw_line);
    let trimmed = stripped.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let indent = stripped.bytes().take_while(|b| *b == b' ').count();
    let (key, val) = trimmed.split_once(':')?;
    let key_trimmed = key.trim();
    if key_trimmed.is_empty() {
        return None;
    }
    Some((indent, key_trimmed, val.trim()))
}

/// Validate that a Hermes `config.yaml` text contains no control characters/BOM,
/// no duplicate top-level `model:`/`compression:` blocks, and holds the exact expected
/// `model.context_length` and `compression.model_thresholds.<key>` values in their
/// proper sections.
pub fn validate_hermes_yaml(text: &str, expected: &HermesValues) -> Result<(), String> {
    if !is_valid_threshold_key(&expected.threshold_key)
        || has_control_or_bom(&expected.threshold_key)
    {
        return Err(format!(
            "invalid Hermes threshold_key '{}'",
            expected.threshold_key
        ));
    }
    if !expected.compression_threshold.is_finite() {
        return Err("expected compression_threshold must be finite".into());
    }
    for (idx, raw_line) in text.split('\n').enumerate() {
        if has_control_or_bom(raw_line) {
            return Err(format!(
                "Hermes YAML line {}: contains control character or BOM",
                idx + 1
            ));
        }
    }

    let mut model_sections = 0usize;
    let mut comp_sections = 0usize;
    let mut in_model = false;
    let mut in_comp = false;
    let mut mt_indent: Option<usize> = None;

    let mut found_ctx: Option<u64> = None;
    let mut found_thr: Option<f64> = None;

    for raw_line in text.split('\n') {
        let Some((indent, key, val)) = parse_yaml_kv(raw_line) else {
            continue;
        };
        if indent == 0 {
            in_model = false;
            in_comp = false;
            mt_indent = None;
            if key == "model" {
                model_sections += 1;
                in_model = true;
            } else if key == "compression" {
                comp_sections += 1;
                in_comp = true;
            }
            continue;
        }

        if in_model && key == "context_length" {
            let parsed = val.parse::<u64>().map_err(|_| {
                format!("Hermes YAML model.context_length '{val}' is not a valid integer")
            })?;
            if found_ctx.replace(parsed).is_some() {
                return Err("Hermes YAML contains duplicate model.context_length".into());
            }
        } else if in_comp {
            if let Some(mti) = mt_indent {
                if indent <= mti {
                    mt_indent = None;
                } else if key == expected.threshold_key {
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
            if mt_indent.is_none() && key == "model_thresholds" && val.is_empty() {
                mt_indent = Some(indent);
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

/// Surgically update `model.context_length` and `compression.model_thresholds.<key>`
/// in a Hermes `config.yaml` while preserving comments and unrelated keys.
/// Handles inline comments on section headers (`model: # owner config`), matches exact
/// key names, and preserves threshold precision.
pub fn update_hermes_yaml(existing: &str, values: &HermesValues) -> String {
    let mut lines: Vec<String> = existing.split('\n').map(str::to_owned).collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    // 1. Update or insert `model.context_length`.
    let model_start = lines
        .iter()
        .position(|l| matches!(parse_yaml_kv(l), Some((0, "model", ""))));
    if let Some(ms) = model_start {
        let mut me = lines.len();
        let mut ctx_idx = None;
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
            if let Some((_ind, key, _val)) = parse_yaml_kv(line) {
                if key == "context_length" {
                    ctx_idx = Some(i);
                }
            }
        }
        let new_line = format!("  context_length: {}", values.context_length);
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

    // 2. Update or insert `compression.model_thresholds.<threshold_key>`.
    let threshold_line = format!(
        "    {}: {}",
        values.threshold_key,
        format_threshold(values.compression_threshold)
    );
    let comp_start = lines
        .iter()
        .position(|l| matches!(parse_yaml_kv(l), Some((0, "compression", ""))));
    if let Some(cs) = comp_start {
        let mut ce = lines.len();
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
            if let Some((ind, key, "")) = parse_yaml_kv(line) {
                if key == "model_thresholds" {
                    mt_start = Some(i);
                    mt_indent = ind;
                }
            }
        }
        if let Some(mts) = mt_start {
            let mut mte = ce;
            let mut key_idx = None;
            for (i, line) in lines.iter().enumerate().take(ce).skip(mts + 1) {
                let Some((indent, key, _val)) = parse_yaml_kv(line) else {
                    continue;
                };
                if indent <= mt_indent {
                    mte = i;
                    break;
                }
                if key == values.threshold_key {
                    key_idx = Some(i);
                }
            }
            if let Some(ki) = key_idx {
                if let Some(slot) = lines.get_mut(ki) {
                    *slot = threshold_line;
                }
            } else {
                lines.insert(mte, threshold_line);
            }
        } else {
            lines.insert(ce, "  model_thresholds:".into());
            lines.insert(ce + 1, threshold_line);
        }
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(String::is_empty) {
            lines.push(String::new());
        }
        lines.push("compression:".into());
        lines.push("  model_thresholds:".into());
        lines.push(threshold_line);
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

/// RAII guard that removes a temporary file on any early return or error path.
struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn target_parent_dir(target: &Path) -> &Path {
    match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

fn sync_dir(dir: &Path) -> Result<(), String> {
    let d = File::open(dir)
        .map_err(|e| format!("directory open for fsync failed ({}): {e}", dir.display()))?;
    d.sync_all()
        .map_err(|e| format!("directory fsync failed ({}): {e}", dir.display()))
}

fn unique_timestamp() -> Result<(u64, u32), String> {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    Ok((dur.as_secs(), dur.subsec_nanos()))
}

fn file_mode_or_default(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        meta.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0o600
    }
}

fn open_exclusive_with_mode(path: &Path, mode: u32) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(mode);
    let _ = mode;
    opts.open(path)
}

fn apply_exact_mode(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| {
            format!(
                "set_permissions({mode:#o}) failed ({}): {e}",
                path.display()
            )
        })?;
    }
    let _ = (path, mode);
    Ok(())
}

/// Create a unique file via `O_CREAT | O_EXCL` (`create_new(true)`), write `bytes`,
/// preserve `mode` without ever widening permissions, and `fsync` the file.
fn create_unique_synced(
    parent: &Path,
    make_name: impl Fn(u64, u32, u64) -> String,
    bytes: &[u8],
    mode: u32,
) -> Result<PathBuf, String> {
    let (secs, nanos) = unique_timestamp()?;
    for attempt in 0..1000u64 {
        let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(make_name(secs, nanos, seq.wrapping_add(attempt)));
        match open_exclusive_with_mode(&candidate, mode) {
            Ok(mut f) => {
                let mut guard = TempFileGuard::new(candidate.clone());
                f.write_all(bytes)
                    .map_err(|e| format!("write failed ({}): {e}", candidate.display()))?;
                // Ensure exact mode (e.g. when umask would otherwise mask down bits like group read),
                // while never widening above `mode` since creation already passed `mode`.
                apply_exact_mode(&candidate, mode)?;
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

/// Refuse symlinks and non-regular files as `--apply` targets.
fn inspect_target_regular_file(target: &Path) -> Result<u32, String> {
    let meta = fs::symlink_metadata(target)
        .map_err(|e| format!("cannot stat target '{}': {e}", target.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing symlink target '{}' (symlink targets are rejected by --apply)",
            target.display()
        ));
    }
    if !meta.file_type().is_file() {
        return Err(format!(
            "refusing non-regular target '{}' (must be a regular file)",
            target.display()
        ));
    }
    Ok(file_mode_or_default(&meta))
}

fn restore_from_backup(target: &Path, backup: &Path, mode: u32) -> Result<(), String> {
    let parent = target_parent_dir(target);
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid target path '{}'", target.display()))?;
    let orig_bytes = fs::read(backup)
        .map_err(|e| format!("rollback read backup failed ({}): {e}", backup.display()))?;
    let tmp = create_unique_synced(
        parent,
        |s, n, a| {
            format!(
                ".{file_name}.rollback-{}-{s}-{n:09}-{a}",
                std::process::id()
            )
        },
        &orig_bytes,
        mode,
    )?;
    let mut guard = TempFileGuard::new(tmp.clone());
    fs::rename(&tmp, target).map_err(|e| {
        format!(
            "rollback rename failed ({} -> {}): {e}",
            tmp.display(),
            target.display()
        )
    })?;
    guard.disarm();
    sync_dir(parent)
}

/// One file mutation inside an all-or-nothing multi-file apply batch.
pub struct ApplyItem<'a> {
    pub target: &'a Path,
    pub content: &'a str,
    pub validator: &'a dyn Fn(&str) -> Result<(), String>,
}

struct PreparedItem {
    target: PathBuf,
    parent: PathBuf,
    mode: u32,
    backup: PathBuf,
    tmp: TempFileGuard,
    committed: bool,
}

/// Apply one or more file updates all-or-nothing:
/// 1. Preflight-validate all new contents, refuse symlinks / non-regular / duplicate targets,
///    and record each target's exact file mode.
/// 2. Create non-clobbering (`O_EXCL`, nanosecond + counter suffix) backups and staged temp
///    files for every target, preserving source mode and `fsync`ing both. Any failure here
///    cleans up all staged files without mutating any target.
/// 3. Commit each staged temp file via atomic rename, `fsync` its parent directory, and
///    re-read + re-validate the written target. If any commit or post-write validation fails,
///    roll back every committed target from its backup and return a clear error.
///
/// Never restarts any service.
pub fn apply_files_with_backup(items: &[ApplyItem<'_>]) -> Result<Vec<PathBuf>, String> {
    if items.is_empty() {
        return Err("no target files provided for apply".into());
    }

    // Phase 1: preflight validation + target checks (zero writes).
    let mut modes = Vec::with_capacity(items.len());
    let mut seen_canon = BTreeSet::new();
    for item in items {
        (item.validator)(item.content)?;
        let mode = inspect_target_regular_file(item.target)?;
        let canon = fs::canonicalize(item.target)
            .map_err(|e| format!("cannot canonicalize '{}': {e}", item.target.display()))?;
        if !seen_canon.insert(canon) {
            return Err(format!(
                "duplicate target path '{}' in apply batch",
                item.target.display()
            ));
        }
        modes.push(mode);
    }

    // Phase 2: prepare backups and staged temp files for every target.
    let mut prepared: Vec<PreparedItem> = Vec::with_capacity(items.len());
    for (item, mode) in items.iter().zip(modes) {
        let file_name = item
            .target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("invalid target path '{}'", item.target.display()))?
            .to_owned();
        let parent = target_parent_dir(item.target).to_path_buf();

        let orig_bytes = fs::read(item.target)
            .map_err(|e| format!("read target failed ({}): {e}", item.target.display()))?;
        let fname_bak = file_name.clone();
        let backup = create_unique_synced(
            &parent,
            move |s, n, a| format!("{fname_bak}.bak-{s}-{n:09}-{a}"),
            &orig_bytes,
            mode,
        )
        .map_err(|e| {
            // Remove unused backups created for earlier items in this aborted prepare.
            for p in &prepared {
                let _ = fs::remove_file(&p.backup);
            }
            format!("backup failed for '{}': {e}", item.target.display())
        })?;
        if let Err(e) = sync_dir(&parent) {
            let _ = fs::remove_file(&backup);
            for p in &prepared {
                let _ = fs::remove_file(&p.backup);
            }
            return Err(format!(
                "backup dir fsync failed for '{}': {e}",
                item.target.display()
            ));
        }

        let pid = std::process::id();
        let fname_tmp = file_name.clone();
        let tmp_path = match create_unique_synced(
            &parent,
            move |s, n, a| format!(".{fname_tmp}.tmp-{pid}-{s}-{n:09}-{a}"),
            item.content.as_bytes(),
            mode,
        ) {
            Ok(p) => p,
            Err(e) => {
                let _ = fs::remove_file(&backup);
                for p in &prepared {
                    let _ = fs::remove_file(&p.backup);
                }
                return Err(format!(
                    "temp file prepare failed for '{}': {e}",
                    item.target.display()
                ));
            }
        };

        prepared.push(PreparedItem {
            target: item.target.to_path_buf(),
            parent,
            mode,
            backup,
            tmp: TempFileGuard::new(tmp_path),
            committed: false,
        });
    }

    // Phase 3: commit all targets and re-validate after writing, rolling back on any failure.
    for idx in 0..prepared.len() {
        let Some(item) = items.get(idx) else {
            break;
        };
        let (target_path, parent_path, tmp_path, mode) = match prepared.get(idx) {
            Some(p) => (
                p.target.clone(),
                p.parent.clone(),
                p.tmp.path.clone(),
                p.mode,
            ),
            None => break,
        };

        let commit_res = (|| -> Result<(), String> {
            fs::rename(&tmp_path, &target_path).map_err(|e| {
                format!(
                    "atomic rename failed ({} -> {}): {e}",
                    tmp_path.display(),
                    target_path.display()
                )
            })?;
            if let Some(p) = prepared.get_mut(idx) {
                p.tmp.disarm();
                p.committed = true;
            }
            sync_dir(&parent_path)?;
            let reread = fs::read_to_string(&target_path).map_err(|e| {
                format!("post-write reread failed ({}): {e}", target_path.display())
            })?;
            (item.validator)(&reread).map_err(|e| {
                format!(
                    "post-write validation failed ({}): {e}",
                    target_path.display()
                )
            })?;
            // Confirm mode was preserved and not widened.
            let post_meta = fs::symlink_metadata(&target_path)
                .map_err(|e| format!("post-write stat failed ({}): {e}", target_path.display()))?;
            let post_mode = file_mode_or_default(&post_meta);
            if post_mode != mode {
                return Err(format!(
                    "post-write mode mismatch on '{}': expected {mode:#o}, got {post_mode:#o}",
                    target_path.display()
                ));
            }
            Ok(())
        })();

        if let Err(err) = commit_res {
            let mut rollback_notes = Vec::new();
            for p in prepared.iter().rev() {
                if p.committed {
                    match restore_from_backup(&p.target, &p.backup, p.mode) {
                        Ok(()) => rollback_notes.push(format!(
                            "rolled back '{}' from '{}'",
                            p.target.display(),
                            p.backup.display()
                        )),
                        Err(re) => rollback_notes.push(format!(
                            "ROLLBACK FAILED for '{}': {re}",
                            p.target.display()
                        )),
                    }
                }
            }
            return Err(format!("{err} ({})", rollback_notes.join("; ")));
        }
    }

    Ok(prepared.into_iter().map(|p| p.backup).collect())
}

/// Write `content` to `target` atomically after creating a unique mode-preserving backup,
/// `fsync`ing the temp file and parent directory, and re-reading + validating with `validator`
/// (rolling back from backup on failure). Refuses symlinks. Never restarts any service.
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
