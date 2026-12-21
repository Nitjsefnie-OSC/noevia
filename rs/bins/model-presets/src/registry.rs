//! Registry schema, TOML loading, strict validation, and model matching.

use crate::gguf_header::GgufProfile;
use crate::vram::{
    is_valid_peak_vram_mib, MAX_PHYSICAL_VRAM_CEILING_MIB, MIN_PEAK_VRAM_MIB, MIN_VRAM_HEADROOM_MIB,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Minimum allowed automatic KV cache quantization level (no sub-Q5 defaults).
const ALLOWED_KV_TYPES: &[&str] = &["f32", "f16", "bf16", "q8_0", "q5_1", "q5_0"];

/// Strict `split-mode` enum accepted in the registry, renderer, and VRAM estimator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitMode {
    None,
    Layer,
    Tensor,
}

impl SplitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Layer => "layer",
            Self::Tensor => "tensor",
        }
    }
}

/// Strictly parse `split_mode` (no fallback on unknown values, no whitespace/punctuation).
pub fn parse_split_mode(s: &str) -> Option<SplitMode> {
    if has_control_or_bom(s) {
        return None;
    }
    match s {
        "none" => Some(SplitMode::None),
        "layer" => Some(SplitMode::Layer),
        "tensor" => Some(SplitMode::Tensor),
        _ => None,
    }
}

/// Environment keys reserved for tiered hot-VRAM / cold-RAM KV paging.
/// These may only appear via `[models.engine.tiered_kv]` on validated architectures.
pub const TIERED_KV_ENV_KEYS: &[&str] = &[
    "LLAMA_KV_TIERED_HOT_CELLS",
    "LLAMA_KV_TIERED_PAGE_CELLS",
    "LLAMA_KV_TIERED_PROMOTE_HITS",
    "LLAMA_IDX_KV_HOST",
    "LLAMA_INDEXER_CHUNK_Q",
    "GGML_SYCL_PAGED_SPARSE_FA",
    "GGML_SYCL_INDEXER_Q8_F32",
];

/// Reserved environment key prefixes for tiered KV paging (matched case-insensitively after trim).
pub const TIERED_KV_ENV_PREFIXES: &[&str] = &["LLAMA_KV_TIERED_"];

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub schema_version: u32,
    pub defaults: Defaults,
    pub capabilities: Capabilities,
    pub models: Vec<ModelPreset>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    pub vram_floor_mib: f64,
    pub physical_vram_ceiling_mib: Vec<f64>,
    pub conservative_note: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub tiered_kv_validated_arches: Vec<String>,
    pub tiered_kv_required_head_count_kv: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetStatus {
    Active,
    Superseded,
    PendingQualification,
    Retired,
}

impl PresetStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Superseded => "superseded",
            Self::PendingQualification => "pending_qualification",
            Self::Retired => "retired",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPreset {
    pub id: String,
    pub status: PresetStatus,
    pub superseded_by: Option<String>,
    pub aliases: Vec<String>,
    #[serde(rename = "match")]
    pub match_spec: MatchSpec,
    pub engine: EngineConfig,
    pub hermes: HermesConfig,
    pub measured_vram: Option<MeasuredVram>,
    pub provenance: Provenance,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MatchSpec {
    pub arch: String,
    pub block_count: u32,
    pub context_length: u64,
    pub embedding_length: Option<u32>,
    pub head_count: Option<u32>,
    pub head_count_kv: Vec<u32>,
    pub key_length: Option<u32>,
    pub value_length: Option<u32>,
    pub full_attention_interval: Option<u32>,
    pub expert_count: Option<u32>,
    pub expert_used_count: Option<u32>,
    pub nextn_predict_layers: Option<u32>,
    pub has_indexer: Option<bool>,
    pub indexer_key_length: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TieredKvConfig {
    pub hot_cells: Vec<u64>,
    pub indexer_chunk_q: Option<u32>,
    pub paged_sparse_fa: Option<bool>,
    pub indexer_q8_f32: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    pub model: String,
    pub mmproj: Option<String>,
    pub no_mmproj_offload: Option<bool>,
    pub jinja: Option<bool>,
    pub reasoning: Option<String>,
    pub reasoning_format: Option<String>,
    pub fit: Option<String>,
    pub load_mode: Option<String>,
    pub n_gpu_layers: Option<u32>,
    pub split_mode: String,
    pub tensor_split: Option<Vec<u32>>,
    pub flash_attn: Option<String>,
    pub cache_type_k: String,
    pub cache_type_v: String,
    pub cache_type_k_draft: Option<String>,
    pub cache_type_v_draft: Option<String>,
    pub ctx_size: u64,
    pub batch_size: Option<u32>,
    pub ubatch_size: u32,
    pub parallel: u32,
    pub kv_unified: bool,
    pub cache_ram: Option<u32>,
    pub log_verbosity: Option<u32>,
    pub no_warmup: Option<bool>,
    pub cpu_moe: Option<bool>,
    pub moe_cache_mib: Option<u32>,
    pub moe_cache_dev_mib: Option<Vec<u32>>,
    pub moe_cache_seed: Option<String>,
    pub moe_cache_cpu_share: Option<f64>,
    pub threads: Option<u32>,
    pub threads_batch: Option<u32>,
    pub override_tensor: Option<String>,
    pub spec_type: Option<String>,
    pub spec_draft_n_max: Option<u32>,
    pub spec_draft_p_min: Option<f64>,
    pub spec_draft_device: Option<String>,
    pub spec_draft_sampling: Option<String>,
    pub mtp_draft_vocab: Option<u32>,
    pub model_draft: Option<String>,
    pub temp: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub min_p: Option<f64>,
    pub presence_penalty: Option<f64>,
    pub repeat_penalty: Option<f64>,
    pub slot_pin: Option<u32>,
    pub tiered_kv: Option<TieredKvConfig>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HermesConfig {
    pub context_length: u64,
    pub threshold_key: String,
    pub compression_threshold: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasuredVram {
    pub startup_free_mib: Vec<f64>,
    pub peak_vram_mib: Vec<f64>,
    pub ubatch_size: u32,
    pub startup_free_drm_mib: Option<Vec<f64>>,
    pub saturated_free_drm_mib: Option<Vec<f64>>,
    pub preflight_sat_free_mib: Option<Vec<f64>>,
    pub saturated_prompt_tokens: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub validated_image: String,
    pub evidence_ref: String,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    Io(String),
    Parse(String),
    Validation(Vec<String>),
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "registry I/O error: {msg}"),
            Self::Parse(msg) => write!(f, "registry TOML parse error: {msg}"),
            Self::Validation(errs) => write!(f, "registry validation failed: {}", errs.join("; ")),
        }
    }
}

/// Return true if `c` is an ASCII/Unicode control, line/paragraph separator,
/// bidi override/isolate, zero-width, BOM, or invisible Unicode format character.
pub fn is_forbidden_format_or_control(c: char) -> bool {
    c.is_control()
        || c == '\0'
        || ('\u{007f}'..='\u{009f}').contains(&c)
        || matches!(
            c,
            '\u{00a0}'                 // NBSP
                | '\u{00ad}'           // soft hyphen
                | '\u{034f}'           // combining grapheme joiner
                | '\u{0600}'..='\u{0605}' // Arabic number format signs (Cf)
                | '\u{061c}'           // Arabic letter mark (bidi, Cf)
                | '\u{06dd}'           // Arabic end of ayah (Cf)
                | '\u{070f}'           // Syriac abbreviation mark (Cf)
                | '\u{0890}'..='\u{0891}' // Arabic pound/piastre signs (Cf)
                | '\u{08e2}'           // Arabic disputed end of ayah (Cf)
                | '\u{115f}'..='\u{1160}' // Hangul choseong/jungseong fillers
                | '\u{17b4}'..='\u{17b5}' // Khmer vowel inherent aq/aa (Cf)
                | '\u{180e}'           // Mongolian vowel separator (Cf)
                | '\u{200b}'..='\u{200f}' // zero-width + LRM/RLM (Cf)
                | '\u{2028}'..='\u{202e}' // Zl, Zp, bidi embeddings/overrides
                | '\u{2060}'..='\u{206f}' // word joiner, invisible ops, bidi isolates, deprecated format (Cf)
                | '\u{3164}'           // Hangul filler
                | '\u{e000}'..='\u{f8ff}' // Private Use Area (BMP)
                | '\u{fe00}'..='\u{fe0f}' // variation selectors
                | '\u{feff}'           // BOM / ZWNBSP (Cf)
                | '\u{ffa0}'           // halfwidth Hangul filler
                | '\u{fff9}'..='\u{fffb}' // interlinear annotation controls (Cf)
                | '\u{110bd}'          // Kaithi number sign (Cf)
                | '\u{110cd}'          // Kaithi number sign above (Cf)
                | '\u{13430}'..='\u{1343f}' // Egyptian hieroglyph format controls (Cf)
                | '\u{1bca0}'..='\u{1bca3}' // shorthand format controls (Cf)
                | '\u{1d173}'..='\u{1d17a}' // musical format controls (Cf)
                | '\u{e0000}'..='\u{e007f}' // Unicode tag characters (Cf)
                | '\u{e0100}'..='\u{e01ef}' // variation selectors supplement
                | '\u{f0000}'..='\u{ffffd}' // Supplementary PUA-A
                | '\u{100000}'..='\u{10fffd}' // Supplementary PUA-B
        )
}

pub fn has_control_or_bom(s: &str) -> bool {
    s.chars().any(is_forbidden_format_or_control)
}

/// Same as `has_control_or_bom`, except horizontal tab (`\t`) is permitted (for `models.ini`
/// files where `deploy/tools/check-models-ini.py` allows tabs as whitespace/in comments).
pub fn has_ini_control_or_bom(s: &str) -> bool {
    s.chars()
        .any(|c| c != '\t' && is_forbidden_format_or_control(c))
}

/// Escape control and Unicode format characters so diagnostic messages never emit raw controls.
pub fn escape_control_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_forbidden_format_or_control(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// Strict ASCII token check for enum-like INI options (`fit`, `load-mode`, `flash-attn`, etc.).
pub fn is_safe_ini_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 120
        && !has_control_or_bom(s)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Strict check for INI path/expression values (`model`, `mmproj`, `override-tensor`, etc.):
/// no control/format chars, no leading/trailing whitespace, no inline `#`/`;` comment markers.
pub fn is_safe_ini_value_field(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !has_control_or_bom(s) && !s.contains('#') && !s.contains(';')
}

/// Strict INI section identifier matching `check-models-ini.py` (`^[A-Za-z0-9_./:*-]{1,200}$`).
pub fn is_valid_section_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b':' | b'*' | b'-')
        })
}

/// Strict environment variable key charset (`^[A-Za-z_][A-Za-z0-9_]{0,119}$`).
pub fn is_valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if key.len() > 120 || !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Strict Hermes YAML `threshold_key` charset (`^[A-Za-z0-9_.-]{1,120}$`).
pub fn is_valid_threshold_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 120
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Case-insensitive check (after trim) against reserved tiered-KV environment keys and prefixes.
pub fn is_tiered_kv_env_key(key: &str) -> bool {
    let trimmed = key.trim();
    TIERED_KV_ENV_KEYS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(trimmed))
        || TIERED_KV_ENV_PREFIXES.iter().any(|prefix| {
            trimmed.len() >= prefix.len()
                && trimmed
                    .get(..prefix.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        })
}

pub fn load_registry(path: &Path) -> Result<Registry, RegistryError> {
    let text = std::fs::read_to_string(path).map_err(|e| RegistryError::Io(e.to_string()))?;
    parse_and_validate_registry(&text)
}

pub fn parse_and_validate_registry(toml_text: &str) -> Result<Registry, RegistryError> {
    let reg: Registry =
        toml::from_str(toml_text).map_err(|e| RegistryError::Parse(e.to_string()))?;
    validate_registry(&reg)?;
    Ok(reg)
}

pub fn is_tiered_kv_allowed(caps: &Capabilities, arch: &str, head_count_kv: &[u32]) -> bool {
    let arch_ok = caps
        .tiered_kv_validated_arches
        .iter()
        .any(|a| a.eq_ignore_ascii_case(arch));
    if !arch_ok {
        return false;
    }
    let mut saw_positive = false;
    for &hk in head_count_kv {
        if hk == 0 {
            continue;
        }
        saw_positive = true;
        if hk != caps.tiered_kv_required_head_count_kv {
            return false;
        }
    }
    saw_positive
}

fn check_kv_type(errs: &mut Vec<String>, id: &str, field: &str, value: &str) {
    let norm = value.trim().to_ascii_lowercase();
    if !ALLOWED_KV_TYPES.contains(&norm.as_str()) {
        errs.push(format!(
            "model '{id}': {field}='{value}' is not allowed (KV floor requires Q5 or higher: {ALLOWED_KV_TYPES:?})"
        ));
    }
}

fn check_no_ctrl(errs: &mut Vec<String>, ctx: &str, field: &str, value: &str) {
    if has_control_or_bom(value) {
        errs.push(format!(
            "{ctx}: {field} contains forbidden control, line-separator, bidi, or format character"
        ));
    }
}

fn check_safe_value_field(errs: &mut Vec<String>, ctx: &str, field: &str, value: &str) {
    if !is_safe_ini_value_field(value) {
        errs.push(format!(
            "{ctx}: {field} contains forbidden control/format/comment character or edge whitespace"
        ));
    }
}

fn check_opt_safe_value_field(errs: &mut Vec<String>, ctx: &str, field: &str, value: Option<&str>) {
    if let Some(v) = value {
        if v.trim().is_empty() {
            errs.push(format!("{ctx}: {field} must not be empty when set"));
        } else {
            check_safe_value_field(errs, ctx, field, v);
        }
    }
}

fn check_opt_safe_token(errs: &mut Vec<String>, ctx: &str, field: &str, value: Option<&str>) {
    if let Some(v) = value {
        if !is_safe_ini_token(v) {
            errs.push(format!(
                "{ctx}: {field}='{}' is not a valid token (allowed: [A-Za-z0-9_-]{{1,120}})",
                escape_control_chars(v)
            ));
        }
    }
}

fn check_opt_f64_range(
    errs: &mut Vec<String>,
    ctx: &str,
    field: &str,
    value: Option<f64>,
    min_val: f64,
    min_inclusive: bool,
    max_val: Option<f64>,
) {
    if let Some(v) = value {
        let below_min = if min_inclusive {
            v < min_val
        } else {
            v <= min_val
        };
        let above_max = max_val.is_some_and(|mx| v > mx);
        if !v.is_finite() || below_min || above_max {
            let max_desc = max_val.map_or_else(|| "inf".into(), |m| m.to_string());
            errs.push(format!(
                "{ctx}: {field} ({v}) must be finite and in {}{min_val}, {max_desc}{}",
                if min_inclusive { "[" } else { "(" },
                if max_val.is_some() { "]" } else { ")" }
            ));
        }
    }
}

pub fn validate_registry(reg: &Registry) -> Result<(), RegistryError> {
    let mut errs = Vec::new();
    if reg.schema_version != 1 {
        errs.push(format!(
            "unsupported schema_version {} (expected 1)",
            reg.schema_version
        ));
    }
    if !reg.defaults.vram_floor_mib.is_finite()
        || reg.defaults.vram_floor_mib < MIN_VRAM_HEADROOM_MIB
        || reg.defaults.vram_floor_mib > MAX_PHYSICAL_VRAM_CEILING_MIB
    {
        errs.push(format!(
            "defaults.vram_floor_mib must be finite and in [{MIN_VRAM_HEADROOM_MIB}, {MAX_PHYSICAL_VRAM_CEILING_MIB}] (got {})",
            reg.defaults.vram_floor_mib
        ));
    }
    if reg.defaults.physical_vram_ceiling_mib.is_empty()
        || reg
            .defaults
            .physical_vram_ceiling_mib
            .iter()
            .any(|v| !v.is_finite() || *v <= 0.0 || *v > MAX_PHYSICAL_VRAM_CEILING_MIB)
    {
        errs.push(format!(
            "defaults.physical_vram_ceiling_mib must contain finite values in (0, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
        ));
    }
    if reg.defaults.conservative_note.trim().is_empty() {
        errs.push("defaults.conservative_note must be non-empty".into());
    } else {
        check_no_ctrl(
            &mut errs,
            "defaults",
            "conservative_note",
            &reg.defaults.conservative_note,
        );
    }
    if reg.capabilities.tiered_kv_required_head_count_kv == 0 {
        errs.push("capabilities.tiered_kv_required_head_count_kv must be >= 1".into());
    }
    for arch in &reg.capabilities.tiered_kv_validated_arches {
        if arch.trim().is_empty() {
            errs.push("capabilities.tiered_kv_validated_arches contains empty entry".into());
        }
        check_no_ctrl(
            &mut errs,
            "capabilities",
            "tiered_kv_validated_arches",
            arch,
        );
    }
    if reg.models.is_empty() {
        errs.push("registry must contain at least one [[models]] entry".into());
    }

    let mut seen_ids = BTreeSet::new();
    let mut seen_aliases: BTreeMap<String, String> = BTreeMap::new();

    for m in &reg.models {
        if m.id.trim().is_empty() {
            errs.push("model entry has empty id".into());
            continue;
        }
        let ctx = format!("model '{}'", m.id);
        check_no_ctrl(&mut errs, &ctx, "id", &m.id);
        if !is_valid_section_id(&m.id) {
            errs.push(format!(
                "{ctx}: id contains invalid characters (allowed: [A-Za-z0-9_./:*-]{{1,200}})"
            ));
        }
        let id_lc = m.id.to_ascii_lowercase();
        if !seen_ids.insert(id_lc.clone()) {
            errs.push(format!("duplicate model id '{}'", m.id));
        }
        if m.aliases.is_empty() {
            errs.push(format!("{ctx}: aliases must not be empty"));
        }
        for alias in &m.aliases {
            if alias.trim().is_empty() {
                errs.push(format!("{ctx}: alias must not be empty"));
                continue;
            }
            check_no_ctrl(&mut errs, &ctx, "alias", alias);
            let alias_lc = alias.to_ascii_lowercase();
            // Enforce alias uniqueness across ALL statuses (active, pending_qualification, retired).
            if let Some(prev_id) = seen_aliases.insert(alias_lc, m.id.clone()) {
                errs.push(format!(
                    "{ctx}: duplicate alias '{alias}' (already claimed by '{prev_id}')"
                ));
            }
        }
        if m.match_spec.arch.trim().is_empty() {
            errs.push(format!("{ctx}: match.arch must not be empty"));
        } else {
            check_no_ctrl(&mut errs, &ctx, "match.arch", &m.match_spec.arch);
        }
        if m.match_spec.block_count == 0 {
            errs.push(format!("{ctx}: match.block_count must be > 0"));
        }
        if m.match_spec.context_length == 0 {
            errs.push(format!("{ctx}: match.context_length must be > 0"));
        }
        if m.match_spec.head_count_kv.is_empty() {
            errs.push(format!("{ctx}: match.head_count_kv must not be empty"));
        }
        if m.engine.model.trim().is_empty() {
            errs.push(format!("{ctx}: engine.model must not be empty"));
        } else {
            check_safe_value_field(&mut errs, &ctx, "engine.model", &m.engine.model);
        }
        check_opt_safe_value_field(&mut errs, &ctx, "engine.mmproj", m.engine.mmproj.as_deref());
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.reasoning",
            m.engine.reasoning.as_deref(),
        );
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.reasoning_format",
            m.engine.reasoning_format.as_deref(),
        );
        check_opt_safe_token(&mut errs, &ctx, "engine.fit", m.engine.fit.as_deref());
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.load_mode",
            m.engine.load_mode.as_deref(),
        );
        check_no_ctrl(&mut errs, &ctx, "engine.split_mode", &m.engine.split_mode);
        if parse_split_mode(&m.engine.split_mode).is_none() {
            errs.push(format!(
                "{ctx}: engine.split_mode='{}' is invalid (expected one of: none, layer, tensor)",
                escape_control_chars(&m.engine.split_mode)
            ));
        }
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.flash_attn",
            m.engine.flash_attn.as_deref(),
        );
        check_no_ctrl(
            &mut errs,
            &ctx,
            "engine.cache_type_k",
            &m.engine.cache_type_k,
        );
        check_no_ctrl(
            &mut errs,
            &ctx,
            "engine.cache_type_v",
            &m.engine.cache_type_v,
        );
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.cache_type_k_draft",
            m.engine.cache_type_k_draft.as_deref(),
        );
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.cache_type_v_draft",
            m.engine.cache_type_v_draft.as_deref(),
        );
        check_opt_safe_value_field(
            &mut errs,
            &ctx,
            "engine.moe_cache_seed",
            m.engine.moe_cache_seed.as_deref(),
        );
        check_opt_safe_value_field(
            &mut errs,
            &ctx,
            "engine.override_tensor",
            m.engine.override_tensor.as_deref(),
        );
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.spec_type",
            m.engine.spec_type.as_deref(),
        );
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.spec_draft_device",
            m.engine.spec_draft_device.as_deref(),
        );
        check_opt_safe_token(
            &mut errs,
            &ctx,
            "engine.spec_draft_sampling",
            m.engine.spec_draft_sampling.as_deref(),
        );
        check_opt_safe_value_field(
            &mut errs,
            &ctx,
            "engine.model_draft",
            m.engine.model_draft.as_deref(),
        );

        check_opt_f64_range(
            &mut errs,
            &ctx,
            "engine.moe_cache_cpu_share",
            m.engine.moe_cache_cpu_share,
            0.0,
            true,
            Some(1.0),
        );
        check_opt_f64_range(
            &mut errs,
            &ctx,
            "engine.spec_draft_p_min",
            m.engine.spec_draft_p_min,
            0.0,
            true,
            Some(1.0),
        );
        check_opt_f64_range(
            &mut errs,
            &ctx,
            "engine.temp",
            m.engine.temp,
            0.0,
            true,
            None,
        );
        check_opt_f64_range(
            &mut errs,
            &ctx,
            "engine.top_p",
            m.engine.top_p,
            0.0,
            false,
            Some(1.0),
        );
        check_opt_f64_range(
            &mut errs,
            &ctx,
            "engine.min_p",
            m.engine.min_p,
            0.0,
            true,
            Some(1.0),
        );
        check_opt_f64_range(
            &mut errs,
            &ctx,
            "engine.presence_penalty",
            m.engine.presence_penalty,
            0.0,
            true,
            None,
        );
        check_opt_f64_range(
            &mut errs,
            &ctx,
            "engine.repeat_penalty",
            m.engine.repeat_penalty,
            0.0,
            false,
            None,
        );

        if m.engine.ctx_size == 0 || m.engine.ctx_size > m.match_spec.context_length {
            errs.push(format!(
                "{ctx}: engine.ctx_size ({}) must be in 1..={} (no silent YaRN)",
                m.engine.ctx_size, m.match_spec.context_length
            ));
        }
        if m.engine.ubatch_size == 0 {
            errs.push(format!("{ctx}: engine.ubatch_size must be > 0"));
        }
        if m.engine.parallel == 0 {
            errs.push(format!("{ctx}: engine.parallel must be >= 1"));
        }
        if let Some(pin) = m.engine.slot_pin {
            if m.engine.parallel == 1 {
                errs.push(format!(
                    "{ctx}: engine.slot_pin ({pin}) is forbidden when parallel == 1"
                ));
            } else if pin >= m.engine.parallel {
                errs.push(format!(
                    "{ctx}: engine.slot_pin ({pin}) must be < parallel ({})",
                    m.engine.parallel
                ));
            }
        }
        if let Some(ts) = &m.engine.tensor_split {
            if ts.is_empty() || ts.contains(&0) {
                errs.push(format!(
                    "{ctx}: engine.tensor_split entries must be positive"
                ));
            }
        }
        check_kv_type(
            &mut errs,
            &m.id,
            "engine.cache_type_k",
            &m.engine.cache_type_k,
        );
        check_kv_type(
            &mut errs,
            &m.id,
            "engine.cache_type_v",
            &m.engine.cache_type_v,
        );
        if let Some(k) = &m.engine.cache_type_k_draft {
            check_kv_type(&mut errs, &m.id, "engine.cache_type_k_draft", k);
        }
        if let Some(v) = &m.engine.cache_type_v_draft {
            check_kv_type(&mut errs, &m.id, "engine.cache_type_v_draft", v);
        }
        let mut seen_env_keys = BTreeSet::new();
        for (key, val) in &m.engine.env {
            if has_control_or_bom(key) || !is_valid_env_key(key) {
                errs.push(format!(
                    "{ctx}: invalid env key '{}' (allowed: [A-Za-z_][A-Za-z0-9_]{{0,119}})",
                    escape_control_chars(key)
                ));
            }
            let key_lc = key.trim().to_ascii_lowercase();
            if !seen_env_keys.insert(key_lc) {
                errs.push(format!(
                    "{ctx}: duplicate env key '{}' differing only by case",
                    escape_control_chars(key)
                ));
            }
            if val.is_empty() || has_control_or_bom(val) {
                errs.push(format!(
                    "{ctx}: env value for '{}' must be non-empty and free of control, line-separator, bidi, or format characters",
                    escape_control_chars(key)
                ));
            }
            if is_tiered_kv_env_key(key) {
                errs.push(format!(
                    "{ctx}: tiered KV env key '{}' must be declared in [models.engine.tiered_kv], not raw env",
                    escape_control_chars(key)
                ));
            }
        }
        if let Some(tkv) = &m.engine.tiered_kv {
            if tkv.hot_cells.is_empty() || tkv.hot_cells.contains(&0) {
                errs.push(format!(
                    "{ctx}: engine.tiered_kv.hot_cells must contain positive integers"
                ));
            }
            if tkv.indexer_chunk_q == Some(0) {
                errs.push(format!(
                    "{ctx}: engine.tiered_kv.indexer_chunk_q must be >= 1 when set"
                ));
            }
            if !is_tiered_kv_allowed(
                &reg.capabilities,
                &m.match_spec.arch,
                &m.match_spec.head_count_kv,
            ) {
                errs.push(format!(
                    "{ctx}: tiered_kv refused for arch '{}' with head_count_kv={:?} (only {:?} with head_count_kv=={} validated)",
                    m.match_spec.arch,
                    m.match_spec.head_count_kv,
                    reg.capabilities.tiered_kv_validated_arches,
                    reg.capabilities.tiered_kv_required_head_count_kv
                ));
            }
        }
        if m.hermes.context_length != m.engine.ctx_size {
            errs.push(format!(
                "{ctx}: hermes.context_length ({}) must match engine.ctx_size ({})",
                m.hermes.context_length, m.engine.ctx_size
            ));
        }
        if !is_valid_threshold_key(&m.hermes.threshold_key)
            || has_control_or_bom(&m.hermes.threshold_key)
        {
            errs.push(format!(
                "{ctx}: hermes.threshold_key '{}' is invalid (allowed: [A-Za-z0-9_.-]{{1,120}})",
                m.hermes.threshold_key
            ));
        }
        if !m.hermes.compression_threshold.is_finite()
            || m.hermes.compression_threshold <= 0.0
            || m.hermes.compression_threshold >= 1.0
        {
            errs.push(format!(
                "{ctx}: hermes.compression_threshold ({}) must be in (0.0, 1.0)",
                m.hermes.compression_threshold
            ));
        }
        if m.provenance.validated_image.trim().is_empty() {
            errs.push(format!(
                "{ctx}: provenance.validated_image must not be empty"
            ));
        } else {
            check_no_ctrl(
                &mut errs,
                &ctx,
                "provenance.validated_image",
                &m.provenance.validated_image,
            );
        }
        if m.provenance.evidence_ref.trim().is_empty() {
            errs.push(format!("{ctx}: provenance.evidence_ref must not be empty"));
        } else {
            check_no_ctrl(
                &mut errs,
                &ctx,
                "provenance.evidence_ref",
                &m.provenance.evidence_ref,
            );
        }
        check_no_ctrl(&mut errs, &ctx, "provenance.notes", &m.provenance.notes);

        if let Some(sup_by) = &m.superseded_by {
            if m.status != PresetStatus::Superseded {
                errs.push(format!(
                    "{ctx}: superseded_by is only allowed when status = \"superseded\""
                ));
            }
            check_no_ctrl(&mut errs, &ctx, "superseded_by", sup_by);
            if !is_valid_section_id(sup_by) {
                errs.push(format!(
                    "{ctx}: superseded_by '{}' contains invalid characters",
                    escape_control_chars(sup_by)
                ));
            } else if !reg.models.iter().any(|other| {
                other.id.eq_ignore_ascii_case(sup_by) && other.status == PresetStatus::Active
            }) {
                errs.push(format!(
                    "{ctx}: superseded_by '{sup_by}' does not reference an active preset"
                ));
            }
        }

        if let Some(mv) = &m.measured_vram {
            if mv.startup_free_mib.is_empty()
                || mv.peak_vram_mib.is_empty()
                || mv.startup_free_mib.len() != mv.peak_vram_mib.len()
            {
                errs.push(format!(
                    "{ctx}: measured_vram startup_free_mib and peak_vram_mib must be non-empty and equal length"
                ));
            }
            let expected_gpus = reg.defaults.physical_vram_ceiling_mib.len();
            if mv.startup_free_mib.len() != expected_gpus {
                errs.push(format!(
                    "{ctx}: measured_vram.startup_free_mib length ({}) must match defaults.physical_vram_ceiling_mib length ({expected_gpus})",
                    mv.startup_free_mib.len()
                ));
            }
            if mv
                .startup_free_mib
                .iter()
                .any(|v| !v.is_finite() || *v <= 0.0 || *v > MAX_PHYSICAL_VRAM_CEILING_MIB)
            {
                errs.push(format!(
                    "{ctx}: measured_vram.startup_free_mib entries must be finite and in (0, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
                ));
            }
            if mv.peak_vram_mib.iter().any(|v| !is_valid_peak_vram_mib(*v)) {
                errs.push(format!(
                    "{ctx}: measured_vram.peak_vram_mib entries must be normal finite values in [{MIN_PEAK_VRAM_MIB}, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
                ));
            }
            if mv.ubatch_size == 0 {
                errs.push(format!("{ctx}: measured_vram.ubatch_size must be > 0"));
            }
            for (field, opt_vec) in [
                (
                    "measured_vram.startup_free_drm_mib",
                    &mv.startup_free_drm_mib,
                ),
                (
                    "measured_vram.saturated_free_drm_mib",
                    &mv.saturated_free_drm_mib,
                ),
                (
                    "measured_vram.preflight_sat_free_mib",
                    &mv.preflight_sat_free_mib,
                ),
            ] {
                if let Some(vec) = opt_vec {
                    if vec.len() != expected_gpus {
                        errs.push(format!(
                            "{ctx}: {field} length ({}) must match defaults.physical_vram_ceiling_mib length ({expected_gpus})",
                            vec.len()
                        ));
                    }
                    if vec
                        .iter()
                        .any(|v| !v.is_finite() || *v <= 0.0 || *v > MAX_PHYSICAL_VRAM_CEILING_MIB)
                    {
                        errs.push(format!(
                            "{ctx}: {field} entries must be finite and in (0, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
                        ));
                    }
                }
            }
            if mv.saturated_prompt_tokens == Some(0) {
                errs.push(format!(
                    "{ctx}: measured_vram.saturated_prompt_tokens must be > 0 when set"
                ));
            }
        }
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(RegistryError::Validation(errs))
    }
}

#[derive(Debug, Clone)]
pub enum MatchOutcome<'a> {
    Matched(&'a ModelPreset),
    Superseded {
        preset: &'a ModelPreset,
        reason: String,
    },
    UnknownModel {
        reason: String,
    },
    PendingQualification {
        preset: &'a ModelPreset,
        reason: String,
    },
    StructuralMismatch {
        preset_id: String,
        mismatches: Vec<String>,
    },
}

fn check_structural_match(spec: &MatchSpec, profile: &GgufProfile) -> Vec<String> {
    let mut diffs = Vec::new();
    if !spec.arch.eq_ignore_ascii_case(&profile.arch) {
        diffs.push(format!(
            "arch: expected '{}', got '{}'",
            spec.arch, profile.arch
        ));
    }
    if spec.block_count != profile.block_count {
        diffs.push(format!(
            "block_count: expected {}, got {}",
            spec.block_count, profile.block_count
        ));
    }
    if spec.context_length != profile.context_length {
        diffs.push(format!(
            "context_length: expected {}, got {}",
            spec.context_length, profile.context_length
        ));
    }
    if let Some(exp) = spec.embedding_length {
        if profile.embedding_length != Some(exp) {
            diffs.push(format!(
                "embedding_length: expected {exp}, got {:?}",
                profile.embedding_length
            ));
        }
    }
    if let Some(exp) = spec.head_count {
        if profile.head_count != Some(exp) {
            diffs.push(format!(
                "head_count: expected {exp}, got {:?}",
                profile.head_count
            ));
        }
    }
    if spec.head_count_kv != profile.head_count_kv {
        diffs.push(format!(
            "head_count_kv: expected {:?}, got {:?}",
            spec.head_count_kv, profile.head_count_kv
        ));
    }
    if let Some(exp) = spec.key_length {
        if profile.key_length != Some(exp) {
            diffs.push(format!(
                "key_length: expected {exp}, got {:?}",
                profile.key_length
            ));
        }
    }
    if let Some(exp) = spec.value_length {
        if profile.value_length != Some(exp) {
            diffs.push(format!(
                "value_length: expected {exp}, got {:?}",
                profile.value_length
            ));
        }
    }
    if let Some(exp) = spec.full_attention_interval {
        if profile.full_attention_interval != Some(exp) {
            diffs.push(format!(
                "full_attention_interval: expected {exp}, got {:?}",
                profile.full_attention_interval
            ));
        }
    }
    if let Some(exp) = spec.expert_count {
        if profile.expert_count != Some(exp) {
            diffs.push(format!(
                "expert_count: expected {exp}, got {:?}",
                profile.expert_count
            ));
        }
    }
    if let Some(exp) = spec.expert_used_count {
        if profile.expert_used_count != Some(exp) {
            diffs.push(format!(
                "expert_used_count: expected {exp}, got {:?}",
                profile.expert_used_count
            ));
        }
    }
    if let Some(exp) = spec.nextn_predict_layers {
        if profile.nextn_predict_layers != Some(exp) {
            diffs.push(format!(
                "nextn_predict_layers: expected {exp}, got {:?}",
                profile.nextn_predict_layers
            ));
        }
    }
    if let Some(exp) = spec.has_indexer {
        if profile.has_indexer != exp {
            diffs.push(format!(
                "has_indexer: expected {exp}, got {}",
                profile.has_indexer
            ));
        }
    }
    if let Some(exp) = spec.indexer_key_length {
        if profile.indexer_key_length != Some(exp) {
            diffs.push(format!(
                "indexer_key_length: expected {exp}, got {:?}",
                profile.indexer_key_length
            ));
        }
    }
    diffs
}

/// Match a GGUF header profile (plus optional explicit alias / filename stem) against the registry.
///
/// Order:
/// 1. If `name_hint` matches a preset's `id` or `aliases` (case-insensitive), verify its
///    structural GGUF metadata matches. Pending/retired presets are reported explicitly and
///    never returned as `Matched`.
/// 2. If no alias matches, refuse as `UnknownModel` ("unknown model, no preset") rather than
///    guessing from `general.architecture` alone.
pub fn match_preset<'a>(
    reg: &'a Registry,
    profile: &GgufProfile,
    name_hint: Option<&str>,
) -> MatchOutcome<'a> {
    match_preset_with_options(reg, profile, name_hint, false)
}

/// Same as `match_preset`, optionally allowing a `status = "superseded"` entry to be proposed
/// when the caller explicitly opts in (for rollback reference). `pending_qualification` and
/// `retired` entries remain unconditionally refused.
pub fn match_preset_with_options<'a>(
    reg: &'a Registry,
    profile: &GgufProfile,
    name_hint: Option<&str>,
    allow_superseded: bool,
) -> MatchOutcome<'a> {
    let hint = name_hint.map(str::trim).filter(|s| !s.is_empty());
    let Some(name) = hint else {
        return MatchOutcome::UnknownModel {
            reason: "unknown model, no preset (no model name or filename stem supplied)".into(),
        };
    };

    let candidate = reg.models.iter().find(|m| {
        m.id.eq_ignore_ascii_case(name) || m.aliases.iter().any(|a| a.eq_ignore_ascii_case(name))
    });

    let Some(preset) = candidate else {
        return MatchOutcome::UnknownModel {
            reason: format!(
                "unknown model, no preset for '{name}' (arch='{}', block_count={}, context_length={})",
                profile.arch, profile.block_count, profile.context_length
            ),
        };
    };

    let mismatches = check_structural_match(&preset.match_spec, profile);
    if !mismatches.is_empty() {
        return MatchOutcome::StructuralMismatch {
            preset_id: preset.id.clone(),
            mismatches,
        };
    }

    match preset.status {
        PresetStatus::Active => MatchOutcome::Matched(preset),
        PresetStatus::Superseded if allow_superseded => MatchOutcome::Matched(preset),
        PresetStatus::Superseded => {
            let by_note = preset
                .superseded_by
                .as_deref()
                .map(|s| format!(" by '{s}'"))
                .unwrap_or_default();
            MatchOutcome::Superseded {
                preset,
                reason: format!(
                    "preset '{}' is superseded{by_note} (retained for rollback reference only); pass --allow-superseded to propose it explicitly",
                    preset.id
                ),
            }
        }
        PresetStatus::PendingQualification => MatchOutcome::PendingQualification {
            preset,
            reason: format!(
                "preset '{}' is marked pending_qualification and cannot be applied yet",
                preset.id
            ),
        },
        PresetStatus::Retired => MatchOutcome::UnknownModel {
            reason: format!("preset '{}' is retired and will not be applied", preset.id),
        },
    }
}
