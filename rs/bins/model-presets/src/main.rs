//! `model-presets`: autodetect GGUF header metadata, match the versioned preset registry,
//! enforce VRAM-floor and architecture safety rules, and print (or safely `--apply` with
//! backup + validation + rollback) the derived `models.ini` section and Hermes config values.
//!
//! Exit codes:
//! - 0: OK (registry valid, `check-hermes` positively verified, or active preset matched and all safety checks passed)
//! - 1: mismatch (`check-hermes`) or I/O error (`inspect --apply`)
//! - 2: refused (usage error, invalid registry, unknown model, pending qualification,
//!   structural mismatch, unvalidated tiered KV, VRAM floor violation, or `check-hermes`
//!   unsafe/unparseable/unreadable/invalid-UTF-8 input)

#![forbid(unsafe_code)]

use model_presets_cli::gguf_header::read_gguf_profile;
use model_presets_cli::registry::{
    load_registry, match_preset_with_options, MatchOutcome, PresetStatus,
};
use model_presets_cli::render::{
    apply_files_with_backup_pinned, compare_hermes_config, derive_hermes_values, format_threshold,
    read_regular_file_utf8, render_models_ini_section, simple_diff, update_hermes_yaml,
    update_models_ini, validate_hermes_yaml, validate_models_ini, ApplyItem, FileIdentity,
    ReadTargetError,
};
use model_presets_cli::vram::{
    check_vram_headroom, estimate_kv_mib_per_gpu_checked, is_valid_peak_vram_mib,
    scale_measured_peaks, MAX_PHYSICAL_VRAM_CEILING_MIB, MIN_PEAK_VRAM_MIB, MIN_VRAM_HEADROOM_MIB,
};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
usage:
  model-presets check --registry <path> [--json]
  model-presets check-hermes --registry <path> --hermes-config <path> [--model <id_or_alias>]
      [--allow-superseded] [--json]
  model-presets inspect --registry <path> --gguf <path> [--name <alias>]
      [--allow-superseded]
      [--startup-free-mib a,b] [--physical-ceiling-mib a,b] [--min-headroom-mib N]
      [--peak-vram-mib a,b] [--models-ini <path>] [--hermes-config <path>]
      [--apply] [--json]";

#[derive(Serialize)]
struct InspectReport {
    ok: bool,
    status: String,
    reason: Option<String>,
    preset_id: Option<String>,
    validated_image: Option<String>,
    evidence_ref: Option<String>,
    superseded_override: bool,
    profile: model_presets_cli::gguf_header::GgufProfile,
    vram_verdict: Option<model_presets_cli::vram::VramVerdict>,
    saturated_free_drm_mib: Option<Vec<f64>>,
    estimated_kv_mib: Option<Vec<f64>>,
    hermes: Option<model_presets_cli::render::HermesValues>,
    nv_lane_slot_map: Option<String>,
    models_ini_section: Option<String>,
    warnings: Vec<String>,
    applied: bool,
    backups: Vec<String>,
}

#[derive(Serialize)]
struct ErrorReport<'a> {
    ok: bool,
    status: &'a str,
    reason: &'a str,
}

fn fail(msg: &str, code: u8, emit_json: bool) -> ExitCode {
    if emit_json {
        let rep = ErrorReport {
            ok: false,
            status: "error",
            reason: msg,
        };
        if let Ok(json) = serde_json::to_string_pretty(&rep) {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{json}");
            let _ = out.flush();
            return ExitCode::from(code);
        }
    }
    let _ = writeln!(std::io::stderr().lock(), "model-presets: {msg}");
    ExitCode::from(code)
}

fn parse_vram_csv(raw: &str, flag: &str, is_peak: bool) -> Result<Vec<f64>, String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let s = part.trim();
        if s.is_empty() {
            return Err(format!("{flag} contains empty numeric entry"));
        }
        let v: f64 = s
            .parse()
            .map_err(|_| format!("{flag}: invalid float value '{s}'"))?;
        if is_peak {
            if !is_valid_peak_vram_mib(v) {
                return Err(format!(
                    "{flag}: value '{s}' must be normal, finite, and in [{MIN_PEAK_VRAM_MIB}, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
                ));
            }
        } else if !v.is_finite() || v <= 0.0 || v > MAX_PHYSICAL_VRAM_CEILING_MIB {
            return Err(format!(
                "{flag}: value '{s}' must be finite and in (0, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
            ));
        }
        out.push(v);
    }
    if out.is_empty() {
        return Err(format!("{flag}: empty numeric list"));
    }
    Ok(out)
}

fn take_val(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn model_stem(path: &Path) -> Option<String> {
    path.file_stem().and_then(|s| s.to_str()).map(str::to_owned)
}

fn has_json_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "--json")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let emit_json = has_json_flag(&args);
    let Some(cmd) = args.first().map(String::as_str) else {
        return fail(USAGE, 2, emit_json);
    };

    match cmd {
        "check" => run_check(args.get(1..).unwrap_or(&[])),
        "check-hermes" => run_check_hermes(args.get(1..).unwrap_or(&[])),
        "inspect" => run_inspect(args.get(1..).unwrap_or(&[])),
        "-h" | "--help" => {
            let _ = writeln!(std::io::stdout().lock(), "{USAGE}");
            ExitCode::SUCCESS
        }
        _ => fail(USAGE, 2, emit_json),
    }
}

fn set_once<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate option '{flag}' is not allowed"));
    }
    *slot = Some(value);
    Ok(())
}

fn run_check(args: &[String]) -> ExitCode {
    let emit_json = has_json_flag(args);
    let mut registry: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args.get(i).map(String::as_str) {
            Some("--registry") => {
                match take_val(args, &mut i, "--registry")
                    .and_then(|v| set_once(&mut registry, PathBuf::from(v), "--registry"))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            Some("--json") => {}
            _ => return fail(USAGE, 2, emit_json),
        }
        i += 1;
    }
    let Some(reg_path) = registry else {
        return fail("--registry is required", 2, emit_json);
    };
    match load_registry(&reg_path) {
        Ok(reg) => {
            if emit_json {
                let rep = serde_json::json!({
                    "ok": true,
                    "status": "ok",
                    "schema_version": reg.schema_version,
                    "models": reg.models.len(),
                    "tiered_kv_arches": reg.capabilities.tiered_kv_validated_arches,
                });
                if let Ok(json) = serde_json::to_string_pretty(&rep) {
                    let _ = writeln!(std::io::stdout().lock(), "{json}");
                }
            } else {
                let _ = writeln!(
                    std::io::stdout().lock(),
                    "OK: schema_version={} models={} tiered_kv_arches={:?}",
                    reg.schema_version,
                    reg.models.len(),
                    reg.capabilities.tiered_kv_validated_arches
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e.to_string(), 2, emit_json),
    }
}

fn run_check_hermes(args: &[String]) -> ExitCode {
    let emit_json = has_json_flag(args);
    let mut registry: Option<PathBuf> = None;
    let mut hermes_path: Option<PathBuf> = None;
    let mut model_hint: Option<String> = None;
    let mut allow_superseded = false;

    let mut i = 0;
    while i < args.len() {
        let flag = args.get(i).map(String::as_str).unwrap_or("");
        match flag {
            "--registry" => {
                match take_val(args, &mut i, flag)
                    .and_then(|v| set_once(&mut registry, PathBuf::from(v), flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--hermes-config" => {
                match take_val(args, &mut i, flag)
                    .and_then(|v| set_once(&mut hermes_path, PathBuf::from(v), flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--model" => {
                match take_val(args, &mut i, flag).and_then(|v| set_once(&mut model_hint, v, flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--allow-superseded" => allow_superseded = true,
            "--json" => {}
            _ => return fail(&format!("unknown option '{flag}'\n{USAGE}"), 2, emit_json),
        }
        i += 1;
    }

    let (Some(reg_path), Some(h_path)) = (registry, hermes_path) else {
        return fail("--registry and --hermes-config are required", 2, emit_json);
    };
    let reg = match load_registry(&reg_path) {
        Ok(r) => r,
        Err(e) => return fail(&e.to_string(), 2, emit_json),
    };
    let (yaml_text, _id) = match read_regular_file_utf8(&h_path) {
        Ok(pair) => pair,
        Err(ReadTargetError::Refused(msg)) | Err(ReadTargetError::Io(msg)) => {
            return fail(&msg, 2, emit_json);
        }
    };
    let report =
        match compare_hermes_config(&yaml_text, &reg, model_hint.as_deref(), allow_superseded) {
            Ok(r) => r,
            Err(e) => return fail(&e, 2, emit_json),
        };

    let mut out = std::io::stdout().lock();
    if emit_json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => {
                let _ = writeln!(out, "{json}");
            }
            Err(e) => return fail(&format!("json serialize failed: {e}"), 1, false),
        }
    } else {
        let status = if report.ok { "OK" } else { "MISMATCH" };
        let _ = writeln!(
            out,
            "HERMES_CHECK: {status} checked_thresholds={} mismatches={} model.default={:?} model.context_length={:?}",
            report.checked_thresholds,
            report.mismatches.len(),
            report.model_default,
            report.model_context_length
        );
        for m in &report.mismatches {
            let _ = writeln!(out, "MISMATCH: [{}] {}", m.kind, m.message);
        }
        for w in &report.warnings {
            let _ = writeln!(out, "WARNING: {w}");
        }
    }
    let _ = out.flush();
    if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn run_inspect(args: &[String]) -> ExitCode {
    let emit_json = has_json_flag(args);
    let mut registry: Option<PathBuf> = None;
    let mut gguf_path: Option<PathBuf> = None;
    let mut name_hint: Option<String> = None;
    let mut startup_free: Option<Vec<f64>> = None;
    let mut phys_ceiling: Option<Vec<f64>> = None;
    let mut peak_override: Option<Vec<f64>> = None;
    let mut min_headroom: Option<f64> = None;
    let mut models_ini_path: Option<PathBuf> = None;
    let mut hermes_path: Option<PathBuf> = None;
    let mut allow_superseded = false;
    let mut do_apply = false;

    let mut i = 0;
    while i < args.len() {
        let flag = args.get(i).map(String::as_str).unwrap_or("");
        match flag {
            "--registry" => {
                match take_val(args, &mut i, flag)
                    .and_then(|v| set_once(&mut registry, PathBuf::from(v), flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--gguf" => {
                match take_val(args, &mut i, flag)
                    .and_then(|v| set_once(&mut gguf_path, PathBuf::from(v), flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--name" => {
                match take_val(args, &mut i, flag).and_then(|v| set_once(&mut name_hint, v, flag)) {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--startup-free-mib" => {
                match take_val(args, &mut i, flag)
                    .and_then(|s| parse_vram_csv(&s, flag, false))
                    .and_then(|v| set_once(&mut startup_free, v, flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--physical-ceiling-mib" => {
                match take_val(args, &mut i, flag)
                    .and_then(|s| parse_vram_csv(&s, flag, false))
                    .and_then(|v| set_once(&mut phys_ceiling, v, flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--peak-vram-mib" => {
                match take_val(args, &mut i, flag)
                    .and_then(|s| parse_vram_csv(&s, flag, true))
                    .and_then(|v| set_once(&mut peak_override, v, flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--min-headroom-mib" => match take_val(args, &mut i, flag) {
                Ok(s) => match s.parse::<f64>() {
                    Ok(v)
                        if v.is_finite()
                            && (MIN_VRAM_HEADROOM_MIB..=MAX_PHYSICAL_VRAM_CEILING_MIB)
                                .contains(&v) =>
                    {
                        if let Err(e) = set_once(&mut min_headroom, v, flag) {
                            return fail(&e, 2, emit_json);
                        }
                    }
                    _ => {
                        return fail(
                            &format!(
                                "invalid --min-headroom-mib '{s}': must be finite and in [{MIN_VRAM_HEADROOM_MIB}, {MAX_PHYSICAL_VRAM_CEILING_MIB}] (floor may only be raised, never lowered)"
                            ),
                            2,
                            emit_json,
                        );
                    }
                },
                Err(e) => return fail(&e, 2, emit_json),
            },
            "--models-ini" => {
                match take_val(args, &mut i, flag)
                    .and_then(|v| set_once(&mut models_ini_path, PathBuf::from(v), flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--hermes-config" => {
                match take_val(args, &mut i, flag)
                    .and_then(|v| set_once(&mut hermes_path, PathBuf::from(v), flag))
                {
                    Ok(()) => {}
                    Err(e) => return fail(&e, 2, emit_json),
                }
            }
            "--allow-superseded" => allow_superseded = true,
            "--apply" => do_apply = true,
            "--json" => {}
            _ => return fail(&format!("unknown option '{flag}'\n{USAGE}"), 2, emit_json),
        }
        i += 1;
    }

    let (Some(reg_path), Some(model_path)) = (registry, gguf_path) else {
        return fail("--registry and --gguf are required", 2, emit_json);
    };

    let reg = match load_registry(&reg_path) {
        Ok(r) => r,
        Err(e) => return fail(&e.to_string(), 2, emit_json),
    };
    let profile = match read_gguf_profile(&model_path) {
        Ok(p) => p,
        Err(e) => return fail(&e.to_string(), 2, emit_json),
    };

    let effective_hint = name_hint.or_else(|| model_stem(&model_path));
    let preset = match match_preset_with_options(
        &reg,
        &profile,
        effective_hint.as_deref(),
        allow_superseded,
    ) {
        MatchOutcome::Matched(p) => p,
        MatchOutcome::Superseded { preset, reason } => {
            let report = InspectReport {
                ok: false,
                status: "superseded".into(),
                reason: Some(reason),
                preset_id: Some(preset.id.clone()),
                validated_image: Some(preset.provenance.validated_image.clone()),
                evidence_ref: Some(preset.provenance.evidence_ref.clone()),
                superseded_override: false,
                profile,
                vram_verdict: None,
                saturated_free_drm_mib: None,
                estimated_kv_mib: None,
                hermes: None,
                nv_lane_slot_map: None,
                models_ini_section: None,
                warnings: Vec::new(),
                applied: false,
                backups: Vec::new(),
            };
            return emit_report(&report, emit_json, None, 2);
        }
        MatchOutcome::UnknownModel { reason } => {
            let report = InspectReport {
                ok: false,
                status: "unknown_model".into(),
                reason: Some(format!("{reason}; {}", reg.defaults.conservative_note)),
                preset_id: None,
                validated_image: None,
                evidence_ref: None,
                superseded_override: false,
                profile,
                vram_verdict: None,
                saturated_free_drm_mib: None,
                estimated_kv_mib: None,
                hermes: None,
                nv_lane_slot_map: None,
                models_ini_section: None,
                warnings: Vec::new(),
                applied: false,
                backups: Vec::new(),
            };
            return emit_report(&report, emit_json, None, 2);
        }
        MatchOutcome::PendingQualification { preset, reason } => {
            let report = InspectReport {
                ok: false,
                status: "pending_qualification".into(),
                reason: Some(reason),
                preset_id: Some(preset.id.clone()),
                validated_image: Some(preset.provenance.validated_image.clone()),
                evidence_ref: Some(preset.provenance.evidence_ref.clone()),
                superseded_override: false,
                profile,
                vram_verdict: None,
                saturated_free_drm_mib: None,
                estimated_kv_mib: None,
                hermes: None,
                nv_lane_slot_map: None,
                models_ini_section: None,
                warnings: Vec::new(),
                applied: false,
                backups: Vec::new(),
            };
            return emit_report(&report, emit_json, None, 2);
        }
        MatchOutcome::StructuralMismatch {
            preset_id,
            mismatches,
        } => {
            let report = InspectReport {
                ok: false,
                status: "structural_mismatch".into(),
                reason: Some(format!(
                    "GGUF header does not match preset '{preset_id}': {}",
                    mismatches.join(", ")
                )),
                preset_id: Some(preset_id),
                validated_image: None,
                evidence_ref: None,
                superseded_override: false,
                profile,
                vram_verdict: None,
                saturated_free_drm_mib: None,
                estimated_kv_mib: None,
                hermes: None,
                nv_lane_slot_map: None,
                models_ini_section: None,
                warnings: Vec::new(),
                applied: false,
                backups: Vec::new(),
            };
            return emit_report(&report, emit_json, None, 2);
        }
    };

    let superseded_override = preset.status == PresetStatus::Superseded;
    let mut warnings = Vec::new();
    if superseded_override {
        let by = preset
            .superseded_by
            .as_deref()
            .map(|s| format!(" (superseded by '{s}')"))
            .unwrap_or_default();
        warnings.push(format!(
            "superseded preset '{}' proposed explicitly via --allow-superseded{by}",
            preset.id
        ));
    }

    let section = match render_models_ini_section(preset, &reg.capabilities) {
        Ok(s) => s,
        Err(reason) => {
            let report = InspectReport {
                ok: false,
                status: "tiered_kv_refused".into(),
                reason: Some(reason),
                preset_id: Some(preset.id.clone()),
                validated_image: Some(preset.provenance.validated_image.clone()),
                evidence_ref: Some(preset.provenance.evidence_ref.clone()),
                superseded_override,
                profile,
                vram_verdict: None,
                saturated_free_drm_mib: None,
                estimated_kv_mib: None,
                hermes: None,
                nv_lane_slot_map: None,
                models_ini_section: None,
                warnings,
                applied: false,
                backups: Vec::new(),
            };
            return emit_report(&report, emit_json, None, 2);
        }
    };

    let ceiling = phys_ceiling
        .as_deref()
        .unwrap_or(&reg.defaults.physical_vram_ceiling_mib);
    let floor = min_headroom
        .unwrap_or(reg.defaults.vram_floor_mib)
        .max(MIN_VRAM_HEADROOM_MIB);

    // Retain preset.measured_vram.startup_free_mib whenever --startup-free-mib is omitted,
    // including when --peak-vram-mib is provided. If both are absent, check_vram_headroom
    // fails closed instead of falling back to physical_ceiling_mib.
    let sf_ref: Option<&[f64]> = startup_free.as_deref().or_else(|| {
        preset
            .measured_vram
            .as_ref()
            .map(|mv| mv.startup_free_mib.as_slice())
    });

    let scaled_mv_peaks: Vec<f64>;
    let (peaks, is_observed, ubatch_for_check): (&[f64], bool, u32) =
        if let Some(p) = peak_override.as_deref() {
            (p, true, preset.engine.ubatch_size)
        } else if let Some(mv) = &preset.measured_vram {
            scaled_mv_peaks =
                scale_measured_peaks(&mv.peak_vram_mib, mv.ubatch_size, preset.engine.ubatch_size);
            (
                &scaled_mv_peaks,
                true,
                preset.engine.ubatch_size.max(mv.ubatch_size),
            )
        } else {
            (&[], false, preset.engine.ubatch_size)
        };

    let mut verdict =
        check_vram_headroom(peaks, is_observed, ubatch_for_check, sf_ref, ceiling, floor);
    let sat_drm = preset
        .measured_vram
        .as_ref()
        .and_then(|mv| mv.saturated_free_drm_mib.clone());
    let is_gpu_count_mismatch = verdict
        .reason
        .as_deref()
        .is_some_and(|r| r.starts_with("VRAM_GPU_COUNT_MISMATCH"));
    // Always enforce the floor across EVERY available registry measurement (strict saturated,
    // DRM cold, DRM saturated) even when CLI flags (--startup-free-mib / --peak-vram-mib)
    // are supplied, and report the true overall minimum, which check produced it, and the exact
    // floor applied to that check. Preserve VRAM_GPU_COUNT_MISMATCH state untouched when a
    // wrong-length CLI override was supplied.
    if let Some(mv) = &preset.measured_vram {
        let mut effective_min: Option<(f64, String, f64)> = verdict
            .min_free_vram_mib
            .filter(|v| v.is_finite())
            .map(|v| {
                (
                    v,
                    verdict
                        .min_free_source
                        .clone()
                        .unwrap_or_else(|| "startup_free_minus_peak".to_owned()),
                    floor,
                )
            });
        // Use unrounded minimum from startup_free_minus_peak when available for exact comparison.
        if let (Some(sf_vals), Some(pk_vals)) = (sf_ref, (!peaks.is_empty()).then_some(peaks)) {
            if sf_vals.len() == pk_vals.len() && sf_vals.len() == ceiling.len() {
                let mut raw_min = f64::INFINITY;
                let mut all_finite = true;
                for ((&s, &p), &c) in sf_vals.iter().zip(pk_vals.iter()).zip(ceiling.iter()) {
                    let lim = if s <= c { s } else { c };
                    let free = lim - p;
                    if !free.is_finite() {
                        all_finite = false;
                        break;
                    }
                    if free < raw_min {
                        raw_min = free;
                    }
                }
                if all_finite && raw_min.is_finite() {
                    effective_min = Some((raw_min, "startup_free_minus_peak".to_owned(), floor));
                }
            }
        }
        let mut saw_invalid_extra = false;
        let mut extra_failed = false;
        let extra_checks: [(&str, Option<&[f64]>); 3] = [
            (
                "preflight_sat_free_mib",
                mv.preflight_sat_free_mib.as_deref(),
            ),
            ("startup_free_drm_mib", mv.startup_free_drm_mib.as_deref()),
            (
                "saturated_free_drm_mib",
                mv.saturated_free_drm_mib.as_deref(),
            ),
        ];
        for (name, maybe_vals) in extra_checks {
            let Some(vals) = maybe_vals else {
                continue;
            };
            if vals.is_empty() || vals.len() != ceiling.len() {
                extra_failed = true;
                verdict.ok = false;
                if verdict.reason.is_none() {
                    verdict.reason = Some(format!(
                        "VRAM_HEADROOM_VIOLATION: measured {name} length {} does not match ceiling length {}",
                        vals.len(),
                        ceiling.len()
                    ));
                }
                continue;
            }
            let min_val = vals.iter().copied().reduce(|a, b| {
                if a.is_finite() && b.is_finite() {
                    if a <= b {
                        a
                    } else {
                        b
                    }
                } else {
                    f64::NAN
                }
            });
            let Some(mv_min) = min_val else {
                continue;
            };
            if !mv_min.is_finite() || mv_min < 0.0 {
                saw_invalid_extra = true;
                extra_failed = true;
                verdict.ok = false;
                if !is_gpu_count_mismatch {
                    verdict.min_free_vram_mib = None;
                    verdict.min_free_source = Some(name.to_owned());
                    verdict.min_free_required_mib = None;
                    verdict.reason = Some(format!(
                        "VRAM_HEADROOM_VIOLATION: measured {name} contains invalid value (min={mv_min})"
                    ));
                }
                continue;
            }
            // Hard safety floor (max(registry default, 1536 MiB)) is ALWAYS enforced on every
            // recorded registry measurement even when CLI --startup-free-mib/--peak-vram-mib are
            // passed. A caller-raised --min-headroom-mib applies to registry DRM/preflight fields
            // when evaluating the registry run itself (no --peak-vram-mib override).
            let hard_floor = reg.defaults.vram_floor_mib.max(MIN_VRAM_HEADROOM_MIB);
            let extra_floor = if peak_override.is_some() {
                hard_floor
            } else {
                floor
            };
            let replace_min = match effective_min {
                Some((cur, _, _)) => mv_min < cur,
                None => true,
            };
            if replace_min {
                effective_min = Some((mv_min, name.to_owned(), extra_floor));
            }
            if mv_min < extra_floor {
                extra_failed = true;
                let should_override_reason = !is_gpu_count_mismatch
                    && (verdict.reason.is_none()
                        || effective_min.as_ref().is_some_and(|(cur, src, _)| {
                            src == name && (mv_min - cur).abs() == 0.0
                        }));
                verdict.ok = false;
                if should_override_reason {
                    verdict.reason = Some(format!(
                        "VRAM_HEADROOM_VIOLATION: measured {name} min {mv_min:.2} MiB < {extra_floor:.2} MiB ({:.2} GiB)",
                        extra_floor / 1024.0
                    ));
                }
            }
        }
        if !is_gpu_count_mismatch && !saw_invalid_extra {
            if let Some((min_v, src, applied_floor)) = effective_min {
                if verdict.min_free_vram_mib.is_some() || extra_failed {
                    verdict.min_free_vram_mib = Some((min_v * 10.0).round() / 10.0);
                    verdict.min_free_source = Some(src);
                    verdict.min_free_required_mib = Some(applied_floor);
                }
            }
        }
    }

    let est_kv = match estimate_kv_mib_per_gpu_checked(
        &profile,
        preset,
        &reg.capabilities,
        ceiling.len().max(1),
    ) {
        Ok(v) => Some(v),
        Err(e) => {
            warnings.push(format!(
                "KV estimator unavailable (informational only): {e}"
            ));
            None
        }
    };
    let hermes = derive_hermes_values(preset);
    if let Some(w) = &hermes.hermes_threshold_warning {
        warnings.push(w.clone());
    }
    let nv_lane_slot_map = hermes.nv_lane_slot_map.clone();

    if !verdict.ok {
        let report = InspectReport {
            ok: false,
            status: "vram_refused".into(),
            reason: verdict.reason.clone(),
            preset_id: Some(preset.id.clone()),
            validated_image: Some(preset.provenance.validated_image.clone()),
            evidence_ref: Some(preset.provenance.evidence_ref.clone()),
            superseded_override,
            profile,
            vram_verdict: Some(verdict),
            saturated_free_drm_mib: sat_drm,
            estimated_kv_mib: est_kv,
            hermes: Some(hermes),
            nv_lane_slot_map,
            models_ini_section: Some(section),
            warnings,
            applied: false,
            backups: Vec::new(),
        };
        return emit_report(&report, emit_json, None, 2);
    }

    let mut diff_text = String::new();
    let mut backups = Vec::new();
    let mut pending_ini: Option<(PathBuf, String, FileIdentity)> = None;
    let mut pending_hermes: Option<(PathBuf, String, FileIdentity)> = None;

    if let Some(ini_path) = &models_ini_path {
        let (existing, id) = match read_regular_file_utf8(ini_path) {
            Ok(pair) => pair,
            Err(ReadTargetError::Refused(msg)) => return fail(&msg, 2, emit_json),
            Err(ReadTargetError::Io(msg)) => return fail(&msg, 1, emit_json),
        };
        let updated = match update_models_ini(&existing, &preset.id, &section) {
            Ok(u) => u,
            Err(errs) => {
                return fail(
                    &format!("models.ini validation failed: {}", errs.join("; ")),
                    2,
                    emit_json,
                );
            }
        };
        diff_text.push_str(&simple_diff(
            &ini_path.display().to_string(),
            &existing,
            &updated,
        ));
        pending_ini = Some((ini_path.clone(), updated, id));
    }

    if let Some(h_path) = &hermes_path {
        let (existing, id) = match read_regular_file_utf8(h_path) {
            Ok(pair) => pair,
            Err(ReadTargetError::Refused(msg)) => return fail(&msg, 2, emit_json),
            Err(ReadTargetError::Io(msg)) => return fail(&msg, 1, emit_json),
        };
        let updated = update_hermes_yaml(&existing, &hermes);
        if let Err(e) = validate_hermes_yaml(&updated, &hermes) {
            return fail(
                &format!("Hermes config validation failed: {e}"),
                2,
                emit_json,
            );
        }
        diff_text.push_str(&simple_diff(
            &h_path.display().to_string(),
            &existing,
            &updated,
        ));
        pending_hermes = Some((h_path.clone(), updated, id));
    }

    let mut applied = false;
    if do_apply {
        if pending_ini.is_none() && pending_hermes.is_none() {
            return fail(
                "--apply requires --models-ini and/or --hermes-config",
                2,
                emit_json,
            );
        }
        let ini_validator = |s: &str| validate_models_ini(s).map_err(|e| e.join("; "));
        let hermes_validator = |s: &str| validate_hermes_yaml(s, &hermes);

        let mut items: Vec<ApplyItem<'_>> = Vec::new();
        let mut expected_ids: Vec<Option<FileIdentity>> = Vec::new();
        if let Some((path, content, id)) = &pending_ini {
            items.push(ApplyItem {
                target: path,
                content,
                validator: &ini_validator,
            });
            expected_ids.push(Some(*id));
        }
        if let Some((path, content, id)) = &pending_hermes {
            items.push(ApplyItem {
                target: path,
                content,
                validator: &hermes_validator,
            });
            expected_ids.push(Some(*id));
        }
        match apply_files_with_backup_pinned(&items, &expected_ids) {
            Ok(baks) => {
                backups = baks.into_iter().map(|b| b.display().to_string()).collect();
                applied = true;
            }
            Err(e) => return fail(&e, 1, emit_json),
        }
    }

    let report = InspectReport {
        ok: true,
        status: if applied { "applied" } else { "dry_run_ok" }.into(),
        reason: None,
        preset_id: Some(preset.id.clone()),
        validated_image: Some(preset.provenance.validated_image.clone()),
        evidence_ref: Some(preset.provenance.evidence_ref.clone()),
        superseded_override,
        profile,
        vram_verdict: Some(verdict),
        saturated_free_drm_mib: sat_drm,
        estimated_kv_mib: est_kv,
        hermes: Some(hermes),
        nv_lane_slot_map,
        models_ini_section: Some(section),
        warnings,
        applied,
        backups,
    };
    emit_report(
        &report,
        emit_json,
        if diff_text.is_empty() {
            None
        } else {
            Some(&diff_text)
        },
        0,
    )
}

fn emit_report(report: &InspectReport, emit_json: bool, diff: Option<&str>, code: u8) -> ExitCode {
    let mut out = std::io::stdout().lock();
    if emit_json {
        match serde_json::to_string_pretty(report) {
            Ok(json) => {
                let _ = writeln!(out, "{json}");
            }
            Err(e) => return fail(&format!("json serialize failed: {e}"), 1, false),
        }
    } else if report.ok {
        let _ = writeln!(
            out,
            "STATUS: {} preset={} validated_image={}",
            report.status,
            report.preset_id.as_deref().unwrap_or(""),
            report.validated_image.as_deref().unwrap_or("")
        );
        if let Some(ev) = &report.evidence_ref {
            let _ = writeln!(out, "EVIDENCE: {ev}");
        }
        if let Some(v) = &report.vram_verdict {
            let applied_floor = v.min_free_required_mib.unwrap_or(v.required_headroom_mib);
            let floor_ok = v.ok && v.min_free_vram_mib.is_none_or(|m| m >= applied_floor);
            let status_word = if floor_ok { "PASS" } else { "FAIL" };
            let op = if floor_ok { ">=" } else { "<" };
            let extra = if (applied_floor - v.required_headroom_mib).abs() > 1e-9 {
                format!(
                    "; {} floor={:.1} MiB",
                    v.vram_basis, v.required_headroom_mib
                )
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "VRAM: {status_word} basis={} free_mib={:?} (min={:?} [{}] {op} {:.1} MiB{extra})",
                v.vram_basis,
                v.free_vram_mib,
                v.min_free_vram_mib,
                v.min_free_source.as_deref().unwrap_or("unknown"),
                applied_floor,
            );
        }
        if let Some(drm) = &report.saturated_free_drm_mib {
            let _ = writeln!(out, "SATURATED_DRM_FREE_MIB: {drm:?}");
        }
        if let Some(kv) = &report.estimated_kv_mib {
            let _ = writeln!(
                out,
                "EST_KV_MIB: {kv:?} (informational only; measured_vram gates VRAM)"
            );
        }
        if let Some(h) = &report.hermes {
            let _ = writeln!(
                out,
                "HERMES: model.context_length={} compression.model_thresholds.{}={} slot_pin={:?}",
                h.context_length,
                h.threshold_key,
                format_threshold(h.compression_threshold),
                h.slot_pin
            );
        }
        if let Some(slot_map) = &report.nv_lane_slot_map {
            let _ = writeln!(
                out,
                "NV_LANE_SLOT_MAP: {slot_map} (render-only; default-OFF)"
            );
        }
        for w in &report.warnings {
            let _ = writeln!(out, "WARNING: {w}");
        }
        if let Some(sec) = &report.models_ini_section {
            let _ = writeln!(out, "\n{sec}");
        }
        if let Some(d) = diff {
            let _ = write!(out, "\n{d}");
        }
        if !report.backups.is_empty() {
            let _ = writeln!(out, "BACKUPS: {}", report.backups.join(", "));
        }
    } else {
        let _ = writeln!(
            out,
            "REFUSED: {} {}",
            report.status,
            report.reason.as_deref().unwrap_or("")
        );
    }
    let _ = out.flush();
    ExitCode::from(code)
}
