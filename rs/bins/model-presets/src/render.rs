//! Render derived `models.ini` sections and Hermes config values, compute diffs,
//! and apply updates atomically with timestamped backups (never restarts services).

use crate::registry::{is_tiered_kv_allowed, Capabilities, ModelPreset};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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

fn push_opt_str(out: &mut String, key: &str, val: Option<&str>) {
    if let Some(v) = val {
        let _ = writeln!(out, "{key} = {v}");
    }
}

fn push_opt_u32(out: &mut String, key: &str, val: Option<u32>) {
    if let Some(v) = val {
        let _ = writeln!(out, "{key} = {v}");
    }
}

fn push_opt_f64(out: &mut String, key: &str, val: Option<f64>) {
    if let Some(v) = val {
        let _ = writeln!(out, "{key} = {v}");
    }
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
/// Re-checks tiered-KV architecture safety so callers cannot emit tiered flags for an
/// unvalidated architecture even if they construct a `ModelPreset` in memory.
pub fn render_models_ini_section(
    preset: &ModelPreset,
    caps: &Capabilities,
) -> Result<String, String> {
    let e = &preset.engine;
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

    let mut out = String::new();
    let _ = writeln!(out, "[{}]", preset.id);
    let _ = writeln!(out, "model = {}", e.model);
    push_opt_str(&mut out, "mmproj", e.mmproj.as_deref());
    push_opt_bool(&mut out, "no-mmproj-offload", e.no_mmproj_offload);
    push_opt_bool(&mut out, "jinja", e.jinja);
    push_opt_str(&mut out, "reasoning", e.reasoning.as_deref());
    push_opt_str(&mut out, "reasoning-format", e.reasoning_format.as_deref());
    let _ = writeln!(out, "parallel = {}", e.parallel);
    if e.kv_unified {
        let _ = writeln!(out, "kv-unified = true");
    }
    let _ = writeln!(out, "ctx-size = {}", e.ctx_size);
    push_opt_str(&mut out, "fit", e.fit.as_deref());
    push_opt_str(&mut out, "load-mode", e.load_mode.as_deref());
    push_opt_u32(&mut out, "n-gpu-layers", e.n_gpu_layers);
    push_opt_bool(&mut out, "no-warmup", e.no_warmup);
    push_opt_bool(&mut out, "cpu-moe", e.cpu_moe);
    push_opt_u32(&mut out, "moe-cache-mib", e.moe_cache_mib);
    if let Some(dev) = &e.moe_cache_dev_mib {
        let _ = writeln!(out, "moe-cache-dev-mib = {}", format_u32_csv(dev));
    }
    push_opt_str(&mut out, "moe-cache-seed", e.moe_cache_seed.as_deref());
    push_opt_f64(&mut out, "moe-cache-cpu-share", e.moe_cache_cpu_share);
    push_opt_str(&mut out, "override-tensor", e.override_tensor.as_deref());
    let _ = writeln!(out, "split-mode = {}", e.split_mode);
    if let Some(ts) = &e.tensor_split {
        let _ = writeln!(out, "tensor-split = {}", format_u32_csv(ts));
    }
    push_opt_str(&mut out, "flash-attn", e.flash_attn.as_deref());
    let _ = writeln!(out, "cache-type-k = {}", e.cache_type_k);
    let _ = writeln!(out, "cache-type-v = {}", e.cache_type_v);
    push_opt_str(
        &mut out,
        "cache-type-k-draft",
        e.cache_type_k_draft.as_deref(),
    );
    push_opt_str(
        &mut out,
        "cache-type-v-draft",
        e.cache_type_v_draft.as_deref(),
    );
    push_opt_str(&mut out, "spec-type", e.spec_type.as_deref());
    push_opt_u32(&mut out, "spec-draft-n-max", e.spec_draft_n_max);
    push_opt_str(&mut out, "model-draft", e.model_draft.as_deref());
    push_opt_f64(&mut out, "spec-draft-p-min", e.spec_draft_p_min);
    push_opt_str(
        &mut out,
        "spec-draft-device",
        e.spec_draft_device.as_deref(),
    );
    push_opt_str(
        &mut out,
        "spec-draft-sampling",
        e.spec_draft_sampling.as_deref(),
    );
    push_opt_u32(&mut out, "mtp-draft-vocab", e.mtp_draft_vocab);
    push_opt_u32(&mut out, "batch-size", e.batch_size);
    let _ = writeln!(out, "ubatch-size = {}", e.ubatch_size);
    push_opt_u32(&mut out, "threads", e.threads);
    push_opt_u32(&mut out, "threads-batch", e.threads_batch);
    push_opt_u32(&mut out, "cache-ram", e.cache_ram);
    push_opt_f64(&mut out, "temp", e.temp);
    push_opt_f64(&mut out, "top-p", e.top_p);
    push_opt_u32(&mut out, "top-k", e.top_k);
    push_opt_f64(&mut out, "min-p", e.min_p);
    push_opt_f64(&mut out, "presence-penalty", e.presence_penalty);
    push_opt_f64(&mut out, "repeat-penalty", e.repeat_penalty);

    for (k, v) in &e.env {
        let _ = writeln!(out, "env.{k} = {v}");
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

/// Validate a `models.ini` document for duplicate sections, duplicate keys within a section,
/// keys outside sections, empty values, or CR bytes.
pub fn validate_models_ini(text: &str) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    let mut seen_sections = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut current_section: Option<String> = None;

    for (idx, raw_line) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        if raw_line.contains('\r') {
            errs.push(format!("line {line_no}: contains CR byte"));
        }
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            if let Some(name) = rest.strip_suffix(']') {
                let sec = name.trim();
                if sec.is_empty() {
                    errs.push(format!("line {line_no}: empty section header"));
                    continue;
                }
                if !seen_sections.insert(sec.to_owned()) {
                    errs.push(format!("line {line_no}: duplicate section '[{sec}]'"));
                }
                current_section = Some(sec.to_owned());
                seen_keys.clear();
            } else {
                errs.push(format!("line {line_no}: malformed section header"));
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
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
pub fn update_models_ini(
    existing: &str,
    section_name: &str,
    new_section: &str,
) -> Result<String, Vec<String>> {
    validate_models_ini(existing)?;

    let target_header = format!("[{section_name}]");
    let new_block = new_section.trim_end_matches('\n');
    let mut lines: Vec<&str> = existing.split('\n').collect();
    // Drop a trailing empty element produced by final '\n' so we rebuild cleanly.
    if lines.last() == Some(&"") {
        lines.pop();
    }

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len() + 40);
    let mut in_target = false;
    let mut replaced = false;

    for line in &lines {
        let trimmed = line.trim();
        let is_header = trimmed.starts_with('[') && trimmed.ends_with(']');
        if is_header {
            if in_target {
                in_target = false;
                out_lines.push(String::new());
            }
            if trimmed == target_header {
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

/// Surgically update `model.context_length` and `compression.model_thresholds.<key>`
/// in a Hermes `config.yaml` while preserving comments and unrelated keys.
pub fn update_hermes_yaml(existing: &str, values: &HermesValues) -> String {
    let mut lines: Vec<String> = existing.split('\n').map(str::to_owned).collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    // 1. Update or insert `model.context_length`.
    let model_start = lines.iter().position(|l| l.trim_end() == "model:");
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
            if trimmed.starts_with("context_length:") {
                ctx_idx = Some(i);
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
        "    {}: {:.2}",
        values.threshold_key, values.compression_threshold
    );
    let comp_start = lines.iter().position(|l| l.trim_end() == "compression:");
    if let Some(cs) = comp_start {
        let mut ce = lines.len();
        let mut mt_start = None;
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
            if trimmed == "model_thresholds:" {
                mt_start = Some(i);
            }
        }
        if let Some(mts) = mt_start {
            let mut mte = ce;
            let mut key_idx = None;
            let key_prefix = format!("{}:", values.threshold_key);
            for (i, line) in lines.iter().enumerate().take(ce).skip(mts + 1) {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                let indent = line.bytes().take_while(|b| *b == b' ').count();
                if indent < 4 {
                    mte = i;
                    break;
                }
                if trimmed.starts_with(&key_prefix) {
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

/// Write `content` to `target` atomically after creating `<target>.bak-<unix>`,
/// then re-read and validate with `validator`. Never restarts any service.
pub fn apply_with_backup<F>(target: &Path, content: &str, validator: F) -> Result<PathBuf, String>
where
    F: Fn(&str) -> Result<(), String>,
{
    validator(content)?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid target path '{}'", target.display()))?;
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let backup = parent.join(format!("{file_name}.bak-{ts}"));
    fs::copy(target, &backup).map_err(|e| {
        format!(
            "backup failed ({} -> {}): {e}",
            target.display(),
            backup.display()
        )
    })?;

    let tmp = parent.join(format!(".{file_name}.tmp-{}-{ts}", std::process::id()));
    {
        let mut f = File::create(&tmp)
            .map_err(|e| format!("temp file create failed ({}): {e}", tmp.display()))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("temp file write failed ({}): {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("temp file sync failed ({}): {e}", tmp.display()))?;
    }
    fs::rename(&tmp, target).map_err(|e| {
        format!(
            "atomic rename failed ({} -> {}): {e}",
            tmp.display(),
            target.display()
        )
    })?;

    let reread = fs::read_to_string(target)
        .map_err(|e| format!("post-write reread failed ({}): {e}", target.display()))?;
    validator(&reread)?;
    Ok(backup)
}
