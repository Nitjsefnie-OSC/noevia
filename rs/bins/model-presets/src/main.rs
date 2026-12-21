//! `model-presets`: autodetect GGUF header metadata, match the versioned preset registry,
//! enforce VRAM-floor and architecture safety rules, and print (or safely `--apply` with
//! backup + validation) the derived `models.ini` section and Hermes config values.
//!
//! Exit codes:
//! - 0: OK (registry valid, or active preset matched and all safety checks passed)
//! - 1: I/O error
//! - 2: refused (usage error, invalid registry, unknown model, pending qualification,
//!   structural mismatch, unvalidated tiered KV, or VRAM floor violation)

#![forbid(unsafe_code)]

use model_presets_cli::gguf_header::read_gguf_profile;
use model_presets_cli::registry::{load_registry, match_preset, MatchOutcome};
use model_presets_cli::render::{
    apply_with_backup, derive_hermes_values, render_models_ini_section, simple_diff,
    update_hermes_yaml, update_models_ini, validate_models_ini,
};
use model_presets_cli::vram::{check_vram_headroom, estimate_kv_mib_per_gpu};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
usage:
  model-presets check --registry <path>
  model-presets inspect --registry <path> --gguf <path> [--name <alias>]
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
    profile: model_presets_cli::gguf_header::GgufProfile,
    vram_verdict: Option<model_presets_cli::vram::VramVerdict>,
    estimated_kv_mib: Option<Vec<f64>>,
    hermes: Option<model_presets_cli::render::HermesValues>,
    models_ini_section: Option<String>,
    applied: bool,
    backups: Vec<String>,
}

fn fail(msg: &str, code: u8) -> ExitCode {
    let _ = writeln!(std::io::stderr().lock(), "model-presets: {msg}");
    ExitCode::from(code)
}

fn parse_f64_csv(raw: &str) -> Result<Vec<f64>, String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let s = part.trim();
        if s.is_empty() {
            continue;
        }
        let v: f64 = s
            .parse()
            .map_err(|_| format!("invalid float value '{s}'"))?;
        if !v.is_finite() || v < 0.0 {
            return Err(format!("float value '{s}' must be finite and >= 0"));
        }
        out.push(v);
    }
    if out.is_empty() {
        return Err("empty numeric list".into());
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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        return fail(USAGE, 2);
    };

    match cmd {
        "check" => run_check(args.get(1..).unwrap_or(&[])),
        "inspect" => run_inspect(args.get(1..).unwrap_or(&[])),
        "-h" | "--help" => {
            let _ = writeln!(std::io::stdout().lock(), "{USAGE}");
            ExitCode::SUCCESS
        }
        _ => fail(USAGE, 2),
    }
}

fn run_check(args: &[String]) -> ExitCode {
    let mut registry: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args.get(i).map(String::as_str) {
            Some("--registry") => match take_val(args, &mut i, "--registry") {
                Ok(v) => registry = Some(PathBuf::from(v)),
                Err(e) => return fail(&e, 2),
            },
            _ => return fail(USAGE, 2),
        }
        i += 1;
    }
    let Some(reg_path) = registry else {
        return fail("--registry is required", 2);
    };
    match load_registry(&reg_path) {
        Ok(reg) => {
            let _ = writeln!(
                std::io::stdout().lock(),
                "OK: schema_version={} models={} tiered_kv_arches={:?}",
                reg.schema_version,
                reg.models.len(),
                reg.capabilities.tiered_kv_validated_arches
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e.to_string(), 2),
    }
}

fn run_inspect(args: &[String]) -> ExitCode {
    let mut registry: Option<PathBuf> = None;
    let mut gguf_path: Option<PathBuf> = None;
    let mut name_hint: Option<String> = None;
    let mut startup_free: Option<Vec<f64>> = None;
    let mut phys_ceiling: Option<Vec<f64>> = None;
    let mut peak_override: Option<Vec<f64>> = None;
    let mut min_headroom: Option<f64> = None;
    let mut models_ini_path: Option<PathBuf> = None;
    let mut hermes_path: Option<PathBuf> = None;
    let mut do_apply = false;
    let mut emit_json = false;

    let mut i = 0;
    while i < args.len() {
        let flag = args.get(i).map(String::as_str).unwrap_or("");
        match flag {
            "--registry" => match take_val(args, &mut i, flag) {
                Ok(v) => registry = Some(PathBuf::from(v)),
                Err(e) => return fail(&e, 2),
            },
            "--gguf" => match take_val(args, &mut i, flag) {
                Ok(v) => gguf_path = Some(PathBuf::from(v)),
                Err(e) => return fail(&e, 2),
            },
            "--name" => match take_val(args, &mut i, flag) {
                Ok(v) => name_hint = Some(v),
                Err(e) => return fail(&e, 2),
            },
            "--startup-free-mib" => {
                match take_val(args, &mut i, flag).and_then(|s| parse_f64_csv(&s)) {
                    Ok(v) => startup_free = Some(v),
                    Err(e) => return fail(&e, 2),
                }
            }
            "--physical-ceiling-mib" => {
                match take_val(args, &mut i, flag).and_then(|s| parse_f64_csv(&s)) {
                    Ok(v) => phys_ceiling = Some(v),
                    Err(e) => return fail(&e, 2),
                }
            }
            "--peak-vram-mib" => match take_val(args, &mut i, flag).and_then(|s| parse_f64_csv(&s))
            {
                Ok(v) => peak_override = Some(v),
                Err(e) => return fail(&e, 2),
            },
            "--min-headroom-mib" => match take_val(args, &mut i, flag) {
                Ok(s) => match s.parse::<f64>() {
                    Ok(v) if v.is_finite() && v > 0.0 => min_headroom = Some(v),
                    _ => return fail("invalid --min-headroom-mib", 2),
                },
                Err(e) => return fail(&e, 2),
            },
            "--models-ini" => match take_val(args, &mut i, flag) {
                Ok(v) => models_ini_path = Some(PathBuf::from(v)),
                Err(e) => return fail(&e, 2),
            },
            "--hermes-config" => match take_val(args, &mut i, flag) {
                Ok(v) => hermes_path = Some(PathBuf::from(v)),
                Err(e) => return fail(&e, 2),
            },
            "--apply" => do_apply = true,
            "--json" => emit_json = true,
            _ => return fail(&format!("unknown option '{flag}'\n{USAGE}"), 2),
        }
        i += 1;
    }

    let (Some(reg_path), Some(model_path)) = (registry, gguf_path) else {
        return fail("--registry and --gguf are required", 2);
    };

    let reg = match load_registry(&reg_path) {
        Ok(r) => r,
        Err(e) => return fail(&e.to_string(), 2),
    };
    let profile = match read_gguf_profile(&model_path) {
        Ok(p) => p,
        Err(e) => return fail(&e.to_string(), 2),
    };

    let effective_hint = name_hint.or_else(|| model_stem(&model_path));
    let preset = match match_preset(&reg, &profile, effective_hint.as_deref()) {
        MatchOutcome::Matched(p) => p,
        MatchOutcome::UnknownModel { reason } => {
            let report = InspectReport {
                ok: false,
                status: "unknown_model".into(),
                reason: Some(format!("{reason}; {}", reg.defaults.conservative_note)),
                preset_id: None,
                validated_image: None,
                evidence_ref: None,
                profile,
                vram_verdict: None,
                estimated_kv_mib: None,
                hermes: None,
                models_ini_section: None,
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
                profile,
                vram_verdict: None,
                estimated_kv_mib: None,
                hermes: None,
                models_ini_section: None,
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
                profile,
                vram_verdict: None,
                estimated_kv_mib: None,
                hermes: None,
                models_ini_section: None,
                applied: false,
                backups: Vec::new(),
            };
            return emit_report(&report, emit_json, None, 2);
        }
    };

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
                profile,
                vram_verdict: None,
                estimated_kv_mib: None,
                hermes: None,
                models_ini_section: None,
                applied: false,
                backups: Vec::new(),
            };
            return emit_report(&report, emit_json, None, 2);
        }
    };

    let ceiling = phys_ceiling
        .as_deref()
        .unwrap_or(&reg.defaults.physical_vram_ceiling_mib);
    let floor = min_headroom.unwrap_or(reg.defaults.vram_floor_mib);

    let (peaks, is_observed, sf_ref, ubatch_for_check): (&[f64], bool, Option<&[f64]>, u32) =
        if let Some(p) = peak_override.as_deref() {
            (p, true, startup_free.as_deref(), preset.engine.ubatch_size)
        } else if let Some(mv) = &preset.measured_vram {
            (
                &mv.peak_vram_mib,
                true,
                startup_free.as_deref().or(Some(&mv.startup_free_mib)),
                mv.ubatch_size,
            )
        } else {
            (
                &[],
                false,
                startup_free.as_deref(),
                preset.engine.ubatch_size,
            )
        };

    let verdict = check_vram_headroom(peaks, is_observed, ubatch_for_check, sf_ref, ceiling, floor);
    let est_kv = estimate_kv_mib_per_gpu(&profile, preset, &reg.capabilities, ceiling.len().max(1));
    let hermes = derive_hermes_values(preset);

    if !verdict.ok {
        let report = InspectReport {
            ok: false,
            status: "vram_refused".into(),
            reason: verdict.reason.clone(),
            preset_id: Some(preset.id.clone()),
            validated_image: Some(preset.provenance.validated_image.clone()),
            evidence_ref: Some(preset.provenance.evidence_ref.clone()),
            profile,
            vram_verdict: Some(verdict),
            estimated_kv_mib: est_kv,
            hermes: Some(hermes),
            models_ini_section: Some(section),
            applied: false,
            backups: Vec::new(),
        };
        return emit_report(&report, emit_json, None, 2);
    }

    let mut diff_text = String::new();
    let mut backups = Vec::new();
    let mut pending_ini: Option<(PathBuf, String)> = None;
    let mut pending_hermes: Option<(PathBuf, String)> = None;

    if let Some(ini_path) = &models_ini_path {
        let existing = match fs::read_to_string(ini_path) {
            Ok(s) => s,
            Err(e) => return fail(&format!("cannot read {}: {e}", ini_path.display()), 1),
        };
        let updated = match update_models_ini(&existing, &preset.id, &section) {
            Ok(u) => u,
            Err(errs) => {
                return fail(
                    &format!("models.ini validation failed: {}", errs.join("; ")),
                    2,
                );
            }
        };
        diff_text.push_str(&simple_diff(
            &ini_path.display().to_string(),
            &existing,
            &updated,
        ));
        pending_ini = Some((ini_path.clone(), updated));
    }

    if let Some(h_path) = &hermes_path {
        let existing = match fs::read_to_string(h_path) {
            Ok(s) => s,
            Err(e) => return fail(&format!("cannot read {}: {e}", h_path.display()), 1),
        };
        let updated = update_hermes_yaml(&existing, &hermes);
        diff_text.push_str(&simple_diff(
            &h_path.display().to_string(),
            &existing,
            &updated,
        ));
        pending_hermes = Some((h_path.clone(), updated));
    }

    let mut applied = false;
    if do_apply {
        if pending_ini.is_none() && pending_hermes.is_none() {
            return fail("--apply requires --models-ini and/or --hermes-config", 2);
        }
        if let Some((path, content)) = pending_ini {
            match apply_with_backup(&path, &content, |s| {
                validate_models_ini(s).map_err(|e| e.join("; "))
            }) {
                Ok(bak) => backups.push(bak.display().to_string()),
                Err(e) => return fail(&e, 1),
            }
        }
        if let Some((path, content)) = pending_hermes {
            let expected_ctx = format!("context_length: {}", hermes.context_length);
            let expected_thr = format!(
                "{}: {:.2}",
                hermes.threshold_key, hermes.compression_threshold
            );
            match apply_with_backup(&path, &content, |s| {
                if s.contains(&expected_ctx) && s.contains(&expected_thr) {
                    Ok(())
                } else {
                    Err("updated Hermes config missing derived context_length or threshold".into())
                }
            }) {
                Ok(bak) => backups.push(bak.display().to_string()),
                Err(e) => return fail(&e, 1),
            }
        }
        applied = true;
    }

    let report = InspectReport {
        ok: true,
        status: if applied { "applied" } else { "dry_run_ok" }.into(),
        reason: None,
        preset_id: Some(preset.id.clone()),
        validated_image: Some(preset.provenance.validated_image.clone()),
        evidence_ref: Some(preset.provenance.evidence_ref.clone()),
        profile,
        vram_verdict: Some(verdict),
        estimated_kv_mib: est_kv,
        hermes: Some(hermes),
        models_ini_section: Some(section),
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
            Err(e) => return fail(&format!("json serialize failed: {e}"), 1),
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
            let _ = writeln!(
                out,
                "VRAM: PASS basis={} free_mib={:?} (min={:?} >= {:.1} MiB)",
                v.vram_basis, v.free_vram_mib, v.min_free_vram_mib, v.required_headroom_mib
            );
        }
        if let Some(kv) = &report.estimated_kv_mib {
            let _ = writeln!(out, "EST_KV_MIB: {kv:?}");
        }
        if let Some(h) = &report.hermes {
            let _ = writeln!(
                out,
                "HERMES: model.context_length={} compression.model_thresholds.{}={:.2} slot_pin={:?}",
                h.context_length, h.threshold_key, h.compression_threshold, h.slot_pin
            );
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
