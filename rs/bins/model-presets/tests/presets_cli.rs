//! Integration and unit tests for `model-presets`.
//! Uses synthetic GGUF headers only (no model weights, no GPU, no live configs).

use model_presets_cli::gguf_header::{read_gguf_profile, read_gguf_profile_stream, GgufProfile};
use model_presets_cli::registry::{
    is_tiered_kv_allowed, load_registry, match_preset, parse_and_validate_registry, MatchOutcome,
};
use model_presets_cli::render::{
    apply_with_backup, derive_hermes_values, render_models_ini_section, update_hermes_yaml,
    update_models_ini, validate_models_ini,
};
use model_presets_cli::vram::{check_vram_headroom, estimate_kv_mib_per_gpu, per_layer_kv_heads};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

const NEMOCHONK_KV_HEADS: &[u32] = &[
    0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0,
    1, 0, 0, 0, 1, 0, 0, 0, 1,
];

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

fn temp_dir(tag: &str) -> Result<PathBuf, std::io::Error> {
    let dir =
        std::env::temp_dir().join(format!("noevia-model-presets-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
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
    let dir = temp_dir("cli")?;
    let gguf_path = dir.join("NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE.gguf");
    std::fs::write(&gguf_path, build_synth_gguf(&nemochonk_spec()))?;

    let ini_path = dir.join("models.ini");
    let orig_ini = "version = 1\n\n[other-model]\nmodel = /models/other.gguf\nctx-size = 4096\n";
    std::fs::write(&ini_path, orig_ini)?;

    let hermes_path = dir.join("config.yaml");
    let orig_hermes = "model:\n  default: NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE\n\ncompression:\n  threshold: 0.50\n  model_thresholds:\n    NemoChonk: 0.50\n";
    std::fs::write(&hermes_path, orig_hermes)?;

    let bin = env!("CARGO_BIN_EXE_model-presets");
    let reg_path = repo_registry_path();

    // 1. Dry-run leaves files untouched and exits 0.
    let dry = Command::new(bin)
        .args([
            "inspect",
            "--registry",
            reg_path.to_str().ok_or("bad reg path")?,
            "--gguf",
            gguf_path.to_str().ok_or("bad gguf path")?,
            "--models-ini",
            ini_path.to_str().ok_or("bad ini path")?,
            "--hermes-config",
            hermes_path.to_str().ok_or("bad hermes path")?,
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
            reg_path.to_str().ok_or("bad reg path")?,
            "--gguf",
            gguf_path.to_str().ok_or("bad gguf path")?,
            "--models-ini",
            ini_path.to_str().ok_or("bad ini path")?,
            "--hermes-config",
            hermes_path.to_str().ok_or("bad hermes path")?,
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
        &model_presets_cli::render::HermesValues {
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
            reg_path.to_str().ok_or("bad reg path")?,
            "--gguf",
            gguf_path.to_str().ok_or("bad gguf path")?,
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

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
