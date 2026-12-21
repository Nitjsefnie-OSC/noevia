//! Registry schema, TOML loading, strict validation, and model matching.

use crate::gguf_header::GgufProfile;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Minimum allowed automatic KV cache quantization level (no sub-Q5 defaults).
const ALLOWED_KV_TYPES: &[&str] = &["f32", "f16", "bf16", "q8_0", "q5_1", "q5_0"];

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
    PendingQualification,
    Retired,
}

impl PresetStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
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

pub fn validate_registry(reg: &Registry) -> Result<(), RegistryError> {
    let mut errs = Vec::new();
    if reg.schema_version != 1 {
        errs.push(format!(
            "unsupported schema_version {} (expected 1)",
            reg.schema_version
        ));
    }
    if !reg.defaults.vram_floor_mib.is_finite() || reg.defaults.vram_floor_mib < 1536.0 {
        errs.push(format!(
            "defaults.vram_floor_mib must be finite and >= 1536.0 (got {})",
            reg.defaults.vram_floor_mib
        ));
    }
    if reg.defaults.physical_vram_ceiling_mib.is_empty()
        || reg
            .defaults
            .physical_vram_ceiling_mib
            .iter()
            .any(|v| !v.is_finite() || *v <= 0.0)
    {
        errs.push("defaults.physical_vram_ceiling_mib must contain positive finite values".into());
    }
    if reg.defaults.conservative_note.trim().is_empty() {
        errs.push("defaults.conservative_note must be non-empty".into());
    }
    if reg.capabilities.tiered_kv_required_head_count_kv == 0 {
        errs.push("capabilities.tiered_kv_required_head_count_kv must be >= 1".into());
    }
    if reg.models.is_empty() {
        errs.push("registry must contain at least one [[models]] entry".into());
    }

    let mut seen_ids = BTreeSet::new();
    let mut seen_active_aliases = BTreeSet::new();

    for m in &reg.models {
        if m.id.trim().is_empty() {
            errs.push("model entry has empty id".into());
            continue;
        }
        if !seen_ids.insert(m.id.to_ascii_lowercase()) {
            errs.push(format!("duplicate model id '{}'", m.id));
        }
        if m.aliases.is_empty() {
            errs.push(format!("model '{}': aliases must not be empty", m.id));
        }
        for alias in &m.aliases {
            if alias.trim().is_empty() {
                errs.push(format!("model '{}': alias must not be empty", m.id));
            } else if m.status == PresetStatus::Active
                && !seen_active_aliases.insert(alias.to_ascii_lowercase())
            {
                errs.push(format!(
                    "model '{}': duplicate active alias '{alias}'",
                    m.id
                ));
            }
        }
        if m.match_spec.arch.trim().is_empty() {
            errs.push(format!("model '{}': match.arch must not be empty", m.id));
        }
        if m.match_spec.block_count == 0 {
            errs.push(format!("model '{}': match.block_count must be > 0", m.id));
        }
        if m.match_spec.context_length == 0 {
            errs.push(format!(
                "model '{}': match.context_length must be > 0",
                m.id
            ));
        }
        if m.match_spec.head_count_kv.is_empty() {
            errs.push(format!(
                "model '{}': match.head_count_kv must not be empty",
                m.id
            ));
        }
        if m.engine.model.trim().is_empty() {
            errs.push(format!("model '{}': engine.model must not be empty", m.id));
        }
        if m.engine.ctx_size == 0 || m.engine.ctx_size > m.match_spec.context_length {
            errs.push(format!(
                "model '{}': engine.ctx_size ({}) must be in 1..={} (no silent YaRN)",
                m.id, m.engine.ctx_size, m.match_spec.context_length
            ));
        }
        if m.engine.ubatch_size == 0 {
            errs.push(format!("model '{}': engine.ubatch_size must be > 0", m.id));
        }
        if m.engine.parallel == 0 {
            errs.push(format!("model '{}': engine.parallel must be >= 1", m.id));
        }
        if let Some(pin) = m.engine.slot_pin {
            if m.engine.parallel == 1 {
                errs.push(format!(
                    "model '{}': engine.slot_pin ({pin}) is forbidden when parallel == 1",
                    m.id
                ));
            } else if pin >= m.engine.parallel {
                errs.push(format!(
                    "model '{}': engine.slot_pin ({pin}) must be < parallel ({})",
                    m.id, m.engine.parallel
                ));
            }
        }
        if let Some(ts) = &m.engine.tensor_split {
            if ts.is_empty() || ts.contains(&0) {
                errs.push(format!(
                    "model '{}': engine.tensor_split entries must be positive",
                    m.id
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
        for key in m.engine.env.keys() {
            if TIERED_KV_ENV_KEYS.contains(&key.as_str()) {
                errs.push(format!(
                    "model '{}': tiered KV env key '{key}' must be declared in [models.engine.tiered_kv], not raw env",
                    m.id
                ));
            }
        }
        if let Some(tkv) = &m.engine.tiered_kv {
            if tkv.hot_cells.is_empty() || tkv.hot_cells.contains(&0) {
                errs.push(format!(
                    "model '{}': engine.tiered_kv.hot_cells must contain positive integers",
                    m.id
                ));
            }
            if !is_tiered_kv_allowed(
                &reg.capabilities,
                &m.match_spec.arch,
                &m.match_spec.head_count_kv,
            ) {
                errs.push(format!(
                    "model '{}': tiered_kv refused for arch '{}' with head_count_kv={:?} (only {:?} with head_count_kv=={} validated)",
                    m.id,
                    m.match_spec.arch,
                    m.match_spec.head_count_kv,
                    reg.capabilities.tiered_kv_validated_arches,
                    reg.capabilities.tiered_kv_required_head_count_kv
                ));
            }
        }
        if m.hermes.context_length != m.engine.ctx_size {
            errs.push(format!(
                "model '{}': hermes.context_length ({}) must match engine.ctx_size ({})",
                m.id, m.hermes.context_length, m.engine.ctx_size
            ));
        }
        if m.hermes.threshold_key.trim().is_empty() {
            errs.push(format!(
                "model '{}': hermes.threshold_key must not be empty",
                m.id
            ));
        }
        if !m.hermes.compression_threshold.is_finite()
            || m.hermes.compression_threshold <= 0.0
            || m.hermes.compression_threshold >= 1.0
        {
            errs.push(format!(
                "model '{}': hermes.compression_threshold ({}) must be in (0.0, 1.0)",
                m.id, m.hermes.compression_threshold
            ));
        }
        if m.provenance.validated_image.trim().is_empty() {
            errs.push(format!(
                "model '{}': provenance.validated_image must not be empty",
                m.id
            ));
        }
        if m.provenance.evidence_ref.trim().is_empty() {
            errs.push(format!(
                "model '{}': provenance.evidence_ref must not be empty",
                m.id
            ));
        }
        if let Some(mv) = &m.measured_vram {
            if mv.startup_free_mib.is_empty()
                || mv.peak_vram_mib.is_empty()
                || mv.startup_free_mib.len() != mv.peak_vram_mib.len()
            {
                errs.push(format!(
                    "model '{}': measured_vram startup_free_mib and peak_vram_mib must be non-empty and equal length",
                    m.id
                ));
            }
            if mv.ubatch_size == 0 {
                errs.push(format!(
                    "model '{}': measured_vram.ubatch_size must be > 0",
                    m.id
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
