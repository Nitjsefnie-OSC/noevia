//! Per-GPU VRAM headroom gate and KV-cache math matching `vram_preflight.py --strict`.

use crate::gguf_header::GgufProfile;
use crate::registry::{
    is_tiered_kv_allowed, parse_split_mode, Capabilities, ModelPreset, SplitMode,
};
use serde::Serialize;

pub const B50_PHYSICAL_VRAM_CEILING_MIB: f64 = 16_303.0;
pub const MIN_VRAM_HEADROOM_MIB: f64 = 1_536.0;
/// Minimum plausible per-GPU peak VRAM (rejects subnormal / near-zero inputs like `1e-320` or `0.001`).
pub const MIN_PEAK_VRAM_MIB: f64 = 1.0;
/// Sane upper bound per GPU (64 GiB) preventing bogus ceilings or peak overrides.
pub const MAX_PHYSICAL_VRAM_CEILING_MIB: f64 = 65_536.0;

#[derive(Debug, Clone, Serialize)]
pub struct VramVerdict {
    pub ok: bool,
    pub ubatch_size: u32,
    pub vram_basis: String,
    pub startup_free_vram_mib: Option<Vec<f64>>,
    pub physical_ceiling_mib: Vec<f64>,
    pub effective_limit_mib: Vec<f64>,
    pub projected_peak_vram_mib: Vec<f64>,
    pub free_vram_mib: Vec<f64>,
    pub min_free_vram_mib: Option<f64>,
    pub min_free_source: Option<String>,
    pub required_headroom_mib: f64,
    pub reason: Option<String>,
}

/// Bytes per element for a KV cache quantization type (matches `auto_optimize.KV_BPE`).
pub fn kv_bytes_per_elem(kv_type: &str) -> Option<f64> {
    match kv_type.trim().to_ascii_lowercase().as_str() {
        "f32" => Some(4.0),
        "f16" | "bf16" => Some(2.0),
        "q8_0" => Some(34.0 / 32.0),
        "q5_1" => Some(24.0 / 32.0),
        "q5_0" => Some(22.0 / 32.0),
        _ => None,
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn round2_ceil(x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    ((x * 100.0) - 1e-9).ceil() / 100.0
}

fn parse_sycl_device_index(dev: &str) -> Option<usize> {
    let trimmed = dev.trim();
    if let Some(rest) = trimmed
        .strip_prefix("SYCL")
        .or_else(|| trimmed.strip_prefix("sycl"))
    {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return rest.parse::<usize>().ok();
        }
    }
    None
}

fn is_valid_vram_mib(v: f64) -> bool {
    v.is_finite() && v > 0.0 && v <= MAX_PHYSICAL_VRAM_CEILING_MIB
}

pub fn is_valid_peak_vram_mib(v: f64) -> bool {
    v.is_normal() && (MIN_PEAK_VRAM_MIB..=MAX_PHYSICAL_VRAM_CEILING_MIB).contains(&v)
}

/// Compute `min(a, b)` only when both operands are finite; never silently discard `NaN`.
pub fn checked_min(a: f64, b: f64) -> Option<f64> {
    if a.is_finite() && b.is_finite() {
        Some(if a <= b { a } else { b })
    } else {
        None
    }
}

/// Scale measured peak VRAM upward when `target_ubatch > measured_ubatch`.
/// Uses the same compute-buffer step as `vram_preflight.py`:
/// `+1024 MiB` on GPU 0 and `+512 MiB` on peer GPUs per 256-token step.
pub fn scale_measured_peaks(
    measured_peaks_mib: &[f64],
    measured_ubatch: u32,
    target_ubatch: u32,
) -> Vec<f64> {
    if target_ubatch <= measured_ubatch {
        return measured_peaks_mib.to_vec();
    }
    let ub_steps = (f64::from(target_ubatch) - f64::from(measured_ubatch)) / 256.0;
    measured_peaks_mib
        .iter()
        .enumerate()
        .map(|(idx, v)| {
            if !v.is_finite() {
                return *v;
            }
            let extra = ub_steps * if idx == 0 { 1024.0 } else { 512.0 };
            v + extra
        })
        .collect()
}

fn fail_verdict(
    ubatch_size: u32,
    basis: &str,
    sf: Option<Vec<f64>>,
    ceilings: Vec<f64>,
    req: f64,
    reason: String,
) -> VramVerdict {
    let eff = sf.clone().unwrap_or_else(|| ceilings.clone());
    VramVerdict {
        ok: false,
        ubatch_size,
        vram_basis: basis.into(),
        startup_free_vram_mib: sf,
        physical_ceiling_mib: ceilings,
        effective_limit_mib: eff,
        projected_peak_vram_mib: Vec::new(),
        free_vram_mib: Vec::new(),
        min_free_vram_mib: None,
        min_free_source: None,
        required_headroom_mib: req,
        reason: Some(reason),
    }
}

/// Check per-GPU peak VRAM against `min(startup_free_mib, physical_ceiling_mib)` with strict
/// unrounded `>= required_headroom_mib` floor (hard minimum `1,536 MiB`).
///
/// Fails closed when:
/// - `peaks_mib` is empty, contains non-finite / non-positive / out-of-range values, or its
///   length does not match `physical_ceiling_mib.len()`.
/// - `physical_ceiling_mib` is empty or contains non-finite / non-positive / out-of-range values.
/// - `startup_free_mib` is absent, empty, contains non-finite / non-positive / out-of-range
///   values, or its length does not match `physical_ceiling_mib.len()`.
///
/// `required_headroom_mib` can only raise the floor above `MIN_VRAM_HEADROOM_MIB`; lower or
/// non-finite values are clamped up to `MIN_VRAM_HEADROOM_MIB`.
///
/// When `is_observed_peak` is false (estimate at `ubatch=256`), scales compute-buffer overhead
/// identically to `check_vram_headroom` in `vram_preflight.py` / `auto_optimize.py`:
/// `+1024 MiB` on GPU 0 and `+512 MiB` on peer GPUs per 256-token ubatch step above 256.
pub fn check_vram_headroom(
    peaks_mib: &[f64],
    is_observed_peak: bool,
    ubatch_size: u32,
    startup_free_mib: Option<&[f64]>,
    physical_ceiling_mib: &[f64],
    required_headroom_mib: f64,
) -> VramVerdict {
    let req = if required_headroom_mib.is_finite() {
        required_headroom_mib.max(MIN_VRAM_HEADROOM_MIB)
    } else {
        MIN_VRAM_HEADROOM_MIB
    };

    if physical_ceiling_mib.is_empty()
        || physical_ceiling_mib.iter().any(|v| !is_valid_vram_mib(*v))
    {
        return fail_verdict(
            ubatch_size,
            "physical_ceiling",
            startup_free_mib.map(<[f64]>::to_vec),
            Vec::new(),
            req,
            format!(
                "VRAM_CEILING_INVALID: physical_ceiling_mib must contain finite values in (0, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
            ),
        );
    }

    let expected_gpus = physical_ceiling_mib.len();

    let Some(sf) = startup_free_mib.filter(|s| !s.is_empty()) else {
        return fail_verdict(
            ubatch_size,
            "startup_free_missing",
            None,
            physical_ceiling_mib.iter().copied().map(round1).collect(),
            req,
            "VRAM_STARTUP_FREE_MISSING: startup_free_mib is required (fail-closed; refusing to assume full physical ceiling)".into(),
        );
    };

    if sf.iter().any(|v| !is_valid_vram_mib(*v)) {
        return fail_verdict(
            ubatch_size,
            "startup_free",
            None,
            physical_ceiling_mib.iter().copied().map(round1).collect(),
            req,
            format!(
                "VRAM_STARTUP_FREE_INVALID: startup_free_mib must contain finite values in (0, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
            ),
        );
    }

    if sf.len() != expected_gpus {
        return fail_verdict(
            ubatch_size,
            "startup_free",
            None,
            physical_ceiling_mib.iter().copied().map(round1).collect(),
            req,
            format!(
                "VRAM_GPU_COUNT_MISMATCH: startup_free_mib has {} entries but physical_ceiling_mib has {expected_gpus}",
                sf.len()
            ),
        );
    }

    if peaks_mib.is_empty() {
        return fail_verdict(
            ubatch_size,
            "startup_free",
            Some(sf.iter().copied().map(round1).collect()),
            physical_ceiling_mib.iter().copied().map(round1).collect(),
            req,
            "VRAM_HEADROOM_MISSING: no peak or estimated per-GPU VRAM provided (fail-closed)"
                .into(),
        );
    }

    if peaks_mib.iter().any(|v| !is_valid_peak_vram_mib(*v)) {
        return fail_verdict(
            ubatch_size,
            "startup_free",
            Some(sf.iter().copied().map(round1).collect()),
            physical_ceiling_mib.iter().copied().map(round1).collect(),
            req,
            format!(
                "VRAM_PEAK_INVALID: peak VRAM must be normal finite values in [{MIN_PEAK_VRAM_MIB}, {MAX_PHYSICAL_VRAM_CEILING_MIB}]"
            ),
        );
    }

    if peaks_mib.len() != expected_gpus {
        return fail_verdict(
            ubatch_size,
            "startup_free",
            Some(sf.iter().copied().map(round1).collect()),
            physical_ceiling_mib.iter().copied().map(round1).collect(),
            req,
            format!(
                "VRAM_GPU_COUNT_MISMATCH: peak_vram_mib has {} entries but physical_ceiling_mib has {expected_gpus}",
                peaks_mib.len()
            ),
        );
    }

    let projected_raw: Vec<f64> = if is_observed_peak {
        peaks_mib.to_vec()
    } else {
        let ub_steps = ((f64::from(ubatch_size) - 256.0) / 256.0).max(0.0);
        peaks_mib
            .iter()
            .enumerate()
            .map(|(idx, v)| {
                let extra = ub_steps * if idx == 0 { 1024.0 } else { 512.0 };
                v + extra
            })
            .collect()
    };

    let mut limits_raw = Vec::with_capacity(expected_gpus);
    for (a, b) in sf.iter().zip(physical_ceiling_mib.iter()) {
        let Some(m) = checked_min(*a, *b) else {
            return fail_verdict(
                ubatch_size,
                "startup_free",
                None,
                physical_ceiling_mib.iter().copied().map(round1).collect(),
                req,
                "VRAM_NON_FINITE_LIMIT: non-finite VRAM limit encountered (fail-closed)".into(),
            );
        };
        limits_raw.push(m);
    }

    let free_raw: Vec<f64> = limits_raw
        .iter()
        .zip(projected_raw.iter())
        .map(|(l, p)| l - p)
        .collect();

    if free_raw.iter().any(|f| !f.is_finite()) {
        return fail_verdict(
            ubatch_size,
            "startup_free",
            Some(sf.iter().copied().map(round1).collect()),
            physical_ceiling_mib.iter().copied().map(round1).collect(),
            req,
            "VRAM_NON_FINITE_FREE: non-finite free VRAM computed (fail-closed)".into(),
        );
    }

    let min_free_raw = free_raw
        .iter()
        .copied()
        .reduce(|a, b| if a <= b { a } else { b });
    // Compare unrounded values against the unrounded floor so 1535.96 MiB never rounds up to PASS.
    let ok = min_free_raw.is_some_and(|m| m.is_finite() && m >= req)
        && free_raw.iter().all(|f| f.is_finite() && *f >= req);

    let limits_disp: Vec<f64> = limits_raw.iter().copied().map(round1).collect();
    let projected_disp: Vec<f64> = projected_raw.iter().copied().map(round1).collect();
    let free_disp: Vec<f64> = free_raw.iter().copied().map(round1).collect();
    let min_disp = min_free_raw.map(round1);

    let reason = if ok {
        None
    } else {
        let min_val = min_free_raw.unwrap_or(f64::NAN);
        Some(format!(
            "VRAM_HEADROOM_VIOLATION: min free {min_val:.2} MiB < {req:.2} MiB ({:.2} GiB) under startup_free {limits_disp:?} MiB at ubatch={ubatch_size}",
            req / 1024.0
        ))
    };

    VramVerdict {
        ok,
        ubatch_size,
        vram_basis: "startup_free".into(),
        startup_free_vram_mib: Some(sf.iter().copied().map(round1).collect()),
        physical_ceiling_mib: physical_ceiling_mib.iter().copied().map(round1).collect(),
        effective_limit_mib: limits_disp,
        projected_peak_vram_mib: projected_disp,
        free_vram_mib: free_disp,
        min_free_vram_mib: min_disp,
        min_free_source: min_disp.map(|_| "startup_free_minus_peak".to_owned()),
        required_headroom_mib: req,
        reason,
    }
}

fn effective_hot_cells(
    dev_idx: usize,
    total_cells: u64,
    hot_cells: &[u64],
    tiered_ok: bool,
) -> u64 {
    if !tiered_ok || hot_cells.is_empty() {
        return total_cells;
    }
    let raw = hot_cells
        .get(dev_idx)
        .copied()
        .or_else(|| hot_cells.last().copied())
        .unwrap_or(total_cells);
    if raw == 0 || raw >= total_cells {
        total_cells
    } else {
        ((raw / 256) * 256).max(4096)
    }
}

/// Resolve per-layer KV head count, respecting hybrid `full_attention_interval` (e.g. `qwen4exp`).
pub fn per_layer_kv_heads(profile: &GgufProfile) -> Vec<u32> {
    let total = usize::try_from(profile.block_count).unwrap_or(0);
    if profile.head_count_kv.len() > 1 {
        return profile.head_count_kv.clone();
    }
    let scalar = profile.head_count_kv.first().copied().unwrap_or(0);
    let interval = profile.full_attention_interval.unwrap_or(1).max(1);
    let mtp = profile.nextn_predict_layers.unwrap_or(0);
    let trunk = total.saturating_sub(usize::try_from(mtp).unwrap_or(0));

    let mut out = Vec::with_capacity(total);
    for il in 0..total {
        let is_mtp = il >= trunk;
        let is_full_attn = if is_mtp {
            true
        } else {
            let il_u32 = u32::try_from(il).unwrap_or(0);
            interval == 1 || (il_u32 + 1) % interval == 0
        };
        out.push(if is_full_attn { scalar } else { 0 });
    }
    out
}

/// Estimate KV cache MiB per GPU (main + indexer + built-in MTP or DFlash2 draft).
///
/// Informational only: does not replace measured `[models.measured_vram]` gating numbers,
/// and does not model model weights, compute scratch buffers, or `mmproj` offload.
/// Honors `head_count_kv` arrays, `full_attention_interval` for hybrid architectures,
/// `key_length` / `value_length`, per-head indexer KV (`n_hk * indexer_key_length * bk`),
/// `split_mode` (`layer`, `tensor`, `none`) using llama.cpp's `(total_layers + 1)` layer
/// split boundary, `draft-dflash2` external draft KV (no built-in MTP layer), and
/// `tiered_kv.hot_cells` only when validated.
pub fn estimate_kv_mib_per_gpu(
    profile: &GgufProfile,
    preset: &ModelPreset,
    caps: &Capabilities,
    n_gpu: usize,
) -> Option<Vec<f64>> {
    if n_gpu == 0 {
        return None;
    }
    let bpe_k = kv_bytes_per_elem(&preset.engine.cache_type_k)?;
    let bpe_v = kv_bytes_per_elem(&preset.engine.cache_type_v)?;
    let bpe_kd = preset
        .engine
        .cache_type_k_draft
        .as_deref()
        .and_then(kv_bytes_per_elem)
        .unwrap_or(bpe_k);
    let bpe_vd = preset
        .engine
        .cache_type_v_draft
        .as_deref()
        .and_then(kv_bytes_per_elem)
        .unwrap_or(bpe_v);

    let key_dim = profile.key_length.unwrap_or(128) as f64;
    let val_dim = profile.value_length.unwrap_or(key_dim as u32) as f64;
    let idx_dim = profile.indexer_key_length.unwrap_or(128) as f64;

    let ctx = preset.engine.ctx_size;
    let parallel = u64::from(preset.engine.parallel.max(1));
    let kv_cells = if preset.engine.kv_unified {
        ctx
    } else {
        ctx.saturating_mul(parallel)
    };

    let kv_heads = per_layer_kv_heads(profile);
    let total_layers = kv_heads.len();
    let mtp_layers = usize::try_from(profile.nextn_predict_layers.unwrap_or(0)).unwrap_or(0);
    let trunk_layers = total_layers.saturating_sub(mtp_layers);
    let is_dflash2 = preset
        .engine
        .spec_type
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("draft-dflash2"));

    let tiered_ok = preset.engine.tiered_kv.is_some()
        && is_tiered_kv_allowed(caps, &profile.arch, &profile.head_count_kv);
    let hot_cells = preset
        .engine
        .tiered_kv
        .as_ref()
        .map(|t| t.hot_cells.as_slice())
        .unwrap_or(&[]);

    let split_mode = parse_split_mode(&preset.engine.split_mode)?;

    let ts_norm: Vec<f64> = match &preset.engine.tensor_split {
        Some(ts) => {
            if ts.len() != n_gpu || ts.contains(&0) {
                return None;
            }
            let sum: f64 = ts.iter().map(|v| f64::from(*v)).sum();
            if !sum.is_finite() || sum <= 0.0 {
                return None;
            }
            ts.iter().map(|v| f64::from(*v) / sum).collect()
        }
        None => vec![1.0 / (n_gpu as f64); n_gpu],
    };
    let cum_bounds: Vec<f64> = {
        let mut acc = 0.0;
        let mut v = Vec::with_capacity(n_gpu);
        for w in &ts_norm {
            acc += w;
            v.push(acc);
        }
        v
    };
    // Match llama.cpp layer-split assignment over `total_layers + 1` (trunk + nextn + output):
    // e.g. 42 layers at 46/54 -> end=ceil(19.32)=20 (0..=19 on GPU 0 -> Qwen4 5/5, NemoChonk 4/5);
    // 42 layers at 45/55 -> end=ceil(18.90)=19 (0..=18 on GPU 0 -> Qwen4 4/6).
    let split_layers = total_layers + 1;
    let layer_dev = |il: usize| -> usize {
        if split_mode == SplitMode::None || split_layers == 0 {
            return 0;
        }
        for (idx, bound) in cum_bounds.iter().enumerate() {
            let end_layer = ((*bound * (split_layers as f64)) - 1e-9).ceil() as usize;
            if il < end_layer {
                return idx;
            }
        }
        n_gpu.saturating_sub(1)
    };

    let mib = 1024.0 * 1024.0;
    let mut kv_mib = vec![0.0_f64; n_gpu];

    for (il, &n_hk) in kv_heads.iter().enumerate() {
        if n_hk == 0 {
            continue;
        }
        let is_mtp = il >= trunk_layers;
        // Under external `draft-dflash2`, llama.cpp allocates 0 built-in MTP KV layers.
        if is_mtp && is_dflash2 {
            continue;
        }
        let (bk, bv) = if is_mtp {
            (bpe_kd, bpe_vd)
        } else {
            (bpe_k, bpe_v)
        };
        if split_mode == SplitMode::Tensor {
            for (d, w) in ts_norm.iter().enumerate() {
                let eff_cells = effective_hot_cells(d, kv_cells, hot_cells, tiered_ok) as f64;
                let full_cells = kv_cells as f64;
                let mut layer_mib =
                    (eff_cells * f64::from(n_hk) * (key_dim * bk + val_dim * bv)) / mib;
                if profile.has_indexer {
                    layer_mib += (full_cells * f64::from(n_hk) * idx_dim * bk) / mib;
                }
                if let Some(slot) = kv_mib.get_mut(d) {
                    *slot += layer_mib * w;
                }
            }
            continue;
        }
        let d = if split_mode == SplitMode::None {
            0
        } else if is_mtp {
            n_gpu.saturating_sub(1)
        } else {
            layer_dev(il)
        };
        let eff_cells = effective_hot_cells(d, kv_cells, hot_cells, tiered_ok) as f64;
        let full_cells = kv_cells as f64;
        let mut layer_mib = (eff_cells * f64::from(n_hk) * (key_dim * bk + val_dim * bv)) / mib;
        if profile.has_indexer {
            layer_mib += (full_cells * f64::from(n_hk) * idx_dim * bk) / mib;
        }
        if let Some(slot) = kv_mib.get_mut(d) {
            *slot += layer_mib;
        }
    }

    if is_dflash2 {
        // Observed external DFlash2 draft model KV allocation across live Qwen4 boot logs:
        // 5 layers, head_count_kv=2, key/value dim=128, 2176 cells/seq (4352 cells at parallel=2),
        // floor at f16 bytes/elem (2.0) so it is never optimistic even if draft cache is quantized.
        let draft_dev = preset
            .engine
            .spec_draft_device
            .as_deref()
            .and_then(parse_sycl_device_index)
            .filter(|&d| d < n_gpu)
            .unwrap_or_else(|| {
                if split_mode == SplitMode::None {
                    0
                } else {
                    n_gpu.saturating_sub(1)
                }
            });
        let draft_cells = (2176_u64).saturating_mul(parallel) as f64;
        let d_bpe_k = bpe_kd.max(2.0);
        let d_bpe_v = bpe_vd.max(2.0);
        let draft_mib = (5.0 * draft_cells * 2.0 * (128.0 * d_bpe_k + 128.0 * d_bpe_v)) / mib;
        if let Some(slot) = kv_mib.get_mut(draft_dev) {
            *slot += draft_mib;
        }
    }

    // Round UP to 2 decimals so rounding never drops the estimate below exact/measured bytes.
    Some(kv_mib.into_iter().map(round2_ceil).collect())
}
