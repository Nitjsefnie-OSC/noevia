//! The hardware baseline for a downloaded model (noevia#3068 part 2): a pure, deterministic rule
//! table from what the machine reports ([`HardwareFacts`]: `/api/models/hardware` and the
//! machine probes), what the GGUF header says ([`ModelFacts`]: gguf-meta `summarize`) and,
//! optionally, what the model hub card says about context ([`CardContextHints`]) to the engine
//! knobs a first load should use ([`Baseline`]): offload (all layers, experts on the CPU, part of
//! the layers, or `--fit`), GPU split, KV placement and type, batch/ubatch, flash attention, the
//! MTP head, context size and threads. Every choice carries a one-line [`Reason`]. Same input,
//! same output; nothing here probes, reads files or starts the engine. The scripted tune loop
//! (noevia#3068 part 3) starts from this baseline and measures its way to the peak.
//!
//! KV and MTP-draft sizing is [`llamacpp_autoconfig::kv_cache_bytes`] /
//! [`llamacpp_autoconfig::draft_kv_bytes`] and the context steps are
//! [`llamacpp_autoconfig::CTX_CANDIDATES`]: one sizing table for the preset suggestion and the
//! baseline. The detect-then-check-then-benchmark shape follows
//! github.com/bramvanoploo/strata-performance-setup (MIT; ideas only, no code taken).
//!
//! # Placement modes
//!
//! [`baseline`] picks the GPUs itself ([`Mode::Auto`]). [`baseline_for`] takes the owner's choice:
//!
//! - [`Mode::SingleGpuSpill`]: one GPU (the one named, else the one with the most usable memory),
//!   `--split-mode none` so the others stay free for other models, and whatever does not fit goes
//!   to RAM.
//! - [`Mode::AllGpus`]: every usable GPU shares the layers; RAM is used only when they cannot hold
//!   the model.
//!
//! With an inference budget, a placement whose GPU and RAM use together exceed it is marked
//! `fits: false` with the figures in `fallback`.
//!
//! # Rules
//!
//! - Usable GPU memory is `min(free, total)` less a headroom of `max(1024 MiB, 6 % of total)`; a
//!   GPU with under 1 GiB usable, or an engine without a GPU backend, leaves the GPU out.
//! - The model goes whole onto the fewest GPUs that hold the weights, a compute buffer per GPU
//!   and the KV cache at the minimum *useful* context (`min(cap, max(32768, card max output +
//!   4096, card minimum context))`, `cap` being the native context, lowered to the card's stated
//!   context), while targeting [`TARGET_CTX`] (128K) whenever the model natively supports it and
//!   memory fits (no YaRN): one GPU (largest usable memory), then every GPU on a fast link, then
//!   every GPU.
//!   A link under half the best link's bandwidth (PCIe gen x width) is slow: a split crosses it
//!   every token, so a slow-link GPU joins only when the faster ones are not enough.
//! - Otherwise the model is split between GPU and RAM: the KV cache keeps at most half of the GPU
//!   memory, or all that the weights leave when that is more, and the rest takes weights; a KV cache
//!   that does not fit there goes to RAM; a mixture-of-experts model moves whole layers' experts to
//!   the CPU (`--n-cpu-moe`), a dense model moves whole layers (`-ngl`). An engine with `--fit`
//!   is given `--fit on` to refine that placement. With no usable GPU, everything is in RAM.
//! - KV type: f16; q8_0 when f16 does not reach the useful context but q8_0 does, or q8_0 at
//!   least doubles the context (the auto-tune plan's precision-first rule). q8_0 V needs flash
//!   attention, so without it the type stays f16.
//! - Flash attention: on when the engine build has it. MTP: `--spec-type draft-mtp` with a draft
//!   depth of 3 when the model has nextn tensors and the engine supports MTP; its draft KV is
//!   counted.
//! - ubatch 512 / batch 2048 on a GPU (ubatch 512 measured best on the ladder's card, 2048 was
//!   7 % slower at 14K); 512 / 512 on the CPU. Threads: all cores on the CPU; 8 / 16 with layers
//!   or experts in RAM (the ladder's GPU+RAM setting); 4 / 8 when the model is whole on GPUs.
//!
//! Sampling (temperature, top_k, min_p, repeat penalty) is not a baseline knob. OpenAI-style
//! clients silently drop top_k, min_p and repeat penalty, so the card's sampling goes in the
//! engine's native request fields or as server flags (noevia#3068 parts 1 and 5), never through a
//! client SDK; [`Baseline::args`] never carries sampling flags.
//!
//! # Refusals
//!
//! Input past the `MAX_*` bounds, a zero layer count, file size, core count or RAM total, GPU
//! indices that are not the engine's device order, or a header the KV sizing refuses all fail
//! closed to [`Baseline::cpu_safe`]: no GPU offload, 4096 context, f16 KV, no flash attention, no
//! MTP, `fits: false` and the reason in `fallback`. A model larger than the machine's usable GPU
//! memory and RAM gets the same CPU-safe baseline with `fits: false`.

use llamacpp_autoconfig::{draft_kv_bytes, kv_cache_bytes, Meta, CTX_CANDIDATES};
use prompt_framing::json::Value;

/// Most GPUs one host may report.
pub const MAX_GPUS: usize = 16;
/// Largest GPU memory figure accepted (4 TiB, in MiB).
pub const MAX_VRAM_MIB: u64 = 4 * 1024 * 1024;
/// Largest RAM figure accepted (64 TiB, in MiB).
pub const MAX_RAM_MIB: u64 = 64 * 1024 * 1024;
/// Most CPU cores or hardware threads accepted.
pub const MAX_CPU_THREADS: u32 = 8192;
/// Most engine backends one build may list.
pub const MAX_BACKENDS: usize = 16;
/// Most layers (blocks) a model may declare.
pub const MAX_LAYERS: u32 = 4096;
/// Largest context accepted (native, card or window), in tokens.
pub const MAX_CONTEXT: u64 = 16 * 1024 * 1024;
/// Largest model file accepted (16 TiB).
pub const MAX_FILE_BYTES: u64 = 16 << 40;
/// Largest declared parameter count accepted.
pub const MAX_PARAMS: u64 = 1 << 50;
/// Largest embedding, head or key/value length accepted.
pub const MAX_DIM: u64 = 1 << 20;
/// Most attention heads, KV heads or experts accepted.
pub const MAX_HEADS: u32 = 65_536;
/// Most nextn (MTP) layers accepted.
pub const MAX_NEXTN: u32 = 16;
/// Longest text field (engine build id, arch, quant name), in bytes.
pub const MAX_LABEL_BYTES: usize = 256;
/// Highest PCIe generation and widest link accepted.
pub const MAX_PCIE_GEN: u8 = 7;
pub const MAX_PCIE_WIDTH: u8 = 32;

const MIB: f64 = 1024.0 * 1024.0;
/// The smallest context the baseline ever picks (llamacpp-autoconfig's MIN_CTX).
pub const MIN_CTX: u64 = 4096;
/// The minimum useful context for keeping a placement on fewer GPUs without spilling.
pub const USEFUL_CTX: u64 = 32768;
/// The default target context floor (128K) when the model natively supports it without YaRN
/// (noevia#3068 part 2); gracefully steps down through `CTX_CANDIDATES` when memory is tighter.
pub const TARGET_CTX: u64 = 131072;
/// Prompt room kept beside the card's max output when sizing the useful context.
pub const PROMPT_ROOM: u64 = 4096;
/// Largest context the GPU+RAM and CPU-only baselines pick (larger is the tune loop's call).
const SPILL_CTX_CAP: u64 = 131072;
/// Bytes per element kv_cache_bytes sizes at (q8_0).
const Q8_BYTES: f64 = 1.0625;
/// Compute buffer per GPU at ubatch 512, conservative (MiB).
const COMPUTE_GPU_MIB: f64 = 768.0;
/// Compute buffer on the CPU (MiB).
const COMPUTE_CPU_MIB: f64 = 512.0;
/// GPU headroom: the larger of this and HEADROOM_PCT of total.
const HEADROOM_MIN_MIB: u64 = 1024;
const HEADROOM_PCT: u64 = 6;
/// A GPU with less usable memory than this is left out.
const MIN_GPU_USABLE_MIB: u64 = 1024;
/// RAM headroom: the larger of this and RAM_HEADROOM_PCT of total.
const RAM_HEADROOM_MIN_MIB: u64 = 2048;
const RAM_HEADROOM_PCT: u64 = 10;
/// Share of a mixture-of-experts model's weights taken to be experts (low side, so more layers
/// move than strictly needed rather than fewer).
const EXPERT_SHARE: f64 = 0.85;
/// `--fit-target` the ladder's GPU+RAM runs used (MiB).
const FIT_TARGET_MIB: u64 = 1024;
/// MTP draft depth (`--spec-draft-n-max` default).
const MTP_DRAFT_N_MAX: u32 = 3;

// ── Input ──────────────────────────────────────────────────────────────────────────────────

/// An engine compute backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Cuda,
    Rocm,
    Vulkan,
    Sycl,
    Metal,
    Cpu,
}

/// One GPU as the probes report it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuFacts {
    /// The engine's device ordinal (`--main-gpu`); must equal the GPU's position in
    /// [`HardwareFacts::gpus`].
    pub index: u32,
    pub vram_total_mib: u64,
    pub vram_free_mib: u64,
    /// PCIe link generation and width (lanes); 0 when unknown (no link penalty then).
    pub pcie_gen: u8,
    pub pcie_width: u8,
}

/// The CPU.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuFacts {
    pub cores: u32,
    pub threads: u32,
    pub avx2: bool,
    pub avx512: bool,
    pub amx: bool,
    pub neon: bool,
}

/// The engine build.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineFacts {
    pub build: String,
    pub backends: Vec<Backend>,
    /// The build has flash attention for its GPU backend.
    pub flash_attn: bool,
    /// The build has `--fit`.
    pub fit: bool,
    /// The build has MTP drafting (`--spec-type draft-mtp`).
    pub mtp: bool,
}

/// What the machine reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HardwareFacts {
    pub gpus: Vec<GpuFacts>,
    pub ram_total_mib: u64,
    /// Available RAM (MiB).
    pub ram_free_mib: u64,
    pub cpu: CpuFacts,
    pub engine: EngineFacts,
}

/// gguf-meta `summarize` facts (0 / empty where the header has none).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelFacts {
    pub arch: String,
    pub quant: String,
    pub file_bytes: u64,
    pub params: u64,
    pub context_length: u64,
    pub embedding_length: u64,
    pub block_count: u32,
    pub head_count: u32,
    pub head_count_kv: u32,
    pub key_length: u64,
    pub value_length: u64,
    pub key_length_swa: u64,
    pub value_length_swa: u64,
    pub sliding_window: u64,
    /// Per-layer sliding-window flags (empty when the header has none).
    pub sliding_window_pattern: Vec<bool>,
    pub shared_kv_layers: u32,
    pub full_attention_interval: u32,
    pub expert_count: u32,
    pub expert_used_count: u32,
    pub nextn_predict_layers: u32,
}

/// What the model hub card says about context and output length (noevia#3068 part 1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardContextHints {
    /// The context the card states (e.g. "262,144 natively").
    pub context_tokens: Option<u64>,
    /// A minimum context the card asks for (e.g. "at least 128K tokens to preserve thinking").
    pub min_context_tokens: Option<u64>,
    /// The card's recommended max output (quality steps use it, not a small default).
    pub max_output_tokens: Option<u64>,
}

/// How the owner wants the model placed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// The rule table picks the GPUs.
    #[default]
    Auto,
    /// One GPU plus RAM; the other GPUs are left alone. `gpu` is the engine's device ordinal.
    SingleGpuSpill { gpu: Option<u32> },
    /// Every usable GPU; RAM last.
    AllGpus,
}

// ── Output ─────────────────────────────────────────────────────────────────────────────────

/// KV cache element type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KvType {
    F16,
    Q8_0,
}

impl KvType {
    pub fn as_str(self) -> &'static str {
        match self {
            KvType::F16 => "f16",
            KvType::Q8_0 => "q8_0",
        }
    }

    fn bytes(self) -> f64 {
        match self {
            KvType::F16 => 2.0,
            KvType::Q8_0 => Q8_BYTES,
        }
    }
}

/// Where the weights go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offload {
    /// Everything in RAM (`-ngl 0`).
    Cpu,
    /// Every layer on the GPU(s).
    Full { n_gpu_layers: u32 },
    /// Every layer on the GPU(s) but the experts of `n_cpu_moe` layers in RAM.
    Experts { n_gpu_layers: u32, n_cpu_moe: u32 },
    /// `n_gpu_layers` layers on the GPU(s), the rest in RAM.
    Partial { n_gpu_layers: u32 },
}

/// How the GPUs share the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Split {
    /// No GPU.
    None,
    /// One GPU (`--split-mode none --main-gpu`).
    Single { main_gpu: u32 },
    /// Layers split by `tensor_split` (MiB per GPU in device order, 0 for a GPU left out).
    Layer {
        main_gpu: u32,
        tensor_split: Vec<u64>,
    },
}

/// MTP drafting settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mtp {
    pub draft_n_max: u32,
}

/// One choice and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reason {
    pub knob: &'static str,
    pub value: String,
    pub why: String,
}

/// The memory the baseline expects to use (MiB).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Estimate {
    pub weights_mib: f64,
    pub kv_mib: f64,
    pub gpu_usable_mib: f64,
    pub gpu_mib: f64,
    pub ram_usable_mib: f64,
    pub ram_mib: f64,
}

/// The baseline engine settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Baseline {
    /// The estimate fits the machine. `false` with [`Baseline::fallback`] set for a refusal.
    pub fits: bool,
    pub fallback: Option<String>,
    pub offload: Offload,
    pub split: Split,
    /// `--fit on --fit-target` replaces the explicit layer counts.
    pub fit_target_mib: Option<u64>,
    pub kv_on_gpu: bool,
    pub kv_type: KvType,
    pub batch: u32,
    pub ubatch: u32,
    pub flash_attn: bool,
    pub mtp: Option<Mtp>,
    pub ctx: u64,
    pub threads: u32,
    pub threads_batch: u32,
    /// The context holds the card's max output plus prompt room (or the card names none).
    pub card_output_fits: bool,
    pub estimate: Estimate,
    pub reasons: Vec<Reason>,
}

impl Baseline {
    /// The fail-closed baseline: CPU only, small context, nothing optional.
    pub fn cpu_safe(hw: &HardwareFacts, model: &ModelFacts, why: &str) -> Baseline {
        let ctx = match model.context_length {
            n @ 1..=MAX_CONTEXT => n.min(MIN_CTX),
            _ => MIN_CTX,
        };
        let threads = match hw.cpu.cores {
            n @ 1..=MAX_CPU_THREADS => n.min(64),
            _ => 1,
        };
        let line = format!("fail closed to a CPU-safe baseline: {why}");
        let reasons = ["offload", "ctx", "kv", "flash-attn", "mtp", "threads"]
            .into_iter()
            .map(|knob| Reason {
                knob,
                value: String::new(),
                why: line.clone(),
            })
            .collect();
        Baseline {
            fits: false,
            fallback: Some(why.to_string()),
            offload: Offload::Cpu,
            split: Split::None,
            fit_target_mib: None,
            kv_on_gpu: false,
            kv_type: KvType::F16,
            batch: 512,
            ubatch: 512,
            flash_attn: false,
            mtp: None,
            ctx,
            threads,
            threads_batch: threads,
            card_output_fits: false,
            estimate: Estimate::default(),
            reasons,
        }
    }

    /// The reason recorded for `knob`.
    pub fn reason(&self, knob: &str) -> Option<&Reason> {
        self.reasons.iter().find(|r| r.knob == knob)
    }

    /// The same placement as llama.cpp preset (`models.ini`) keys and values. Never sampling.
    pub fn preset(&self) -> Vec<(&'static str, String)> {
        let mut out: Vec<(&'static str, String)> = vec![("ctx-size", self.ctx.to_string())];
        let layers = |n: &u32| match self.fit_target_mib {
            Some(_) => "auto".to_string(),
            None => n.to_string(),
        };
        match &self.offload {
            Offload::Cpu => out.push(("n-gpu-layers", "0".into())),
            Offload::Full { n_gpu_layers } | Offload::Partial { n_gpu_layers } => {
                out.push(("n-gpu-layers", layers(n_gpu_layers)))
            }
            Offload::Experts {
                n_gpu_layers,
                n_cpu_moe,
            } => {
                out.push(("n-gpu-layers", layers(n_gpu_layers)));
                out.push(("n-cpu-moe", n_cpu_moe.to_string()));
            }
        }
        if let (Some(target), false) = (self.fit_target_mib, matches!(self.offload, Offload::Cpu)) {
            out.push(("fit", "on".into()));
            out.push(("fit-target", target.to_string()));
        }
        match &self.split {
            Split::None => {}
            Split::Single { main_gpu } => {
                out.push(("split-mode", "none".into()));
                out.push(("main-gpu", main_gpu.to_string()));
            }
            Split::Layer {
                main_gpu,
                tensor_split,
            } => {
                out.push(("split-mode", "layer".into()));
                let ts: Vec<String> = tensor_split.iter().map(u64::to_string).collect();
                out.push(("tensor-split", ts.join(",")));
                out.push(("main-gpu", main_gpu.to_string()));
            }
        }
        out.push((
            "flash-attn",
            if self.flash_attn { "on" } else { "off" }.into(),
        ));
        out.push(("cache-type-k", self.kv_type.as_str().into()));
        out.push(("cache-type-v", self.kv_type.as_str().into()));
        out.push(("batch-size", self.batch.to_string()));
        out.push(("ubatch-size", self.ubatch.to_string()));
        out.push(("threads", self.threads.to_string()));
        out.push(("threads-batch", self.threads_batch.to_string()));
        if let Some(m) = &self.mtp {
            out.push(("spec-type", "draft-mtp".into()));
            out.push(("spec-draft-n-max", m.draft_n_max.to_string()));
        }
        if !self.kv_on_gpu && !matches!(self.offload, Offload::Cpu) {
            out.push(("no-kv-offload", "true".into()));
        }
        out
    }

    /// llama-server flags (fixed argv items, no shell). Never sampling flags.
    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = Vec::new();
        let mut push = |k: &str, v: String| {
            a.push(k.to_string());
            a.push(v);
        };
        push("-c", self.ctx.to_string());
        match (&self.offload, self.fit_target_mib) {
            (Offload::Cpu, _) => push("-ngl", "0".into()),
            (_, Some(target)) => {
                push("-ngl", "auto".into());
                push("--fit", "on".into());
                push("--fit-target", target.to_string());
            }
            (Offload::Full { n_gpu_layers }, None) | (Offload::Partial { n_gpu_layers }, None) => {
                push("-ngl", n_gpu_layers.to_string())
            }
            (
                Offload::Experts {
                    n_gpu_layers,
                    n_cpu_moe,
                },
                None,
            ) => {
                push("-ngl", n_gpu_layers.to_string());
                push("--n-cpu-moe", n_cpu_moe.to_string());
            }
        }
        match &self.split {
            Split::None => {}
            Split::Single { main_gpu } => {
                push("--split-mode", "none".into());
                push("--main-gpu", main_gpu.to_string());
            }
            Split::Layer {
                main_gpu,
                tensor_split,
            } => {
                push("--split-mode", "layer".into());
                let ts: Vec<String> = tensor_split.iter().map(u64::to_string).collect();
                push("--tensor-split", ts.join(","));
                push("--main-gpu", main_gpu.to_string());
            }
        }
        push("-fa", if self.flash_attn { "on" } else { "off" }.into());
        push("-ctk", self.kv_type.as_str().into());
        push("-ctv", self.kv_type.as_str().into());
        push("-b", self.batch.to_string());
        push("-ub", self.ubatch.to_string());
        push("-t", self.threads.to_string());
        push("-tb", self.threads_batch.to_string());
        if let Some(m) = &self.mtp {
            push("--spec-type", "draft-mtp".into());
            push("--spec-draft-n-max", m.draft_n_max.to_string());
        }
        if !self.kv_on_gpu && !matches!(self.offload, Offload::Cpu) {
            a.push("--no-kv-offload".into());
        }
        a
    }
}

// ── Validation ─────────────────────────────────────────────────────────────────────────────

fn check(ok: bool, what: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(what.to_string())
    }
}

/// The first input problem, or `Ok` when every field is within its bound.
pub fn validate(
    hw: &HardwareFacts,
    model: &ModelFacts,
    card: Option<&CardContextHints>,
) -> Result<(), String> {
    check(hw.gpus.len() <= MAX_GPUS, "too many GPUs")?;
    for (i, g) in hw.gpus.iter().enumerate() {
        check(
            g.index as usize == i,
            "GPU indices are not the device order",
        )?;
        check(
            g.vram_total_mib <= MAX_VRAM_MIB,
            "GPU memory total out of range",
        )?;
        check(
            g.vram_free_mib <= MAX_VRAM_MIB,
            "GPU memory free out of range",
        )?;
        check(g.pcie_gen <= MAX_PCIE_GEN, "PCIe generation out of range")?;
        check(g.pcie_width <= MAX_PCIE_WIDTH, "PCIe width out of range")?;
    }
    check(
        (1..=MAX_RAM_MIB).contains(&hw.ram_total_mib),
        "RAM total zero or out of range",
    )?;
    check(hw.ram_free_mib <= MAX_RAM_MIB, "RAM free out of range")?;
    check(
        (1..=MAX_CPU_THREADS).contains(&hw.cpu.cores),
        "CPU core count zero or out of range",
    )?;
    check(
        hw.cpu.threads <= MAX_CPU_THREADS,
        "CPU thread count out of range",
    )?;
    check(
        hw.engine.build.len() <= MAX_LABEL_BYTES,
        "engine build id too long",
    )?;
    check(
        hw.engine.backends.len() <= MAX_BACKENDS,
        "too many engine backends",
    )?;
    check(model.arch.len() <= MAX_LABEL_BYTES, "arch too long")?;
    check(model.quant.len() <= MAX_LABEL_BYTES, "quant name too long")?;
    check(
        (1..=MAX_FILE_BYTES).contains(&model.file_bytes),
        "model file size zero or out of range",
    )?;
    check(model.params <= MAX_PARAMS, "parameter count out of range")?;
    check(
        (1..=MAX_LAYERS).contains(&model.block_count),
        "layer count zero or out of range",
    )?;
    check(
        model.context_length <= MAX_CONTEXT,
        "native context out of range",
    )?;
    check(
        model.sliding_window <= MAX_CONTEXT,
        "sliding window out of range",
    )?;
    for d in [
        model.embedding_length,
        model.key_length,
        model.value_length,
        model.key_length_swa,
        model.value_length_swa,
    ] {
        check(d <= MAX_DIM, "embedding or head length out of range")?;
    }
    for n in [
        model.head_count,
        model.head_count_kv,
        model.expert_count,
        model.expert_used_count,
    ] {
        check(n <= MAX_HEADS, "head or expert count out of range")?;
    }
    check(
        model.sliding_window_pattern.len() <= MAX_LAYERS as usize,
        "sliding-window pattern too long",
    )?;
    check(
        model.shared_kv_layers <= MAX_LAYERS && model.full_attention_interval <= MAX_LAYERS,
        "layer interval out of range",
    )?;
    check(
        model.nextn_predict_layers <= MAX_NEXTN,
        "nextn layer count out of range",
    )?;
    if let Some(c) = card {
        for v in [c.context_tokens, c.min_context_tokens, c.max_output_tokens]
            .into_iter()
            .flatten()
        {
            check(v <= MAX_CONTEXT, "card context figure out of range")?;
        }
    }
    Ok(())
}

// ── Sizing ─────────────────────────────────────────────────────────────────────────────────

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// The gguf-meta summary llamacpp-autoconfig sizes from.
fn meta_of(m: &ModelFacts) -> Option<Meta> {
    let num = |k: &str, v: f64| (utf16(k), Value::Num(v));
    let mut obj = vec![
        (utf16("arch"), Value::Str(utf16(&m.arch))),
        num("contextLength", m.context_length as f64),
        num("embeddingLength", m.embedding_length as f64),
        num("blockCount", f64::from(m.block_count)),
        num("headCount", f64::from(m.head_count)),
        num("headCountKv", f64::from(m.head_count_kv)),
        num("keyLength", m.key_length as f64),
        num("valueLength", m.value_length as f64),
        num("keyLengthSwa", m.key_length_swa as f64),
        num("valueLengthSwa", m.value_length_swa as f64),
        num("slidingWindow", m.sliding_window as f64),
        num("sharedKvLayers", f64::from(m.shared_kv_layers)),
        num(
            "fullAttentionInterval",
            f64::from(m.full_attention_interval),
        ),
        num("expertCount", f64::from(m.expert_count)),
        num("nextnPredictLayers", f64::from(m.nextn_predict_layers)),
    ];
    if !m.sliding_window_pattern.is_empty() {
        let items = m
            .sliding_window_pattern
            .iter()
            .map(|&b| Value::Bool(b))
            .collect();
        obj.push((utf16("slidingWindowPattern"), Value::Arr(items)));
    }
    Meta::from_value(Some(&Value::Obj(obj))).ok()
}

struct Sizer {
    meta: Meta,
    mtp: bool,
}

impl Sizer {
    /// KV (plus MTP draft KV) at `ctx` tokens of type `t`, MiB.
    fn kv_mib(&self, ctx: u64, t: KvType) -> f64 {
        let c = ctx as f64;
        let mut bytes = kv_cache_bytes(&self.meta, c);
        if self.mtp {
            bytes += draft_kv_bytes(&self.meta, c);
        }
        let mib = bytes / Q8_BYTES * t.bytes() / MIB;
        if mib.is_finite() && mib >= 0.0 {
            mib
        } else {
            f64::INFINITY
        }
    }
}

/// The largest context at most `cap` (cap itself, then the candidate steps below it, never under
/// MIN_CTX unless cap is) for which `fits` holds.
fn largest_ctx(cap: u64, fits: impl Fn(u64) -> bool) -> Option<u64> {
    let floor = cap.min(MIN_CTX);
    std::iter::once(cap)
        .chain(
            CTX_CANDIDATES
                .iter()
                .rev()
                .map(|&c| c as u64)
                .filter(|&c| c < cap),
        )
        .filter(|&c| c >= floor)
        .find(|&c| fits(c))
}

/// PCIe bandwidth per lane (GB/s) by generation.
fn lane_gbps(gen: u8) -> Option<f64> {
    Some(match gen {
        1 => 0.25,
        2 => 0.5,
        3 => 0.985,
        4 => 1.969,
        5 => 3.938,
        6 => 7.563,
        7 => 15.125,
        _ => return None,
    })
}

#[derive(Clone, Debug)]
struct Gpu {
    index: u32,
    usable: u64,
    link: Option<f64>,
    gen: u8,
    width: u8,
}

impl Gpu {
    fn link_text(&self) -> String {
        match self.link {
            Some(l) => format!("Gen{} x{} ({l:.1} GB/s)", self.gen, self.width),
            None => "unknown link".into(),
        }
    }
}

fn headroom(total: u64) -> u64 {
    HEADROOM_MIN_MIB.max(total / 100 * HEADROOM_PCT)
}

/// The KV type and context for a budget, or None when not even the smallest context fits.
fn pick_kv(
    sizer: &Sizer,
    cap: u64,
    min_useful: u64,
    target: u64,
    q8_ok: bool,
    room: f64,
) -> Option<(KvType, u64)> {
    let f16 = largest_ctx(cap, |c| sizer.kv_mib(c, KvType::F16) <= room);
    let q8 = if q8_ok {
        largest_ctx(cap, |c| sizer.kv_mib(c, KvType::Q8_0) <= room)
    } else {
        None
    };
    match (f16, q8) {
        (Some(a), Some(b))
            if (a < min_useful && b >= min_useful)
                || (a < target && b >= target)
                || b >= a.saturating_mul(2) =>
        {
            Some((KvType::Q8_0, b))
        }
        (Some(a), _) => Some((KvType::F16, a)),
        (None, Some(b)) => Some((KvType::Q8_0, b)),
        (None, None) => None,
    }
}

fn kv_why(t: KvType, q8_ok: bool) -> String {
    match (t, q8_ok) {
        (KvType::Q8_0, _) => {
            "q8_0: reaches the useful context or at least doubles the context over f16".into()
        }
        (KvType::F16, true) => {
            "f16: q8_0 would neither reach the useful context nor double it".into()
        }
        (KvType::F16, false) => "f16: no flash attention, so no quantized V cache".into(),
    }
}

fn reason(knob: &'static str, value: impl Into<String>, why: impl Into<String>) -> Reason {
    Reason {
        knob,
        value: value.into(),
        why: why.into(),
    }
}

/// The baseline for `model` on `hw`. Pure and deterministic.
pub fn baseline(
    hw: &HardwareFacts,
    model: &ModelFacts,
    card: Option<&CardContextHints>,
) -> Baseline {
    baseline_for(hw, model, card, Mode::Auto, None)
}

/// [`baseline`] in the owner's placement `mode`, checked against the inference budget (MiB of GPU
/// and RAM together the models may use) when one is given. Pure and deterministic.
pub fn baseline_for(
    hw: &HardwareFacts,
    model: &ModelFacts,
    card: Option<&CardContextHints>,
    mode: Mode,
    budget_mib: Option<u64>,
) -> Baseline {
    baseline_with_target(hw, model, card, mode, budget_mib, None)
}

/// [`baseline_for`] with an optional configurable target context floor (`None` uses
/// [`TARGET_CTX`] = 128K, capped at the model's native context without YaRN). Pure and
/// deterministic.
pub fn baseline_with_target(
    hw: &HardwareFacts,
    model: &ModelFacts,
    card: Option<&CardContextHints>,
    mode: Mode,
    budget_mib: Option<u64>,
    target_ctx: Option<u64>,
) -> Baseline {
    if let Some(t) = target_ctx {
        if !(1..=MAX_CONTEXT).contains(&t) {
            return Baseline::cpu_safe(hw, model, "target context out of range");
        }
    }
    let mut out = place(hw, model, card, mode, target_ctx);
    let Some(budget) = budget_mib else {
        return out;
    };
    if !out.fits {
        return out;
    }
    let need = out.estimate.gpu_mib + out.estimate.ram_mib;
    let value = format!("{need:.0} of {budget} MiB");
    if need > budget as f64 {
        let why = format!(
            "the model needs {need:.0} MiB across GPU and RAM, over the inference budget of {budget} MiB"
        );
        out.fits = false;
        out.fallback = Some(why.clone());
        out.reasons.push(reason("budget", value, why));
    } else {
        out.reasons.push(reason(
            "budget",
            value,
            "GPU and RAM use together stay within the inference budget",
        ));
    }
    out
}

fn place(
    hw: &HardwareFacts,
    model: &ModelFacts,
    card: Option<&CardContextHints>,
    mode: Mode,
    requested_target: Option<u64>,
) -> Baseline {
    if let Err(why) = validate(hw, model, card) {
        return Baseline::cpu_safe(hw, model, &why);
    }
    let Some(meta) = meta_of(model) else {
        return Baseline::cpu_safe(hw, model, "model header refused by the KV sizing");
    };
    let mut reasons = Vec::new();
    let eng = &hw.engine;
    let flash_attn = eng.flash_attn;
    reasons.push(reason(
        "flash-attn",
        if flash_attn { "on" } else { "off" },
        if flash_attn {
            "the engine build has flash attention"
        } else {
            "the engine build has no flash attention"
        },
    ));

    // MTP head.
    let mtp_on = model.nextn_predict_layers > 0 && eng.mtp;
    let mtp = mtp_on.then_some(Mtp {
        draft_n_max: MTP_DRAFT_N_MAX,
    });
    reasons.push(match (model.nextn_predict_layers, eng.mtp) {
        (0, _) => reason("mtp", "off", "the model has no MTP (nextn) tensors"),
        (_, false) => reason("mtp", "off", "the engine build has no MTP drafting"),
        (n, true) => reason(
            "mtp",
            format!("draft-mtp n-max {MTP_DRAFT_N_MAX}"),
            format!("the model has {n} nextn layer(s); draft KV counted; depth tuned later"),
        ),
    });
    let sizer = Sizer { meta, mtp: mtp_on };

    // Context cap and the useful context.
    let card = card.cloned().unwrap_or_default();
    let (mut cap, mut cap_why) = match model.context_length {
        0 => (MIN_CTX, "the header gives no native context".to_string()),
        n => (n, format!("native context {n}")),
    };
    if let Some(c) = card.context_tokens.filter(|&c| c > 0 && c < cap) {
        cap = c;
        cap_why = format!("the card's stated context {c}");
    }
    if sizer.kv_mib(MIN_CTX, KvType::F16) <= 0.0 && cap > MIN_CTX {
        cap = MIN_CTX;
        cap_why = "the header lacks the KV shape, so the KV size is unknown".into();
    }
    let output_need = card
        .max_output_tokens
        .map_or(0, |o| o.saturating_add(PROMPT_ROOM));
    let target_floor = requested_target.unwrap_or(TARGET_CTX);
    let min_useful = USEFUL_CTX
        .min(target_floor)
        .max(output_need)
        .max(card.min_context_tokens.unwrap_or(0))
        .min(cap);
    let target = target_floor
        .max(output_need)
        .max(card.min_context_tokens.unwrap_or(0))
        .min(cap);
    let q8_ok = flash_attn;

    let weights = model.file_bytes as f64 / MIB;
    let ram_total = hw.ram_total_mib;
    let ram_usable = hw
        .ram_free_mib
        .min(ram_total)
        .saturating_sub(RAM_HEADROOM_MIN_MIB.max(ram_total / 100 * RAM_HEADROOM_PCT))
        as f64;

    // Usable GPUs.
    let gpu_backend = eng.backends.iter().any(|b| *b != Backend::Cpu);
    let mut gpus: Vec<Gpu> = Vec::new();
    for g in &hw.gpus {
        let usable = g
            .vram_free_mib
            .min(g.vram_total_mib)
            .saturating_sub(headroom(g.vram_total_mib));
        if !gpu_backend {
            continue;
        }
        if usable < MIN_GPU_USABLE_MIB {
            reasons.push(reason(
                "gpu",
                format!("GPU{} left out", g.index),
                format!("{usable} MiB usable after headroom, under {MIN_GPU_USABLE_MIB}"),
            ));
            continue;
        }
        let link = lane_gbps(g.pcie_gen)
            .filter(|_| g.pcie_width > 0)
            .map(|l| l * f64::from(g.pcie_width));
        gpus.push(Gpu {
            index: g.index,
            usable,
            link,
            gen: g.pcie_gen,
            width: g.pcie_width,
        });
    }
    if !gpu_backend && !hw.gpus.is_empty() {
        reasons.push(reason("gpu", "none", "the engine build has no GPU backend"));
    }
    gpus.sort_by(|a, b| {
        b.usable
            .cmp(&a.usable)
            .then(b.link.unwrap_or(0.0).total_cmp(&a.link.unwrap_or(0.0)))
            .then(a.index.cmp(&b.index))
    });
    if let Mode::SingleGpuSpill { gpu } = mode {
        let pick = match gpu {
            Some(i) => gpus.iter().find(|g| g.index == i),
            None => gpus.first(),
        }
        .cloned();
        match (pick, gpu) {
            (Some(pick), _) => {
                for other in hw.gpus.iter().filter(|g| g.index != pick.index) {
                    reasons.push(reason(
                        "gpu",
                        format!("GPU{} kept free", other.index),
                        "single-GPU mode leaves it for other models",
                    ));
                }
                gpus = vec![pick];
            }
            (None, Some(i)) => {
                return Baseline::cpu_safe(hw, model, &format!("GPU{i} is not usable"));
            }
            (None, None) => {}
        }
    }
    let best_link = gpus.iter().filter_map(|g| g.link).fold(0.0, f64::max);
    let slow = |g: &Gpu| g.link.is_some_and(|l| l < best_link / 2.0);
    let main_of = |set: &[Gpu]| -> u32 {
        set.iter()
            .max_by(|a, b| {
                a.link
                    .unwrap_or(0.0)
                    .total_cmp(&b.link.unwrap_or(0.0))
                    .then(a.usable.cmp(&b.usable))
                    .then(b.index.cmp(&a.index))
            })
            .map_or(0, |g| g.index)
    };
    let split_of = |set: &[Gpu]| -> Split {
        match set {
            [] => Split::None,
            [one] => Split::Single {
                main_gpu: one.index,
            },
            many => Split::Layer {
                main_gpu: main_of(many),
                tensor_split: hw
                    .gpus
                    .iter()
                    .map(|g| {
                        many.iter()
                            .find(|u| u.index == g.index)
                            .map_or(0, |u| u.usable)
                    })
                    .collect(),
            },
        }
    };
    let usable_of = |set: &[Gpu]| set.iter().map(|g| g.usable as f64).sum::<f64>();

    // Tiers: one GPU, the fast-link GPUs, every GPU. All-GPUs mode has the last tier only.
    let mut tiers: Vec<Vec<Gpu>> = Vec::new();
    let all_gpus = mode == Mode::AllGpus && gpus.len() >= 2;
    if all_gpus {
        tiers.push(gpus.clone());
    } else {
        if let Some(first) = gpus.first() {
            tiers.push(vec![first.clone()]);
        }
        let fast: Vec<Gpu> = gpus.iter().filter(|g| !slow(g)).cloned().collect();
        if fast.len() >= 2 {
            tiers.push(fast.clone());
        }
        if gpus.len() >= 2 && gpus.len() > fast.len() {
            tiers.push(gpus.clone());
        }
    }

    let mut chosen = None;
    for set in &tiers {
        let room = usable_of(set) - COMPUTE_GPU_MIB * set.len() as f64 - weights;
        if room <= 0.0 {
            continue;
        }
        if let Some((t, ctx)) = pick_kv(&sizer, cap, min_useful, target, q8_ok, room) {
            if ctx >= min_useful {
                chosen = Some((set.clone(), t, ctx));
                break;
            }
        }
    }

    let n_layers = model.block_count;
    let threads_logical = hw.cpu.threads.max(hw.cpu.cores);
    let simd = hw.cpu.avx2 || hw.cpu.avx512 || hw.cpu.neon;
    let push_threads = |reasons: &mut Vec<Reason>, t: u32, tb: u32, why: &str| {
        let isa = if simd {
            ""
        } else {
            "; no AVX2/NEON, so CPU work is slow"
        };
        reasons.push(reason(
            "threads",
            format!("{t} / {tb}"),
            format!("{why}{isa}"),
        ));
    };

    let (offload, split, fit_target, kv_on_gpu, kv_type, ctx, batch, ubatch, threads, tb, est) =
        if let Some((set, t, ctx)) = chosen {
            if ram_usable < COMPUTE_CPU_MIB {
                return Baseline::cpu_safe(
                    hw,
                    model,
                    &format!("{ram_usable:.0} MiB of usable RAM, under the {COMPUTE_CPU_MIB} MiB the host side needs"),
                );
            }
            let kv = sizer.kv_mib(ctx, t);
            let all = n_layers.saturating_add(1);
            let main = main_of(&set);
            let split = split_of(&set);
            let used: Vec<u32> = set.iter().map(|g| g.index).collect();
            let left_slow: Vec<String> = gpus
                .iter()
                .filter(|g| !used.contains(&g.index) && slow(g))
                .map(|g| format!("GPU{} {}", g.index, g.link_text()))
                .collect();
            let why = match set.len() {
                1 if gpus.len() > 1 => format!(
                    "the whole model fits on GPU{main}; no split (a split crosses PCIe every token)"
                ),
                1 => format!("the whole model fits on GPU{main}"),
                n => {
                    let slow_in: Vec<String> = set
                        .iter()
                        .filter(|g| slow(g))
                        .map(|g| format!("GPU{} {}", g.index, g.link_text()))
                        .collect();
                    if slow_in.is_empty() {
                        format!("the model needs {n} GPUs; layers split by usable memory, main GPU{main} has the fastest link")
                    } else {
                        format!(
                            "slow link penalised: {} under half the best link, used only because the faster GPUs cannot hold the model",
                            slow_in.join(", ")
                        )
                    }
                }
            };
            let why = if all_gpus {
                format!("all-GPUs mode: layers split over {} GPUs by usable memory, main GPU{main}; no RAM needed", set.len())
            } else {
                why
            };
            let why = if left_slow.is_empty() {
                why
            } else {
                format!(
                    "{why}; slow link penalised: {} left out of the split",
                    left_slow.join(", ")
                )
            };
            reasons.push(reason("offload", format!("all {all} layers on GPU"), why));
            reasons.push(reason(
                "kv",
                format!("{} on GPU", t.as_str()),
                kv_why(t, q8_ok),
            ));
            reasons.push(reason(
                "batch",
                "2048 / 512",
                "ubatch 512 measured best on the ladder's card (2048 was 7% slower at 14K)",
            ));
            let tt = hw.cpu.cores.min(4);
            let ttb = threads_logical.min(8);
            push_threads(
                &mut reasons,
                tt,
                ttb,
                "the model is whole on GPU; few CPU threads needed",
            );
            let gpu_usable = usable_of(&set);
            (
                Offload::Full { n_gpu_layers: all },
                split,
                None,
                true,
                t,
                ctx,
                2048,
                512,
                tt,
                ttb,
                Estimate {
                    weights_mib: weights,
                    kv_mib: kv,
                    gpu_usable_mib: gpu_usable,
                    gpu_mib: weights + kv + COMPUTE_GPU_MIB * set.len() as f64,
                    ram_usable_mib: ram_usable,
                    ram_mib: COMPUTE_CPU_MIB,
                },
            )
        } else if !gpus.is_empty() {
            // GPU + RAM.
            let spill_cap = target.min(SPILL_CTX_CAP);
            let spill_useful = min_useful.min(spill_cap);
            let gpu_total = usable_of(&gpus) - COMPUTE_GPU_MIB * gpus.len() as f64;
            let kv_room = (gpu_total / 2.0).max(gpu_total - weights);
            let on_gpu = if kv_room > 0.0 {
                pick_kv(&sizer, spill_cap, spill_useful, spill_cap, q8_ok, kv_room)
            } else {
                None
            };
            let moe = model.expert_count > 1;
            let per_layer_exp = weights * EXPERT_SHARE / f64::from(n_layers);
            // The weights with `room` MiB of the GPUs for them: the offload, the MiB in RAM, why.
            let spread = |room: f64| {
                let deficit = weights - room;
                let need_moe = (deficit / per_layer_exp).ceil();
                if deficit <= 0.0 {
                    (
                        Offload::Full {
                            n_gpu_layers: n_layers.saturating_add(1),
                        },
                        0.0,
                        "the weights fit on GPU but the useful context's KV does not".to_string(),
                    )
                } else if moe && need_moe <= f64::from(n_layers) {
                    let n = (need_moe as u32).max(1);
                    (
                        Offload::Experts {
                            n_gpu_layers: n_layers.saturating_add(1),
                            n_cpu_moe: n,
                        },
                        f64::from(n) * per_layer_exp,
                        format!(
                            "{} experts: the experts of {n} of {n_layers} layers go to RAM, attention and shared weights stay on GPU",
                            model.expert_count
                        ),
                    )
                } else {
                    let per_layer = weights / f64::from(n_layers.saturating_add(1));
                    let ngl = ((room / per_layer).floor() as u32).min(n_layers);
                    (
                        Offload::Partial { n_gpu_layers: ngl },
                        weights - f64::from(ngl) * per_layer,
                        format!("{ngl} of {n_layers} layers on GPU, the rest in RAM"),
                    )
                }
            };
            let (kv_on_gpu, t, ctx, weights_room) = match on_gpu {
                Some((t, ctx)) => (true, t, ctx, gpu_total - sizer.kv_mib(ctx, t)),
                None => {
                    // KV in RAM: the context RAM can hold beside the weights the GPUs do not take.
                    let (_, cpu_weights, _) = spread(gpu_total);
                    let room = ram_usable - COMPUTE_CPU_MIB - cpu_weights;
                    match pick_kv(
                        &sizer,
                        spill_cap,
                        spill_useful,
                        spill_cap,
                        q8_ok,
                        room.max(0.0),
                    ) {
                        Some((t, ctx)) if room > 0.0 => (false, t, ctx, gpu_total),
                        _ => (false, KvType::F16, spill_cap.min(MIN_CTX), gpu_total),
                    }
                }
            };
            let kv = sizer.kv_mib(ctx, t);
            let weights_room = weights_room.max(0.0);
            let (offload, cpu_weights, off_why) = spread(weights_room);
            let ram_need = cpu_weights + if kv_on_gpu { 0.0 } else { kv } + COMPUTE_CPU_MIB;
            if ram_need > ram_usable {
                return Baseline::cpu_safe(
                    hw,
                    model,
                    &format!(
                        "the model needs {:.0} MiB of RAM beside the GPUs, {ram_usable:.0} MiB usable",
                        ram_need
                    ),
                );
            }
            let slow_in: Vec<String> = gpus
                .iter()
                .filter(|g| slow(g))
                .map(|g| format!("GPU{} {}", g.index, g.link_text()))
                .collect();
            let off_why = if slow_in.is_empty() {
                format!("the model does not fit in GPU memory: {off_why}")
            } else {
                format!(
                    "the model does not fit in GPU memory: {off_why}; slow link {} still used (faster than RAM)",
                    slow_in.join(", ")
                )
            };
            let fit = (eng.fit && cpu_weights > 0.0).then_some(FIT_TARGET_MIB);
            let off_why = if fit.is_some() {
                format!("{off_why}; --fit on refines the placement")
            } else {
                off_why
            };
            let placed = match &offload {
                Offload::Cpu => "cpu".to_string(),
                Offload::Full { n_gpu_layers } => format!("all {n_gpu_layers} layers on GPU"),
                Offload::Experts {
                    n_gpu_layers,
                    n_cpu_moe,
                } => format!("all {n_gpu_layers} layers on GPU, the experts of {n_cpu_moe} in RAM"),
                Offload::Partial { n_gpu_layers } => {
                    format!("{n_gpu_layers} of {n_layers} layers on GPU")
                }
            };
            reasons.push(reason("offload", placed, off_why));
            reasons.push(reason(
                "kv",
                format!(
                    "{} {}",
                    t.as_str(),
                    if kv_on_gpu { "on GPU" } else { "in RAM" }
                ),
                if !kv_on_gpu {
                    "in RAM: the GPU memory it may take cannot hold the smallest context"
                        .to_string()
                } else if cpu_weights > 0.0 {
                    format!("{}; KV keeps at most half the GPU memory", kv_why(t, q8_ok))
                } else {
                    format!(
                        "{}; KV has the GPU memory the weights leave",
                        kv_why(t, q8_ok)
                    )
                },
            ));
            reasons.push(reason(
                "batch",
                "2048 / 512",
                "ubatch 512 measured best on the ladder's card (2048 was 7% slower at 14K)",
            ));
            let tt = hw.cpu.cores.min(8);
            let ttb = threads_logical.min(16);
            push_threads(
                &mut reasons,
                tt,
                ttb,
                "layers or experts run in RAM (the ladder's GPU+RAM setting)",
            );
            let gpu_used = (weights - cpu_weights) + if kv_on_gpu { kv } else { 0.0 };
            (
                offload,
                split_of(&gpus),
                fit,
                kv_on_gpu,
                t,
                ctx,
                2048,
                512,
                tt,
                ttb,
                Estimate {
                    weights_mib: weights,
                    kv_mib: kv,
                    gpu_usable_mib: usable_of(&gpus),
                    gpu_mib: gpu_used + COMPUTE_GPU_MIB * gpus.len() as f64,
                    ram_usable_mib: ram_usable,
                    ram_mib: ram_need,
                },
            )
        } else {
            // CPU only.
            let cpu_cap = target.min(SPILL_CTX_CAP);
            let cpu_useful = min_useful.min(cpu_cap);
            let room = ram_usable - COMPUTE_CPU_MIB - weights;
            let Some((t, ctx)) = (room > 0.0)
                .then(|| pick_kv(&sizer, cpu_cap, cpu_useful, cpu_cap, q8_ok, room))
                .flatten()
            else {
                return Baseline::cpu_safe(
                    hw,
                    model,
                    &format!(
                        "no usable GPU and the model ({weights:.0} MiB) does not fit in {ram_usable:.0} MiB of usable RAM"
                    ),
                );
            };
            let kv = sizer.kv_mib(ctx, t);
            reasons.push(reason("offload", "cpu", "no usable GPU: everything in RAM"));
            reasons.push(reason(
                "kv",
                format!("{} in RAM", t.as_str()),
                kv_why(t, q8_ok),
            ));
            reasons.push(reason(
                "batch",
                "512 / 512",
                "CPU prompt processing: small batches",
            ));
            let tt = hw.cpu.cores;
            push_threads(
                &mut reasons,
                tt,
                threads_logical,
                "CPU only: every core decodes",
            );
            (
                Offload::Cpu,
                Split::None,
                None,
                false,
                t,
                ctx,
                512,
                512,
                tt,
                threads_logical,
                Estimate {
                    weights_mib: weights,
                    kv_mib: kv,
                    gpu_usable_mib: 0.0,
                    gpu_mib: 0.0,
                    ram_usable_mib: ram_usable,
                    ram_mib: weights + kv + COMPUTE_CPU_MIB,
                },
            )
        };

    let ctx_why = if ctx >= cap {
        format!("capped by {cap_why}")
    } else {
        format!("largest step that fits with headroom (cap: {cap_why})")
    };
    let card_output_fits = output_need == 0 || ctx >= output_need;
    let mut ctx_why = ctx_why;
    if !card_output_fits {
        ctx_why = format!(
            "{ctx_why}; does not hold the card's max output plus {PROMPT_ROOM} prompt tokens ({output_need}): quality steps would be cut short"
        );
    }
    if let Some(min) = card.min_context_tokens.filter(|&m| ctx < m) {
        ctx_why = format!("{ctx_why}; under the card's minimum context {min}");
    }
    reasons.push(reason("ctx", ctx.to_string(), ctx_why));

    Baseline {
        fits: true,
        fallback: None,
        offload,
        split,
        fit_target_mib: fit_target,
        kv_on_gpu,
        kv_type,
        batch,
        ubatch,
        flash_attn,
        mtp,
        ctx,
        threads: threads.max(1),
        threads_batch: tb.max(1),
        card_output_fits,
        estimate: est,
        reasons,
    }
}

#[cfg(test)]
mod tests;
