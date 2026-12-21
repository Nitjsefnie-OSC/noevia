//! Integration and unit tests for `model-presets`.
//! Uses synthetic GGUF headers only (no model weights, no GPU, no live configs).

use model_presets_cli::gguf_header::{read_gguf_profile, read_gguf_profile_stream, GgufProfile};
use model_presets_cli::registry::{
    is_tiered_kv_allowed, is_tiered_kv_env_key, load_registry, match_preset,
    match_preset_with_options, parse_and_validate_registry, parse_split_mode, MatchOutcome,
    PresetStatus,
};
use model_presets_cli::render::{
    apply_files_with_backup, apply_files_with_backup_pinned, apply_with_backup,
    compare_hermes_config, derive_hermes_values, derive_nv_lane_slot_map, format_ini_env_value,
    model_threshold_key_rank, read_regular_file_utf8, render_models_ini_section,
    resolve_model_threshold_winner, update_hermes_yaml, update_models_ini, validate_hermes_yaml,
    validate_models_ini, ApplyItem, FileIdentity, HermesValues, ReadTargetError,
    HERMES_SMALL_CTX_THRESHOLD_LIMIT,
};
use model_presets_cli::vram::{
    check_vram_headroom, checked_min, estimate_kv_mib_per_gpu, estimate_kv_mib_per_gpu_checked,
    kv_bytes_per_elem_checked, per_layer_kv_heads, scale_measured_peaks,
};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

const NEMOCHONK_KV_HEADS: &[u32] = &[
    0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0,
    1, 0, 0, 0, 1, 0, 0, 0, 1,
];

/// RAII temporary directory that cleans itself up even if a test panics.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Result<Self, std::io::Error> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "noevia-model-presets-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)?;
        // Canonicalize base so OS-level temp symlinks (e.g. /var -> /private/var) do not mask
        // tests of explicit symlinked parent directories under TempDir.
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // Restore write permission on any subdirs a test made read-only before cleanup.
            if let Ok(entries) = std::fs::read_dir(&self.path) {
                for entry in entries.flatten() {
                    if let Ok(meta) = entry.metadata() {
                        if meta.is_dir() {
                            let _ = std::fs::set_permissions(
                                entry.path(),
                                std::fs::Permissions::from_mode(0o755),
                            );
                        }
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn repo_registry_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../deploy/presets/model-presets.toml")
}

fn push_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
}

fn push_kv_str(buf: &mut Vec<u8>, key: &str, val: &str) {
    push_str(buf, key);
    buf.extend_from_slice(&8u32.to_le_bytes()); // T_STRING
    push_str(buf, val);
}

fn push_kv_u32(buf: &mut Vec<u8>, key: &str, val: u32) {
    push_str(buf, key);
    buf.extend_from_slice(&4u32.to_le_bytes()); // T_UINT32
    buf.extend_from_slice(&val.to_le_bytes());
}

fn push_kv_u64(buf: &mut Vec<u8>, key: &str, val: u64) {
    push_str(buf, key);
    buf.extend_from_slice(&10u32.to_le_bytes()); // T_UINT64
    buf.extend_from_slice(&val.to_le_bytes());
}

fn push_kv_u32_array(buf: &mut Vec<u8>, key: &str, vals: &[u32]) {
    push_str(buf, key);
    buf.extend_from_slice(&9u32.to_le_bytes()); // T_ARRAY
    buf.extend_from_slice(&4u32.to_le_bytes()); // elem T_UINT32
    buf.extend_from_slice(&(vals.len() as u64).to_le_bytes());
    for &v in vals {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

struct SynthGgufSpec<'a> {
    arch: &'a str,
    block_count: u32,
    context_length: u64,
    embedding_length: u32,
    head_count: u32,
    head_count_kv: &'a [u32],
    key_length: u32,
    value_length: u32,
    full_attention_interval: Option<u32>,
    expert_count: Option<u32>,
    expert_used_count: Option<u32>,
    nextn_predict_layers: Option<u32>,
    indexer_key_length: Option<u32>,
    trailing_dummy_bytes: usize,
}

fn build_synth_gguf(spec: &SynthGgufSpec<'_>) -> Vec<u8> {
    let mut kv = Vec::new();
    let mut n_kv: u64 = 0;

    push_kv_str(&mut kv, "general.architecture", spec.arch);
    n_kv += 1;
    push_kv_str(&mut kv, "general.name", "synthetic-test-model");
    n_kv += 1;
    push_kv_u32(
        &mut kv,
        &format!("{}.block_count", spec.arch),
        spec.block_count,
    );
    n_kv += 1;
    push_kv_u64(
        &mut kv,
        &format!("{}.context_length", spec.arch),
        spec.context_length,
    );
    n_kv += 1;
    push_kv_u32(
        &mut kv,
        &format!("{}.embedding_length", spec.arch),
        spec.embedding_length,
    );
    n_kv += 1;
    push_kv_u32(
        &mut kv,
        &format!("{}.attention.head_count", spec.arch),
        spec.head_count,
    );
    n_kv += 1;
    if spec.head_count_kv.len() == 1 {
        let single = spec.head_count_kv.first().copied().unwrap_or(0);
        push_kv_u32(
            &mut kv,
            &format!("{}.attention.head_count_kv", spec.arch),
            single,
        );
    } else {
        push_kv_u32_array(
            &mut kv,
            &format!("{}.attention.head_count_kv", spec.arch),
            spec.head_count_kv,
        );
    }
    n_kv += 1;
    push_kv_u32(
        &mut kv,
        &format!("{}.attention.key_length", spec.arch),
        spec.key_length,
    );
    n_kv += 1;
    push_kv_u32(
        &mut kv,
        &format!("{}.attention.value_length", spec.arch),
        spec.value_length,
    );
    n_kv += 1;
    if let Some(v) = spec.full_attention_interval {
        push_kv_u32(
            &mut kv,
            &format!("{}.full_attention_interval", spec.arch),
            v,
        );
        n_kv += 1;
    }
    if let Some(v) = spec.expert_count {
        push_kv_u32(&mut kv, &format!("{}.expert_count", spec.arch), v);
        n_kv += 1;
    }
    if let Some(v) = spec.expert_used_count {
        push_kv_u32(&mut kv, &format!("{}.expert_used_count", spec.arch), v);
        n_kv += 1;
    }
    if let Some(v) = spec.nextn_predict_layers {
        push_kv_u32(&mut kv, &format!("{}.nextn_predict_layers", spec.arch), v);
        n_kv += 1;
    }
    if let Some(v) = spec.indexer_key_length {
        push_kv_u32(
            &mut kv,
            &format!("{}.attention.indexer.key_length", spec.arch),
            v,
        );
        n_kv += 1;
    }

    let mut out = Vec::with_capacity(24 + kv.len() + spec.trailing_dummy_bytes);
    out.extend_from_slice(b"GGUF");
    out.extend_from_slice(&3u32.to_le_bytes()); // version 3
    out.extend_from_slice(&0u64.to_le_bytes()); // n_tensors = 0
    out.extend_from_slice(&n_kv.to_le_bytes());
    out.extend_from_slice(&kv);
    out.resize(out.len() + spec.trailing_dummy_bytes, 0xAA);
    out
}

fn nemochonk_spec() -> SynthGgufSpec<'static> {
    SynthGgufSpec {
        arch: "nemochonk",
        block_count: 41,
        context_length: 1_048_576,
        embedding_length: 3072,
        head_count: 16,
        head_count_kv: NEMOCHONK_KV_HEADS,
        key_length: 256,
        value_length: 256,
        full_attention_interval: None,
        expert_count: Some(512),
        expert_used_count: Some(10),
        nextn_predict_layers: Some(1),
        indexer_key_length: Some(128),
        trailing_dummy_bytes: 128,
    }
}

fn qwen4_35b_spec() -> SynthGgufSpec<'static> {
    SynthGgufSpec {
        arch: "qwen4exp",
        block_count: 41,
        context_length: 1_048_576,
        embedding_length: 2048,
        head_count: 16,
        head_count_kv: &[2],
        key_length: 256,
        value_length: 256,
        full_attention_interval: Some(4),
        expert_count: Some(256),
        expert_used_count: Some(8),
        nextn_predict_layers: Some(1),
        indexer_key_length: Some(128),
        trailing_dummy_bytes: 64,
    }
}

fn flash_next_spec() -> SynthGgufSpec<'static> {
    SynthGgufSpec {
        arch: "qwen4exp",
        block_count: 48,
        context_length: 262_144,
        embedding_length: 2560,
        head_count: 24,
        head_count_kv: &[2],
        key_length: 256,
        value_length: 256,
        full_attention_interval: Some(4),
        expert_count: Some(512),
        expert_used_count: Some(10),
        nextn_predict_layers: None,
        indexer_key_length: Some(128),
        trailing_dummy_bytes: 64,
    }
}

fn path_str(p: &Path) -> Result<&str, Box<dyn std::error::Error>> {
    p.to_str()
        .ok_or_else(|| format!("non-UTF8 path: {}", p.display()).into())
}

#[test]
fn ship_registry_validates_cleanly() -> Result<(), Box<dyn std::error::Error>> {
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;
    assert_eq!(reg.schema_version, 1);
    assert_eq!(reg.models.len(), 4);
    assert_eq!(
        reg.capabilities.tiered_kv_validated_arches,
        vec!["nemochonk"]
    );
    assert_eq!(reg.capabilities.tiered_kv_required_head_count_kv, 1);
    assert!(reg.defaults.vram_floor_mib >= 1536.0);
    Ok(())
}

#[test]
fn schema_rejects_tiered_kv_on_qwen4exp_and_invalid_fields() -> Result<(), String> {
    let base = std::fs::read_to_string(repo_registry_path()).map_err(|e| e.to_string())?;

    // 1. Adding tiered_kv to qwen4exp must fail validation.
    let bad_tiered = base.replace(
        "slot_pin = 1\n\n[models.engine.env]\nOMP_WAIT_POLICY",
        "slot_pin = 1\n\n[models.engine.tiered_kv]\nhot_cells = [131072, 131072]\n\n[models.engine.env]\nOMP_WAIT_POLICY",
    );
    assert_ne!(bad_tiered, base);
    assert!(parse_and_validate_registry(&bad_tiered).is_err());

    // 2. Raw tiered KV env flag outside [models.engine.tiered_kv] must fail.
    let raw_env = base.replace(
        "GGML_SYCL_FASTPATH_REPORT = \"1\"\nGGML_SYCL_OP_DISABLE",
        "GGML_SYCL_FASTPATH_REPORT = \"1\"\nLLAMA_KV_TIERED_HOT_CELLS = \"65536,65536\"\nGGML_SYCL_OP_DISABLE",
    );
    assert_ne!(raw_env, base);
    assert!(parse_and_validate_registry(&raw_env).is_err());

    // 3. Below-Q5 KV cache type must fail.
    let bad_kv = base.replace("cache_type_k = \"f16\"", "cache_type_k = \"q4_0\"");
    assert_ne!(bad_kv, base);
    assert!(parse_and_validate_registry(&bad_kv).is_err());

    // 4. Compression threshold outside (0, 1) must fail.
    let bad_thr = base.replace(
        "compression_threshold = 0.38",
        "compression_threshold = 1.2",
    );
    assert_ne!(bad_thr, base);
    assert!(parse_and_validate_registry(&bad_thr).is_err());

    // 5. Empty provenance must fail.
    let bad_prov = base.replace(
        "evidence_ref = \"strata#59 pathb-step3-deploy-75342c44 (vram_preflight_nemochonk.json, smoke_results.json)\"",
        "evidence_ref = \"\"",
    );
    assert_ne!(bad_prov, base);
    assert!(parse_and_validate_registry(&bad_prov).is_err());

    // 6. slot_pin on parallel = 1 must fail.
    let bad_pin = base.replace(
        "parallel = 1\nkv_unified = false\ncache_ram = 4096",
        "parallel = 1\nkv_unified = false\nslot_pin = 0\ncache_ram = 4096",
    );
    assert_ne!(bad_pin, base);
    assert!(parse_and_validate_registry(&bad_pin).is_err());

    // 7. ctx_size exceeding native context_length (silent YaRN) must fail.
    let bad_ctx = base.replace(
        "ctx_size = 131072\nfit = \"off\"",
        "ctx_size = 2097152\nfit = \"off\"",
    );
    assert_ne!(bad_ctx, base);
    assert!(parse_and_validate_registry(&bad_ctx).is_err());

    Ok(())
}

#[test]
fn matches_all_active_models_and_derives_settings() -> Result<(), Box<dyn std::error::Error>> {
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;

    // NemoChonk
    let nemo_bytes = build_synth_gguf(&nemochonk_spec());
    let nemo_prof = read_gguf_profile_stream(Cursor::new(nemo_bytes)).map_err(|e| e.to_string())?;
    let nemo = match match_preset(
        &reg,
        &nemo_prof,
        Some("NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE"),
    ) {
        MatchOutcome::Matched(p) => p,
        other => return Err(format!("expected NemoChonk match, got {other:?}").into()),
    };
    let nemo_sec = render_models_ini_section(nemo, &reg.capabilities)?;
    assert!(nemo_sec.contains("ctx-size = 1048576"));
    assert!(nemo_sec.contains("tensor-split = 46,54"));
    assert!(nemo_sec.contains("env.LLAMA_KV_TIERED_HOT_CELLS = 131072,524288"));
    validate_models_ini(&nemo_sec).map_err(|e| e.join("; "))?;
    let nemo_h = derive_hermes_values(nemo);
    assert_eq!(nemo_h.threshold_key, "NemoChonk");
    assert_eq!(nemo_h.compression_threshold, 0.38);
    assert_eq!(nemo_h.context_length, 1_048_576);
    assert_eq!(nemo_h.slot_pin, None);

    // Exact NemoChonk KV math matches vram_preflight_nemochonk.json (816.0, 2040.0 MiB).
    let nemo_kv = estimate_kv_mib_per_gpu(&nemo_prof, nemo, &reg.capabilities, 2)
        .ok_or("expected KV estimate")?;
    assert_eq!(nemo_kv, vec![816.0, 2040.0]);

    // Qwen4-35B-A3B 262K q8_0 is LIVE (active); 131K f16 is superseded rollback ref.
    let q4_bytes = build_synth_gguf(&qwen4_35b_spec());
    let q4_prof = read_gguf_profile_stream(Cursor::new(q4_bytes)).map_err(|e| e.to_string())?;
    let q4_262 = match match_preset(
        &reg,
        &q4_prof,
        Some("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8"),
    ) {
        MatchOutcome::Matched(p) => p,
        other => return Err(format!("expected Qwen4 262k-q8 active match, got {other:?}").into()),
    };
    let q4_262_sec = render_models_ini_section(q4_262, &reg.capabilities)?;
    assert!(q4_262_sec.contains("ctx-size = 262144"));
    assert!(q4_262_sec.contains("cache-type-k = q8_0"));
    assert!(q4_262_sec.contains("cache-type-v = q8_0"));
    assert!(q4_262_sec.contains("cache-type-k-draft = f16"));
    assert!(q4_262_sec.contains("parallel = 2"));
    assert!(q4_262_sec.contains("kv-unified = true"));
    assert!(q4_262_sec.contains("tensor-split = 46,54"));
    assert!(q4_262_sec.contains("ubatch-size = 512"));
    assert!(q4_262_sec.contains("no-mmproj-offload = true"));
    assert!(!q4_262_sec.contains("LLAMA_KV_TIERED_HOT_CELLS"));
    validate_models_ini(&q4_262_sec).map_err(|e| e.join("; "))?;
    let q4_262_h = derive_hermes_values(q4_262);
    assert_eq!(q4_262_h.threshold_key, "Qwen4-35B");
    assert_eq!(q4_262_h.compression_threshold, 0.50);
    assert_eq!(q4_262_h.context_length, 262_144);
    assert_eq!(q4_262_h.slot_pin, Some(1));
    assert_eq!(
        q4_262_h.nv_lane_slot_map.as_deref(),
        Some("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8=1")
    );
    assert!(!q4_262_h.hermes_threshold_honoured);

    // Hybrid full_attention_interval=4 gives 10 trunk KV layers + 1 MTP layer, not 40.
    let q4_kv_heads = per_layer_kv_heads(&q4_prof);
    let active_layers = q4_kv_heads.iter().filter(|&&h| h > 0).count();
    assert_eq!(active_layers, 11);
    let q4_262_kv = estimate_kv_mib_per_gpu(&q4_prof, q4_262, &reg.capabilities, 2)
        .ok_or("expected Qwen4 262k KV estimate")?;
    let total_q4_262_kv: f64 = q4_262_kv.iter().sum();
    // Live boot 262K q8_0: 5/5 full-attn split (272.0 main + 68.0 indexer = 340.0/layer)
    // + 21.25 MiB DFlash2 on SYCL1 -> [1700.0, 1721.25] = 3421.25 MiB exact.
    assert_eq!(q4_262_kv, vec![1700.0, 1721.25]);
    assert!((total_q4_262_kv - 3421.25).abs() < 0.01);
    assert!(total_q4_262_kv >= 3421.25);

    // Superseded 131K f16 entry is still accessible for rollback via explicit opt-in.
    let q4 = match match_preset_with_options(
        &reg,
        &q4_prof,
        Some("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M"),
        true,
    ) {
        MatchOutcome::Matched(p) => p,
        other => return Err(format!("expected Qwen4 131k opt-in match, got {other:?}").into()),
    };
    assert_eq!(q4.status, PresetStatus::Superseded);
    let q4_sec = render_models_ini_section(q4, &reg.capabilities)?;
    assert!(q4_sec.contains("ctx-size = 131072"));
    assert!(q4_sec.contains("cache-type-k = f16"));
    assert!(q4_sec.contains("parallel = 2"));
    assert!(q4_sec.contains("kv-unified = true"));
    assert!(!q4_sec.contains("LLAMA_KV_TIERED_HOT_CELLS"));
    validate_models_ini(&q4_sec).map_err(|e| e.join("; "))?;
    let q4_h = derive_hermes_values(q4);
    assert_eq!(q4_h.threshold_key, "Qwen4-35B");
    assert_eq!(q4_h.compression_threshold, 0.50);
    assert_eq!(q4_h.slot_pin, Some(1));
    let q4_kv = estimate_kv_mib_per_gpu(&q4_prof, q4, &reg.capabilities, 2)
        .ok_or("expected Qwen4 KV estimate")?;
    let total_q4_kv: f64 = q4_kv.iter().sum();
    // Parity 131K f16 (45/55 -> 4/6 split): 256.0 main + 64.0 indexer = 320.0/layer
    // + 21.25 MiB DFlash2 on SYCL1 -> [1280.0, 1941.25] = 3221.25 MiB exact.
    assert_eq!(q4_kv, vec![1280.0, 1941.25]);
    assert!((total_q4_kv - 3221.25).abs() < 0.01);

    // Flash-Next threshold per owner
    let fn_bytes = build_synth_gguf(&flash_next_spec());
    let fn_prof = read_gguf_profile_stream(Cursor::new(fn_bytes)).map_err(|e| e.to_string())?;
    let fn_preset = match match_preset(
        &reg,
        &fn_prof,
        Some("Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS"),
    ) {
        MatchOutcome::Matched(p) => p,
        other => return Err(format!("expected Flash-Next match, got {other:?}").into()),
    };
    let fn_h = derive_hermes_values(fn_preset);
    assert_eq!(fn_h.threshold_key, "Flash-Next");
    assert_eq!(fn_h.compression_threshold, 0.57);
    assert_eq!(fn_h.context_length, 262_144);

    Ok(())
}

#[test]
fn refuses_unknown_pending_mismatch_and_unvalidated_tiered(
) -> Result<(), Box<dyn std::error::Error>> {
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;

    // Unknown model
    let unknown_prof = GgufProfile {
        arch: "llama".into(),
        block_count: 32,
        context_length: 32768,
        embedding_length: Some(4096),
        head_count: Some(32),
        head_count_kv: vec![8],
        key_length: Some(128),
        value_length: Some(128),
        full_attention_interval: None,
        expert_count: None,
        expert_used_count: None,
        nextn_predict_layers: None,
        has_indexer: false,
        indexer_key_length: None,
    };
    match match_preset(&reg, &unknown_prof, Some("mystery-7b")) {
        MatchOutcome::UnknownModel { reason } => {
            assert!(reason.contains("unknown model, no preset"));
        }
        other => return Err(format!("expected UnknownModel, got {other:?}").into()),
    }

    // Superseded preset (old Qwen4 131K f16) must be refused by default.
    let q4_bytes = build_synth_gguf(&qwen4_35b_spec());
    let q4_prof = read_gguf_profile_stream(Cursor::new(q4_bytes)).map_err(|e| e.to_string())?;
    match match_preset(&reg, &q4_prof, Some("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")) {
        MatchOutcome::Superseded { reason, .. } => {
            assert!(reason.contains("superseded"));
            assert!(reason.contains("--allow-superseded"));
        }
        other => return Err(format!("expected Superseded, got {other:?}").into()),
    }

    // Synthetic pending_qualification preset must never match as active (even with allow_superseded).
    let raw_reg = std::fs::read_to_string(repo_registry_path()).map_err(|e| e.to_string())?;
    let pend_toml = raw_reg
        .replacen(
            "id = \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\"\nstatus = \"active\"",
            "id = \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\"\nstatus = \"pending_qualification\"",
            1,
        )
        .replace(
            "superseded_by = \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\"",
            "superseded_by = \"NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE\"",
        );
    let pend_reg = parse_and_validate_registry(&pend_toml).map_err(|e| e.to_string())?;
    match match_preset_with_options(
        &pend_reg,
        &q4_prof,
        Some("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8"),
        true,
    ) {
        MatchOutcome::PendingQualification { reason, .. } => {
            assert!(reason.contains("pending_qualification"));
        }
        other => return Err(format!("expected PendingQualification, got {other:?}").into()),
    }

    // Structural mismatch (NemoChonk alias paired with qwen4exp header)
    match match_preset(
        &reg,
        &q4_prof,
        Some("NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE"),
    ) {
        MatchOutcome::StructuralMismatch { mismatches, .. } => {
            assert!(mismatches.iter().any(|m| m.starts_with("arch:")));
        }
        other => return Err(format!("expected StructuralMismatch, got {other:?}").into()),
    }

    // Tiered KV refused for qwen4exp and for nemochonk with head_count_kv != 1
    assert!(is_tiered_kv_allowed(
        &reg.capabilities,
        "nemochonk",
        NEMOCHONK_KV_HEADS
    ));
    assert!(!is_tiered_kv_allowed(&reg.capabilities, "qwen4exp", &[1]));
    assert!(!is_tiered_kv_allowed(&reg.capabilities, "nemochonk", &[2]));

    // Runtime guard in render_models_ini_section even for an in-memory tampered preset
    let mut tampered = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")
        .cloned()
        .ok_or("missing qwen4 preset")?;
    tampered.engine.tiered_kv = reg
        .models
        .iter()
        .find(|m| m.id == "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE")
        .and_then(|m| m.engine.tiered_kv.clone());
    let refused = render_models_ini_section(&tampered, &reg.capabilities);
    assert!(refused.is_err());

    Ok(())
}

#[test]
fn vram_floor_gate_matches_preflight_strict() {
    // Measured NemoChonk live boot passes >= 1536 MiB floor.
    let pass = check_vram_headroom(
        &[14395.53, 14180.71],
        true,
        256,
        Some(&[16179.0, 16224.0]),
        &[16303.0, 16303.0],
        1536.0,
    );
    assert!(pass.ok);
    assert_eq!(pass.free_vram_mib, vec![1783.5, 2043.3]);
    assert_eq!(pass.min_free_vram_mib, Some(1783.5));

    // Lower startup-free VRAM breaks the 1536 MiB floor -> refused.
    let fail_floor = check_vram_headroom(
        &[14395.53, 14180.71],
        true,
        256,
        Some(&[15500.0, 16224.0]),
        &[16303.0, 16303.0],
        1536.0,
    );
    assert!(!fail_floor.ok);
    assert!(fail_floor
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("VRAM_HEADROOM_VIOLATION"));

    // Missing VRAM peaks fail closed.
    let missing = check_vram_headroom(
        &[],
        false,
        256,
        Some(&[16179.0, 16224.0]),
        &[16303.0, 16303.0],
        1536.0,
    );
    assert!(!missing.ok);
    assert!(missing
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("VRAM_HEADROOM_MISSING"));
}

#[test]
fn cli_dry_run_and_apply_with_backup() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("cli")?;
    let gguf_path = dir
        .path()
        .join("NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE.gguf");
    std::fs::write(&gguf_path, build_synth_gguf(&nemochonk_spec()))?;

    let ini_path = dir.path().join("models.ini");
    let orig_ini = "version = 1\n\n[other-model]\nmodel = /models/other.gguf\nctx-size = 4096\n";
    std::fs::write(&ini_path, orig_ini)?;

    let hermes_path = dir.path().join("config.yaml");
    let orig_hermes = "model:\n  default: NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE\n\ncompression:\n  threshold: 0.50\n  model_thresholds:\n    NemoChonk: 0.50\n";
    std::fs::write(&hermes_path, orig_hermes)?;

    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();

    // 1. Dry-run leaves files untouched and exits 0.
    let dry = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&ini_path)?,
            "--hermes-config",
            path_str(&hermes_path)?,
        ])
        .output()?;
    assert!(
        dry.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_out = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_out.contains("STATUS: dry_run_ok"));
    assert!(dry_out.contains("ctx-size = 1048576"));
    assert!(!dry_out.contains("0xaa"));
    assert_eq!(std::fs::read_to_string(&ini_path)?, orig_ini);
    assert_eq!(std::fs::read_to_string(&hermes_path)?, orig_hermes);

    // 2. Apply writes backups and updates atomically, and is idempotent.
    let apply = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&ini_path)?,
            "--hermes-config",
            path_str(&hermes_path)?,
            "--apply",
            "--json",
        ])
        .output()?;
    assert!(
        apply.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&apply.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&apply.stdout)?;
    assert_eq!(json.get("applied").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(
        json.get("backups").and_then(|v| v.as_array()).map(Vec::len),
        Some(2)
    );

    let updated_ini = std::fs::read_to_string(&ini_path)?;
    validate_models_ini(&updated_ini).map_err(|e| e.join("; "))?;
    assert!(updated_ini.contains("[other-model]"));
    assert!(updated_ini.contains("[NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE]"));

    let updated_hermes = std::fs::read_to_string(&hermes_path)?;
    assert!(updated_hermes.contains("  context_length: 1048576"));
    assert!(updated_hermes.contains("    NemoChonk: 0.38"));

    // Idempotent re-apply produces identical content.
    let section = updated_ini
        .split("[NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE]")
        .nth(1)
        .ok_or("missing section")?;
    let rebuilt = update_models_ini(
        &updated_ini,
        "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE",
        &format!("[NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE]{section}"),
    )
    .map_err(|e| e.join("; "))?;
    assert_eq!(rebuilt, updated_ini);

    let hermes_rebuilt = update_hermes_yaml(
        &updated_hermes,
        &HermesValues {
            model_default: "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE".into(),
            context_length: 1_048_576,
            threshold_key: "NemoChonk".into(),
            compression_threshold: 0.38,
            slot_pin: None,
            nv_lane_slot_map: None,
            hermes_threshold_honoured: true,
            hermes_threshold_warning: None,
        },
    );
    assert_eq!(hermes_rebuilt, updated_hermes);

    // 3. CLI refuses VRAM floor violation with exit code 2.
    let floor_fail = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--startup-free-mib",
            "15000,16224",
            "--json",
        ])
        .output()?;
    assert_eq!(floor_fail.status.code(), Some(2));
    let vf: serde_json::Value = serde_json::from_slice(&floor_fail.stdout)?;
    assert_eq!(
        vf.get("status").and_then(|v| v.as_str()),
        Some("vram_refused")
    );

    // 4. Backup helper rejects invalid content before touching target.
    let bad_res = apply_with_backup(&ini_path, "[dup]\na=1\n[dup]\na=2\n", |s| {
        validate_models_ini(s).map_err(|e| e.join("; "))
    });
    assert!(bad_res.is_err());
    assert_eq!(std::fs::read_to_string(&ini_path)?, updated_ini);

    // 5. Header parser never reads trailing dummy bytes.
    let prof = read_gguf_profile(&gguf_path).map_err(|e| e.to_string())?;
    assert_eq!(prof.arch, "nemochonk");

    Ok(())
}

// ---------- Regression tests for PR #4419 independent review findings ----------

#[test]
fn vram_floor_cannot_be_lowered_or_bypassed_via_cli() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("vram-bypass")?;
    let q4_path = dir
        .path()
        .join("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8.gguf");
    std::fs::write(&q4_path, build_synth_gguf(&qwen4_35b_spec()))?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();

    // --min-headroom-mib below 1536, zero, negative, NaN, inf must all be refused (rc=2).
    for bad_floor in ["0.01", "0", "-10", "NaN", "inf", "1535.9", "999999"] {
        let out = Command::new(bin)
            .args([
                "inspect",
                "--registry",
                path_str(&reg_path)?,
                "--gguf",
                path_str(&q4_path)?,
                "--startup-free-mib",
                "16179,16224",
                "--peak-vram-mib",
                "14000,14000",
                "--min-headroom-mib",
                bad_floor,
                "--json",
            ])
            .output()?;
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected refusal for --min-headroom-mib {bad_floor}, stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // Raising --min-headroom-mib above 1536 is allowed and enforced.
    let raised_fail = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--startup-free-mib",
            "16179,16224",
            "--peak-vram-mib",
            "14000,14000",
            "--min-headroom-mib",
            "2500",
            "--json",
        ])
        .output()?;
    assert_eq!(raised_fail.status.code(), Some(2));
    let raised_ok = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--startup-free-mib",
            "16179,16224",
            "--peak-vram-mib",
            "13000,13000",
            "--min-headroom-mib",
            "2500",
            "--json",
        ])
        .output()?;
    assert!(raised_ok.status.success());

    // Single --peak-vram-mib on a 2-GPU ceiling must fail closed (never drop GPU 1).
    let single_gpu = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--startup-free-mib",
            "16179,16224",
            "--peak-vram-mib",
            "1000",
            "--json",
        ])
        .output()?;
    assert_eq!(single_gpu.status.code(), Some(2));

    // --peak-vram-mib 0,0 refused.
    let zero_peak = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--startup-free-mib",
            "16179,16224",
            "--peak-vram-mib",
            "0,0",
            "--json",
        ])
        .output()?;
    assert_eq!(zero_peak.status.code(), Some(2));

    // Out-of-bounds --physical-ceiling-mib refused.
    for bad_ceil in [
        "99999,99999",
        "NaN,16303",
        "inf,16303",
        "-1,16303",
        "0,16303",
    ] {
        let out = Command::new(bin)
            .args([
                "inspect",
                "--registry",
                path_str(&reg_path)?,
                "--gguf",
                path_str(&q4_path)?,
                "--physical-ceiling-mib",
                bad_ceil,
                "--startup-free-mib",
                "16179,16224",
                "--peak-vram-mib",
                "1000,1000",
                "--json",
            ])
            .output()?;
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected refusal for --physical-ceiling-mib {bad_ceil}"
        );
    }

    // Direct library call clamps tiny / NaN floor up to 1536.0.
    let clamped = check_vram_headroom(
        &[14395.53, 14180.71],
        true,
        256,
        Some(&[14400.0, 14200.0]),
        &[16303.0, 16303.0],
        0.01,
    );
    assert!(!clamped.ok);
    assert_eq!(clamped.required_headroom_mib, 1536.0);

    let clamped_nan = check_vram_headroom(
        &[14395.53, 14180.71],
        true,
        256,
        Some(&[14400.0, 14200.0]),
        &[16303.0, 16303.0],
        f64::NAN,
    );
    assert!(!clamped_nan.ok);
    assert_eq!(clamped_nan.required_headroom_mib, 1536.0);

    Ok(())
}

#[test]
fn vram_retains_measured_startup_free_and_fails_closed_when_missing(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("vram-sf")?;
    let nemo_path = dir
        .path()
        .join("NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE.gguf");
    std::fs::write(&nemo_path, build_synth_gguf(&nemochonk_spec()))?;
    let q4_path = dir
        .path()
        .join("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8.gguf");
    std::fs::write(&q4_path, build_synth_gguf(&qwen4_35b_spec()))?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();

    // NemoChonk with --peak-vram-mib override but NO --startup-free-mib must retain
    // measured_vram.startup_free_mib [16179.0, 16224.0] -> free [1479.0, 2044.0] -> refused!
    let nemo_out = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&nemo_path)?,
            "--peak-vram-mib",
            "14700,14180",
            "--json",
        ])
        .output()?;
    assert_eq!(nemo_out.status.code(), Some(2));
    let nemo_json: serde_json::Value = serde_json::from_slice(&nemo_out.stdout)?;
    assert_eq!(
        nemo_json
            .pointer("/vram_verdict/vram_basis")
            .and_then(|v| v.as_str()),
        Some("startup_free")
    );
    assert_eq!(
        nemo_json
            .pointer("/vram_verdict/free_vram_mib/0")
            .and_then(|v| v.as_f64()),
        Some(1479.0)
    );

    let fn_path = dir
        .path()
        .join("Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS.gguf");
    std::fs::write(&fn_path, build_synth_gguf(&flash_next_spec()))?;
    // Flash-Next has no measured_vram; omitting --startup-free-mib must fail closed (never assume ceiling).
    let q4_out = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&fn_path)?,
            "--peak-vram-mib",
            "14000,14000",
            "--json",
        ])
        .output()?;
    assert_eq!(q4_out.status.code(), Some(2));
    let q4_json: serde_json::Value = serde_json::from_slice(&q4_out.stdout)?;
    assert!(q4_json
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .contains("VRAM_STARTUP_FREE_MISSING"));

    Ok(())
}

#[test]
fn vram_rejects_nan_inf_negative_in_registry_and_library() -> Result<(), String> {
    let base = std::fs::read_to_string(repo_registry_path()).map_err(|e| e.to_string())?;

    let cases = [
        (
            "startup_free_mib = [16179.0, 16224.0]",
            "startup_free_mib = [nan, 16224.0]",
        ),
        (
            "startup_free_mib = [16179.0, 16224.0]",
            "startup_free_mib = [inf, 16224.0]",
        ),
        (
            "startup_free_mib = [16179.0, 16224.0]",
            "startup_free_mib = [-10.0, 16224.0]",
        ),
        (
            "peak_vram_mib = [14395.53, 14180.71]",
            "peak_vram_mib = [nan, 14180.71]",
        ),
        (
            "physical_vram_ceiling_mib = [16303.0, 16303.0]",
            "physical_vram_ceiling_mib = [99999.0, 16303.0]",
        ),
        ("vram_floor_mib = 1536.0", "vram_floor_mib = nan"),
        ("temp = 1.0", "temp = nan"),
        ("spec_draft_p_min = 0.35", "spec_draft_p_min = -0.1"),
    ];
    for (needle, repl) in cases {
        let mutated = base.replace(needle, repl);
        assert_ne!(mutated, base, "replacement failed for {needle}");
        assert!(
            parse_and_validate_registry(&mutated).is_err(),
            "expected registry rejection for {repl}"
        );
    }

    // Library must never discard NaN via f64::min(NaN, 16303.0).
    let nan_sf = check_vram_headroom(
        &[1000.0, 1000.0],
        true,
        256,
        Some(&[f64::NAN, 16224.0]),
        &[16303.0, 16303.0],
        1536.0,
    );
    assert!(!nan_sf.ok);
    let nan_ceil = check_vram_headroom(
        &[1000.0, 1000.0],
        true,
        256,
        Some(&[16179.0, 16224.0]),
        &[f64::NAN, 16303.0],
        1536.0,
    );
    assert!(!nan_ceil.ok);

    Ok(())
}

#[test]
fn rejects_newline_control_and_charset_injection_in_registry_and_render(
) -> Result<(), Box<dyn std::error::Error>> {
    let base = std::fs::read_to_string(repo_registry_path())?;
    let dir = TempDir::new("inj")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");

    // 1. Exact review exploit: newline injection in Qwen4 env value smuggling tiered KV.
    let inj_toml = base.replace(
        "OMP_WAIT_POLICY = \"active\"",
        "OMP_WAIT_POLICY = \"active\\nenv.LLAMA_KV_TIERED_HOT_CELLS = 131072,524288\"",
    );
    assert_ne!(inj_toml, base);
    assert!(parse_and_validate_registry(&inj_toml).is_err());

    let inj_path = dir.path().join("inj.toml");
    std::fs::write(&inj_path, &inj_toml)?;
    let check = Command::new(bin)
        .args(["check", "--registry", path_str(&inj_path)?, "--json"])
        .output()?;
    assert_eq!(check.status.code(), Some(2));
    let cj: serde_json::Value = serde_json::from_slice(&check.stdout)?;
    assert_eq!(cj.get("ok").and_then(|v| v.as_bool()), Some(false));

    // 2. Control chars, brackets, '=', invalid env key charset, case-insensitive tiered KV key.
    let bad_cases = [
        (
            "OMP_WAIT_POLICY = \"active\"",
            "OMP_WAIT_POLICY = \"active\\rfoo\"",
        ),
        (
            "OMP_WAIT_POLICY = \"active\"",
            "OMP_WAIT_POLICY = \"active\\u0000foo\"",
        ),
        (
            "GGML_SYCL_FASTPATH_REPORT = \"1\"",
            "GGML_SYCL_FASTPATH_REPORT = \"1\"\nllama_kv_tiered_hot_cells = \"65536,65536\"",
        ),
        (
            "GGML_SYCL_FASTPATH_REPORT = \"1\"",
            "GGML_SYCL_FASTPATH_REPORT = \"1\"\n\"BAD=KEY\" = \"1\"",
        ),
        (
            "GGML_SYCL_FASTPATH_REPORT = \"1\"",
            "GGML_SYCL_FASTPATH_REPORT = \"1\"\n\"[EVIL]\" = \"1\"",
        ),
        (
            "threshold_key = \"NemoChonk\"",
            "threshold_key = \"NemoChonk: 0.99\"",
        ),
        (
            "id = \"NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE\"",
            "id = \"NemoChonk]bad[\"",
        ),
    ];
    for (needle, repl) in bad_cases {
        let mut_toml = base.replace(needle, repl);
        assert_ne!(mut_toml, base, "replacement failed for {needle}");
        assert!(
            parse_and_validate_registry(&mut_toml).is_err(),
            "expected rejection for {repl}"
        );
    }

    // 3. Defense-in-depth in render_models_ini_section for an in-memory tampered preset.
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;
    let mut tampered = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")
        .cloned()
        .ok_or("missing qwen4 preset")?;
    tampered.engine.env.insert(
        "OMP_WAIT_POLICY".into(),
        "active\nenv.LLAMA_KV_TIERED_HOT_CELLS = 131072,524288".into(),
    );
    assert!(render_models_ini_section(&tampered, &reg.capabilities).is_err());

    let mut tampered_lc = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")
        .cloned()
        .ok_or("missing qwen4 preset")?;
    tampered_lc
        .engine
        .env
        .insert("llama_kv_tiered_hot_cells".into(), "131072,131072".into());
    assert!(render_models_ini_section(&tampered_lc, &reg.capabilities).is_err());

    // 4. Safe quoting for special characters (while bare simple values stay bare).
    assert_eq!(format_ini_env_value("K", "active")?, "active");
    assert_eq!(
        format_ini_env_value("K", "a b #c \"d\"")?,
        "\"a b #c \\\"d\\\"\""
    );
    assert!(format_ini_env_value("K", "bad\nline").is_err());

    Ok(())
}

#[cfg(unix)]
#[test]
fn apply_preserves_mode_avoids_backup_collision_refuses_symlink_and_cleans_tmp(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("apply-hardening")?;
    let gguf_path = dir
        .path()
        .join("NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE.gguf");
    std::fs::write(&gguf_path, build_synth_gguf(&nemochonk_spec()))?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();

    // 1. Mode 0o600 preserved on target AND backup (never widened to 0o644).
    let ini_path = dir.path().join("models.ini");
    let orig_ini = "version = 1\n\n[other]\nmodel = /models/other.gguf\n";
    std::fs::write(&ini_path, orig_ini)?;
    std::fs::set_permissions(&ini_path, std::fs::Permissions::from_mode(0o600))?;

    let first = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&ini_path)?,
            "--apply",
            "--json",
        ])
        .output()?;
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let mode_after = std::fs::symlink_metadata(&ini_path)?.permissions().mode() & 0o777;
    assert_eq!(mode_after, 0o600, "target mode widened to {mode_after:#o}");

    let j1: serde_json::Value = serde_json::from_slice(&first.stdout)?;
    let bak1 = j1
        .pointer("/backups/0")
        .and_then(|v| v.as_str())
        .ok_or("missing backup 1")?;
    let bak1_mode = std::fs::symlink_metadata(bak1)?.permissions().mode() & 0o777;
    assert_eq!(bak1_mode, 0o600, "backup mode widened to {bak1_mode:#o}");
    assert_eq!(std::fs::read_to_string(bak1)?, orig_ini);

    // 2. Second --apply immediately (within the same second) must NOT clobber backup 1.
    let second = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&ini_path)?,
            "--apply",
            "--json",
        ])
        .output()?;
    assert!(second.status.success());
    let j2: serde_json::Value = serde_json::from_slice(&second.stdout)?;
    let bak2 = j2
        .pointer("/backups/0")
        .and_then(|v| v.as_str())
        .ok_or("missing backup 2")?;
    assert_ne!(bak1, bak2, "same-second backup collision!");
    assert_eq!(std::fs::read_to_string(bak1)?, orig_ini);
    assert!(std::fs::read_to_string(bak2)?.contains("[NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE]"));

    // 3. Symlink target is refused; symlink stays symlink and real target stays untouched.
    let real_target = dir.path().join("real-models.ini");
    std::fs::write(&real_target, orig_ini)?;
    let sym_target = dir.path().join("sym-models.ini");
    std::os::unix::fs::symlink(&real_target, &sym_target)?;

    let sym_res = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&sym_target)?,
            "--apply",
            "--json",
        ])
        .output()?;
    assert!(!sym_res.status.success());
    let sym_json: serde_json::Value = serde_json::from_slice(&sym_res.stdout)?;
    assert!(
        sym_json
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .contains("refusing symlink target"),
        "expected 'refusing symlink target' message, got: {sym_json}"
    );
    assert!(std::fs::symlink_metadata(&sym_target)?
        .file_type()
        .is_symlink());
    assert_eq!(std::fs::read_to_string(&real_target)?, orig_ini);

    // 4. No stray temp files left behind.
    let stray: Vec<_> = std::fs::read_dir(dir.path())?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(stray.is_empty(), "leftover temp files: {stray:?}");

    Ok(())
}

#[cfg(unix)]
#[test]
fn apply_multifile_rolls_back_on_second_file_failure() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("multifile-rollback")?;
    let ini_path = dir.path().join("models.ini");
    let orig_ini = "version = 1\n\n[other]\nmodel = /models/other.gguf\n";
    std::fs::write(&ini_path, orig_ini)?;

    let ro_dir = dir.path().join("readonly");
    std::fs::create_dir(&ro_dir)?;
    let hermes_path = ro_dir.join("config.yaml");
    let orig_hermes =
        "model:\n  context_length: 4096\ncompression:\n  model_thresholds:\n    NemoChonk: 0.50\n";
    std::fs::write(&hermes_path, orig_hermes)?;
    // Make parent directory read-only so backup creation for the second file fails.
    std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555))?;

    let gguf_path = dir
        .path()
        .join("NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE.gguf");
    std::fs::write(&gguf_path, build_synth_gguf(&nemochonk_spec()))?;

    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let res = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&ini_path)?,
            "--hermes-config",
            path_str(&hermes_path)?,
            "--apply",
            "--json",
        ])
        .output()?;

    // Restore permissions so assertions/cleanup are straightforward regardless of uid.
    let _ = std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755));

    // On root/CAP_DAC_OVERRIDE environments, skip the permission-failure assertion cleanly.
    if res.status.success() {
        return Ok(());
    }
    assert_eq!(
        std::fs::read_to_string(&ini_path)?,
        orig_ini,
        "models.ini was mutated despite second-file failure!"
    );
    assert_eq!(std::fs::read_to_string(&hermes_path)?, orig_hermes);

    // Phase-2 rollback also checks duplicate target rejection.
    let ini_v = |s: &str| validate_models_ini(s).map_err(|e| e.join("; "));
    let dup = apply_files_with_backup(&[
        ApplyItem {
            target: &ini_path,
            content: orig_ini,
            validator: &ini_v,
        },
        ApplyItem {
            target: &ini_path,
            content: orig_ini,
            validator: &ini_v,
        },
    ]);
    assert!(dup.is_err());

    Ok(())
}

/// Kills mutant `M3a_skip_post_write_revalidation_only`:
/// verifies that the validator is called a second time AFTER writing to disk and that
/// a post-write validation failure rolls the target back from its backup.
#[test]
fn apply_post_write_revalidation_failure_rolls_back_from_backup(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("post-write-reval")?;
    let target = dir.path().join("models.ini");
    let orig = "version = 1\n\n[a]\nmodel = /models/a.gguf\n";
    let next = "version = 1\n\n[a]\nmodel = /models/b.gguf\n";
    std::fs::write(&target, orig)?;
    #[cfg(unix)]
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))?;

    let calls = Cell::new(0usize);
    let res = apply_with_backup(&target, next, |s| {
        let n = calls.get() + 1;
        calls.set(n);
        validate_models_ini(s).map_err(|e| e.join("; "))?;
        if n >= 2 {
            Err("simulated post-write corruption".into())
        } else {
            Ok(())
        }
    });

    assert!(res.is_err(), "expected post-write validation failure");
    assert_eq!(
        calls.get(),
        2,
        "validator must be invoked both pre-write and post-write"
    );
    let err_msg = res.err().unwrap_or_default();
    assert!(err_msg.contains("post-write validation failed"));
    assert!(err_msg.contains("rolled back"));
    assert_eq!(
        std::fs::read_to_string(&target)?,
        orig,
        "target must be rolled back to original content after post-write failure"
    );
    #[cfg(unix)]
    {
        let mode = std::fs::symlink_metadata(&target)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    Ok(())
}

#[test]
fn vram_unrounded_floor_boundary_and_ubatch_scaling_and_split_mode(
) -> Result<(), Box<dyn std::error::Error>> {
    // True free 1535.96 MiB rounds to 1536.0 but MUST fail strict >= 1536.0 MiB floor.
    let edge = check_vram_headroom(
        &[14643.04, 14000.0],
        true,
        256,
        Some(&[16179.0, 16224.0]),
        &[16303.0, 16303.0],
        1536.0,
    );
    assert!(!edge.ok, "1535.96 MiB must fail strict 1536.0 MiB floor");
    assert!(edge
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("1535.96 MiB < 1536.00 MiB"));

    // Measured ubatch scaling: +1024 GPU 0, +512 peer per 256-token step.
    let scaled = scale_measured_peaks(&[12000.0, 11000.0], 256, 512);
    assert_eq!(scaled, vec![13024.0, 11512.0]);
    assert_eq!(
        scale_measured_peaks(&[12000.0, 11000.0], 512, 256),
        vec![12000.0, 11000.0]
    );

    // split_mode = "none" puts all KV on GPU 0; split_mode = "tensor" splits proportionally.
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;
    let q4_prof = read_gguf_profile_stream(Cursor::new(build_synth_gguf(&qwen4_35b_spec())))
        .map_err(|e| e.to_string())?;
    let mut q4_none = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")
        .cloned()
        .ok_or("missing qwen4")?;
    q4_none.engine.split_mode = "none".into();
    let kv_none =
        estimate_kv_mib_per_gpu(&q4_prof, &q4_none, &reg.capabilities, 2).ok_or("expected kv")?;
    // 10 * 320.0 = 3200.0 on GPU 0; DFlash2 21.25 stays on explicit spec_draft_device=SYCL1.
    assert_eq!(kv_none, vec![3200.0, 21.25]);

    let mut q4_tensor = q4_none.clone();
    q4_tensor.engine.split_mode = "tensor".into();
    q4_tensor.engine.tensor_split = Some(vec![50, 50]);
    let kv_tensor =
        estimate_kv_mib_per_gpu(&q4_prof, &q4_tensor, &reg.capabilities, 2).ok_or("expected kv")?;
    assert_eq!(kv_tensor, vec![1600.0, 1621.25]);

    Ok(())
}

fn parse_ini_kv_map(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with(';')
            || line.starts_with('[')
        {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| format!("malformed INI line: {line}"))?;
        map.insert(k.trim().to_owned(), v.trim().to_owned());
    }
    Ok(map)
}

fn ini_values_equal(key: &str, a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if matches!(
        key,
        "temp"
            | "top-p"
            | "min-p"
            | "presence-penalty"
            | "repeat-penalty"
            | "spec-draft-p-min"
            | "moe-cache-cpu-share"
    ) {
        if let (Ok(fa), Ok(fb)) = (a.parse::<f64>(), b.parse::<f64>()) {
            return (fa - fb).abs() <= 1e-12;
        }
    }
    false
}

#[test]
fn flash_next_preset_synced_with_models_d_ini() -> Result<(), Box<dyn std::error::Error>> {
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;
    let fn_preset = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS")
        .ok_or("missing flash-next preset")?;
    let rendered = render_models_ini_section(fn_preset, &reg.capabilities)?;
    validate_models_ini(&rendered).map_err(|e| e.join("; "))?;

    let live_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../deploy/models.d/Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS.256k.ini");
    let live_text = std::fs::read_to_string(&live_path)?;
    let live_map = parse_ini_kv_map(&live_text)?;
    let rendered_map = parse_ini_kv_map(&rendered)?;

    assert_eq!(live_map.len(), 69, "expected all 69 live Flash-Next keys");
    let live_keys: Vec<_> = live_map.keys().cloned().collect();
    let rendered_keys: Vec<_> = rendered_map.keys().cloned().collect();
    assert_eq!(
        rendered_keys, live_keys,
        "rendered Flash-Next key set drifted from models.d/.256k.ini"
    );
    for (k, lv) in &live_map {
        let rv = rendered_map
            .get(k)
            .ok_or_else(|| format!("missing key '{k}' in rendered section"))?;
        assert!(
            ini_values_equal(k, rv, lv),
            "value mismatch for Flash-Next key '{k}': rendered='{rv}', live='{lv}'"
        );
    }
    Ok(())
}

#[test]
fn hermes_yaml_inline_comment_precision_and_structural_validator(
) -> Result<(), Box<dyn std::error::Error>> {
    let input = "model: # owner config\n  default: NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE\n\ncompression: # auto\n  model_thresholds: # per model\n    FooNemoChonk: 0.99\n    NemoChonk: 0.50\n";
    let vals = HermesValues {
        model_default: "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE".into(),
        context_length: 1_048_576,
        threshold_key: "NemoChonk".into(),
        compression_threshold: 0.375,
        slot_pin: None,
        nv_lane_slot_map: None,
        hermes_threshold_honoured: true,
        hermes_threshold_warning: None,
    };
    let updated = update_hermes_yaml(input, &vals);
    assert_eq!(
        updated.lines().filter(|l| l.starts_with("model:")).count(),
        1,
        "must not duplicate root model: block"
    );
    assert!(updated.contains("    FooNemoChonk: 0.99"));
    assert!(
        updated.contains("    NemoChonk: 0.375"),
        "must preserve >2 decimal precision: {updated}"
    );
    validate_hermes_yaml(&updated, &vals)?;

    // Global substring / comment / wrong-section / prefix-key spoofs must fail validation.
    let comment_spoof = "# context_length: 1048576\n# NemoChonk: 0.375\nmodel:\n  default: x\ncompression:\n  model_thresholds:\n    FooNemoChonk: 0.375\n";
    assert!(validate_hermes_yaml(comment_spoof, &vals).is_err());

    let dup_model = "model:\n  context_length: 1048576\nmodel:\n  other: 1\ncompression:\n  model_thresholds:\n    NemoChonk: 0.375\n";
    assert!(validate_hermes_yaml(dup_model, &vals).is_err());

    Ok(())
}

#[test]
fn registry_rejects_alias_collision_across_all_statuses() -> Result<(), String> {
    let base = std::fs::read_to_string(repo_registry_path()).map_err(|e| e.to_string())?;
    let collided = base.replace(
        "aliases = [\n  \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\",\n  \"Qwen4-35B-A3B-Unbound-Q4_K_M-Paired-00001-of-00002\",\n]",
        "aliases = [\n  \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\",\n  \"Qwen4-35B-A3B-Unbound-Q4_K_M-Paired-00001-of-00002\",\n  \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M\",\n]",
    );
    assert_ne!(collided, base);
    assert!(parse_and_validate_registry(&collided).is_err());
    Ok(())
}

#[test]
fn gguf_header_rejects_hostile_and_malformed_inputs() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Bad magic
    assert!(read_gguf_profile_stream(Cursor::new(b"NOPE01234567890123456789")).is_err());

    // 2. Truncated 10 bytes
    assert!(read_gguf_profile_stream(Cursor::new(b"GGUF\x03\x00\x00\x00\x00\x00")).is_err());

    // 3. kv_count = u64::MAX
    let mut kv_huge = Vec::new();
    kv_huge.extend_from_slice(b"GGUF");
    kv_huge.extend_from_slice(&3u32.to_le_bytes());
    kv_huge.extend_from_slice(&0u64.to_le_bytes());
    kv_huge.extend_from_slice(&u64::MAX.to_le_bytes());
    assert!(read_gguf_profile_stream(Cursor::new(kv_huge)).is_err());

    // 4. str_len = u64::MAX
    let mut str_huge = Vec::new();
    str_huge.extend_from_slice(b"GGUF");
    str_huge.extend_from_slice(&3u32.to_le_bytes());
    str_huge.extend_from_slice(&0u64.to_le_bytes());
    str_huge.extend_from_slice(&1u64.to_le_bytes());
    str_huge.extend_from_slice(&u64::MAX.to_le_bytes());
    assert!(read_gguf_profile_stream(Cursor::new(str_huge)).is_err());

    // 5. Unsupported GGUF version = 999
    let mut v999 = build_synth_gguf(&nemochonk_spec());
    if let Some(slot) = v999.get_mut(4..8) {
        slot.copy_from_slice(&999u32.to_le_bytes());
    }
    assert!(read_gguf_profile_stream(Cursor::new(v999)).is_err());

    // 6. Implausible tensor_count = u64::MAX
    let mut t_huge = build_synth_gguf(&nemochonk_spec());
    if let Some(slot) = t_huge.get_mut(8..16) {
        slot.copy_from_slice(&u64::MAX.to_le_bytes());
    }
    assert!(read_gguf_profile_stream(Cursor::new(t_huge)).is_err());

    // 7. Nested array depth 2
    let mut nested = Vec::new();
    let mut kv = Vec::new();
    push_str(&mut kv, "bad.nested");
    kv.extend_from_slice(&9u32.to_le_bytes()); // outer array
    kv.extend_from_slice(&9u32.to_le_bytes()); // elem = array
    kv.extend_from_slice(&1u64.to_le_bytes()); // len 1
    kv.extend_from_slice(&9u32.to_le_bytes()); // inner array
    kv.extend_from_slice(&4u32.to_le_bytes());
    kv.extend_from_slice(&1u64.to_le_bytes());
    kv.extend_from_slice(&0u32.to_le_bytes());
    nested.extend_from_slice(b"GGUF");
    nested.extend_from_slice(&3u32.to_le_bytes());
    nested.extend_from_slice(&0u64.to_le_bytes());
    nested.extend_from_slice(&1u64.to_le_bytes());
    nested.extend_from_slice(&kv);
    assert!(read_gguf_profile_stream(Cursor::new(nested)).is_err());

    // 8. Directory rejected cleanly as non-regular file.
    let dir = TempDir::new("gguf-dir")?;
    let dir_err = read_gguf_profile(dir.path())
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(dir_err.contains("not a regular file"), "got: {dir_err}");

    // 9. head_count_kv array before block_count fails closed.
    let mut reversed_kv = Vec::new();
    push_kv_str(&mut reversed_kv, "general.architecture", "nemochonk");
    push_kv_u32_array(
        &mut reversed_kv,
        "nemochonk.attention.head_count_kv",
        NEMOCHONK_KV_HEADS,
    );
    push_kv_u32(&mut reversed_kv, "nemochonk.block_count", 41);
    push_kv_u64(&mut reversed_kv, "nemochonk.context_length", 1_048_576);
    let mut rev_buf = Vec::new();
    rev_buf.extend_from_slice(b"GGUF");
    rev_buf.extend_from_slice(&3u32.to_le_bytes());
    rev_buf.extend_from_slice(&0u64.to_le_bytes());
    rev_buf.extend_from_slice(&4u64.to_le_bytes());
    rev_buf.extend_from_slice(&reversed_kv);
    assert!(read_gguf_profile_stream(Cursor::new(rev_buf)).is_err());

    Ok(())
}

#[test]
fn ini_bracket_whitespace_case_insensitive_and_json_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    // Trimmed bracket whitespace updates in place without duplicate section.
    let spaced = "version = 1\n\n[ NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE ]\nmodel = /old.gguf\n";
    let new_sec = "[NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE]\nmodel = /new.gguf\n";
    let updated = update_models_ini(spaced, "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE", new_sec)
        .map_err(|e| e.join("; "))?;
    assert!(updated.contains("model = /new.gguf"));
    assert!(!updated.contains("model = /old.gguf"));
    assert_eq!(updated.matches('[').count(), 1);

    // Case-insensitive duplicate sections fail validation.
    let dup_case = "[MyModel]\na = 1\n[mymodel]\nb = 2\n";
    assert!(validate_models_ini(dup_case).is_err());

    // Early CLI errors emit valid JSON under --json.
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let bad_cli = Command::new(bin)
        .args(["inspect", "--json", "--unknown-flag"])
        .output()?;
    assert_eq!(bad_cli.status.code(), Some(2));
    let j: serde_json::Value = serde_json::from_slice(&bad_cli.stdout)?;
    assert_eq!(j.get("ok").and_then(|v| v.as_bool()), Some(false));

    // CLI refusals for unknown_model, pending_qualification, and structural_mismatch.
    let dir = TempDir::new("cli-refusals")?;
    let reg_path = repo_registry_path();
    let q4_path = dir.path().join("unknown-model-xyz.gguf");
    std::fs::write(&q4_path, build_synth_gguf(&qwen4_35b_spec()))?;

    let unk = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--json",
        ])
        .output()?;
    assert_eq!(unk.status.code(), Some(2));
    let uj: serde_json::Value = serde_json::from_slice(&unk.stdout)?;
    assert_eq!(
        uj.get("status").and_then(|v| v.as_str()),
        Some("unknown_model")
    );

    let sup = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--name",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M",
            "--json",
        ])
        .output()?;
    assert_eq!(sup.status.code(), Some(2));
    let sj: serde_json::Value = serde_json::from_slice(&sup.stdout)?;
    assert_eq!(
        sj.get("status").and_then(|v| v.as_str()),
        Some("superseded")
    );

    let pend_reg_path = dir.path().join("pending-reg.toml");
    let raw_reg = std::fs::read_to_string(&reg_path)?;
    let pend_toml = raw_reg
        .replacen(
            "id = \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\"\nstatus = \"active\"",
            "id = \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\"\nstatus = \"pending_qualification\"",
            1,
        )
        .replace(
            "superseded_by = \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\"",
            "superseded_by = \"NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE\"",
        );
    std::fs::write(&pend_reg_path, pend_toml)?;
    let pend = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&pend_reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--name",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "--allow-superseded",
            "--json",
        ])
        .output()?;
    assert_eq!(pend.status.code(), Some(2));
    let pj: serde_json::Value = serde_json::from_slice(&pend.stdout)?;
    assert_eq!(
        pj.get("status").and_then(|v| v.as_str()),
        Some("pending_qualification")
    );

    let mis = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--name",
            "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE",
            "--json",
        ])
        .output()?;
    assert_eq!(mis.status.code(), Some(2));
    let mj: serde_json::Value = serde_json::from_slice(&mis.stdout)?;
    assert_eq!(
        mj.get("status").and_then(|v| v.as_str()),
        Some("structural_mismatch")
    );

    Ok(())
}

// ---------- Round-3 regression tests (PR #4419 r2 review findings) ----------

#[test]
fn r3_unicode_format_bidi_split_mode_prefix_and_case_dup_env_rejected(
) -> Result<(), Box<dyn std::error::Error>> {
    let base = std::fs::read_to_string(repo_registry_path())?;
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;

    // 1. Unicode line/paragraph separators, NEL, bidi overrides/isolates, zero-width, soft hyphen, BOM.
    for esc in [
        "\\u2028", "\\u2029", "\\u0085", "\\u202e", "\\u2066", "\\u200b", "\\u00ad", "\\ufeff",
    ] {
        let mut_env = base.replace(
            "OMP_WAIT_POLICY = \"active\"",
            &format!(
                "OMP_WAIT_POLICY = \"active{esc}env.LLAMA_KV_TIERED_HOT_CELLS = 131072,524288\""
            ),
        );
        assert_ne!(mut_env, base);
        assert!(
            parse_and_validate_registry(&mut_env).is_err(),
            "expected registry rejection for {esc} in env value"
        );

        let mut_split = base.replace(
            "split_mode = \"layer\"",
            &format!("split_mode = \"layer{esc}evil\""),
        );
        assert_ne!(mut_split, base);
        assert!(
            parse_and_validate_registry(&mut_split).is_err(),
            "expected registry rejection for {esc} in split_mode"
        );

        let mut_alias = base.replace(
            "\"NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE-MTP\"",
            &format!("\"NemoChonk{esc}alias\""),
        );
        assert_ne!(mut_alias, base);
        assert!(
            parse_and_validate_registry(&mut_alias).is_err(),
            "expected registry rejection for {esc} in alias"
        );
    }

    // 2. Strict split_mode enum + token field checks (no comment injection, no unknown fallback).
    for bad_split in ["layer # evil", "row", "LAYER ", "layer;bad"] {
        let mut_s = base.replace(
            "split_mode = \"layer\"",
            &format!("split_mode = \"{bad_split}\""),
        );
        assert!(
            parse_and_validate_registry(&mut_s).is_err(),
            "expected rejection for split_mode='{bad_split}'"
        );
        assert!(parse_split_mode(bad_split).is_none());
    }
    let mut bad_preset = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")
        .cloned()
        .ok_or("missing qwen4")?;
    bad_preset.engine.split_mode = "row".into();
    assert!(render_models_ini_section(&bad_preset, &reg.capabilities).is_err());
    let q4_prof = read_gguf_profile_stream(Cursor::new(build_synth_gguf(&qwen4_35b_spec())))
        .map_err(|e| e.to_string())?;
    assert!(
        estimate_kv_mib_per_gpu(&q4_prof, &bad_preset, &reg.capabilities, 2).is_none(),
        "unknown split_mode must return None rather than falling back to layer"
    );

    // Mismatched tensor_split length must return None (no silent uniform fallback).
    let mut bad_ts = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")
        .cloned()
        .ok_or("missing qwen4")?;
    bad_ts.engine.tensor_split = Some(vec![100]);
    assert!(
        estimate_kv_mib_per_gpu(&q4_prof, &bad_ts, &reg.capabilities, 2).is_none(),
        "mismatched tensor_split length must return None"
    );

    // Inline comment in token field rejected.
    let bad_fit = base.replace("fit = \"off\"", "fit = \"off # evil\"");
    assert!(parse_and_validate_registry(&bad_fit).is_err());

    // 3. LLAMA_KV_TIERED_* prefix check (case-insensitive after trim).
    assert!(is_tiered_kv_env_key("LLAMA_KV_TIERED_ENABLE"));
    assert!(is_tiered_kv_env_key("  llama_kv_tiered_x  "));
    assert!(!is_tiered_kv_env_key("OMP_WAIT_POLICY"));
    let prefix_smuggle = base.replace(
        "GGML_SYCL_FASTPATH_REPORT = \"1\"\nGGML_SYCL_OP_DISABLE",
        "GGML_SYCL_FASTPATH_REPORT = \"1\"\nllama_kv_tiered_x = \"1\"\nGGML_SYCL_OP_DISABLE",
    );
    assert_ne!(prefix_smuggle, base);
    assert!(parse_and_validate_registry(&prefix_smuggle).is_err());

    let mut tampered_prefix = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")
        .cloned()
        .ok_or("missing qwen4")?;
    tampered_prefix
        .engine
        .env
        .insert("Llama_Kv_Tiered_Custom".into(), "1".into());
    assert!(render_models_ini_section(&tampered_prefix, &reg.capabilities).is_err());

    // 4. Duplicate env keys differing only by case rejected by check & render.
    let dup_env = base.replace(
        "GGML_SYCL_FASTPATH_REPORT = \"1\"",
        "GGML_SYCL_FASTPATH_REPORT = \"1\"\nggml_sycl_fastpath_report = \"0\"",
    );
    assert_ne!(dup_env, base);
    assert!(parse_and_validate_registry(&dup_env).is_err());

    let dir = TempDir::new("r3-check")?;
    let dup_path = dir.path().join("dup-env.toml");
    std::fs::write(&dup_path, &dup_env)?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let check_out = Command::new(bin)
        .args(["check", "--registry", path_str(&dup_path)?, "--json"])
        .output()?;
    assert_eq!(check_out.status.code(), Some(2));

    // 5. indexer_chunk_q = 0 rejected.
    let bad_chunk = base.replace("indexer_chunk_q = 32", "indexer_chunk_q = 0");
    assert_ne!(bad_chunk, base);
    assert!(parse_and_validate_registry(&bad_chunk).is_err());
    let mut bad_tkv = reg
        .models
        .iter()
        .find(|m| m.id == "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE")
        .cloned()
        .ok_or("missing nemochonk")?;
    if let Some(tkv) = bad_tkv.engine.tiered_kv.as_mut() {
        tkv.indexer_chunk_q = Some(0);
    }
    assert!(render_models_ini_section(&bad_tkv, &reg.capabilities).is_err());

    // 6. Control char in GGUF arch is rejected and escaped in plain-text error output.
    let mut ctrl_kv = Vec::new();
    push_kv_str(&mut ctrl_kv, "general.architecture", "qwen4\x1b[31mexp");
    let mut ctrl_buf = Vec::new();
    ctrl_buf.extend_from_slice(b"GGUF");
    ctrl_buf.extend_from_slice(&3u32.to_le_bytes());
    ctrl_buf.extend_from_slice(&0u64.to_le_bytes());
    ctrl_buf.extend_from_slice(&1u64.to_le_bytes());
    ctrl_buf.extend_from_slice(&ctrl_kv);
    let ctrl_gguf = dir.path().join("ctrl-arch.gguf");
    std::fs::write(&ctrl_gguf, &ctrl_buf)?;
    let ctrl_out = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&repo_registry_path())?,
            "--gguf",
            path_str(&ctrl_gguf)?,
        ])
        .output()?;
    assert_eq!(ctrl_out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&ctrl_out.stderr);
    assert!(
        !stderr.contains('\x1b'),
        "raw ESC leaked in stderr: {stderr:?}"
    );
    assert!(
        stderr.contains("\\u{1b}"),
        "expected escaped control char in stderr: {stderr}"
    );

    Ok(())
}

#[cfg(unix)]
#[test]
fn r3_fifo_symlink_parent_hardlink_and_swap_race_refused() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = TempDir::new("r3-fs-hardening")?;
    let gguf_path = dir
        .path()
        .join("NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE.gguf");
    std::fs::write(&gguf_path, build_synth_gguf(&nemochonk_spec()))?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let orig_ini = "version = 1\n\n[other]\nmodel = /models/other.gguf\n";

    // 1. FIFO target must return immediately (never hang), guarded by a 3s timeout thread.
    let fifo_path = dir.path().join("models.fifo");
    let mkfifo = Command::new("mkfifo").arg(&fifo_path).status()?;
    assert!(mkfifo.success(), "mkfifo failed");
    let (tx, rx) = std::sync::mpsc::channel();
    let bin_s = bin.to_owned();
    let reg_s = reg_path.clone();
    let gguf_s = gguf_path.clone();
    let fifo_s = fifo_path.clone();
    let handle = std::thread::spawn(move || {
        let out = Command::new(bin_s)
            .args([
                "inspect",
                "--registry",
                reg_s.to_str().unwrap_or(""),
                "--gguf",
                gguf_s.to_str().unwrap_or(""),
                "--models-ini",
                fifo_s.to_str().unwrap_or(""),
                "--apply",
                "--json",
            ])
            .output();
        let _ = tx.send(out);
    });
    let fifo_out = rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .map_err(|_| "FIFO target caused model-presets to hang past 3s!")??;
    let _ = handle.join();
    assert_eq!(fifo_out.status.code(), Some(2));
    let fj: serde_json::Value = serde_json::from_slice(&fifo_out.stdout)?;
    assert!(
        fj.get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .contains("refusing non-regular target"),
        "unexpected FIFO refusal: {fj}"
    );

    // 2. Symlink target refused even on dry-run (never followed).
    let real_ini = dir.path().join("real.ini");
    std::fs::write(&real_ini, orig_ini)?;
    let sym_ini = dir.path().join("sym.ini");
    std::os::unix::fs::symlink(&real_ini, &sym_ini)?;
    let sym_dry = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&sym_ini)?,
            "--json",
        ])
        .output()?;
    assert_eq!(sym_dry.status.code(), Some(2));
    let sdj: serde_json::Value = serde_json::from_slice(&sym_dry.stdout)?;
    assert!(sdj
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .contains("refusing symlink target"));

    // 3. Symlinked parent directory refused on both dry-run and --apply; real file untouched.
    let real_dir = dir.path().join("realdir");
    std::fs::create_dir(&real_dir)?;
    let nested_ini = real_dir.join("models.ini");
    std::fs::write(&nested_ini, orig_ini)?;
    let link_dir = dir.path().join("linkdir");
    std::os::unix::fs::symlink(&real_dir, &link_dir)?;
    let via_link = link_dir.join("models.ini");
    let parent_res = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&via_link)?,
            "--apply",
            "--json",
        ])
        .output()?;
    assert_eq!(parent_res.status.code(), Some(2));
    let pj: serde_json::Value = serde_json::from_slice(&parent_res.stdout)?;
    assert!(
        pj.get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .contains("refusing symlinked parent directory"),
        "unexpected parent-dir symlink refusal: {pj}"
    );
    assert_eq!(std::fs::read_to_string(&nested_ini)?, orig_ini);

    // 4. Hardlinked target refused; hardlink remains intact and unmodified.
    let hl1 = dir.path().join("hl1.ini");
    let hl2 = dir.path().join("hl2.ini");
    std::fs::write(&hl1, orig_ini)?;
    std::fs::hard_link(&hl1, &hl2)?;
    let hl_res = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf_path)?,
            "--models-ini",
            path_str(&hl1)?,
            "--apply",
            "--json",
        ])
        .output()?;
    assert_eq!(hl_res.status.code(), Some(2));
    let hj: serde_json::Value = serde_json::from_slice(&hl_res.stdout)?;
    assert!(
        hj.get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .contains("refusing hardlinked target"),
        "unexpected hardlink refusal: {hj}"
    );
    assert_eq!(std::fs::read_to_string(&hl1)?, orig_ini);
    assert_eq!(std::fs::read_to_string(&hl2)?, orig_ini);

    // 5. Direct read_regular_file_utf8 refuses '..' components and FIFO without blocking.
    assert!(matches!(
        read_regular_file_utf8(&dir.path().join("realdir/../real.ini")),
        Err(ReadTargetError::Refused(_))
    ));
    assert!(matches!(
        read_regular_file_utf8(&fifo_path),
        Err(ReadTargetError::Refused(_))
    ));

    // 6. Pinned identity mismatch catches swap race (TOCTOU) before any backup/rename.
    let (_text, real_id) = read_regular_file_utf8(&real_ini).map_err(|e| e.to_string())?;
    let stale_id = FileIdentity {
        dev: real_id.dev,
        ino: real_id.ino.wrapping_add(1),
        mode: real_id.mode,
    };
    let next_ini = "version = 1\n\n[other]\nmodel = /models/new.gguf\n";
    let ini_v = |s: &str| validate_models_ini(s).map_err(|e| e.join("; "));
    let swap_err = apply_files_with_backup_pinned(
        &[ApplyItem {
            target: &real_ini,
            content: next_ini,
            validator: &ini_v,
        }],
        &[Some(stale_id)],
    );
    assert!(swap_err.is_err());
    assert!(
        swap_err.err().unwrap_or_default().contains("TOCTOU"),
        "expected TOCTOU refusal on stale inode"
    );
    assert_eq!(std::fs::read_to_string(&real_ini)?, orig_ini);

    Ok(())
}

#[test]
fn r3_hermes_yaml_nested_ctx_quoted_key_and_tabs() -> Result<(), Box<dyn std::error::Error>> {
    let vals = HermesValues {
        model_default: "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE".into(),
        context_length: 1_048_576,
        threshold_key: "NemoChonk".into(),
        compression_threshold: 0.38,
        slot_pin: None,
        nv_lane_slot_map: None,
        hermes_threshold_honoured: true,
        hermes_threshold_warning: None,
    };

    // 1. Nested model.fallback.context_length must be preserved, not flattened/overwritten.
    let nested = "model:\n  default: x\n  fallback:\n    context_length: 4096\n\ncompression:\n  model_thresholds:\n    NemoChonk: 0.50\n";
    let updated_nested = update_hermes_yaml(nested, &vals);
    assert!(
        updated_nested.contains("    context_length: 4096"),
        "nested fallback.context_length was clobbered:\n{updated_nested}"
    );
    assert!(
        updated_nested.contains("  context_length: 1048576"),
        "direct model.context_length missing:\n{updated_nested}"
    );
    validate_hermes_yaml(&updated_nested, &vals)?;

    // Validator must reject a YAML where only nested fallback.context_length has the expected value.
    let only_nested = "model:\n  default: x\n  fallback:\n    context_length: 1048576\n\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n";
    assert!(validate_hermes_yaml(only_nested, &vals).is_err());

    // 2. Quoted keys updated in place with no duplicate unquoted key.
    for quoted in ["\"NemoChonk\"", "'NemoChonk'"] {
        let input = format!(
            "model:\n  context_length: 4096\n\ncompression:\n  model_thresholds:\n    {quoted}: 0.50\n"
        );
        let out = update_hermes_yaml(&input, &vals);
        let matches = out.lines().filter(|l| l.contains("NemoChonk")).count();
        assert_eq!(matches, 1, "expected 1 NemoChonk line, got:\n{out}");
        assert!(
            out.contains(&format!("    {quoted}: 0.38")),
            "expected quoted key updated in place:\n{out}"
        );
        validate_hermes_yaml(&out, &vals)?;
    }

    // 3. Tab-indented YAML is not misclassified as indent 0 and fails validate_hermes_yaml.
    let tabbed = "model:\n\tcontext_length: 4096\n\ncompression:\n  model_thresholds:\n    NemoChonk: 0.50\n";
    let upd_tab = update_hermes_yaml(tabbed, &vals);
    assert!(validate_hermes_yaml(&upd_tab, &vals).is_err());

    Ok(())
}

#[test]
fn r3_models_ini_accepts_tabs_and_empty_values_and_folds_aliases(
) -> Result<(), Box<dyn std::error::Error>> {
    // Legal forms accepted by deploy/tools/check-models-ini.py: tabs & empty `key =`.
    let legal = "version = 1\n\n[model-a]\n\tmodel = /m.gguf\n\t# tabbed comment\nseed =\nctx-size = 8192\n";
    validate_models_ini(legal).map_err(|e| e.join("; "))?;

    // Injection & format characters still blocked.
    for ch in [
        '\r', '\0', '\u{0085}', '\u{200b}', '\u{2028}', '\u{2029}', '\u{202e}', '\u{2066}',
        '\u{feff}',
    ] {
        let bad = format!("[m]\nmodel = /m{ch}evil.gguf\n");
        assert!(
            validate_models_ini(&bad).is_err(),
            "expected rejection for U+{:04X}",
            ch as u32
        );
    }

    // Duplicate llama.cpp aliases still rejected.
    let dup_alias = "[m]\nctx-size = 8192\nc = 4096\n";
    assert!(validate_models_ini(dup_alias).is_err());
    let dup_env_alias = "[m]\nparallel = 1\nLLAMA_ARG_N_PARALLEL = 2\n";
    assert!(validate_models_ini(dup_env_alias).is_err());

    // Invalid / repeated version line outside a section rejected.
    assert!(validate_models_ini("version = abc\n[m]\nmodel = /m\n").is_err());
    assert!(validate_models_ini("version = 1\nversion = 2\n[m]\nmodel = /m\n").is_err());

    Ok(())
}

#[test]
fn r3_multifile_rollback_both_phases_and_checked_min_and_cli_flags(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Direct unit test on checked_min (kills R2_M1 NaN-guard mutant).
    assert_eq!(checked_min(10.0, 20.0), Some(10.0));
    assert_eq!(checked_min(20.0, 10.0), Some(10.0));
    assert_eq!(checked_min(f64::NAN, 16303.0), None);
    assert_eq!(checked_min(16303.0, f64::NAN), None);
    assert_eq!(checked_min(f64::INFINITY, 16303.0), None);

    // 2. Phase 3 multi-file rollback: item 1 commits & renames cleanly, item 2 fails
    //    post-write re-validation on call 2 -> BOTH items restored with exact 0o600 mode!
    let dir = TempDir::new("r3-phase3-rollback")?;
    let f1 = dir.path().join("first.ini");
    let f2 = dir.path().join("second.ini");
    let orig1 = "[a]\nmodel = /orig1.gguf\n";
    let orig2 = "[b]\nmodel = /orig2.gguf\n";
    let next1 = "[a]\nmodel = /next1.gguf\n";
    let next2 = "[b]\nmodel = /next2.gguf\n";
    std::fs::write(&f1, orig1)?;
    std::fs::write(&f2, orig2)?;
    #[cfg(unix)]
    {
        std::fs::set_permissions(&f1, std::fs::Permissions::from_mode(0o600))?;
        std::fs::set_permissions(&f2, std::fs::Permissions::from_mode(0o600))?;
    }

    let c1 = Cell::new(0usize);
    let c2 = Cell::new(0usize);
    let v1 = |s: &str| {
        c1.set(c1.get() + 1);
        validate_models_ini(s).map_err(|e| e.join("; "))
    };
    let v2 = |s: &str| {
        let n = c2.get() + 1;
        c2.set(n);
        validate_models_ini(s).map_err(|e| e.join("; "))?;
        if n >= 2 {
            Err("simulated second-file post-write failure".into())
        } else {
            Ok(())
        }
    };
    let res = apply_files_with_backup(&[
        ApplyItem {
            target: &f1,
            content: next1,
            validator: &v1,
        },
        ApplyItem {
            target: &f2,
            content: next2,
            validator: &v2,
        },
    ]);
    assert!(res.is_err());
    let msg = res.err().unwrap_or_default();
    assert!(msg.contains("post-write validation failed"), "got: {msg}");
    assert!(msg.contains("rolled back"), "got: {msg}");
    assert_eq!(
        c1.get(),
        2,
        "item 1 must be committed & post-write validated"
    );
    assert_eq!(c2.get(), 2, "item 2 must fail on post-write validation");
    assert_eq!(std::fs::read_to_string(&f1)?, orig1);
    assert_eq!(std::fs::read_to_string(&f2)?, orig2);
    #[cfg(unix)]
    {
        assert_eq!(
            std::fs::symlink_metadata(&f1)?.permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::symlink_metadata(&f2)?.permissions().mode() & 0o777,
            0o600
        );
    }
    let stray_tmp: Vec<_> = std::fs::read_dir(dir.path())?
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.contains(".tmp-") || n.contains(".rollback-")
        })
        .collect();
    assert!(stray_tmp.is_empty(), "leftover temp files: {stray_tmp:?}");

    // 3. Phase 2 multi-file failure cleans up item 1's unused backup & temp (when non-root).
    #[cfg(unix)]
    {
        let p2_dir = TempDir::new("r3-phase2-rollback")?;
        let d1 = p2_dir.path().join("d1");
        let d2 = p2_dir.path().join("d2");
        std::fs::create_dir(&d1)?;
        std::fs::create_dir(&d2)?;
        let p2_f1 = d1.join("a.ini");
        let p2_f2 = d2.join("b.ini");
        std::fs::write(&p2_f1, orig1)?;
        std::fs::write(&p2_f2, orig2)?;
        std::fs::set_permissions(&d2, std::fs::Permissions::from_mode(0o555))?;
        let ok_v = |s: &str| validate_models_ini(s).map_err(|e| e.join("; "));
        let p2_res = apply_files_with_backup(&[
            ApplyItem {
                target: &p2_f1,
                content: next1,
                validator: &ok_v,
            },
            ApplyItem {
                target: &p2_f2,
                content: next2,
                validator: &ok_v,
            },
        ]);
        let _ = std::fs::set_permissions(&d2, std::fs::Permissions::from_mode(0o755));
        if p2_res.is_err() {
            assert_eq!(std::fs::read_to_string(&p2_f1)?, orig1);
            assert_eq!(std::fs::read_to_string(&p2_f2)?, orig2);
            let d1_entries: Vec<_> = std::fs::read_dir(&d1)?
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                d1_entries,
                vec!["a.ini"],
                "Phase 2 abort leaked backup/temp files in d1: {d1_entries:?}"
            );
        }
    }

    // 4. Duplicate --min-headroom-mib / --peak-vram-mib rejected, tiny/subnormal peak rejected.
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let q4_path = dir
        .path()
        .join("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8.gguf");
    std::fs::write(&q4_path, build_synth_gguf(&qwen4_35b_spec()))?;

    let dup_floor = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--startup-free-mib",
            "16179,16224",
            "--peak-vram-mib",
            "12000,12000",
            "--min-headroom-mib",
            "3000",
            "--min-headroom-mib",
            "1536",
            "--json",
        ])
        .output()?;
    assert_eq!(dup_floor.status.code(), Some(2));
    let dfj: serde_json::Value = serde_json::from_slice(&dup_floor.stdout)?;
    assert!(dfj
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .contains("duplicate option"));

    for bad_peak in ["1e-320,1e-320", "0.001,0.001", "0.99,1000"] {
        let out = Command::new(bin)
            .args([
                "inspect",
                "--registry",
                path_str(&reg_path)?,
                "--gguf",
                path_str(&q4_path)?,
                "--startup-free-mib",
                "16179,16224",
                "--peak-vram-mib",
                bad_peak,
                "--json",
            ])
            .output()?;
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected refusal for tiny/subnormal --peak-vram-mib {bad_peak}"
        );
    }

    let base_toml = std::fs::read_to_string(&reg_path)?;
    let tiny_toml = base_toml.replace(
        "peak_vram_mib = [14395.53, 14180.71]",
        "peak_vram_mib = [1e-320, 14180.71]",
    );
    assert!(parse_and_validate_registry(&tiny_toml).is_err());

    Ok(())
}

// ---------- Phase 2a tests (Qwen4 262K q8_0 live promotion, superseded, slot map, check-hermes) ----------

#[test]
fn qwen4_262k_q8_active_measured_vram_floor_and_hybrid_kv_fixture(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("qwen4-262k-phase2a")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let reg = load_registry(&reg_path).map_err(|e| e.to_string())?;

    let q4_bytes = build_synth_gguf(&qwen4_35b_spec());
    let paired_path = dir
        .path()
        .join("Qwen4-35B-A3B-Unbound-Q4_K_M-Paired-00001-of-00002.gguf");
    std::fs::write(&paired_path, &q4_bytes)?;

    // Paired GGUF filename stem resolves to the active 262k-q8 entry and passes with measured numbers.
    let out = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&paired_path)?,
        ])
        .output()?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let txt = String::from_utf8_lossy(&out.stdout);
    assert!(txt.contains("STATUS: dry_run_ok preset=Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8"));
    assert!(txt.contains("validated_image=autoengine-llama:strata-75342c44-bcff1e6678e3"));
    assert!(txt.contains("SATURATED_DRM_FREE_MIB: [1946.7, 1824.5]"));
    assert!(txt.contains("NV_LANE_SLOT_MAP: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8=1"));
    assert!(txt.contains("WARNING: hermes_threshold_honoured: false"));
    assert!(txt.contains("ctx-size = 262144"));
    assert!(txt.contains("cache-type-k = q8_0"));
    assert!(txt.contains("cache-type-v = q8_0"));
    assert!(txt.contains("tensor-split = 46,54"));
    assert!(txt.contains("ubatch-size = 512"));
    assert!(txt.contains("no-mmproj-offload = true"));

    // JSON output matches exact measured figures and hybrid KV estimator >= live measured (3421.25 MiB).
    let jout = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&paired_path)?,
            "--json",
        ])
        .output()?;
    assert_eq!(jout.status.code(), Some(0));
    let j: serde_json::Value = serde_json::from_slice(&jout.stdout)?;
    assert_eq!(
        j.pointer("/vram_verdict/free_vram_mib"),
        Some(&serde_json::json!([2049.5, 2201.6]))
    );
    assert_eq!(
        j.pointer("/saturated_free_drm_mib"),
        Some(&serde_json::json!([1946.7, 1824.5]))
    );
    assert_eq!(
        j.pointer("/hermes/hermes_threshold_honoured"),
        Some(&serde_json::json!(false))
    );
    let est_kv = j
        .pointer("/estimated_kv_mib")
        .and_then(|v| v.as_array())
        .ok_or("missing estimated_kv_mib")?;
    let est_total: f64 = est_kv.iter().filter_map(|v| v.as_f64()).sum();
    assert!(
        (est_total - 3421.25).abs() < 0.01 && est_total >= 3421.25,
        "expected exact hybrid qwen4exp total 3421.25 >= 3421.25, got {est_total}"
    );
    assert_eq!(
        j.pointer("/vram_verdict/min_free_vram_mib"),
        Some(&serde_json::json!(1824.5))
    );
    assert_eq!(
        j.pointer("/vram_verdict/min_free_source"),
        Some(&serde_json::json!("saturated_free_drm_mib"))
    );
    assert!(txt.contains("log-verbosity = 4"));
    assert!(txt.contains("min-p = 0\n"));
    assert!(txt.contains("presence-penalty = 0\n"));

    // Hybrid layer fixture directly: full_attention_interval=4 -> 10 trunk + 1 MTP = 11 layers.
    let q4_prof = read_gguf_profile_stream(Cursor::new(q4_bytes)).map_err(|e| e.to_string())?;
    let q4_layers = per_layer_kv_heads(&q4_prof);
    assert_eq!(q4_layers.len(), 41);
    assert_eq!(q4_layers.iter().filter(|&&h| h > 0).count(), 11);
    assert_eq!(q4_layers.get(3), Some(&2));
    assert_eq!(q4_layers.first(), Some(&0));
    assert_eq!(q4_layers.get(40), Some(&2));
    let q4_preset = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8")
        .ok_or("missing 262k-q8 preset")?;
    let mv = q4_preset
        .measured_vram
        .as_ref()
        .ok_or("missing measured_vram")?;
    assert_eq!(mv.preflight_sat_free_mib, Some(vec![2091.5, 2220.6]));
    assert_eq!(mv.saturated_prompt_tokens, Some(251_601));

    // If free VRAM drops below 1536 MiB (either peak or saturated DRM), inspect MUST fail (rc=2).
    let raw_reg = std::fs::read_to_string(&reg_path)?;
    let low_peak_reg = dir.path().join("low-peak.toml");
    std::fs::write(
        &low_peak_reg,
        raw_reg.replace(
            "peak_vram_mib = [14129.52, 14022.38]",
            "peak_vram_mib = [14644.0, 14022.38]",
        ),
    )?;
    let fail_peak = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&low_peak_reg)?,
            "--gguf",
            path_str(&paired_path)?,
            "--json",
        ])
        .output()?;
    assert_eq!(fail_peak.status.code(), Some(2));
    let fpj: serde_json::Value = serde_json::from_slice(&fail_peak.stdout)?;
    assert_eq!(
        fpj.get("status").and_then(|v| v.as_str()),
        Some("vram_refused")
    );

    let low_drm_reg = dir.path().join("low-drm.toml");
    std::fs::write(
        &low_drm_reg,
        raw_reg.replace(
            "saturated_free_drm_mib = [1946.7, 1824.5]",
            "saturated_free_drm_mib = [1946.7, 1535.9]",
        ),
    )?;
    let fail_drm = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&low_drm_reg)?,
            "--gguf",
            path_str(&paired_path)?,
            "--json",
        ])
        .output()?;
    assert_eq!(fail_drm.status.code(), Some(2));
    let fdj: serde_json::Value = serde_json::from_slice(&fail_drm.stdout)?;
    assert_eq!(
        fdj.get("status").and_then(|v| v.as_str()),
        Some("vram_refused")
    );
    assert!(fdj
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .contains("saturated_free_drm_mib"));

    Ok(())
}

#[test]
fn superseded_preset_refused_by_default_and_allowed_with_explicit_flag(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("superseded-flag")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let q4_path = dir.path().join("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M.gguf");
    std::fs::write(&q4_path, build_synth_gguf(&qwen4_35b_spec()))?;

    // Refused by default with clear message pointing at replacement and flag.
    let refused = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
        ])
        .output()?;
    assert_eq!(refused.status.code(), Some(2));
    let rtxt = String::from_utf8_lossy(&refused.stdout);
    assert!(rtxt.contains("REFUSED: superseded"));
    assert!(rtxt.contains("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8"));
    assert!(rtxt.contains("--allow-superseded"));

    // Allowed explicitly with --allow-superseded (still enforces VRAM floor & warns).
    let allowed = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--allow-superseded",
            "--startup-free-mib",
            "16179,16224",
            "--peak-vram-mib",
            "13000,13000",
            "--json",
        ])
        .output()?;
    assert_eq!(allowed.status.code(), Some(0));
    let aj: serde_json::Value = serde_json::from_slice(&allowed.stdout)?;
    assert_eq!(
        aj.get("superseded_override").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert!(aj
        .get("models_ini_section")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .contains("ctx-size = 131072"));
    assert!(aj
        .get("warnings")
        .and_then(|v| v.as_array())
        .is_some_and(|ws| ws
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("--allow-superseded"))));

    // Invalid superseded_by target is rejected by validate_registry.
    let base = std::fs::read_to_string(&reg_path)?;
    let bad_sup = base.replace(
        "superseded_by = \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\"",
        "superseded_by = \"nonexistent-preset\"",
    );
    assert!(parse_and_validate_registry(&bad_sup).is_err());

    Ok(())
}

#[test]
fn nv_lane_slot_map_and_hermes_threshold_honoured_warning() -> Result<(), String> {
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;
    let qwen_262 = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8")
        .ok_or("missing qwen4 262k")?;
    let nemo = reg
        .models
        .iter()
        .find(|m| m.id == "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE")
        .ok_or("missing nemochonk")?;
    let flash = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS")
        .ok_or("missing flash-next")?;

    assert_eq!(
        derive_nv_lane_slot_map(qwen_262).as_deref(),
        Some("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8=1")
    );
    assert_eq!(derive_nv_lane_slot_map(nemo), None);
    assert_eq!(derive_nv_lane_slot_map(flash), None);

    let qh = derive_hermes_values(qwen_262);
    assert!(!qh.hermes_threshold_honoured);
    let qw = qh.hermes_threshold_warning.unwrap_or_default();
    assert!(qw.contains("hermes_threshold_honoured: false"));
    assert!(qw.contains("196608"));
    assert!(qw.contains("model_threshold_tokens"));

    let fh = derive_hermes_values(flash);
    assert!(!fh.hermes_threshold_honoured);

    let nh = derive_hermes_values(nemo);
    assert!(nh.hermes_threshold_honoured);
    assert!(nh.hermes_threshold_warning.is_none());

    Ok(())
}

#[test]
fn check_hermes_mode_flags_stale_mirror_without_writing() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = TempDir::new("check-hermes")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let reg = load_registry(&reg_path).map_err(|e| e.to_string())?;

    // Stale Mac-style mirror: Flash-Next context_length 131072 vs registry 262144, missing Flash-Next threshold.
    let stale_yaml = "\
model:
  default: Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS
  context_length: 131072
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
";
    let stale_path = dir.path().join("stale-hermes.yaml");
    std::fs::write(&stale_path, stale_yaml)?;

    let out = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&stale_path)?,
            "--json",
        ])
        .output()?;
    assert_eq!(out.status.code(), Some(1));
    let j: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(j.get("ok").and_then(|v| v.as_bool()), Some(false));
    let mismatches = j
        .get("mismatches")
        .and_then(|v| v.as_array())
        .ok_or("missing mismatches")?;
    assert!(mismatches.iter().any(|m| {
        m.get("kind").and_then(|v| v.as_str()) == Some("context_length_mismatch")
            && m.get("expected").and_then(|v| v.as_str()) == Some("262144")
            && m.get("actual").and_then(|v| v.as_str()) == Some("131072")
    }));
    assert!(mismatches.iter().any(|m| {
        m.get("kind").and_then(|v| v.as_str()) == Some("missing_threshold")
            && m.get("field").and_then(|v| v.as_str())
                == Some("compression.model_thresholds.Flash-Next")
    }));
    assert!(j
        .get("warnings")
        .and_then(|v| v.as_array())
        .is_some_and(|ws| ws.iter().any(|w| {
            w.as_str()
                .unwrap_or("")
                .contains("hermes_threshold_honoured: false")
        })));
    // Must NEVER write anything.
    assert_eq!(std::fs::read_to_string(&stale_path)?, stale_yaml);

    // Synced config passes (rc=0) while still warning on <512K thresholds.
    let synced_yaml = "\
model:
  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8
  context_length: 262144
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    let synced_path = dir.path().join("synced-hermes.yaml");
    std::fs::write(&synced_path, synced_yaml)?;
    let ok_out = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&synced_path)?,
            "--json",
        ])
        .output()?;
    assert_eq!(ok_out.status.code(), Some(0));

    // Escaped double-quoted key in model_thresholds fails closed.
    let esc_yaml = "\
model:
  default: NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE
  context_length: 1048576
compression:
  model_thresholds:
    \"Nemo\\u0043honk\": 0.38
";
    assert!(compare_hermes_config(esc_yaml, &reg, None, false).is_err());

    // Superseded model.default is flagged.
    let sup_yaml = "\
model:
  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M
  context_length: 131072
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    let sup_rep = compare_hermes_config(sup_yaml, &reg, None, false)?;
    assert!(!sup_rep.ok);
    assert!(sup_rep
        .mismatches
        .iter()
        .any(|m| m.kind == "superseded_model"));
    assert!(sup_rep
        .mismatches
        .iter()
        .any(|m| m.kind == "context_length_mismatch"));

    Ok(())
}

#[test]
fn r2_h1_check_hermes_rejects_all_8_repros_and_hostile_inputs(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("h1-check-hermes")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let reg = load_registry(&reg_path).map_err(|e| e.to_string())?;

    let valid_base = "\
model:
  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8
  context_length: 262144
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    assert!(compare_hermes_config(valid_base, &reg, None, false)?.ok);

    // Unrelated sections with empty flow seq and plain list items still pass.
    let valid_with_unrelated =
        format!("{valid_base}disabled_toolsets: []\ntags:\n  - alpha\n  - beta\n");
    assert!(compare_hermes_config(&valid_with_unrelated, &reg, None, false)?.ok);

    // Repro 1: escaped model.default matching superseded preset -> Err (rc=2).
    let repro1 = "\
model:
  default: \"Qwen\\u0034-35B-A3B-Unbound-v1.4-Q4_K_M\"
  context_length: 262144
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    assert!(compare_hermes_config(repro1, &reg, None, false).is_err());

    // Repro 2: escaped model.default with wrong ctx (NemoChonk's 1048576) -> Err (rc=2).
    let repro2 = "\
model:
  default: \"Qwen\\u0034-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\"
  context_length: 1048576
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    assert!(compare_hermes_config(repro2, &reg, None, false).is_err());

    // Repro 3: extra longest-match override -> ok=false (threshold_override_mismatch, CLI rc=1).
    let repro3 = "\
model:
  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8
  context_length: 262144
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Qwen4-35B-A3B-Unbound: 0.90
    Flash-Next: 0.57
";
    let rep3 = compare_hermes_config(repro3, &reg, None, false)?;
    assert!(!rep3.ok);
    assert!(rep3
        .mismatches
        .iter()
        .any(|m| m.kind == "threshold_override_mismatch"
            && m.field == "compression.model_thresholds.Qwen4-35B-A3B-Unbound"));
    let repro3_path = dir.path().join("repro3.yaml");
    std::fs::write(&repro3_path, repro3)?;
    let r3_out = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&repro3_path)?,
            "--json",
        ])
        .output()?;
    assert_eq!(r3_out.status.code(), Some(1));

    // Shadowing override even with matching numeric value is still flagged.
    let repro3_same = repro3.replace("Qwen4-35B-A3B-Unbound: 0.90", "Qwen4-35B-A3B-Unbound: 0.50");
    assert!(!compare_hermes_config(&repro3_same, &reg, None, false)?.ok);

    // Repro 4: duplicate empty model_thresholds -> Err (rc=2).
    let repro4 = "\
model:
  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8
  context_length: 262144
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
  model_thresholds:
";
    assert!(compare_hermes_config(repro4, &reg, None, false).is_err());

    // Repro 5: split duplicate model_thresholds -> Err (rc=2).
    let repro5 = "\
model:
  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8
  context_length: 262144
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
  model_thresholds:
    Flash-Next: 0.57
";
    assert!(compare_hermes_config(repro5, &reg, None, false).is_err());

    // Repro 6: flow-style model mapping -> Err (rc=2).
    let repro6 = "\
model: { default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8, context_length: 131072 }
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    assert!(compare_hermes_config(repro6, &reg, None, false).is_err());

    // Repro 7: missing model section -> Err (rc=2).
    let repro7 = "\
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    assert!(compare_hermes_config(repro7, &reg, None, false).is_err());

    // Repro 8: block-scalar model.default -> Err (rc=2).
    let repro8 = "\
model:
  default: |
    Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M
  context_length: 262144
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    assert!(compare_hermes_config(repro8, &reg, None, false).is_err());

    // Additional strict parser cases (all MUST return Err / CLI rc=2).
    let mut deep = String::new();
    for level in 0..40 {
        deep.push_str(&"  ".repeat(level));
        deep.push_str(&format!("k{level}:\n"));
    }
    deep.push_str(&"  ".repeat(40));
    deep.push_str("leaf: 1\n");
    let deep_yaml = format!("{valid_base}{deep}");

    let hostile_cases: [(&str, &str); 15] = [
        ("missing_compression", "model:\n  default: x\n  context_length: 262144\n"),
        ("missing_mt", "model:\n  default: x\n  context_length: 262144\ncompression:\n  enabled: true\n"),
        ("missing_default", "model:\n  context_length: 262144\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("missing_ctx", "model:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("dup_unrelated_nested", "extra:\n  nested:\n    a: 1\n    a: 2\nmodel:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("anchor_alias", "base: &b\n  x: 1\nmodel:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\n  <<: *b\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("merge_key", "model:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds:\n    <<: foo\n"),
        ("flow_mt", "model:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds: {}\n"),
        ("multi_doc", "---\nmodel:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("non_string_key_bool", "model:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds:\n    true: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("non_string_key_int", "model:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds:\n    123: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("quoted_thr_float", "model:\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds:\n    NemoChonk: \"0.38\"\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("non_string_default", "model:\n  default: 12345\n  context_length: 262144\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("single_quoted_default_escape", "model:\n  default: '''Qwen4-35B''''''-v1'''\n  context_length: 262144\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n"),
        ("deep_nesting", deep_yaml.as_str()),
    ];
    for (label, doc) in hostile_cases {
        assert!(
            compare_hermes_config(doc, &reg, None, false).is_err(),
            "expected Err for hostile YAML case '{label}'"
        );
    }

    // Verify CLI returns rc=2 for unparseable repro1.
    let repro1_path = dir.path().join("repro1.yaml");
    std::fs::write(&repro1_path, repro1)?;
    let r1_out = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&repro1_path)?,
        ])
        .output()?;
    assert_eq!(r1_out.status.code(), Some(2));

    // Symlink, >16 MiB file, and FIFO (Unix) all refused quickly with rc=2.
    let target = dir.path().join("real.yaml");
    std::fs::write(&target, valid_base)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = dir.path().join("link.yaml");
        symlink(&target, &link)?;
        let l_out = Command::new(bin)
            .args([
                "check-hermes",
                "--registry",
                path_str(&reg_path)?,
                "--hermes-config",
                path_str(&link)?,
            ])
            .output()?;
        assert_eq!(l_out.status.code(), Some(2));

        let fifo = dir.path().join("pipe.yaml");
        let mk = Command::new("mkfifo").arg(&fifo).status()?;
        assert!(mk.success());
        let mut child = Command::new(bin)
            .args([
                "check-hermes",
                "--registry",
                path_str(&reg_path)?,
                "--hermes-config",
                path_str(&fifo)?,
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err("check-hermes hung on FIFO".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(2));
    }

    let huge = dir.path().join("huge.yaml");
    let f = std::fs::File::create(&huge)?;
    f.set_len(16 * 1024 * 1024 + 16)?;
    let h_out = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&huge)?,
        ])
        .output()?;
    assert_eq!(h_out.status.code(), Some(2));

    Ok(())
}

#[test]
fn r2_m1_hybrid_qwen4exp_kv_estimator_matches_all_3_live_boot_logs(
) -> Result<(), Box<dyn std::error::Error>> {
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;
    let q4_prof = read_gguf_profile_stream(Cursor::new(build_synth_gguf(&qwen4_35b_spec())))
        .map_err(|e| e.to_string())?;
    let q4_262 = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8")
        .ok_or("missing qwen4 262k")?;
    let q4_131 = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")
        .ok_or("missing qwen4 131k")?;

    let assert_matches_and_not_below = |label: &str, est: &[f64], measured: &[f64]| {
        assert_eq!(est.len(), measured.len(), "{label}: len mismatch");
        for (i, (&e, &m)) in est.iter().zip(measured.iter()).enumerate() {
            assert!(
                (e - m).abs() <= 1.0,
                "{label} GPU{i}: est={e} vs measured={m} exceeds 1 MiB"
            );
            assert!(
                e >= m,
                "{label} GPU{i}: est={e} MUST NOT be below measured={m}"
            );
        }
        let et: f64 = est.iter().sum();
        let mt: f64 = measured.iter().sum();
        assert!(et >= mt, "{label} total: est={et} < measured={mt}");
    };

    // 1. live_boot_262k.log: 262144 q8_0, tensor_split=46,54 (5/5), DFlash2 21.25 on SYCL1.
    let est_262_q8 = estimate_kv_mib_per_gpu(&q4_prof, q4_262, &reg.capabilities, 2)
        .ok_or("missing 262k q8 est")?;
    assert_matches_and_not_below("live_boot_262k_q8", &est_262_q8, &[1700.0, 1721.25]);

    // 2. parity_131k_f16.log: 131072 f16, tensor_split=45,55 (4/6), DFlash2 21.25 on SYCL1.
    let est_131_f16 = estimate_kv_mib_per_gpu(&q4_prof, q4_131, &reg.capabilities, 2)
        .ok_or("missing 131k f16 est")?;
    assert_matches_and_not_below("parity_131k_f16", &est_131_f16, &[1280.0, 1941.25]);

    // 3. parity_131k_q8.log: 131072 q8_0, tensor_split=46,54 (5/5), DFlash2 21.25 on SYCL1.
    let mut q4_131_q8 = q4_262.clone();
    q4_131_q8.engine.ctx_size = 131_072;
    let est_131_q8 = estimate_kv_mib_per_gpu(&q4_prof, &q4_131_q8, &reg.capabilities, 2)
        .ok_or("missing 131k q8 est")?;
    assert_matches_and_not_below("parity_131k_q8", &est_131_q8, &[850.0, 871.25]);

    // Hypothetical draft=q8_0 under DFlash2 still floors draft KV at f16 (21.25 MiB).
    let mut q4_262_dq8 = q4_262.clone();
    q4_262_dq8.engine.cache_type_k_draft = Some("q8_0".into());
    q4_262_dq8.engine.cache_type_v_draft = Some("q8_0".into());
    let est_dq8 = estimate_kv_mib_per_gpu(&q4_prof, &q4_262_dq8, &reg.capabilities, 2)
        .ok_or("missing draft q8 est")?;
    assert_matches_and_not_below("hyp_262k_q8_draft_q8", &est_dq8, &[1700.0, 1721.25]);

    // Flash-Next 262K f16 (hkv=2, 12 trunk, no nextn) includes per-head indexer KV.
    let fn_prof = read_gguf_profile_stream(Cursor::new(build_synth_gguf(&flash_next_spec())))
        .map_err(|e| e.to_string())?;
    let fn_preset = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS")
        .ok_or("missing flash-next")?;
    let fn_kv = estimate_kv_mib_per_gpu(&fn_prof, fn_preset, &reg.capabilities, 2)
        .ok_or("missing flash-next est")?;
    assert_eq!(fn_kv, vec![3840.0, 3840.0]);

    Ok(())
}

#[test]
fn r2_m2_vram_checks_never_skipped_and_report_true_minimum(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("m2-vram-min")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let raw_reg = std::fs::read_to_string(&reg_path)?;
    let gguf = dir
        .path()
        .join("Qwen4-35B-A3B-Unbound-Q4_K_M-Paired-00001-of-00002.gguf");
    std::fs::write(&gguf, build_synth_gguf(&qwen4_35b_spec()))?;

    let run = |reg_text: &str,
               name: &str,
               extra: &[&str]|
     -> Result<(Option<i32>, serde_json::Value), Box<dyn std::error::Error>> {
        let p = dir.path().join(name);
        std::fs::write(&p, reg_text)?;
        let mut args = vec![
            "inspect",
            "--registry",
            path_str(&p)?,
            "--gguf",
            path_str(&gguf)?,
            "--json",
        ];
        args.extend_from_slice(extra);
        let out = Command::new(bin).args(&args).output()?;
        let j: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        Ok((out.status.code(), j))
    };

    // Repro 1: --startup-free-mib alone MUST NOT skip saturated_free_drm_mib check.
    let reg_1200 = raw_reg.replace(
        "saturated_free_drm_mib = [1946.7, 1824.5]",
        "saturated_free_drm_mib = [1200.0, 1200.0]",
    );
    let (rc1, j1) = run(&reg_1200, "r1.toml", &["--startup-free-mib", "16179,16224"])?;
    assert_eq!(rc1, Some(2));
    assert_eq!(
        j1.get("status").and_then(|v| v.as_str()),
        Some("vram_refused")
    );
    assert_eq!(
        j1.pointer("/vram_verdict/min_free_vram_mib"),
        Some(&serde_json::json!(1200.0))
    );
    assert_eq!(
        j1.pointer("/vram_verdict/min_free_source"),
        Some(&serde_json::json!("saturated_free_drm_mib"))
    );

    // Repro 2: DRM failure updates min_free_vram_mib (1535.0, not stale 2049.5).
    let reg_1535 = raw_reg.replace(
        "saturated_free_drm_mib = [1946.7, 1824.5]",
        "saturated_free_drm_mib = [1535.0, 1824.5]",
    );
    let (rc2, j2) = run(&reg_1535, "r2.toml", &[])?;
    assert_eq!(rc2, Some(2));
    assert_eq!(
        j2.pointer("/vram_verdict/min_free_vram_mib"),
        Some(&serde_json::json!(1535.0))
    );
    assert_eq!(
        j2.pointer("/vram_verdict/min_free_source"),
        Some(&serde_json::json!("saturated_free_drm_mib"))
    );

    // Repro 3: both --startup-free-mib and --peak-vram-mib STILL enforce registry DRM checks.
    let (rc3, j3) = run(
        &reg_1200,
        "r3.toml",
        &[
            "--startup-free-mib",
            "16179,16224",
            "--peak-vram-mib",
            "14129.52,14022.38",
        ],
    )?;
    assert_eq!(rc3, Some(2));
    assert_eq!(
        j3.pointer("/vram_verdict/min_free_vram_mib"),
        Some(&serde_json::json!(1200.0))
    );
    assert_eq!(
        j3.pointer("/vram_verdict/min_free_source"),
        Some(&serde_json::json!("saturated_free_drm_mib"))
    );

    // Repro 4: failing DRM cold (startup_free_drm_mib) is enforced and reported.
    let reg_cold = raw_reg.replace(
        "startup_free_drm_mib = [2035.9, 1975.4]",
        "startup_free_drm_mib = [1500.0, 1975.4]",
    );
    let (rc4, j4) = run(&reg_cold, "r4.toml", &[])?;
    assert_eq!(rc4, Some(2));
    assert_eq!(
        j4.pointer("/vram_verdict/min_free_vram_mib"),
        Some(&serde_json::json!(1500.0))
    );
    assert_eq!(
        j4.pointer("/vram_verdict/min_free_source"),
        Some(&serde_json::json!("startup_free_drm_mib"))
    );

    // Repro 5: failing preflight_sat_free_mib is enforced and reported.
    let reg_sat = raw_reg.replace(
        "preflight_sat_free_mib = [2091.5, 2220.6]",
        "preflight_sat_free_mib = [1490.0, 2220.6]",
    );
    let (rc5, j5) = run(&reg_sat, "r5.toml", &[])?;
    assert_eq!(rc5, Some(2));
    assert_eq!(
        j5.pointer("/vram_verdict/min_free_vram_mib"),
        Some(&serde_json::json!(1490.0))
    );
    assert_eq!(
        j5.pointer("/vram_verdict/min_free_source"),
        Some(&serde_json::json!("preflight_sat_free_mib"))
    );

    // Repro 6: healthy registry with lower startup_free_minus_peak reports that source.
    let (rc6, j6) = run(
        &raw_reg,
        "r6.toml",
        &["--peak-vram-mib", "14600.0,14022.38"],
    )?;
    assert_eq!(rc6, Some(0));
    assert_eq!(
        j6.pointer("/vram_verdict/min_free_vram_mib"),
        Some(&serde_json::json!(1579.0))
    );
    assert_eq!(
        j6.pointer("/vram_verdict/min_free_source"),
        Some(&serde_json::json!("startup_free_minus_peak"))
    );

    // Repro 7: NaN in preflight_sat_free_mib refuses (rc=2) and never gets masked.
    let reg_nan = raw_reg.replace(
        "preflight_sat_free_mib = [2091.5, 2220.6]",
        "preflight_sat_free_mib = [nan, 2220.6]",
    );
    let p_nan = dir.path().join("r7_nan.toml");
    std::fs::write(&p_nan, &reg_nan)?;
    let out_nan = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&p_nan)?,
            "--gguf",
            path_str(&gguf)?,
            "--json",
        ])
        .output()?;
    assert_eq!(out_nan.status.code(), Some(2));
    let j_nan: serde_json::Value = serde_json::from_slice(&out_nan.stdout)?;
    assert_eq!(j_nan.pointer("/vram_verdict/min_free_vram_mib"), None);

    Ok(())
}

#[test]
fn r2_lows_log_verbosity_512k_boundary_slot_map_and_unicode_cf() -> Result<(), String> {
    let reg = load_registry(&repo_registry_path()).map_err(|e| e.to_string())?;
    let q4_262 = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8")
        .ok_or("missing qwen4 262k")?;
    let nemo = reg
        .models
        .iter()
        .find(|m| m.id == "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE")
        .ok_or("missing nemochonk")?;

    // L1: optional log-verbosity rendered only when set; min-p/presence-penalty rendered as 0.
    let q4_sec = render_models_ini_section(q4_262, &reg.capabilities)?;
    assert!(q4_sec.contains("log-verbosity = 4\n"));
    assert!(q4_sec.contains("min-p = 0\n"));
    assert!(q4_sec.contains("presence-penalty = 0\n"));
    let nemo_sec = render_models_ini_section(nemo, &reg.capabilities)?;
    assert!(!nemo_sec.contains("log-verbosity"));

    // L2: Hermes small-ctx limit is 512_000 (not 524_288).
    assert_eq!(HERMES_SMALL_CTX_THRESHOLD_LIMIT, 512_000);
    let mut below = q4_262.clone();
    below.hermes.context_length = 511_999;
    assert!(!derive_hermes_values(&below).hermes_threshold_honoured);
    let mut at_limit = q4_262.clone();
    at_limit.hermes.context_length = 512_000;
    assert!(derive_hermes_values(&at_limit).hermes_threshold_honoured);

    // L3: derive_nv_lane_slot_map validates preset.id directly for library callers.
    for bad_id in [
        "bad\nid",
        "bad=id",
        "bad id",
        "bad;id",
        "bad\u{202e}id",
        "café",
    ] {
        let mut p = q4_262.clone();
        p.id = bad_id.into();
        assert_eq!(
            derive_nv_lane_slot_map(&p),
            None,
            "expected None for bad preset id {bad_id:?}"
        );
    }

    // L5: unenumerated Cf / variation selectors / Hangul fillers / NBSP / PUA rejected.
    let raw = std::fs::read_to_string(repo_registry_path()).map_err(|e| e.to_string())?;
    for ch in [
        '\u{00a0}',  // NBSP
        '\u{0600}',  // Arabic number sign (Cf)
        '\u{3164}',  // Hangul filler
        '\u{fe0f}',  // variation selector-16
        '\u{e000}',  // BMP PUA
        '\u{f0000}', // Supplementary PUA-A
    ] {
        let bad_toml = raw.replace(
            "Hermes threshold 0.50",
            &format!("Hermes{ch}threshold 0.50"),
        );
        assert_ne!(bad_toml, raw);
        assert!(
            parse_and_validate_registry(&bad_toml).is_err(),
            "expected registry rejection for U+{:04X}",
            ch as u32
        );
    }

    Ok(())
}

#[test]
fn r3_h1_provider_scoped_override_ranking_and_positive_whitelist(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("r3-h1-whitelist")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let reg = load_registry(&reg_path).map_err(|e| e.to_string())?;

    // 1. Exact Hermes `_model_threshold_key_rank` table (matches agent/context_compressor.py).
    let rank_table = [
        (
            "Qwen4-35B",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "",
            Some((9, 0)),
        ),
        (
            "qwen4-35b",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "",
            None, // case-sensitive substring match on model
        ),
        (
            "local:Qwen4-35B",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "local",
            Some((9, 1)), // scoped beats bare of same substring length
        ),
        (
            " LOCAL :Qwen4-35B",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "local",
            Some((9, 1)), // scope trimmed and lowercased
        ),
        (
            "local:Qwen4-35B",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "openrouter",
            None,
        ),
        (
            "custom:Qwen4-35B-A3B",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "custom",
            Some((13, 1)),
        ),
        (
            "Qwen4-35B:",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "qwen4-35b",
            Some((0, 1)), // empty substr matches any model on that provider
        ),
        (
            "Qwen4-35B:",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "local",
            None,
        ),
        (
            ":Qwen4-35B",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
            "",
            Some((9, 1)),
        ),
        // Unicode code-point length (Python len("café") == 4, UTF-8 bytes == 5).
        ("café", "model-café-v1", "", Some((4, 0))),
        ("local:café", "model-café-v1", "local", Some((4, 1))),
    ];
    for (key, model, prov, expected) in rank_table {
        assert_eq!(
            model_threshold_key_rank(key, model, prov),
            expected,
            "rank mismatch for key={key:?} model={model:?} prov={prov:?}"
        );
    }

    // Exact Python tie-breaking: max(((rank, key) ...)) picks lexicographically larger key.
    let mut tie_map = BTreeMap::new();
    tie_map.insert("Qwen4-35B".to_owned(), 0.50);
    tie_map.insert("4-35B-A3B".to_owned(), 0.90);
    let win = resolve_model_threshold_winner(
        "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
        &tie_map,
        "local",
    )
    .ok_or("expected tie winner")?;
    assert_eq!(win.0, "Qwen4-35B"); // 'Q' > '4'
    tie_map.insert("local:Qwen4-35B".to_owned(), 0.85);
    let win_scoped = resolve_model_threshold_winner(
        "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
        &tie_map,
        "local",
    )
    .ok_or("expected scoped winner")?;
    assert_eq!(win_scoped.0, "local:Qwen4-35B"); // (9, 1) > (9, 0)
    assert!((win_scoped.1 - 0.85).abs() < 1e-12);
    // Scoped key for another provider does not win.
    let win_other = resolve_model_threshold_winner(
        "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
        &tie_map,
        "openrouter",
    )
    .ok_or("expected bare winner on openrouter")?;
    assert_eq!(win_other.0, "Qwen4-35B");

    let base = "\
model:
  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8
  context_length: 262144
compression:
  model_thresholds:
    NemoChonk: 0.38
    Qwen4-35B: 0.50
    Flash-Next: 0.57
";
    assert!(compare_hermes_config(base, &reg, None, false)?.ok);

    // 2. Spaced `#` comments and simple quoted ids (no escapes, no `#`) are accepted.
    let valid_comments = "\
model: # active model block
  default: \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\" # quoted id ok
  provider: local # optional provider
  context_length: 262144 # 256K window
compression: # compression settings
  threshold: 0.75 # global threshold
  model_thresholds: # per-model overrides
    NemoChonk: 0.38 # 1M ctx
    Qwen4-35B: 0.50 # 262K q8
    Flash-Next: 0.57 # 262K f16
  model_threshold_tokens: # optional token cap map
    \"local:Qwen4-35B\": 131072 # positive int
";
    let rep_valid = compare_hermes_config(valid_comments, &reg, None, false)?;
    assert!(
        rep_valid.ok,
        "unexpected mismatches: {:?}",
        rep_valid.mismatches
    );

    // 3. Provider-scoped override bypasses from r2 MUST return ok=false (CLI rc=1).
    let override_cases: [(&str, &str); 6] = [
        ("quoted_local_no_prov", "    \"local:Qwen4-35B\": 0.90\n"),
        (
            "quoted_custom_no_prov",
            "    \"custom:Qwen4-35B-A3B\": 0.90\n",
        ),
        ("unquoted_local_no_prov", "    local:Qwen4-35B: 0.90\n"),
        ("quoted_local_same_value", "    \"local:Qwen4-35B\": 0.50\n"),
        ("exact_len_tie_bare", "    4-35B-A3B: 0.90\n"),
        ("single_quoted_local", "    'local:Qwen4-35B': 0.90\n"),
    ];
    for (label, extra_line) in override_cases {
        let doc = format!("{base}{extra_line}");
        let rep = compare_hermes_config(&doc, &reg, None, false)?;
        assert!(
            !rep.ok
                && rep
                    .mismatches
                    .iter()
                    .any(|m| m.kind == "threshold_override_mismatch"),
            "expected threshold_override_mismatch (rc=1) for '{label}', got {rep:?}"
        );
    }

    // Fail-closed provider evaluation: regardless of model.provider, EVERY scope in
    // compression.model_thresholds is evaluated (naming the offending scope in the mismatch).
    let prov_local_match = "model:\n  provider: local\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n    \"local:Qwen4-35B\": 0.90\n";
    let rep_local = compare_hermes_config(prov_local_match, &reg, None, false)?;
    assert!(!rep_local.ok);
    assert!(
        rep_local
            .mismatches
            .iter()
            .any(|m| m.kind == "threshold_override_mismatch"
                && m.message.contains("provider='local'"))
    );
    let prov_local_other = "model:\n  provider: local\n  default: Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\n  context_length: 262144\ncompression:\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n    \"openai-codex:Qwen4-35B\": 0.90\n";
    let rep_other = compare_hermes_config(prov_local_other, &reg, None, false)?;
    assert!(
        !rep_other.ok,
        "fail-closed check-hermes must reject scoped override even when model.provider differs"
    );
    assert!(rep_other.mismatches.iter().any(|m| {
        m.kind == "threshold_override_mismatch" && m.message.contains("provider='openai-codex'")
    }));

    // CLI rc=1 on quoted provider-scoped override.
    let prov_file = dir.path().join("local_override.yaml");
    std::fs::write(&prov_file, format!("{base}    \"local:Qwen4-35B\": 0.90\n"))?;
    let p_out = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&prov_file)?,
        ])
        .output()?;
    assert_eq!(p_out.status.code(), Some(1));

    // 4. Positive-whitelist rejections (ALL MUST return Err / CLI rc=2).
    let mut reject_cases: Vec<(&str, String)> = vec![
        // Degenerate provider-scoped keys
        (
            "trailing_colon_quoted",
            format!("{base}    \"Qwen4-35B:\": 0.90\n"),
        ),
        (
            "leading_colon_quoted",
            format!("{base}    \":Qwen4-35B\": 0.90\n"),
        ),
        ("bare_colon_quoted", format!("{base}    \":\": 0.90\n")),
        (
            "trailing_colon_unquoted",
            format!("{base}    Qwen4-35B:: 0.90\n"),
        ),
        (
            "space_in_scope_quoted",
            format!("{base}    \"local :Qwen4-35B\": 0.90\n"),
        ),
        // Unspaced `#` and `#` in quotes (YAML §6.6)
        (
            "unspaced_hash_default",
            base.replace(
                "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
                "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8#WRONG",
            ),
        ),
        ("unspaced_hash_ctx", base.replace("262144", "262144#notint")),
        ("unspaced_hash_thr", base.replace("0.50", "0.50#notfloat")),
        ("tab_before_hash_thr", base.replace("0.50", "0.50\t#tab")),
        (
            "unspaced_hash_after_model_colon",
            base.replace("model:\n", "model:#comment\n"),
        ),
        (
            "hash_inside_quoted_default",
            base.replace(
                "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
                "\"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8#WRONG\"",
            ),
        ),
        (
            "hash_inside_quoted_thr_key",
            format!("{base}    \"Qwen4#35B\": 0.90\n"),
        ),
        // Non-canonical integers in model.context_length (octal leading zero, etc.)
        ("ctx_leading_zero_octal", base.replace("262144", "0262144")),
        (
            "ctx_leading_zero_01000000",
            base.replace("262144", "01000000"),
        ),
        ("ctx_zero", base.replace("262144", "0")),
        ("ctx_underscore", base.replace("262144", "262_144")),
        ("ctx_hex", base.replace("262144", "0x40000")),
        ("ctx_oct", base.replace("262144", "0o1000000")),
        ("ctx_bin", base.replace("262144", "0b10")),
        ("ctx_plus", base.replace("262144", "+262144")),
        ("ctx_minus", base.replace("262144", "-262144")),
        ("ctx_exp", base.replace("262144", "262144e0")),
        ("ctx_dot_inf", base.replace("262144", ".inf")),
        ("ctx_dot_nan", base.replace("262144", ".nan")),
        ("ctx_sexagesimal", base.replace("262144", "1:30")),
        ("ctx_quoted", base.replace("262144", "\"262144\"")),
        // Non-canonical thresholds (kills surviving mutant R2_M7_accept_dot_inf!)
        ("thr_dot_inf", base.replace("0.50", ".inf")),
        ("thr_plus_dot_inf", base.replace("0.50", "+.inf")),
        ("thr_minus_dot_inf", base.replace("0.50", "-.inf")),
        ("thr_dot_nan", base.replace("0.50", ".nan")),
        ("thr_inf", base.replace("0.50", "inf")),
        ("thr_nan", base.replace("0.50", "nan")),
        ("thr_leading_zero_float", base.replace("0.50", "00.50")),
        ("thr_leading_zero_int", base.replace("0.50", "01")),
        ("thr_bare_2", base.replace("0.50", "2")),
        ("thr_leading_dot", base.replace("0.50", ".5")),
        ("thr_trailing_dot", base.replace("0.50", "0.")),
        ("thr_underscore", base.replace("0.50", "0.5_0")),
        ("thr_exp", base.replace("0.50", "5e-1")),
        ("thr_plus", base.replace("0.50", "+0.50")),
        ("thr_minus", base.replace("0.50", "-0.50")),
        ("thr_sexagesimal", base.replace("0.50", "1:30")),
        // model_threshold_tokens bad values & compression.threshold bad values
        (
            "global_thr_dot_inf",
            base.replace("compression:\n", "compression:\n  threshold: .inf\n"),
        ),
        (
            "global_thr_unspaced_hash",
            base.replace("compression:\n", "compression:\n  threshold: 0.75#bad\n"),
        ),
        (
            "mtt_leading_zero",
            format!("{base}  model_threshold_tokens:\n    Qwen4-35B: 0131072\n"),
        ),
        (
            "mtt_unspaced_hash",
            format!("{base}  model_threshold_tokens:\n    Qwen4-35B: 131072#bad\n"),
        ),
        (
            "mtt_empty_block",
            format!("{base}  model_threshold_tokens:\n"),
        ),
        // Unrelated block scalar and flow dict rejected (rc=2)
        (
            "unrelated_block_scalar",
            format!("{base}prompt: |\n  hello\n"),
        ),
        (
            "unrelated_flow_dict",
            format!("{base}display: {{compact: true}}\n"),
        ),
        // Duplicate across quoted and unquoted provider-scoped key
        (
            "dup_scoped_quoted_unquoted",
            format!("{base}    local:Qwen4-35B: 0.90\n    \"local:Qwen4-35B\": 0.90\n"),
        ),
    ];
    for bool_null in [
        "yes", "no", "on", "off", "y", "n", "true", "false", "null", "~",
    ] {
        reject_cases.push(("ctx_bool_null", base.replace("262144", bool_null)));
        reject_cases.push(("thr_bool_null", base.replace("0.50", bool_null)));
    }

    for (label, doc) in &reject_cases {
        assert!(
            compare_hermes_config(doc, &reg, None, false).is_err(),
            "expected Err (rc=2) for '{label}' doc:\n{doc}"
        );
    }

    // Spot-check CLI rc=2 on the key r2 repros + .inf.
    for (name, doc) in [
        (
            "bad_hash_default.yaml",
            base.replace("262k-q8", "262k-q8#WRONG"),
        ),
        ("bad_hash_ctx.yaml", base.replace("262144", "262144#notint")),
        ("bad_hash_thr.yaml", base.replace("0.50", "0.50#notfloat")),
        ("bad_octal_ctx.yaml", base.replace("262144", "0262144")),
        ("bad_dot_inf.yaml", base.replace("0.50", ".inf")),
        (
            "bad_trailing_colon.yaml",
            format!("{base}    \"Qwen4-35B:\": 0.90\n"),
        ),
    ] {
        let p = dir.path().join(name);
        std::fs::write(&p, &doc)?;
        let out = Command::new(bin)
            .args([
                "check-hermes",
                "--registry",
                path_str(&reg_path)?,
                "--hermes-config",
                path_str(&p)?,
            ])
            .output()?;
        assert_eq!(out.status.code(), Some(2), "expected rc=2 for {name}");
    }

    Ok(())
}

#[test]
fn r3_m1_check_hermes_io_and_encoding_errors_return_rc2() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = TempDir::new("r3-m1-rc2")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();

    let missing = dir.path().join("does-not-exist.yaml");
    let invalid_utf8 = dir.path().join("invalid-utf8.yaml");
    std::fs::write(&invalid_utf8, b"model:\n  default: \xff\xfe\n")?;

    let utf8_bom = dir.path().join("utf8-bom.yaml");
    std::fs::write(
        &utf8_bom,
        b"\xef\xbb\xbfmodel:\n  default: x\n  context_length: 262144\n",
    )?;

    let utf16le = dir.path().join("utf16le.yaml");
    let mut le_bytes = vec![0xffu8, 0xfe];
    for cu in "model:\n  default: x\n".encode_utf16() {
        le_bytes.extend_from_slice(&cu.to_le_bytes());
    }
    std::fs::write(&utf16le, &le_bytes)?;

    let utf16be = dir.path().join("utf16be.yaml");
    let mut be_bytes = vec![0xfeu8, 0xff];
    for cu in "model:\n  default: x\n".encode_utf16() {
        be_bytes.extend_from_slice(&cu.to_be_bytes());
    }
    std::fs::write(&utf16be, &be_bytes)?;

    let utf32le = dir.path().join("utf32le.yaml");
    let mut le32 = vec![0xffu8, 0xfe, 0x00, 0x00];
    for ch in "model:\n".chars() {
        le32.extend_from_slice(&(ch as u32).to_le_bytes());
    }
    std::fs::write(&utf32le, &le32)?;

    let utf32be = dir.path().join("utf32be.yaml");
    let mut be32 = vec![0x00u8, 0x00, 0xfe, 0xff];
    for ch in "model:\n".chars() {
        be32.extend_from_slice(&(ch as u32).to_be_bytes());
    }
    std::fs::write(&utf32be, &be32)?;

    for (label, path) in [
        ("missing", missing.as_path()),
        ("invalid_utf8", invalid_utf8.as_path()),
        ("utf8_bom", utf8_bom.as_path()),
        ("utf16le", utf16le.as_path()),
        ("utf16be", utf16be.as_path()),
        ("utf32le", utf32le.as_path()),
        ("utf32be", utf32be.as_path()),
        ("directory", dir.path()),
    ] {
        for extra in [vec![], vec!["--json"]] {
            let mut args = vec![
                "check-hermes",
                "--registry",
                path_str(&reg_path)?,
                "--hermes-config",
                path_str(path)?,
            ];
            args.extend(extra);
            let out = Command::new(bin).args(&args).output()?;
            assert_eq!(
                out.status.code(),
                Some(2),
                "expected rc=2 for {label} (args={args:?}), got {:?} stderr={}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    Ok(())
}

#[test]
fn r3_l1_l2_l4_vram_text_gpu_mismatch_and_q4_0_error() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("r3-lows")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let reg = load_registry(&reg_path).map_err(|e| e.to_string())?;
    let gguf = dir
        .path()
        .join("Qwen4-35B-A3B-Unbound-Q4_K_M-Paired-00001-of-00002.gguf");
    std::fs::write(&gguf, build_synth_gguf(&qwen4_35b_spec()))?;

    // L1: raised --min-headroom-mib with --peak-vram-mib must NOT print "1824.5 >= 2100.0".
    let out_l1 = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf)?,
            "--min-headroom-mib",
            "2100",
            "--peak-vram-mib",
            "14000,14000",
        ])
        .output()?;
    assert_eq!(out_l1.status.code(), Some(0));
    let txt_l1 = String::from_utf8(out_l1.stdout)?;
    assert!(txt_l1.contains("VRAM: PASS"), "{txt_l1}");
    assert!(txt_l1.contains(">= 1536.0 MiB"), "{txt_l1}");
    assert!(!txt_l1.contains(">= 2100.0 MiB"), "{txt_l1}");
    assert!(txt_l1.contains("startup_free floor=2100.0 MiB"), "{txt_l1}");
    assert!(txt_l1.contains("informational only"), "{txt_l1}");

    let out_l1_json = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf)?,
            "--min-headroom-mib",
            "2100",
            "--peak-vram-mib",
            "14000,14000",
            "--json",
        ])
        .output()?;
    assert_eq!(out_l1_json.status.code(), Some(0));
    let j_l1: serde_json::Value = serde_json::from_slice(&out_l1_json.stdout)?;
    assert_eq!(
        j_l1.pointer("/vram_verdict/min_free_required_mib"),
        Some(&serde_json::json!(1536.0))
    );
    assert_eq!(
        j_l1.pointer("/vram_verdict/required_headroom_mib"),
        Some(&serde_json::json!(2100.0))
    );

    // L1 fail case: raised floor exceeded by startup_free_minus_peak -> rc=2.
    let out_l1_fail = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&gguf)?,
            "--min-headroom-mib",
            "2200",
            "--peak-vram-mib",
            "14000,14000",
        ])
        .output()?;
    assert_eq!(out_l1_fail.status.code(), Some(2));
    let txt_fail = String::from_utf8(out_l1_fail.stdout)?;
    assert!(txt_fail.contains("REFUSED: vram_refused"), "{txt_fail}");

    // L2: wrong-length CLI overrides keep VRAM_GPU_COUNT_MISMATCH with None min_free_*.
    for extra in [
        ["--startup-free-mib", "16179"],
        ["--peak-vram-mib", "14000"],
    ] {
        let out_l2 = Command::new(bin)
            .args([
                "inspect",
                "--registry",
                path_str(&reg_path)?,
                "--gguf",
                path_str(&gguf)?,
                extra[0],
                extra[1],
                "--json",
            ])
            .output()?;
        assert_eq!(out_l2.status.code(), Some(2));
        let j_l2: serde_json::Value = serde_json::from_slice(&out_l2.stdout)?;
        assert!(
            j_l2.get("reason")
                .and_then(|v| v.as_str())
                .is_some_and(|r| r.starts_with("VRAM_GPU_COUNT_MISMATCH")),
            "unexpected reason: {j_l2}"
        );
        assert_eq!(
            j_l2.pointer("/vram_verdict/min_free_vram_mib"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(
            j_l2.pointer("/vram_verdict/min_free_source"),
            Some(&serde_json::Value::Null)
        );
    }

    // L2 (failing DRM + wrong-length override): still keeps VRAM_GPU_COUNT_MISMATCH intact.
    let raw_reg = std::fs::read_to_string(&reg_path)?;
    let bad_drm_reg = dir.path().join("bad-drm.toml");
    std::fs::write(
        &bad_drm_reg,
        raw_reg.replace(
            "saturated_free_drm_mib = [1946.7, 1824.5]",
            "saturated_free_drm_mib = [1200.0, 1200.0]",
        ),
    )?;
    let out_l2_bad = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&bad_drm_reg)?,
            "--gguf",
            path_str(&gguf)?,
            "--startup-free-mib",
            "16179",
            "--json",
        ])
        .output()?;
    assert_eq!(out_l2_bad.status.code(), Some(2));
    let j_l2_bad: serde_json::Value = serde_json::from_slice(&out_l2_bad.stdout)?;
    assert!(
        j_l2_bad
            .get("reason")
            .and_then(|v| v.as_str())
            .is_some_and(|r| r.starts_with("VRAM_GPU_COUNT_MISMATCH")),
        "unexpected reason: {j_l2_bad}"
    );
    assert_eq!(
        j_l2_bad.pointer("/vram_verdict/min_free_vram_mib"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(
        j_l2_bad.pointer("/vram_verdict/min_free_source"),
        Some(&serde_json::Value::Null)
    );

    // L4: q4_0 fails loudly with explicit unsupported KV type error.
    let Err(err_kv) = kv_bytes_per_elem_checked("q4_0") else {
        return Err("q4_0 must fail loudly".into());
    };
    assert!(err_kv.contains("unsupported KV type 'q4_0'"), "{err_kv}");
    let q4_prof = read_gguf_profile_stream(Cursor::new(build_synth_gguf(&qwen4_35b_spec())))
        .map_err(|e| e.to_string())?;
    let mut q4_bad = reg
        .models
        .iter()
        .find(|m| m.id == "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8")
        .ok_or("missing qwen4 262k")?
        .clone();
    q4_bad.engine.cache_type_k = "q4_0".into();
    let Err(err_est) = estimate_kv_mib_per_gpu_checked(&q4_prof, &q4_bad, &reg.capabilities, 2)
    else {
        return Err("q4_0 estimate must fail loudly".into());
    };
    assert!(err_est.contains("unsupported KV type 'q4_0'"), "{err_est}");

    Ok(())
}

#[test]
fn r4_h1_m1_m2_case_mismatch_model_override_and_auto_provider(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("r4-h1-m1-m2")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let reg = load_registry(&reg_path).map_err(|e| e.to_string())?;

    let mk_yaml = |provider_line: &str, default: &str, ctx: u64, extra_thr: &str| {
        format!(
            "model:\n{provider_line}  default: {default}\n  context_length: {ctx}\ncompression:\n  threshold: 0.90\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n{extra_thr}"
        )
    };

    // H1: Canonical IDs and aliases (including `.gguf` suffix) pass rc=0.
    for preset in reg
        .models
        .iter()
        .filter(|m| m.status == PresetStatus::Active)
    {
        let ok_doc = mk_yaml("", &preset.id, preset.hermes.context_length, "");
        let rep = compare_hermes_config(&ok_doc, &reg, None, false)?;
        assert!(
            rep.ok,
            "expected OK for canonical id {}: {:?}",
            preset.id, rep.mismatches
        );

        for alias in &preset.aliases {
            for candidate in [alias.clone(), format!("{alias}.gguf")] {
                let doc = mk_yaml("", &candidate, preset.hermes.context_length, "");
                let rep = compare_hermes_config(&doc, &reg, None, false)?;
                assert!(
                    rep.ok,
                    "expected OK for canonical alias '{candidate}': {:?}",
                    rep.mismatches
                );
            }
        }

        // H1: All 6 lower/upper active preset ID variants MUST fail with threshold_key_unmatched (rc=1).
        for (tag, variant) in [
            ("lower", preset.id.to_ascii_lowercase()),
            ("upper", preset.id.to_ascii_uppercase()),
        ] {
            if variant == preset.id {
                continue;
            }
            let doc = mk_yaml("", &variant, preset.hermes.context_length, "");
            let rep = compare_hermes_config(&doc, &reg, None, false)?;
            assert!(
                !rep.ok
                    && rep
                        .mismatches
                        .iter()
                        .any(|m| m.kind == "threshold_key_unmatched"),
                "expected threshold_key_unmatched for {tag} id '{variant}', got: {:?}",
                rep.mismatches
            );
            let p = dir
                .path()
                .join(format!("h1-{}-{tag}.yaml", preset.hermes.threshold_key));
            std::fs::write(&p, &doc)?;
            let out = Command::new(bin)
                .args([
                    "check-hermes",
                    "--registry",
                    path_str(&reg_path)?,
                    "--hermes-config",
                    path_str(&p)?,
                ])
                .output()?;
            assert_eq!(
                out.status.code(),
                Some(1),
                "expected CLI rc=1 for {tag} id '{variant}', got {:?}",
                out.status.code()
            );
        }

        // H1: Lowercase and uppercase alias variants (bare and `.gguf`) MUST also fail (rc=1).
        for alias in &preset.aliases {
            for (tag, variant) in [
                ("alias_lower", alias.to_ascii_lowercase()),
                ("alias_upper", alias.to_ascii_uppercase()),
                (
                    "alias_lower_gguf",
                    format!("{}.gguf", alias.to_ascii_lowercase()),
                ),
                (
                    "alias_upper_gguf",
                    format!("{}.gguf", alias.to_ascii_uppercase()),
                ),
            ] {
                let doc = mk_yaml("", &variant, preset.hermes.context_length, "");
                let rep = compare_hermes_config(&doc, &reg, None, false)?;
                assert!(
                    !rep.ok
                        && rep
                            .mismatches
                            .iter()
                            .any(|m| m.kind == "threshold_key_unmatched"),
                    "expected threshold_key_unmatched for {tag} '{variant}', got: {:?}",
                    rep.mismatches
                );
            }
        }
    }

    // H1 + --model: lowercase model.default with canonical --model MUST still fail (rc=1).
    let qwen_id = "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8";
    let qwen_sup = "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M";
    let nemo_id = "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE";
    let lc_doc = mk_yaml("", &qwen_id.to_ascii_lowercase(), 262144, "");
    let lc_rep = compare_hermes_config(&lc_doc, &reg, Some(qwen_id), false)?;
    assert!(
        !lc_rep.ok
            && lc_rep
                .mismatches
                .iter()
                .any(|m| m.kind == "threshold_key_unmatched"),
        "expected threshold_key_unmatched even with --model, got: {:?}",
        lc_rep.mismatches
    );

    // M1: --model <active> must NOT return OK when model.default is superseded or a different model.
    let sup_doc = mk_yaml("", qwen_sup, 262144, "");
    let sup_rep = compare_hermes_config(&sup_doc, &reg, Some(qwen_id), false)?;
    assert!(
        !sup_rep.ok
            && sup_rep
                .mismatches
                .iter()
                .any(|m| m.kind == "superseded_model")
            && sup_rep
                .mismatches
                .iter()
                .any(|m| m.kind == "model_default_mismatch"),
        "expected superseded_model + model_default_mismatch, got: {:?}",
        sup_rep.mismatches
    );
    let sup_path = dir.path().join("m1-superseded-default.yaml");
    std::fs::write(&sup_path, &sup_doc)?;
    let out_m1 = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&sup_path)?,
            "--model",
            qwen_id,
        ])
        .output()?;
    assert_eq!(
        out_m1.status.code(),
        Some(1),
        "expected CLI rc=1 for M1 repro"
    );

    // Even with --allow-superseded, a different model.default still fails model_default_mismatch.
    let sup_allow = compare_hermes_config(&sup_doc, &reg, Some(qwen_id), true)?;
    assert!(
        !sup_allow.ok
            && sup_allow
                .mismatches
                .iter()
                .any(|m| m.kind == "model_default_mismatch"),
        "expected model_default_mismatch with --allow-superseded, got: {:?}",
        sup_allow.mismatches
    );

    // Different active model in model.default vs --model fails model_default_mismatch.
    let diff_active = mk_yaml("", nemo_id, 262144, "");
    let diff_rep = compare_hermes_config(&diff_active, &reg, Some(qwen_id), false)?;
    assert!(
        !diff_rep.ok
            && diff_rep
                .mismatches
                .iter()
                .any(|m| m.kind == "model_default_mismatch"),
        "expected model_default_mismatch for different active preset, got: {:?}",
        diff_rep.mismatches
    );

    // Unknown model.default vs --model <active> fails model_default_mismatch.
    let unk_doc = mk_yaml("", "some-other-model", 262144, "");
    let unk_rep = compare_hermes_config(&unk_doc, &reg, Some(qwen_id), false)?;
    assert!(
        !unk_rep.ok
            && unk_rep
                .mismatches
                .iter()
                .any(|m| m.kind == "model_default_mismatch"),
        "expected model_default_mismatch for unknown default vs --model, got: {:?}",
        unk_rep.mismatches
    );

    // Matching --model (canonical id or canonical alias of same preset) passes rc=0.
    let alias_doc = mk_yaml(
        "",
        "Qwen4-35B-A3B-Unbound-Q4_K_M-Paired-00001-of-00002.gguf",
        262144,
        "",
    );
    assert!(compare_hermes_config(&alias_doc, &reg, Some(qwen_id), false)?.ok);

    // M2: model.provider: auto (any case, quoted or unquoted) is treated like absent/empty.
    for prov_val in ["auto", "AUTO", "Auto", "\"auto\"", "'auto'"] {
        for override_line in [
            "    \"local:Qwen4-35B\": 0.90\n",
            "    \"openrouter:Qwen4-35B\": 0.90\n",
            "    \"auto:Qwen4-35B\": 0.90\n",
        ] {
            let doc = mk_yaml(
                &format!("  provider: {prov_val}\n"),
                qwen_id,
                262144,
                override_line,
            );
            let rep = compare_hermes_config(&doc, &reg, None, false)?;
            assert!(
                !rep.ok
                    && rep
                        .mismatches
                        .iter()
                        .any(|m| m.kind == "threshold_override_mismatch"),
                "expected rc=1 override mismatch for provider={prov_val} key={override_line:?}, got: {:?}",
                rep.mismatches
            );
        }
    }
    let auto_path = dir.path().join("m2-auto.yaml");
    std::fs::write(
        &auto_path,
        mk_yaml(
            "  provider: auto\n",
            qwen_id,
            262144,
            "    local:Qwen4-35B: 0.90\n",
        ),
    )?;
    let out_m2 = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&auto_path)?,
        ])
        .output()?;
    assert_eq!(
        out_m2.status.code(),
        Some(1),
        "expected CLI rc=1 for M2 repro"
    );

    // R5 fail-closed: provider: local must NOT downgrade other-scope overrides to warnings.
    let local_other = mk_yaml(
        "  provider: local\n",
        qwen_id,
        262144,
        "    \"openrouter:Qwen4-35B\": 0.90\n",
    );
    let rep_local_other = compare_hermes_config(&local_other, &reg, None, false)?;
    assert!(!rep_local_other.ok);
    assert!(rep_local_other.mismatches.iter().any(|m| {
        m.kind == "threshold_override_mismatch" && m.message.contains("provider='openrouter'")
    }));
    let local_same = mk_yaml(
        "  provider: local\n",
        qwen_id,
        262144,
        "    \"local:Qwen4-35B\": 0.90\n",
    );
    assert!(!compare_hermes_config(&local_same, &reg, None, false)?.ok);

    Ok(())
}

#[test]
fn r5_h1_fail_closed_all_scopes_regardless_of_provider() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("r5-h1-fail-closed")?;
    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();
    let reg = load_registry(&reg_path).map_err(|e| e.to_string())?;
    let qwen_id = "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8";

    let mk_yaml = |provider_line: &str, default: &str, ctx: u64, extra_thr: &str| {
        format!(
            "model:\n{provider_line}  default: {default}\n  context_length: {ctx}\ncompression:\n  threshold: 0.90\n  model_thresholds:\n    NemoChonk: 0.38\n    Qwen4-35B: 0.50\n    Flash-Next: 0.57\n{extra_thr}"
        )
    };

    // Every Hermes alias class, custom:*, fallback/unknown, auto, empty, and absent provider
    // MUST evaluate bare plus EVERY scope present in compression.model_thresholds (fail closed).
    let providers = [
        "",
        "  provider: \"\"\n",
        "  provider: ''\n",
        "  provider: auto\n",
        "  provider: AUTO\n",
        "  provider: local\n",
        "  provider: LOCAL\n",
        "  provider: ollama\n",
        "  provider: vllm\n",
        "  provider: llamacpp\n",
        "  provider: llama.cpp\n",
        "  provider: llama-cpp\n",
        "  provider: openai\n",
        "  provider: custom\n",
        "  provider: custom:my-local\n",
        "  provider: custom:alt\n",
        "  provider: or\n",
        "  provider: open-router\n",
        "  provider: openrouter\n",
        "  provider: claude\n",
        "  provider: claude-code\n",
        "  provider: anthropic\n",
        "  provider: google\n",
        "  provider: aws\n",
        "  provider: glm\n",
        "  provider: kimi\n",
        "  provider: none\n",
        "  provider: default\n",
        "  provider: unset\n",
        "  provider: unknown-vendor\n",
    ];
    let scopes = ["local", "custom", "openrouter", "anthropic"];
    for prov_line in providers {
        for scope in scopes {
            let extra = format!("    \"{scope}:Qwen4-35B\": 0.90\n");
            let doc = mk_yaml(prov_line, qwen_id, 262144, &extra);
            let rep = compare_hermes_config(&doc, &reg, None, false)?;
            assert!(
                !rep.ok
                    && rep.mismatches.iter().any(|m| {
                        m.kind == "threshold_override_mismatch"
                            && m.message.contains(&format!("provider='{scope}'"))
                    }),
                "expected rc=1 naming provider='{scope}' for provider_line={prov_line:?}, got: {:?}",
                rep.mismatches
            );
        }

        // Unrelated scoped keys (do not match any active preset) keep rc=0.
        let unrelated = "    \"local:SomeOtherModel\": 0.90\n    \"custom:Other-7B\": 0.12\n    \"openrouter:DeepSeek-V3\": 0.80\n    \"anthropic:claude-sonnet\": 0.70\n";
        let doc_ok = mk_yaml(prov_line, qwen_id, 262144, unrelated);
        let rep_ok = compare_hermes_config(&doc_ok, &reg, None, false)?;
        assert!(
            rep_ok.ok,
            "expected rc=0 for unrelated scoped keys with provider_line={prov_line:?}, got: {:?}",
            rep_ok.mismatches
        );

        // Case-mismatched scoped key that does not substring-match active presets keeps rc=0.
        let non_matching_case =
            "    \"local:qwen4-35b\": 0.90\n    \"openrouter:nemochonk\": 0.20\n";
        let doc_case = mk_yaml(prov_line, qwen_id, 262144, non_matching_case);
        let rep_case = compare_hermes_config(&doc_case, &reg, None, false)?;
        assert!(
            rep_case.ok,
            "expected rc=0 for non-matching case scoped keys with provider_line={prov_line:?}, got: {:?}",
            rep_case.mismatches
        );

        // Shorter scoped keys that lose in length ranking to the bare registry key keep rc=0.
        let shorter = "    \"local:Qwen4\": 0.90\n    \"openrouter:Nemo\": 0.20\n    \"custom:Flash\": 0.10\n";
        let doc_short = mk_yaml(prov_line, qwen_id, 262144, shorter);
        let rep_short = compare_hermes_config(&doc_short, &reg, None, false)?;
        assert!(
            rep_short.ok,
            "expected rc=0 for losing shorter scoped keys with provider_line={prov_line:?}, got: {:?}",
            rep_short.mismatches
        );
    }

    // Same-value scoped tie, longer scoped override, same-length bare tie, longer bare override,
    // and scoped overrides targeting other active presets all fail rc=1.
    let winning_overrides = [
        ("same_val_scoped_tie", "    \"local:Qwen4-35B\": 0.50\n"),
        ("upper_scope_tie", "    \"OPENROUTER:Qwen4-35B\": 0.90\n"),
        (
            "longer_scoped_same_val",
            "    \"custom:Qwen4-35B-A3B\": 0.50\n",
        ),
        ("bare_len9_tie", "    \"4-35B-A3B\": 0.90\n"),
        ("bare_longer", "    \"Qwen4-35B-A3B\": 0.90\n"),
        ("other_active_nemo", "    \"local:NemoChonk\": 0.90\n"),
        ("other_active_flash", "    \"anthropic:Flash-Next\": 0.90\n"),
    ];
    for (tag, extra) in winning_overrides {
        let doc = mk_yaml("  provider: unknown-vendor\n", qwen_id, 262144, extra);
        let rep = compare_hermes_config(&doc, &reg, None, false)?;
        assert!(
            !rep.ok
                && rep
                    .mismatches
                    .iter()
                    .any(|m| m.kind == "threshold_override_mismatch"),
            "expected threshold_override_mismatch for '{tag}', got: {:?}",
            rep.mismatches
        );
    }

    // CLI rc=1 verification for representative alias classes (including custom:my-local repro).
    let cli_cases = [
        (
            "custom-my-local",
            "  provider: custom:my-local\n",
            "    \"custom:Qwen4-35B\": 0.90\n",
            "provider='custom'",
        ),
        (
            "or-openrouter",
            "  provider: or\n",
            "    \"openrouter:Qwen4-35B\": 0.90\n",
            "provider='openrouter'",
        ),
        (
            "claude-anthropic",
            "  provider: claude\n",
            "    \"anthropic:Qwen4-35B\": 0.90\n",
            "provider='anthropic'",
        ),
        (
            "local-openrouter",
            "  provider: local\n",
            "    \"openrouter:Qwen4-35B\": 0.90\n",
            "provider='openrouter'",
        ),
        (
            "none-local",
            "  provider: none\n",
            "    \"local:Qwen4-35B\": 0.90\n",
            "provider='local'",
        ),
    ];
    for (tag, prov_line, extra, expected_scope) in cli_cases {
        let p = dir.path().join(format!("{tag}.yaml"));
        std::fs::write(&p, mk_yaml(prov_line, qwen_id, 262144, extra))?;
        let out = Command::new(bin)
            .args([
                "check-hermes",
                "--registry",
                path_str(&reg_path)?,
                "--hermes-config",
                path_str(&p)?,
            ])
            .output()?;
        assert_eq!(
            out.status.code(),
            Some(1),
            "expected CLI rc=1 for {tag}, got {:?}",
            out.status.code()
        );
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            combined.contains(expected_scope),
            "expected CLI output for {tag} to mention {expected_scope}, got: {combined}"
        );
    }

    // CLI rc=0 verification with unrelated scoped keys and explicit provider alias.
    let ok_path = dir.path().join("alias-unrelated-ok.yaml");
    std::fs::write(
        &ok_path,
        mk_yaml(
            "  provider: custom:my-local\n",
            qwen_id,
            262144,
            "    \"openrouter:OtherModel\": 0.90\n",
        ),
    )?;
    let out_ok = Command::new(bin)
        .args([
            "check-hermes",
            "--registry",
            path_str(&reg_path)?,
            "--hermes-config",
            path_str(&ok_path)?,
        ])
        .output()?;
    assert_eq!(
        out_ok.status.code(),
        Some(0),
        "expected CLI rc=0 for unrelated scoped key, got {:?}: {}",
        out_ok.status.code(),
        String::from_utf8_lossy(&out_ok.stderr)
    );

    Ok(())
}
