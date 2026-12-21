//! Per-GPU VRAM headroom gate and KV-cache math matching `vram_preflight.py --strict`.

use crate::gguf_header::GgufProfile;
use crate::registry::{is_tiered_kv_allowed, Capabilities, ModelPreset};
use serde::Serialize;

pub const B50_PHYSICAL_VRAM_CEILING_MIB: f64 = 16_303.0;
pub const MIN_VRAM_HEADROOM_MIB: f64 = 1_536.0;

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

fn pad_to(vals: &[f64], target_len: usize, fallback: f64) -> Vec<f64> {
    let mut out = vals.to_vec();
    let pad = out.last().copied().unwrap_or(fallback);
    while out.len() < target_len {
        out.push(pad);
    }
    out.truncate(target_len);
    out
}

/// Check per-GPU peak VRAM against `min(startup_free_mib, physical_ceiling_mib)` with strict
/// `>= required_headroom_mib` floor (fail-closed when peaks are empty or non-finite).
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
    let req = if required_headroom_mib.is_finite() && required_headroom_mib > 0.0 {
        round1(required_headroom_mib)
    } else {
        MIN_VRAM_HEADROOM_MIB
    };

    if peaks_mib.is_empty() || peaks_mib.iter().any(|v| !v.is_finite() || *v < 0.0) {
        let ceilings = if physical_ceiling_mib.is_empty() {
            vec![B50_PHYSICAL_VRAM_CEILING_MIB]
        } else {
            physical_ceiling_mib.to_vec()
        };
        let sf = startup_free_mib
            .filter(|s| !s.is_empty())
            .map(|s| s.to_vec());
        let eff = sf.clone().unwrap_or_else(|| ceilings.clone());
        return VramVerdict {
            ok: false,
            ubatch_size,
            vram_basis: if sf.is_some() {
                "startup_free".into()
            } else {
                "physical_ceiling".into()
            },
            startup_free_vram_mib: sf,
            physical_ceiling_mib: ceilings,
            effective_limit_mib: eff,
            projected_peak_vram_mib: Vec::new(),
            free_vram_mib: Vec::new(),
            min_free_vram_mib: None,
            required_headroom_mib: req,
            reason: Some(
                "VRAM_HEADROOM_MISSING: no peak or estimated per-GPU VRAM provided (fail-closed)"
                    .into(),
            ),
        };
    }

    let n_gpu = peaks_mib.len();
    let projected: Vec<f64> = if is_observed_peak {
        peaks_mib.iter().copied().map(round1).collect()
    } else {
        let ub_steps = ((f64::from(ubatch_size) - 256.0) / 256.0).max(0.0);
        peaks_mib
            .iter()
            .enumerate()
            .map(|(idx, v)| {
                let extra = ub_steps * if idx == 0 { 1024.0 } else { 512.0 };
                round1(v + extra)
            })
            .collect()
    };

    let ceilings = pad_to(physical_ceiling_mib, n_gpu, B50_PHYSICAL_VRAM_CEILING_MIB);
    let (sf_padded, limits, basis) = match startup_free_mib.filter(|s| !s.is_empty()) {
        Some(sf) => {
            let sfp = pad_to(sf, n_gpu, B50_PHYSICAL_VRAM_CEILING_MIB);
            let lim: Vec<f64> = sfp
                .iter()
                .zip(ceilings.iter())
                .map(|(a, b)| round1(a.min(*b)))
                .collect();
            (Some(sfp), lim, "startup_free")
        }
        None => (
            None,
            ceilings.iter().copied().map(round1).collect(),
            "physical_ceiling",
        ),
    };

    let free_per_gpu: Vec<f64> = limits
        .iter()
        .zip(projected.iter())
        .map(|(l, p)| round1(l - p))
        .collect();

    let min_free = free_per_gpu.iter().copied().fold(f64::INFINITY, f64::min);
    let ok = min_free.is_finite() && free_per_gpu.iter().all(|f| *f >= req);
    let reason = if ok {
        None
    } else {
        Some(format!(
            "VRAM_HEADROOM_VIOLATION: min free {min_free:.1} MiB < {req:.1} MiB ({:.1} GiB) under {basis} {limits:?} MiB at ubatch={ubatch_size}",
            req / 1024.0
        ))
    };

    VramVerdict {
        ok,
        ubatch_size,
        vram_basis: basis.into(),
        startup_free_vram_mib: sf_padded,
        physical_ceiling_mib: ceilings.into_iter().map(round1).collect(),
        effective_limit_mib: limits,
        projected_peak_vram_mib: projected,
        free_vram_mib: free_per_gpu,
        min_free_vram_mib: if min_free.is_finite() {
            Some(round1(min_free))
        } else {
            None
        },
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

/// Estimate KV cache MiB per GPU (main + indexer + built-in MTP layer).
///
/// Honors `head_count_kv` arrays, `full_attention_interval` for hybrid architectures,
/// `key_length` / `value_length`, and `tiered_kv.hot_cells` only when validated.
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

    let tiered_ok = preset.engine.tiered_kv.is_some()
        && is_tiered_kv_allowed(caps, &profile.arch, &profile.head_count_kv);
    let hot_cells = preset
        .engine
        .tiered_kv
        .as_ref()
        .map(|t| t.hot_cells.as_slice())
        .unwrap_or(&[]);

    let ts_norm: Vec<f64> = match &preset.engine.tensor_split {
        Some(ts) if ts.len() == n_gpu => {
            let sum: f64 = ts.iter().map(|v| f64::from(*v)).sum();
            ts.iter().map(|v| f64::from(*v) / sum.max(1.0)).collect()
        }
        _ => vec![1.0 / (n_gpu as f64); n_gpu],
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
    let layer_dev = |il: usize| -> usize {
        if trunk_layers == 0 {
            return 0;
        }
        let frac = (il as f64) / (trunk_layers as f64);
        for (idx, bound) in cum_bounds.iter().enumerate() {
            if frac < *bound {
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
        let d = if is_mtp {
            n_gpu.saturating_sub(1)
        } else {
            layer_dev(il)
        };
        let eff_cells = effective_hot_cells(d, kv_cells, hot_cells, tiered_ok) as f64;
        let full_cells = kv_cells as f64;
        let (bk, bv) = if is_mtp {
            (bpe_kd, bpe_vd)
        } else {
            (bpe_k, bpe_v)
        };
        let mut layer_mib = (eff_cells * f64::from(n_hk) * (key_dim * bk + val_dim * bv)) / mib;
        if profile.has_indexer {
            layer_mib += (full_cells * idx_dim * bk) / mib;
        }
        if let Some(slot) = kv_mib.get_mut(d) {
            *slot += layer_mib;
        }
    }

    Some(kv_mib.into_iter().map(round1).collect())
}
