//! Structural classification (`kind`) of installed models (noevia-rs#802 / plan 1.2-BE).
//!
//! Every installed model row carries `kind`:
//! `chat | vision | drafter | embedding | reranker | decision | projector | control | system`,
//! and `chatCapable` is derived strictly as `kind in {chat, vision}`.
//!
//! Classification uses ONLY:
//! - the GGUF header (`general.architecture`, `general.type`, `<arch>.pooling_type`,
//!   dflash/mtp/eagle markers, mmproj/clip markers, controlvector markers), read via
//!   `gguf::read_raw_until` and cached by `(path, size, mtime)` like `model_files_fit`;
//! - router launch arguments (`--embedding(s)`, `--rerank(ing)`, `--mmproj`/`-mm`, `--no-mmproj`,
//!   `architecture.input_modalities`) and `models.ini` preset flags;
//! - explicit `models.roles.json` roles and typed sidecar assignments (`embedding`, `reranker`,
//!   `decision` / `sensitivity`).
//!
//! Model names and file names NEVER decide `kind`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use gguf::{Raw, ReadLimits, Value};

use crate::decision_state::{DecisionEnv, DecisionState};
use crate::model_sizing::{PresetKindFlags, Sizing};

/// llama.cpp `llama_pooling_type`: NONE=0, MEAN=1, CLS=2, LAST=3, RANK=4.
const POOLING_RANK: i128 = 4;

/// Bounded header read limits matching `model_files_fit.rs`.
const LIMITS: ReadLimits = ReadLimits {
    header_bytes: 64 * 1024 * 1024,
    retained_string_bytes: 8 * 1024 * 1024,
    retained_values: 200_000,
    kv_count: 100_000,
    string_bytes: 200_000,
    key_bytes: 65_535,
};

const MAX_HEADER_CACHE: usize = 512;
const MAX_ROW_CACHE: usize = 512;

/// Role/kind of an installed model row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelKind {
    Chat,
    Vision,
    Drafter,
    Embedding,
    Reranker,
    Decision,
    Projector,
    Control,
    System,
}

impl ModelKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ModelKind::Chat => "chat",
            ModelKind::Vision => "vision",
            ModelKind::Drafter => "drafter",
            ModelKind::Embedding => "embedding",
            ModelKind::Reranker => "reranker",
            ModelKind::Decision => "decision",
            ModelKind::Projector => "projector",
            ModelKind::Control => "control",
            ModelKind::System => "system",
        }
    }

    /// Only `chat` and `vision` models can answer chat prompts.
    pub const fn is_chat_capable(self) -> bool {
        matches!(self, ModelKind::Chat | ModelKind::Vision)
    }

    /// Structural file types that can never answer chat regardless of router flags or assignments.
    const fn is_structural_non_chat(self) -> bool {
        matches!(
            self,
            ModelKind::Projector | ModelKind::Control | ModelKind::Drafter
        )
    }
}

fn string<'a>(raw: &'a Raw, key: &str) -> Option<&'a str> {
    match raw.get(key)? {
        Value::Str(s) => Some(s.as_str()),
        _ => None,
    }
}

fn int(raw: &Raw, key: &str) -> Option<i128> {
    match raw.get(key)? {
        Value::Int(n) => Some(*n),
        _ => None,
    }
}

fn is_true(raw: &Raw, key: &str) -> bool {
    matches!(raw.get(key), Some(Value::Bool(true)) | Some(Value::Int(1)))
}

fn is_drafter_arch(arch_lower: &str) -> bool {
    arch_lower.starts_with("dflash")
        || arch_lower.starts_with("dspark")
        || arch_lower == "mtp"
        || arch_lower.starts_with("mtp_")
        || arch_lower.starts_with("mtp-")
        || arch_lower.ends_with("_mtp")
        || arch_lower.ends_with("-mtp")
        || arch_lower == "eagle"
        || arch_lower.starts_with("eagle")
        || arch_lower.ends_with("_eagle")
        || arch_lower.ends_with("-eagle")
}

/// Classifies a GGUF header from structural metadata keys alone.
///
/// Returns `Some(kind)` for non-chat structural kinds (`Projector`, `Control`, `Drafter`,
/// `Reranker`, `Embedding`), or `None` when the header describes a regular text-generation model
/// (or lacks enough metadata to classify). Never inspects `general.name`, `general.basename`, or
/// file names.
pub fn classify_raw_header(raw: &Raw) -> Option<ModelKind> {
    if let Some(gt) = string(raw, "general.type") {
        let gt_lower = gt.trim().to_ascii_lowercase();
        match gt_lower.as_str() {
            "mmproj" | "projector" => return Some(ModelKind::Projector),
            "controlvector" | "control_vector" | "control-vector" | "adapter" | "lora" => {
                return Some(ModelKind::Control)
            }
            "imatrix" | "vocab" => return Some(ModelKind::System),
            "drafter" | "draft" | "dflash" | "dspark" | "eagle" | "mtp" => {
                return Some(ModelKind::Drafter)
            }
            _ => {}
        }
    }

    let raw_arch = string(raw, "general.architecture").map(str::trim);
    let arch_lower = raw_arch.map(str::to_ascii_lowercase);

    if let Some(ref lower) = arch_lower {
        if lower == "clip" || lower == "mmproj" {
            return Some(ModelKind::Projector);
        }
        if matches!(
            lower.as_str(),
            "controlvector" | "control_vector" | "control-vector" | "adapter" | "lora"
        ) {
            return Some(ModelKind::Control);
        }
        if is_drafter_arch(lower) {
            return Some(ModelKind::Drafter);
        }
    }

    // Standalone projector or control-vector keys when architecture is absent or custom.
    let has_clip_keys = raw.contains_key("clip.projector_type")
        || raw.contains_key("clip.vision.projector_type")
        || raw.contains_key("clip.audio.projector_type")
        || is_true(raw, "clip.has_vision_encoder");
    if has_clip_keys {
        let has_llm_blocks = raw_arch
            .filter(|a| !a.eq_ignore_ascii_case("clip"))
            .is_some_and(|a| raw.contains_key(&format!("{a}.block_count")));
        if !has_llm_blocks {
            return Some(ModelKind::Projector);
        }
    }

    if raw.contains_key("controlvector.layer_count")
        || raw.contains_key("controlvector.model_hint")
        || raw.contains_key("adapter.type")
        || raw.contains_key("adapter.lora.alpha")
    {
        return Some(ModelKind::Control);
    }

    // Standalone drafter marker keys (dflash.* / eagle.* / mtp.* / is_draft / speculative.type).
    // Note: `<arch>.nextn_predict_layers` on a full chat model is an embedded MTP head, NOT a
    // standalone drafter, so it deliberately does NOT match here.
    let has_drafter_keys = raw.keys().any(|k| {
        k.starts_with("dflash.")
            || k.starts_with("dspark.")
            || k.starts_with("eagle.")
            || k.starts_with("mtp.")
    }) || is_true(raw, "general.is_draft")
        || is_true(raw, "speculative.is_draft")
        || raw_arch.is_some_and(|a| is_true(raw, &format!("{a}.is_draft")))
        || ["speculative.type", "general.speculative_type"]
            .into_iter()
            .filter_map(|k| string(raw, k))
            .any(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "dflash" | "dspark" | "mtp" | "eagle" | "draft" | "drafter"
                )
            });
    if has_drafter_keys {
        return Some(ModelKind::Drafter);
    }

    // `<arch>.pooling_type`: 4 = RANK (reranker), > 0 = MEAN/CLS/LAST (embedding), 0 = NONE.
    if let Some(arch) = raw_arch {
        if let Some(pooling) = int(raw, &format!("{arch}.pooling_type")) {
            if pooling == POOLING_RANK {
                return Some(ModelKind::Reranker);
            }
            if pooling > 0 {
                return Some(ModelKind::Embedding);
            }
        }
    }

    // Encoder / embedding / reranker architectures (even without explicit pooling_type).
    if let Some(ref lower) = arch_lower {
        if lower.contains("rerank") {
            return Some(ModelKind::Reranker);
        }
        if lower.ends_with("bert")
            || lower == "t5encoder"
            || lower.contains("embedding")
            || lower.contains("embed")
        {
            return Some(ModelKind::Embedding);
        }
    }

    None
}

/// Architecture-only fallback when the GGUF file is not mounted beside the server (uses
/// `shape.arch` reported by the folder scan). Never inspects model or file names.
pub fn classify_arch_hint(arch: &str) -> Option<ModelKind> {
    let lower = arch.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower == "clip" || lower == "mmproj" {
        return Some(ModelKind::Projector);
    }
    if matches!(
        lower.as_str(),
        "controlvector" | "control_vector" | "control-vector" | "adapter" | "lora"
    ) {
        return Some(ModelKind::Control);
    }
    if is_drafter_arch(&lower) {
        return Some(ModelKind::Drafter);
    }
    if lower.contains("rerank") {
        return Some(ModelKind::Reranker);
    }
    if lower.ends_with("bert")
        || lower == "t5encoder"
        || lower.contains("embedding")
        || lower.contains("embed")
    {
        return Some(ModelKind::Embedding);
    }
    None
}

/// Structural GGUF header facts needed by Auto-Tune guards: structural kind plus optional
/// `split.no` shard index (0-indexed: shard 1 is `0`, shard 2 is `1`, etc.).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeaderInspection {
    pub kind: Option<ModelKind>,
    pub split_no: Option<i128>,
}

/// Extracts `split.no` from raw GGUF KV metadata (handles all GGUF integer widths).
pub fn raw_split_no(raw: &Raw) -> Option<i128> {
    int(raw, "split.no")
}

/// Reads the GGUF header via `gguf::read_raw_stream_with_limits` (scanning past `tokenizer.*`
/// with bounded `LIMITS` so trailing `split.no` metadata is never missed) and returns both
/// structural [`ModelKind`] and `split.no`.
pub fn inspect_header(path: &Path) -> Result<HeaderInspection, &'static str> {
    let file = std::fs::File::open(path).map_err(|_| "file could not be opened")?;
    let raw =
        gguf::read_raw_stream_with_limits(file, LIMITS).map_err(|_| "header could not be read")?;
    if raw.contains_key("_error") {
        return Err("header is cut short");
    }
    Ok(HeaderInspection {
        kind: classify_raw_header(&raw),
        split_no: raw_split_no(&raw),
    })
}

/// Reads the GGUF header via `gguf::read_raw_until` (stopping before `tokenizer.*` once the
/// architecture/type keys have been seen, and skipping the tensor-info block) and classifies it.
/// Returns `Ok(Option<ModelKind>)` when the header was readable, or `Err` if unreadable.
pub fn read_header_kind(path: &Path) -> Result<Option<ModelKind>, &'static str> {
    let file = std::fs::File::open(path).map_err(|_| "file could not be opened")?;
    let mut stop = |raw: &Raw, key: &str| -> bool {
        if !key.starts_with("tokenizer.") {
            return false;
        }
        raw.contains_key("general.architecture") || raw.contains_key("general.type")
    };
    let raw = gguf::read_raw_until(file, Some(LIMITS), &mut stop)
        .map_err(|_| "header could not be read")?;
    if raw.contains_key("_error") {
        return Err("header is cut short");
    }
    Ok(classify_raw_header(&raw))
}

fn stamp(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some(format!("{}|{}|{mtime}", path.display(), meta.len()))
}

fn header_cache() -> &'static Mutex<HashMap<String, Option<ModelKind>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<ModelKind>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Reads and caches the GGUF header kind for a model file referenced by router/preset path
/// (`container_path`). Keyed by `(resolved_path, size, mtime)`. Returns `None` when the file is
/// not mounted, unreadable, or a plain chat model.
pub(crate) fn cached_header_kind(sizing: &Sizing, container_path: &str) -> Option<ModelKind> {
    let (local_path, _) = sizing.local_file_path(container_path)?;
    let key = stamp(&local_path)?;
    if let Ok(map) = header_cache().lock() {
        if let Some(hit) = map.get(&key) {
            return *hit;
        }
    }
    let Ok(kind) = read_header_kind(&local_path) else {
        return None;
    };
    if let Ok(mut map) = header_cache().lock() {
        if map.len() >= MAX_HEADER_CACHE {
            map.clear();
        }
        map.insert(key, kind);
    }
    kind
}

fn row_kind_cache() -> &'static Mutex<HashMap<String, ModelKind>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ModelKind>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Remembers the resolved `kind` of a model id from the latest installed list (map write only).
pub(crate) fn remember_row_kind(model: &str, kind: ModelKind) {
    if let Ok(mut map) = row_kind_cache().lock() {
        if map.len() >= MAX_ROW_CACHE {
            map.clear();
        }
        map.insert(model.to_owned(), kind);
    }
}

/// Fast map lookup of the last resolved `kind` for `model`, without touching the filesystem.
pub(crate) fn cached_row_kind(model: &str) -> Option<ModelKind> {
    row_kind_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(model).copied())
}

/// Typed sidecar model assignments read from deployment env, `embedding-config.json`, reranker
/// settings and decision/sensitivity settings.
#[derive(Debug, Clone, Default)]
pub struct SidecarKinds {
    pub embedding: HashSet<String>,
    pub reranker: HashSet<String>,
    pub decision: HashSet<String>,
}

fn is_truthy_flag(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Snapshot of owned/Arc handles needed to read typed sidecar assignments on a blocking thread.
pub struct SidecarSources {
    pub embed_env_names: Vec<String>,
    pub data_dir: Option<PathBuf>,
    pub reranker_env: crate::reranker_settings::Environment,
    pub host_identity_env: crate::inference_machines::HostIdentityEnv,
    pub identity: Arc<crate::identity::IdentityLayer>,
}

impl SidecarSources {
    pub fn from_app(app: &crate::App) -> Self {
        Self {
            embed_env_names: app.config.embedding_admin.sidecar_env_names(),
            data_dir: app.config.data_dir.clone(),
            reranker_env: app.config.reranker.0.clone(),
            host_identity_env: app.config.host_identity_env.clone(),
            identity: Arc::clone(&app.identity),
        }
    }
}

impl SidecarKinds {
    /// Reads typed sidecar assignments independently; an unreadable source never drops the others.
    /// Blocking (reads `embedding-config.json` and SQLite): call on `spawn_blocking`.
    pub fn read_from(src: &SidecarSources) -> Self {
        let mut out = SidecarKinds::default();

        // 1. Embedding service (env + embedding-config.json)
        for name in &src.embed_env_names {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("default") {
                out.embedding.insert(trimmed.to_owned());
            }
        }
        if let Some(dir) = src.data_dir.as_deref() {
            if let Ok(bytes) = std::fs::read(dir.join("embedding-config.json")) {
                if let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    for slot in ["active", "next", "previous"] {
                        if let Some(model) = doc
                            .get(slot)
                            .and_then(|v| v.get("model"))
                            .and_then(serde_json::Value::as_str)
                        {
                            let trimmed = model.trim();
                            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("default") {
                                out.embedding.insert(trimmed.to_owned());
                            }
                        }
                    }
                }
            }
        }

        // 2. Reranker service (deployment env + effective SQLite settings)
        if src
            .reranker_env
            .get("NOEVIA_FEATURE_RAG_RERANK")
            .is_some_and(|v| is_truthy_flag(v))
        {
            if let Some(model) = src.reranker_env.get("RERANK_MODEL") {
                let trimmed = model.trim();
                if !trimmed.is_empty() {
                    out.reranker.insert(trimmed.to_owned());
                }
            }
        }
        if let Ok(effective) =
            crate::reranker_routes::effective_env_from(&src.identity, &src.reranker_env)
        {
            if effective
                .get("NOEVIA_FEATURE_RAG_RERANK")
                .is_some_and(|v| is_truthy_flag(v))
            {
                if let Some(model) = effective.get("RERANK_MODEL") {
                    let trimmed = model.trim();
                    if !trimmed.is_empty() {
                        out.reranker.insert(trimmed.to_owned());
                    }
                }
            }
        }

        // 3. Decision & sensitivity services (explicit env + active/configured store settings)
        let env = DecisionEnv::from_lookup(&|k| {
            src.host_identity_env
                .get(k)
                .or_else(|| std::env::var(k).ok())
        });
        if let Some(m) = env
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.decision.insert(m.to_owned());
        }
        if let Some(m) = env
            .sensitivity_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.decision.insert(m.to_owned());
        }
        if let Ok(store) = src.identity.store_blocking() {
            let state = DecisionState::new(env);
            if let Ok(described) = store.read(|r| state.describe(r)) {
                for service in ["decision", "sensitivity"] {
                    let entry = described.get(service);
                    let active = entry
                        .get("state")
                        .as_str()
                        .is_some_and(|s| s != "off" && !s.is_empty());
                    if active {
                        if let Some(model) = entry
                            .get("model")
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            out.decision.insert(model.to_owned());
                        }
                    }
                }
            }
        }

        out
    }

    pub fn kind_of(&self, name: &str) -> Option<ModelKind> {
        let key = name.trim();
        if key.is_empty() {
            return None;
        }
        if self.reranker.contains(key) {
            return Some(ModelKind::Reranker);
        }
        if self.embedding.contains(key) {
            return Some(ModelKind::Embedding);
        }
        if self.decision.contains(key) {
            return Some(ModelKind::Decision);
        }
        None
    }
}

fn role_to_kind(role: &str) -> Option<ModelKind> {
    match role.trim().to_ascii_lowercase().as_str() {
        "system-routing" | "laya" | "system" => Some(ModelKind::System),
        "decision" => Some(ModelKind::Decision),
        "embedding" | "embeddings" => Some(ModelKind::Embedding),
        "rerank" | "reranking" | "reranker" => Some(ModelKind::Reranker),
        "drafter" | "draft" => Some(ModelKind::Drafter),
        "projector" | "mmproj" => Some(ModelKind::Projector),
        "control" | "controlvector" => Some(ModelKind::Control),
        _ => None,
    }
}

/// Checks whether router launch arguments carry `--mmproj` / `-mm` (and not `--no-mmproj`).
pub fn args_have_mmproj(args: &[String]) -> bool {
    if args.iter().any(|a| a == "--no-mmproj") {
        return false;
    }
    args.iter()
        .position(|a| a == "--mmproj" || a == "-mm")
        .and_then(|i| args.get(i + 1))
        .is_some_and(|v| !v.trim().is_empty())
}

/// All non-name inputs used to classify one installed model row.
pub struct KindInputs<'a> {
    pub system: bool,
    pub section_role: Option<&'a str>,
    pub labels: &'a [&'a str],
    pub args: &'a [String],
    pub preset_flags: PresetKindFlags,
    pub header_kind: Option<ModelKind>,
    pub scan_arch: Option<&'a str>,
    pub sidecar_kind: Option<ModelKind>,
}

/// Resolves the model's `kind` from GGUF header metadata, router/preset flags, explicit section
/// role and typed sidecar assignments. Never inspects model or file names.
pub fn resolve_kind(inputs: &KindInputs<'_>) -> ModelKind {
    let effective_header = inputs
        .header_kind
        .or_else(|| inputs.scan_arch.and_then(classify_arch_hint));

    // 1. Structural non-chat GGUF files (projectors, control vectors, drafters) cannot chat.
    if let Some(hk) = effective_header {
        if hk.is_structural_non_chat() {
            return hk;
        }
    }

    // 2. System model (`is_system_model_at`).
    if inputs.system {
        return ModelKind::System;
    }

    // 3. Explicit non-chat role from `models.roles.json`.
    if let Some(rk) = inputs.section_role.and_then(role_to_kind) {
        return rk;
    }

    // 4. Router launch flags or `models.ini` preset flags.
    if inputs.labels.contains(&"reranking") || inputs.preset_flags.reranker {
        return ModelKind::Reranker;
    }
    if inputs.labels.contains(&"embeddings") || inputs.preset_flags.embedding {
        return ModelKind::Embedding;
    }

    // 5. GGUF header pooling / encoder classification (e.g. embeddinggemma pooling_type=1,
    //    BGE reranker pooling_type=4, BERT/T5 encoders).
    if let Some(hk) = effective_header {
        return hk;
    }

    // 6. Typed sidecar assignments (embedding / reranker / decision).
    if let Some(sk) = inputs.sidecar_kind {
        return sk;
    }

    // 7. Vision vs plain chat: vision label or attached projector (when not `--no-mmproj`).
    let has_no_mmproj = inputs.args.iter().any(|a| a == "--no-mmproj");
    let has_vision = inputs.labels.contains(&"vision")
        || args_have_mmproj(inputs.args)
        || (!has_no_mmproj && inputs.preset_flags.mmproj);
    if has_vision {
        ModelKind::Vision
    } else {
        ModelKind::Chat
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// Builds a minimal GGUF v3 binary header with string, u32, and bool metadata (no tensors).
    fn gguf_fixture(
        strings: &[(&str, &str)],
        ints: &[(&str, u32)],
        bools: &[(&str, bool)],
    ) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes()); // tensor_count
        out.extend(((strings.len() + ints.len() + bools.len()) as u64).to_le_bytes());
        let push_key = |buf: &mut Vec<u8>, k: &str| {
            buf.extend((k.len() as u64).to_le_bytes());
            buf.extend(k.as_bytes());
        };
        for (k, v) in strings {
            push_key(&mut out, k);
            out.extend(8u32.to_le_bytes()); // GGUF_TYPE_STRING
            out.extend((v.len() as u64).to_le_bytes());
            out.extend(v.as_bytes());
        }
        for (k, v) in ints {
            push_key(&mut out, k);
            out.extend(4u32.to_le_bytes()); // GGUF_TYPE_UINT32
            out.extend(v.to_le_bytes());
        }
        for (k, v) in bools {
            push_key(&mut out, k);
            out.extend(7u32.to_le_bytes()); // GGUF_TYPE_BOOL
            out.push(u8::from(*v));
        }
        out
    }

    fn read_fixture_kind(
        strings: &[(&str, &str)],
        ints: &[(&str, u32)],
        bools: &[(&str, bool)],
    ) -> Option<ModelKind> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("totally-ordinary-chat-model.gguf");
        std::fs::write(&file, gguf_fixture(strings, ints, bools)).unwrap();
        read_header_kind(&file).unwrap()
    }

    #[test]
    fn fixture_gguf_headers_classify_all_non_chat_kinds_and_chat_models() {
        // 1. embeddinggemma-2 (real layout: gemma-embedding2 + pooling_type=1)
        assert_eq!(
            read_fixture_kind(
                &[
                    ("general.architecture", "gemma-embedding2"),
                    ("general.type", "model"),
                ],
                &[("gemma-embedding2.pooling_type", 1)],
                &[],
            ),
            Some(ModelKind::Embedding)
        );

        // 2. Generic arch with pooling_type=1 -> embedding even if arch is "qwen3"
        assert_eq!(
            read_fixture_kind(
                &[("general.architecture", "qwen3")],
                &[("qwen3.pooling_type", 1)],
                &[],
            ),
            Some(ModelKind::Embedding)
        );

        // 3. BGE/Qwen reranker with pooling_type=4 (RANK) -> reranker
        assert_eq!(
            read_fixture_kind(
                &[("general.architecture", "bert")],
                &[("bert.pooling_type", 4)],
                &[],
            ),
            Some(ModelKind::Reranker)
        );
        assert_eq!(
            read_fixture_kind(
                &[("general.architecture", "qwen3")],
                &[("qwen3.pooling_type", 4)],
                &[],
            ),
            Some(ModelKind::Reranker)
        );

        // 4. DFlash drafter (real MODELHOST layout: dspark-Inkling-2-Mini / Qwen3.8-DFlash2)
        assert_eq!(
            read_fixture_kind(
                &[
                    ("general.architecture", "dflash"),
                    ("general.type", "model"),
                ],
                &[("dflash.block_size", 8)],
                &[],
            ),
            Some(ModelKind::Drafter)
        );

        // 5. Standalone EAGLE and MTP drafters
        assert_eq!(
            read_fixture_kind(&[("general.architecture", "eagle3")], &[], &[]),
            Some(ModelKind::Drafter)
        );
        assert_eq!(
            read_fixture_kind(&[("general.architecture", "qwen3_mtp")], &[], &[]),
            Some(ModelKind::Drafter)
        );
        assert_eq!(
            read_fixture_kind(
                &[("general.architecture", "llama")],
                &[],
                &[("llama.is_draft", true)],
            ),
            Some(ModelKind::Drafter)
        );

        // 6. Multimodal projector (real MODELHOST layout: clip + general.type=mmproj)
        assert_eq!(
            read_fixture_kind(
                &[
                    ("general.architecture", "clip"),
                    ("general.type", "mmproj"),
                    ("clip.projector_type", "qwen3vl_merger"),
                ],
                &[],
                &[("clip.has_vision_encoder", true)],
            ),
            Some(ModelKind::Projector)
        );

        // 6b. LoRA adapter (general.type = adapter, standalone adapter.type, and FLOAT32 adapter.lora.alpha)
        assert_eq!(
            read_fixture_kind(
                &[
                    ("general.architecture", "llama"),
                    ("general.type", "adapter"),
                ],
                &[],
                &[],
            ),
            Some(ModelKind::Control)
        );
        assert_eq!(
            read_fixture_kind(
                &[("general.architecture", "llama"), ("adapter.type", "lora")],
                &[],
                &[],
            ),
            Some(ModelKind::Control)
        );
        // Real GGUF FLOAT32 (type 6) adapter.lora.alpha without general.type or adapter.type.
        {
            let mut buf = b"GGUF".to_vec();
            buf.extend(3u32.to_le_bytes());
            buf.extend(0u64.to_le_bytes());
            buf.extend(2u64.to_le_bytes());
            let push_str = |b: &mut Vec<u8>, st: &str| {
                b.extend((st.len() as u64).to_le_bytes());
                b.extend(st.as_bytes());
            };
            push_str(&mut buf, "general.architecture");
            buf.extend(8u32.to_le_bytes());
            push_str(&mut buf, "llama");
            push_str(&mut buf, "adapter.lora.alpha");
            buf.extend(6u32.to_le_bytes()); // GGUF_TYPE_FLOAT32
            buf.extend(16.0f32.to_le_bytes());
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("lora-float.gguf");
            std::fs::write(&p, &buf).unwrap();
            let got = inspect_header(&p).unwrap();
            assert_eq!(got.kind, Some(ModelKind::Control));
        }
        assert_eq!(
            read_fixture_kind(&[("general.type", "imatrix")], &[], &[]),
            Some(ModelKind::System)
        );
        assert_eq!(classify_arch_hint("adapter"), Some(ModelKind::Control));
        assert_eq!(classify_arch_hint("lora"), Some(ModelKind::Control));

        // 7. Control vector (real MODELHOST layout: controlvector)
        assert_eq!(
            read_fixture_kind(
                &[
                    ("general.architecture", "controlvector"),
                    ("controlvector.model_hint", "qwen4exp"),
                ],
                &[("controlvector.layer_count", 47)],
                &[],
            ),
            Some(ModelKind::Control)
        );

        // 8. Chat Gemma4 (pooling_type absent or 0) -> None (chat)
        assert_eq!(
            read_fixture_kind(
                &[
                    ("general.architecture", "gemma4"),
                    ("general.type", "model"),
                ],
                &[],
                &[],
            ),
            None
        );
        assert_eq!(
            read_fixture_kind(
                &[("general.architecture", "qwen35")],
                &[("qwen35.pooling_type", 0)],
                &[],
            ),
            None
        );

        // 9. Full chat model with embedded MTP head (`nextn_predict_layers`) is STILL chat, NOT drafter
        assert_eq!(
            read_fixture_kind(
                &[
                    ("general.architecture", "qwen3next"),
                    ("general.type", "model"),
                ],
                &[
                    ("qwen3next.block_count", 48),
                    ("qwen3next.nextn_predict_layers", 1),
                ],
                &[],
            ),
            None
        );
    }

    #[test]
    fn resolve_kind_precedence_and_chat_capable_contract() {
        let base = |header_kind, labels, preset_flags, sidecar_kind| {
            resolve_kind(&KindInputs {
                system: false,
                section_role: None,
                labels,
                args: &[],
                preset_flags,
                header_kind,
                scan_arch: None,
                sidecar_kind,
            })
        };

        // embeddinggemma with an mmproj projector MUST stay embedding, never vision!
        let emb_with_mmproj = base(
            Some(ModelKind::Embedding),
            &["vision"],
            PresetKindFlags {
                mmproj: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(emb_with_mmproj, ModelKind::Embedding);
        assert!(!emb_with_mmproj.is_chat_capable());

        // Plain chat + vision label / mmproj -> vision (chatCapable = true)
        let vis = base(None, &["vision"], PresetKindFlags::default(), None);
        assert_eq!(vis, ModelKind::Vision);
        assert!(vis.is_chat_capable());

        let vis_preset = base(
            None,
            &[],
            PresetKindFlags {
                mmproj: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(vis_preset, ModelKind::Vision);
        assert!(vis_preset.is_chat_capable());

        // --no-mmproj suppresses preset mmproj so row stays chat
        let no_mm = resolve_kind(&KindInputs {
            system: false,
            section_role: None,
            labels: &[],
            args: &["--no-mmproj".into()],
            preset_flags: PresetKindFlags {
                mmproj: true,
                ..Default::default()
            },
            header_kind: None,
            scan_arch: None,
            sidecar_kind: None,
        });
        assert_eq!(no_mm, ModelKind::Chat);

        // Unlabelled draft model -> drafter, NOT chatCapable
        let draft = base(
            Some(ModelKind::Drafter),
            &[],
            PresetKindFlags::default(),
            None,
        );
        assert_eq!(draft, ModelKind::Drafter);
        assert!(!draft.is_chat_capable());

        // Sidecar assignments -> decision / embedding / reranker
        assert_eq!(
            base(
                None,
                &[],
                PresetKindFlags::default(),
                Some(ModelKind::Decision)
            ),
            ModelKind::Decision
        );
        assert!(!ModelKind::Decision.is_chat_capable());
        assert!(!ModelKind::System.is_chat_capable());
        assert!(!ModelKind::Projector.is_chat_capable());
        assert!(!ModelKind::Control.is_chat_capable());
        assert!(!ModelKind::Reranker.is_chat_capable());
        assert!(ModelKind::Chat.is_chat_capable());
        assert!(ModelKind::Vision.is_chat_capable());
    }

    #[test]
    fn inspect_header_reads_split_no_across_int_types_even_after_tokenizer_keys() {
        fn build_split_gguf(vtype: u32, val_bytes: &[u8]) -> Vec<u8> {
            let mut out = b"GGUF".to_vec();
            out.extend(3u32.to_le_bytes());
            out.extend(0u64.to_le_bytes()); // tensor_count
            out.extend(3u64.to_le_bytes()); // kv_count
            let push_str = |buf: &mut Vec<u8>, s: &str| {
                buf.extend((s.len() as u64).to_le_bytes());
                buf.extend(s.as_bytes());
            };
            push_str(&mut out, "general.architecture");
            out.extend(8u32.to_le_bytes());
            push_str(&mut out, "llama");
            // Place a tokenizer.* key BEFORE split.no to ensure inspect_header does not stop early.
            push_str(&mut out, "tokenizer.ggml.model");
            out.extend(8u32.to_le_bytes());
            push_str(&mut out, "gpt2");
            push_str(&mut out, "split.no");
            out.extend(vtype.to_le_bytes());
            out.extend_from_slice(val_bytes);
            out
        }

        let dir = tempfile::tempdir().unwrap();
        // GGUF types: UINT16=2, UINT32=4, INT32=5, UINT64=10
        let cases: &[(&str, u32, Vec<u8>, i128)] = &[
            ("u16_0.gguf", 2, 0u16.to_le_bytes().to_vec(), 0),
            ("u16_1.gguf", 2, 1u16.to_le_bytes().to_vec(), 1),
            ("u32_2.gguf", 4, 2u32.to_le_bytes().to_vec(), 2),
            ("i32_1.gguf", 5, 1i32.to_le_bytes().to_vec(), 1),
            ("u64_3.gguf", 10, 3u64.to_le_bytes().to_vec(), 3),
        ];
        for (name, vtype, bytes, expected) in cases {
            let p = dir.path().join(name);
            std::fs::write(&p, build_split_gguf(*vtype, bytes)).unwrap();
            let got = inspect_header(&p).expect(name);
            assert_eq!(got.kind, None, "{name}");
            assert_eq!(got.split_no, Some(*expected), "{name}");
        }
    }
}
