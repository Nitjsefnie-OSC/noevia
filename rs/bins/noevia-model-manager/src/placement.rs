//! The scripted placement of a model on this machine: `GET /api/v1/hardware` and
//! `POST /api/v1/plan {repo, file, mode, gpu?, budgetGib?}`.
//!
//! The machine comes from the host sampler's own readings (the GPUs, RAM and what other services
//! use). The model comes from its GGUF header when the file is already in the models folder, else
//! from the card's `config.json`. The rules are the `hw-baseline` crate's; the card's sampling and
//! context cap come from [`crate::card`]. Nothing here loads, starts or writes anything.

use crate::{
    card::{Card, CardError, Cards},
    host::HostResponse,
};
use hw_baseline::{
    baseline_for, Backend, CardContextHints, CpuFacts, EngineFacts, GpuFacts, HardwareFacts, Mode,
    ModelFacts, Split,
};
use serde_json::{json, Value};
use std::path::Path;

/// Where the DRM cards are listed.
pub const DRM_ROOT: &str = "/sys/class/drm";

/// The two placements the owner chooses between.
pub const SINGLE_GPU: &str = "single-gpu";
pub const ALL_GPUS: &str = "all-gpus";

/// The mode named by `text` (with the optional card for single-GPU mode).
pub fn mode_of(text: &str, gpu: Option<u32>) -> Option<Mode> {
    match text {
        SINGLE_GPU => Some(Mode::SingleGpuSpill { gpu }),
        ALL_GPUS => Some(Mode::AllGpus),
        _ => None,
    }
}

/// One GPU of this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    pub id: String,
    pub total_mib: u64,
    /// In use, where the driver says.
    pub used_mib: Option<u64>,
}

/// Per-card VRAM safety headroom reserved when judging whether a model fits on the GPUs.
/// Clamped to 25% of card VRAM for small cards (< 6 GiB) so the rule stays card-modular.
pub const CARD_SAFETY_FLOOR_MIB: u64 = 1536;

/// Three-verdict GPU fit budgets derived from real hardware cards (never hardcoded to a card count
/// or size).
#[derive(Clone, Debug, PartialEq)]
pub struct SearchFitBudgets {
    /// Usable VRAM free right now above the per-card safety floor (`None` when live used VRAM is
    /// unknown on any card — never guessed).
    pub beside_gb: Option<f64>,
    /// Usable VRAM across all cards when the active model is unloaded.
    pub instead_gb: f64,
    /// Total physical VRAM across all cards, in GiB.
    pub total_vram_gb: f64,
    /// Currently used VRAM across all cards (`None` when unknown on any card).
    pub used_vram_gb: Option<f64>,
    /// Currently free VRAM across all cards (`None` when unknown on any card).
    pub free_vram_gb: Option<f64>,
    /// Per-card safety floor in GiB (`1.5`).
    pub card_floor_gb: f64,
    /// UTC RFC-3339 timestamp of when the hardware reading was taken.
    pub read_at: Option<String>,
}

impl SearchFitBudgets {
    /// Decimal GB equivalent of `instead_gb` (binary GiB * 1.073741824) so `discover::judge`
    /// (which measures option sizes in decimal GB = `bytes / 1e9`) agrees with `verdict_bytes`.
    pub fn instead_decimal_gb(&self) -> f64 {
        self.instead_gb * (1_073_741_824.0 / 1_000_000_000.0)
    }

    /// Three truthful GPU fit verdicts for a model file of `model_gib` GiB:
    /// - `Some("beside")`: fits beside the currently loaded model(s) on the cards;
    /// - `Some("instead")`: fits on the cards only instead of the currently loaded model(s);
    /// - `Some("does_not_fit")`: exceeds usable GPU VRAM even alone;
    /// - `None`: size is unknown, or live used VRAM is unknown (`beside_gb` is `None`) and the
    ///   model is not larger than all cards (`model_gib <= instead_gb`) — never guess `"instead"`.
    pub fn verdict(&self, model_gib: f64) -> Option<&'static str> {
        if !model_gib.is_finite() || model_gib <= 0.0 {
            return None;
        }
        if model_gib > self.instead_gb {
            return Some("does_not_fit");
        }
        match self.beside_gb {
            Some(beside) if beside > 0.0 && model_gib <= beside => Some("beside"),
            Some(_) => Some("instead"),
            None => None,
        }
    }

    /// Verdict directly from exact file byte size (`None` when `bytes <= 0` or live used VRAM is
    /// unknown for a model that does not exceed `instead_gb`).
    pub fn verdict_bytes(&self, bytes: i128) -> Option<&'static str> {
        if bytes <= 0 {
            return None;
        }
        self.verdict(bytes as f64 / 1_073_741_824.0)
    }

    /// Verdict for the smallest positive-sized option (in GiB) of a search result.
    pub fn smallest_verdict(
        &self,
        sized_gib: impl IntoIterator<Item = f64>,
    ) -> Option<&'static str> {
        let mut smallest: Option<f64> = None;
        for gb in sized_gib {
            if gb.is_finite() && gb > 0.0 && smallest.is_none_or(|cur| gb < cur) {
                smallest = Some(gb);
            }
        }
        smallest.and_then(|gb| self.verdict(gb))
    }

    /// Verdict for the smallest positive-byte option of a search result.
    pub fn smallest_verdict_bytes(
        &self,
        sized_bytes: impl IntoIterator<Item = i128>,
    ) -> Option<&'static str> {
        sized_bytes
            .into_iter()
            .filter(|&b| b > 0)
            .min()
            .and_then(|b| self.verdict_bytes(b))
    }
}

fn card_floor_mib(total_mib: u64) -> u64 {
    CARD_SAFETY_FLOOR_MIB.min(total_mib / 4)
}

/// This machine as the placement rules read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub gpus: Vec<Gpu>,
    pub ram_total_mib: u64,
    pub ram_available_mib: u64,
    /// What models may use of the RAM: the total less other services, within the engine limit.
    /// When the Docker reads failed those figures are unknown (never "none"), and only what is
    /// available now counts.
    pub ram_for_models_mib: u64,
    /// The Docker facts behind `ram_for_models_mib` were read.
    pub services_known: bool,
    /// UTC RFC-3339 timestamp when this hardware snapshot was read.
    pub read_at: Option<String>,
}

fn mib(gib: f64) -> u64 {
    if gib.is_finite() && gib > 0.0 {
        (gib * 1024.0) as u64
    } else {
        0
    }
}

impl Machine {
    /// `None` when the sampler does not know the GPUs or the memory yet (unknown, not "none").
    pub fn of(host: &HostResponse, drm: &Path) -> Option<Self> {
        Self::of_with_live(host, drm, None)
    }

    /// Reads the machine state using sysfs VRAM counters when available, falling back to an
    /// optional fresh live-VRAM snapshot file (e.g. for Intel `xe` cards).
    pub fn of_with_live(
        host: &HostResponse,
        drm: &Path,
        live_vram_path: Option<&Path>,
    ) -> Option<Self> {
        let engine = host.engine.as_ref()?;
        let current = host.current.as_ref()?;
        let total = mib(current.mem_total_gb);
        if total == 0 {
            return None;
        }
        let now_ms = crate::vram_live::now_unix_ms();
        let live_snap = live_vram_path.and_then(|p| crate::vram_live::read_fresh(p, now_ms));
        let mut used_live_snap = false;
        let gpus = engine
            .gpus
            .as_ref()?
            .iter()
            .map(|g| {
                let sysfs_used = used_mib(drm, &g.id);
                // Reject a live card entry whose total exceeds the BAR2/env ceiling (fail-closed).
                let live_card = live_snap
                    .as_ref()
                    .and_then(|s| s.find(&g.id, g.pci.as_deref()))
                    .filter(|c| g.vram_total_mib == 0 || c.vram_total_mib <= g.vram_total_mib);
                let total_mib = match live_card {
                    Some(c)
                        if c.vram_total_mib > 0
                            && (g.vram_total_mib == 0 || c.vram_total_mib <= g.vram_total_mib)
                            && sysfs_used.is_none_or(|u| u <= c.vram_total_mib) =>
                    {
                        c.vram_total_mib
                    }
                    _ => g.vram_total_mib,
                };
                let used = match sysfs_used {
                    Some(u) if u <= total_mib => Some(u),
                    Some(_) => None,
                    None => match live_card {
                        Some(c) if c.vram_used_mib <= total_mib => {
                            used_live_snap = true;
                            Some(c.vram_used_mib)
                        }
                        _ => None,
                    },
                };
                Gpu {
                    id: g.id.clone(),
                    total_mib,
                    used_mib: used,
                }
            })
            .collect();
        let available = mib(current.mem_available_gb);
        let mut for_models = if engine.docker_read {
            total.saturating_sub(engine.other_services_gb.map_or(0, mib))
        } else {
            available.min(total)
        };
        if let Some(limit) = engine.engine_mem_limit_gb.map(mib).filter(|n| *n > 0) {
            for_models = for_models.min(limit);
        }
        let read_at = if used_live_snap {
            live_snap.map(|s| s.read_at)
        } else {
            None
        }
        .or_else(|| Some(crate::vram_live::format_utc_rfc3339(now_ms)));
        Some(Self {
            gpus,
            ram_total_mib: total,
            ram_available_mib: available,
            ram_for_models_mib: for_models,
            services_known: engine.docker_read,
            read_at,
        })
    }

    /// Computes truthful three-verdict search fit budgets from this machine's real cards.
    /// Returns `None` when no discrete GPUs are present.
    pub fn search_fit_budgets(&self) -> Option<SearchFitBudgets> {
        if self.gpus.is_empty() {
            return None;
        }
        let total_mib: u64 = self
            .gpus
            .iter()
            .map(|g| g.total_mib)
            .fold(0u64, u64::saturating_add);
        if total_mib == 0 {
            return None;
        }
        let floor_sum_mib: u64 = self
            .gpus
            .iter()
            .map(|g| card_floor_mib(g.total_mib))
            .fold(0u64, u64::saturating_add);
        let instead_mib: u64 = self
            .gpus
            .iter()
            .map(|g| g.total_mib.saturating_sub(card_floor_mib(g.total_mib)))
            .fold(0u64, u64::saturating_add);
        let all_used_known = self.gpus.iter().all(|g| g.used_mib.is_some());
        let (used_vram_gb, free_vram_gb, beside_gb) = if all_used_known {
            let used_mib: u64 = self
                .gpus
                .iter()
                .filter_map(|g| g.used_mib)
                .fold(0u64, u64::saturating_add);
            let free_mib: u64 = self
                .gpus
                .iter()
                .map(|g| g.total_mib.saturating_sub(g.used_mib.unwrap_or(0)))
                .fold(0u64, u64::saturating_add);
            let beside_mib: u64 = self
                .gpus
                .iter()
                .map(|g| {
                    g.total_mib
                        .saturating_sub(g.used_mib.unwrap_or(0))
                        .saturating_sub(card_floor_mib(g.total_mib))
                })
                .fold(0u64, u64::saturating_add);
            (
                Some(used_mib as f64 / 1024.0),
                Some(free_mib as f64 / 1024.0),
                Some(beside_mib as f64 / 1024.0),
            )
        } else {
            (None, None, None)
        };
        let avg_floor_mib = floor_sum_mib as f64 / self.gpus.len() as f64;
        Some(SearchFitBudgets {
            beside_gb,
            instead_gb: instead_mib as f64 / 1024.0,
            total_vram_gb: total_mib as f64 / 1024.0,
            used_vram_gb,
            free_vram_gb,
            card_floor_gb: avg_floor_mib / 1024.0,
            read_at: self.read_at.clone(),
        })
    }

    pub fn view(&self) -> Value {
        let devices: Vec<Value> = self
            .gpus
            .iter()
            .enumerate()
            .map(|(index, g)| {
                let free = g.used_mib.map(|u| g.total_mib.saturating_sub(u));
                json!({
                    "index": index,
                    "id": g.id,
                    "vramTotalMib": g.total_mib,
                    "vramUsedMib": g.used_mib,
                    "vramFreeMib": free,
                })
            })
            .collect();
        json!({
            "supported": true,
            "devices": devices,
            "ram": {
                "totalMib": self.ram_total_mib,
                "availableMib": self.ram_available_mib,
                "usableForModelsMib": self.ram_for_models_mib,
                "otherServicesKnown": self.services_known,
            },
            "modes": [SINGLE_GPU, ALL_GPUS],
            "readAt": self.read_at,
        })
    }

    /// The facts the rules take. The engine is taken to be a current llama.cpp build (flash
    /// attention, `--fit`, MTP drafting).
    fn facts(&self, cpu: CpuFacts) -> HardwareFacts {
        HardwareFacts {
            gpus: self
                .gpus
                .iter()
                .zip(0u32..)
                .map(|(g, index)| GpuFacts {
                    index,
                    vram_total_mib: g.total_mib,
                    vram_free_mib: g.total_mib.saturating_sub(g.used_mib.unwrap_or(0)),
                    pcie_gen: 0,
                    pcie_width: 0,
                })
                .collect(),
            ram_total_mib: self.ram_total_mib,
            ram_free_mib: self.ram_for_models_mib,
            cpu,
            engine: EngineFacts {
                build: String::new(),
                backends: if self.gpus.is_empty() {
                    vec![Backend::Cpu]
                } else {
                    vec![Backend::Vulkan, Backend::Cpu]
                },
                flash_attn: true,
                fit: true,
                mtp: true,
            },
        }
    }
}

/// `mem_info_vram_used` of a `card<N>`, where the driver has it.
fn used_mib(drm: &Path, id: &str) -> Option<u64> {
    let n = id.strip_prefix("card")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let text = std::fs::read_to_string(drm.join(id).join("device/mem_info_vram_used")).ok()?;
    Some(text.trim().parse::<u64>().ok()? / (1024 * 1024))
}

/// This process's view of the CPU.
pub fn cpu() -> CpuFacts {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = u32::try_from(threads.min(1024)).unwrap_or(1);
    let flags = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let has = |f: &str| {
        flags
            .lines()
            .find(|l| l.starts_with("flags") || l.starts_with("Features"))
            .is_some_and(|l| l.split_whitespace().any(|w| w == f))
    };
    CpuFacts {
        cores: (threads / 2).max(1),
        threads,
        avx2: has("avx2"),
        avx512: has("avx512f"),
        amx: has("amx_tile"),
        neon: has("asimd"),
    }
}

/// The GGUF header of a file already in the models folder (`<stem>/<file>` or `<file>`), as the
/// rules' facts. A symlink is not followed.
pub fn header_facts(models: &Path, file: &str) -> Option<ModelFacts> {
    let name = file.rsplit('/').next()?;
    if name.starts_with('.') || !name.to_ascii_lowercase().ends_with(".gguf") {
        return None;
    }
    let stem = name.get(..name.len().checked_sub(5)?)?;
    let path = [models.join(stem).join(name), models.join(name)]
        .into_iter()
        .find(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))?;
    let summary = gguf::summarize_file(&path).ok()?.to_string();
    let value: Value = serde_json::from_str(&summary).ok()?;
    let model = value.get("model")?;
    let num = |k: &str| model.get(k).and_then(Value::as_u64).unwrap_or(0);
    let small = |k: &str| u32::try_from(num(k)).unwrap_or(0);
    // Per-layer head counts: the largest (the conservative side for the KV size).
    let kv_heads = model.get("attention_head_count_kv").and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_array()?.iter().filter_map(Value::as_u64).max())
    });
    let pattern = model
        .get("sliding_window_pattern")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_bool).collect())
        .unwrap_or_default();
    (num("block_count") > 0).then(|| ModelFacts {
        arch: model
            .get("arch")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        quant: String::new(),
        file_bytes: 0,
        params: 0,
        context_length: num("context_length"),
        embedding_length: num("embedding_length"),
        block_count: small("block_count"),
        head_count: small("attention_head_count"),
        head_count_kv: u32::try_from(kv_heads.unwrap_or(0)).unwrap_or(0),
        key_length: num("key_length"),
        value_length: num("value_length"),
        key_length_swa: num("key_length_swa"),
        value_length_swa: num("value_length_swa"),
        sliding_window: num("sliding_window"),
        sliding_window_pattern: pattern,
        shared_kv_layers: small("shared_kv_layers"),
        full_attention_interval: small("full_attention_interval"),
        expert_count: small("expert_count"),
        expert_used_count: small("expert_used_count"),
        nextn_predict_layers: small("nextn_predict_layers"),
    })
}

fn card_facts(card: &Card) -> Option<ModelFacts> {
    let s = card.shape.as_ref()?;
    let small = |n: u64| u32::try_from(n).unwrap_or(0);
    Some(ModelFacts {
        arch: card.architecture().unwrap_or_default().to_owned(),
        context_length: s.context_length,
        embedding_length: s.embedding_length,
        block_count: small(s.block_count),
        head_count: small(s.head_count),
        head_count_kv: small(s.head_count_kv),
        key_length: s.head_length,
        value_length: s.head_length,
        expert_count: small(s.expert_count),
        expert_used_count: small(s.expert_used_count),
        nextn_predict_layers: small(s.nextn_predict_layers).min(hw_baseline::MAX_NEXTN),
        ..ModelFacts::default()
    })
}

/// A plan request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub repo: String,
    pub file: String,
    pub mode: String,
    pub gpu: Option<u32>,
    pub budget_mib: Option<u64>,
}

impl Request {
    pub fn parse(body: &[u8]) -> Result<Self, &'static str> {
        let value: Value = serde_json::from_slice(body).map_err(|_| "Send a JSON object.")?;
        let text = |k: &str| {
            value
                .get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 512)
                .map(str::to_owned)
        };
        let repo = text("repo").ok_or("Choose a Hugging Face repository (owner/name).")?;
        let file = text("file").ok_or("Choose a model file from the repository.")?;
        let mode = text("mode")
            .filter(|m| mode_of(m, None).is_some())
            .ok_or("The mode is single-gpu or all-gpus.")?;
        let gpu = match value.get("gpu") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| (*n as usize) < hw_baseline::MAX_GPUS)
                    .ok_or("The gpu is a device number.")?,
            ),
        };
        let budget_mib = value
            .get("budgetGib")
            .and_then(Value::as_f64)
            .map(mib)
            .filter(|n| *n > 0);
        Ok(Self {
            repo,
            file,
            mode,
            gpu,
            budget_mib,
        })
    }
}

/// The plan for one model file: pure over the card, the header (when on disk) and the machine.
pub fn plan(
    request: &Request,
    card: &Card,
    header: Option<ModelFacts>,
    machine: &Machine,
    cpu: CpuFacts,
) -> Result<Value, (u16, &'static str)> {
    let mode =
        mode_of(&request.mode, request.gpu).ok_or((400, "The mode is single-gpu or all-gpus."))?;
    let bytes = card
        .repo
        .model_bytes(&request.file)
        .filter(|n| *n > 0)
        .ok_or((404, "That file is not in the repository."))?;
    if !request.file.to_ascii_lowercase().ends_with(".gguf") {
        return Err((400, "Choose a GGUF model file."));
    }
    let known = header.or_else(|| card_facts(card));
    let layers_known = known.is_some();
    let mut model = known.unwrap_or_else(|| ModelFacts {
        context_length: card.context_length().unwrap_or(0),
        // A stand-in so the size rules run; no layer count reaches the answer (below).
        block_count: 32,
        ..ModelFacts::default()
    });
    model.file_bytes = bytes;
    model.quant = model_files::infer_quant(&request.file).unwrap_or_default();
    let recommended = (!card.settings.modes.is_empty()).then(|| card.settings.recommended());
    let hints = CardContextHints {
        context_tokens: card.settings.context_cap(),
        min_context_tokens: None,
        max_output_tokens: recommended.as_ref().and_then(|r| r.max_output_tokens),
    };
    let baseline = baseline_for(
        &machine.facts(cpu),
        &model,
        Some(&hints),
        mode,
        request.budget_mib,
    );
    let mut preset: serde_json::Map<String, Value> = baseline
        .preset()
        .into_iter()
        .chain(card.settings.preset_values())
        .map(|(k, v)| (k.to_owned(), Value::String(v)))
        .collect();
    let mut reasons: Vec<Value> = baseline
        .reasons
        .iter()
        .map(|r| json!({"knob": r.knob, "value": r.value, "why": r.why}))
        .collect();
    if !layers_known {
        let offloads = preset.contains_key("n-cpu-moe")
            || preset
                .get("n-gpu-layers")
                .and_then(Value::as_str)
                .is_some_and(|n| n != "0");
        for key in ["ctx-size", "n-cpu-moe"] {
            preset.remove(key);
        }
        if offloads {
            preset.insert("n-gpu-layers".into(), "auto".into());
            preset.insert("fit".into(), "on".into());
        }
        reasons.push(json!({
            "knob": "shape",
            "value": "unknown",
            "why": "the repository does not say how many layers the model has: the engine fits them, and the plan is exact once the file is downloaded",
        }));
    }
    if recommended.is_some() {
        reasons.push(json!({
            "knob": "sampling",
            "value": recommended.as_ref().map(|r| r.mode.name()),
            "why": "the model card's recommended settings",
        }));
    }
    let (devices, kept_free): (Vec<usize>, Vec<usize>) =
        (0..machine.gpus.len()).partition(|i| match &baseline.split {
            Split::None => false,
            Split::Single { main_gpu } => *i == *main_gpu as usize,
            Split::Layer { tensor_split, .. } => tensor_split.get(*i).is_some_and(|n| *n > 0),
        });
    let estimate = &baseline.estimate;
    Ok(json!({
        "repo": request.repo,
        "file": request.file,
        "quant": model_files::infer_quant(&request.file),
        "revision": card.repo.revision,
        "mode": request.mode,
        "fits": baseline.fits,
        "problem": baseline.fallback,
        "fileBytes": bytes,
        "layersKnown": layers_known,
        "devices": devices,
        "keptFree": kept_free,
        "preset": preset,
        "reasons": reasons,
        "estimate": {
            "gpuMib": estimate.gpu_mib.round(),
            "ramMib": estimate.ram_mib.round(),
            "weightsMib": estimate.weights_mib.round(),
            "kvMib": estimate.kv_mib.round(),
        },
        "card": card.facts(),
    }))
}

/// Fetch the card, read the header off disk when it is there, and plan.
pub async fn run(
    cards: &Cards,
    models: &Path,
    request: &Request,
    machine: &Machine,
) -> Result<Value, (u16, &'static str)> {
    let card = cards
        .card(&request.repo, None)
        .await
        .map_err(|e: CardError| (e.status(), e.message()))?;
    let (dir, file) = (models.to_path_buf(), request.file.clone());
    let header = tokio::task::spawn_blocking(move || header_facts(&dir, &file))
        .await
        .ok()
        .flatten();
    plan(request, &card, header, machine, cpu())
}
