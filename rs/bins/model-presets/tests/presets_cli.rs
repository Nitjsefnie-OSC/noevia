//! Integration and unit tests for `model-presets`.
//! Uses synthetic GGUF headers only (no model weights, no GPU, no live configs).

use model_presets_cli::gguf_header::{read_gguf_profile, read_gguf_profile_stream, GgufProfile};
use model_presets_cli::registry::{
    is_tiered_kv_allowed, load_registry, match_preset, parse_and_validate_registry, MatchOutcome,
};
use model_presets_cli::render::{
    apply_files_with_backup, apply_with_backup, derive_hermes_values, format_ini_env_value,
    render_models_ini_section, update_hermes_yaml, update_models_ini, validate_hermes_yaml,
    validate_models_ini, ApplyItem, HermesValues,
};
use model_presets_cli::vram::{
    check_vram_headroom, estimate_kv_mib_per_gpu, per_layer_kv_heads, scale_measured_peaks,
};
use std::cell::Cell;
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

    // Qwen4-35B-A3B live 131K f16
    let q4_bytes = build_synth_gguf(&qwen4_35b_spec());
    let q4_prof = read_gguf_profile_stream(Cursor::new(q4_bytes)).map_err(|e| e.to_string())?;
    let q4 = match match_preset(&reg, &q4_prof, Some("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M")) {
        MatchOutcome::Matched(p) => p,
        other => return Err(format!("expected Qwen4 match, got {other:?}").into()),
    };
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

    // Hybrid full_attention_interval=4 gives 10 trunk KV layers + 1 MTP layer, not 40.
    let q4_kv_heads = per_layer_kv_heads(&q4_prof);
    let active_layers = q4_kv_heads.iter().filter(|&&h| h > 0).count();
    assert_eq!(active_layers, 11);
    let q4_kv = estimate_kv_mib_per_gpu(&q4_prof, q4, &reg.capabilities, 2)
        .ok_or("expected Qwen4 KV estimate")?;
    let total_q4_kv: f64 = q4_kv.iter().sum();
    // 11 * (131072 * 2 * 256 * 4 + 131072 * 128 * 2) / 1024^2 = 11 * 288.0 = 3168.0 MiB
    assert!((total_q4_kv - 3168.0).abs() < 0.2);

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

    // Pending qualification preset (Qwen4 262K q8_0) must not match as active
    let q4_bytes = build_synth_gguf(&qwen4_35b_spec());
    let q4_prof = read_gguf_profile_stream(Cursor::new(q4_bytes)).map_err(|e| e.to_string())?;
    match match_preset(
        &reg,
        &q4_prof,
        Some("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8"),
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
    let q4_path = dir.path().join("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M.gguf");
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
    let q4_path = dir.path().join("Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M.gguf");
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

    // Qwen4 has no measured_vram; omitting --startup-free-mib must fail closed (never assume ceiling).
    let q4_out = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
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
    assert_eq!(kv_none.get(1).copied(), Some(0.0));
    assert!((kv_none.first().copied().unwrap_or(0.0) - 3168.0).abs() < 0.2);

    let mut q4_tensor = q4_none.clone();
    q4_tensor.engine.split_mode = "tensor".into();
    q4_tensor.engine.tensor_split = Some(vec![50, 50]);
    let kv_tensor =
        estimate_kv_mib_per_gpu(&q4_prof, &q4_tensor, &reg.capabilities, 2).ok_or("expected kv")?;
    assert!((kv_tensor.first().copied().unwrap_or(0.0) - 1584.0).abs() < 0.2);
    assert!((kv_tensor.get(1).copied().unwrap_or(0.0) - 1584.0).abs() < 0.2);

    Ok(())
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

    for expected in [
        "temp = 1",
        "top-p = 0.95",
        "top-k = 20",
        "min-p = 0",
        "presence-penalty = 0",
        "env.OMP_WAIT_POLICY = active",
        "env.GGML_SYCL_FA_DPAS_F16 = 1",
        "env.GGML_SYCL_MOE_FAST_V2 = 7",
        "env.LLAMA_MOE_CACHE_PIN_FRAC = 0.60",
        "env.LLAMA_MOE_CACHE_PREFETCH = 1",
    ] {
        assert!(
            rendered.contains(expected),
            "Flash-Next rendered INI missing '{expected}'"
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
        "aliases = [\n  \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\",\n]",
        "aliases = [\n  \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8\",\n  \"Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M\",\n]",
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

    let pend = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            path_str(&reg_path)?,
            "--gguf",
            path_str(&q4_path)?,
            "--name",
            "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8",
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
