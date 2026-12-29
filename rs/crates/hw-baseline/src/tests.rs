//! Table tests on synthetic hosts. The host and model numbers are the ladder's measured MODELHOST
//! figures (agents/newmodels2/ladder: XESTRATA-GATE.md, LADDER.md), numbers only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;
use proptest::prelude::*;

const GIB: u64 = 1024;

fn gpu(index: u32, total: u64, free: u64, gen: u8, width: u8) -> GpuFacts {
    GpuFacts {
        index,
        vram_total_mib: total,
        vram_free_mib: free,
        pcie_gen: gen,
        pcie_width: width,
    }
}

fn engine(backend: Backend) -> EngineFacts {
    EngineFacts {
        build: "test-build".into(),
        backends: vec![backend, Backend::Cpu],
        flash_attn: true,
        fit: false,
        mtp: true,
    }
}

fn cpu24() -> CpuFacts {
    CpuFacts {
        cores: 24,
        threads: 24,
        avx2: true,
        ..CpuFacts::default()
    }
}

fn host(gpus: Vec<GpuFacts>) -> HardwareFacts {
    HardwareFacts {
        gpus,
        ram_total_mib: 62 * GIB,
        ram_free_mib: 37 * GIB,
        cpu: cpu24(),
        engine: engine(Backend::Vulkan),
    }
}

/// MODELHOST as job 0422ae saw it: GPU0 10.0 GiB free of 15.9 (production loaded), Gen4 x16;
/// GPU1 15.1 GiB free, Gen4 x4 (6.9 GB/s measured against GPU0's 26.4).
fn modelhost() -> HardwareFacts {
    host(vec![
        gpu(0, 16282, 10240, 4, 16),
        gpu(1, 16282, 15462, 4, 4),
    ])
}

fn one_big_gpu() -> HardwareFacts {
    let mut h = host(vec![gpu(0, 24 * GIB, 24000, 4, 16)]);
    h.engine = engine(Backend::Cuda);
    h
}

fn hybrid(file_bytes: u64, layers: u32, emb: u64, heads: u32, kv: u32) -> ModelFacts {
    ModelFacts {
        arch: "test-hybrid".into(),
        quant: "Q8_0".into(),
        file_bytes,
        context_length: 262144,
        embedding_length: emb,
        block_count: layers,
        head_count: heads,
        head_count_kv: kv,
        key_length: 256,
        value_length: 256,
        full_attention_interval: 4,
        nextn_predict_layers: 1,
        ..ModelFacts::default()
    }
}

/// Ladder row 7: 9B hybrid-attention model, 8-bit, 12.97 GB, one MTP layer.
fn dense_9b() -> ModelFacts {
    hybrid(12_970_000_000, 32, 4096, 16, 4)
}

/// Ladder row 15: 27B dense hybrid-attention model, 4-bit, 17.66 GB.
fn dense_27b_q4() -> ModelFacts {
    hybrid(17_660_000_000, 64, 5120, 24, 4)
}

/// Ladder row 15: the same 27B model, 6-bit, 25.30 GB.
fn dense_27b_q6() -> ModelFacts {
    hybrid(25_300_000_000, 64, 5120, 24, 4)
}

/// Ladder row 17: 35B mixture-of-experts model (3B active), 4-bit, 22.36 GB, 256 experts.
fn moe_35b() -> ModelFacts {
    ModelFacts {
        arch: "test-hybrid-moe".into(),
        expert_count: 256,
        expert_used_count: 8,
        ..hybrid(22_360_000_000, 40, 2048, 16, 2)
    }
}

/// A small plain-attention model without MTP tensors (ladder row 1 size: 1.7B, 8-bit, 1.85 GB).
fn small_no_mtp(native: u64) -> ModelFacts {
    ModelFacts {
        arch: "test-plain".into(),
        quant: "Q8_0".into(),
        file_bytes: 1_850_000_000,
        context_length: native,
        embedding_length: 2048,
        block_count: 16,
        head_count: 32,
        head_count_kv: 8,
        ..ModelFacts::default()
    }
}

fn has_pair(args: &[String], k: &str, v: &str) -> bool {
    args.windows(2).any(|w| w[0] == k && w[1] == v)
}

fn why(b: &Baseline, knob: &str) -> String {
    b.reason(knob).map(|r| r.why.clone()).unwrap_or_default()
}

#[test]
fn single_big_gpu_takes_the_whole_model() {
    let b = baseline(&one_big_gpu(), &dense_9b(), None);
    assert!(b.fits, "{b:?}");
    assert_eq!(b.offload, Offload::Full { n_gpu_layers: 33 });
    assert_eq!(b.split, Split::Single { main_gpu: 0 });
    assert!(b.kv_on_gpu && b.flash_attn);
    assert!(b.ctx >= USEFUL_CTX && b.ctx <= 262144);
    assert_eq!(b.mtp, Some(Mtp { draft_n_max: 3 }));
    assert_eq!((b.batch, b.ubatch), (2048, 512));
    assert_eq!((b.threads, b.threads_batch), (4, 8));
    assert!(b.estimate.gpu_mib <= b.estimate.gpu_usable_mib);
    let a = b.args();
    assert!(has_pair(&a, "-ngl", "33"));
    assert!(has_pair(&a, "--split-mode", "none"));
    assert!(has_pair(&a, "--spec-type", "draft-mtp"));
    assert!(has_pair(&a, "-fa", "on"));
    for knob in [
        "offload",
        "kv",
        "batch",
        "flash-attn",
        "mtp",
        "ctx",
        "threads",
    ] {
        assert!(!why(&b, knob).is_empty(), "no reason for {knob}");
    }
}

#[test]
fn two_gpus_split_a_model_one_cannot_hold() {
    let mut h = host(vec![
        gpu(0, 16282, 16000, 4, 16),
        gpu(1, 16282, 16000, 4, 16),
    ]);
    h.engine = engine(Backend::Cuda);
    let b = baseline(&h, &dense_27b_q6(), None);
    assert!(b.fits, "{b:?}");
    assert_eq!(b.offload, Offload::Full { n_gpu_layers: 65 });
    let Split::Layer {
        main_gpu,
        tensor_split,
    } = &b.split
    else {
        panic!("{:?}", b.split)
    };
    assert_eq!(*main_gpu, 0);
    assert!(tensor_split.iter().all(|&t| t > 0));
    assert!(b.ctx >= USEFUL_CTX);
    assert!(has_pair(&b.args(), "--split-mode", "layer"));
}

#[test]
fn cpu_only_host_runs_in_ram() {
    let b = baseline(&host(vec![]), &dense_9b(), None);
    assert!(b.fits, "{b:?}");
    assert_eq!(b.offload, Offload::Cpu);
    assert_eq!(b.split, Split::None);
    assert!(!b.kv_on_gpu);
    assert_eq!(b.ctx, TARGET_CTX);
    assert_eq!((b.threads, b.threads_batch), (24, 24));
    assert_eq!((b.batch, b.ubatch), (512, 512));
    let a = b.args();
    assert!(has_pair(&a, "-ngl", "0"));
    assert!(!a.iter().any(|x| x == "--no-kv-offload"));
}

#[test]
fn gpus_without_a_gpu_backend_are_cpu_only() {
    let mut h = one_big_gpu();
    h.engine.backends = vec![Backend::Cpu];
    let b = baseline(&h, &dense_9b(), None);
    assert_eq!(b.offload, Offload::Cpu);
    assert!(b.reasons.iter().any(|r| r.why.contains("no GPU backend")));
}

#[test]
fn small_vram_moe_moves_experts_to_ram() {
    let mut h = host(vec![gpu(0, 8 * GIB, 7800, 4, 16)]);
    h.ram_free_mib = 48 * GIB;
    let b = baseline(&h, &moe_35b(), None);
    assert!(b.fits, "{b:?}");
    let Offload::Experts {
        n_gpu_layers,
        n_cpu_moe,
    } = b.offload
    else {
        panic!("{:?}", b.offload)
    };
    assert_eq!(n_gpu_layers, 41);
    assert!((1..=40).contains(&n_cpu_moe));
    assert!(b.kv_on_gpu);
    assert_eq!((b.threads, b.threads_batch), (8, 16));
    assert!(why(&b, "offload").contains("256 experts"));
    assert!(
        b.estimate.gpu_mib <= b.estimate.gpu_usable_mib + 1.0,
        "{:?}",
        b.estimate
    );
    assert!(b.estimate.ram_mib <= b.estimate.ram_usable_mib);
    let a = b.args();
    assert!(has_pair(&a, "--n-cpu-moe", &n_cpu_moe.to_string()));
    assert!(!a.iter().any(|x| x == "--fit"));

    // An engine with --fit is handed the placement to refine.
    h.engine.fit = true;
    let f = baseline(&h, &moe_35b(), None);
    assert_eq!(f.fit_target_mib, Some(1024));
    let a = f.args();
    assert!(has_pair(&a, "--fit", "on") && has_pair(&a, "-ngl", "auto"));
    assert!(!a.iter().any(|x| x == "--n-cpu-moe"));
}

#[test]
fn small_vram_dense_offloads_layers() {
    let mut h = host(vec![gpu(0, 8 * GIB, 7800, 4, 16)]);
    h.ram_free_mib = 48 * GIB;
    let b = baseline(&h, &dense_27b_q4(), None);
    assert!(b.fits, "{b:?}");
    let Offload::Partial { n_gpu_layers } = b.offload else {
        panic!("{:?}", b.offload)
    };
    assert!(n_gpu_layers > 0 && n_gpu_layers < 64);
}

/// Plain attention with 48 layers of 40 KV heads of 128: 48 * 40 * 256 * 2 bytes a token in f16, so
/// 3840 MiB for 4096 tokens. No draft layers.
fn large_kv(file_mib: u64) -> ModelFacts {
    ModelFacts {
        arch: "test-plain".into(),
        file_bytes: file_mib << 20,
        context_length: 131_072,
        embedding_length: 5120,
        block_count: 48,
        head_count: 40,
        head_count_kv: 40,
        key_length: 128,
        value_length: 128,
        ..ModelFacts::default()
    }
}

/// noevia#3074: 24000 free less 1470 of headroom and 768 to compute leave 21762 MiB. Half of it holds the KV of 8192
/// tokens (7680 MiB); beside 2000 MiB of weights there is room for that of 16384 (15360 MiB), not of 32768.
#[test]
fn a_kv_cache_gets_all_that_whole_weights_leave() {
    let mut h = one_big_gpu();
    h.engine.flash_attn = false;
    let b = baseline(&h, &large_kv(2000), None);
    assert!(b.fits && b.kv_on_gpu, "{b:?}");
    assert_eq!(b.offload, Offload::Full { n_gpu_layers: 49 });
    assert_eq!(b.ctx, 16_384);
    assert!(b.estimate.gpu_mib <= b.estimate.gpu_usable_mib, "{b:?}");
    assert_eq!(b.reason("offload").unwrap().value, "all 49 layers on GPU");

    // Weights of more than half leave less than half, so the KV keeps its half and layers move.
    let b = baseline(&h, &large_kv(16_000), None);
    assert!(matches!(b.offload, Offload::Partial { .. }), "{b:?}");
    assert!(b.fits && b.estimate.kv_mib <= 21_762.0 / 2.0, "{b:?}");
}

/// The same issue: 7800 free less 1024 and 768 leave 6008 MiB, whose half does not hold 3840 MiB of KV. Of 20000 MiB in
/// 49 parts the GPU takes 14, so 14286 stay in RAM and 16750 of 31548 MiB are left there, enough for 16384 tokens.
#[test]
fn a_kv_cache_in_ram_counts_only_the_weights_in_ram() {
    let mut h = host(vec![gpu(0, 8 * GIB, 7800, 4, 16)]);
    h.engine.flash_attn = false;
    let b = baseline(&h, &large_kv(20_000), None);
    assert!(b.fits && !b.kv_on_gpu, "{b:?}");
    assert_eq!(b.offload, Offload::Partial { n_gpu_layers: 14 });
    assert_eq!(b.ctx, 16_384);
    assert!(b.estimate.ram_mib <= b.estimate.ram_usable_mib, "{b:?}");
}

#[test]
fn pcie_x4_link_is_penalised_in_a_split() {
    // MODELHOST: the 27B Q4 holds on neither card alone, so both are used; main GPU is the x16 one.
    let b = baseline(&modelhost(), &dense_27b_q4(), None);
    assert!(b.fits, "{b:?}");
    let Split::Layer { main_gpu, .. } = &b.split else {
        panic!("{:?}", b.split)
    };
    assert_eq!(*main_gpu, 0);
    assert!(why(&b, "offload").contains("slow link penalised"));
    assert!(why(&b, "offload").contains("GPU1 Gen4 x4"));

    // Two fast cards and a larger x4 card: the x4 card stays out while the fast ones suffice.
    let h = host(vec![
        gpu(0, 16282, 16000, 4, 16),
        gpu(1, 16282, 16000, 4, 16),
        gpu(2, 24 * GIB, 24000, 4, 4),
    ]);
    let b = baseline(&h, &dense_27b_q6(), None);
    assert!(b.fits, "{b:?}");
    let Split::Layer { tensor_split, .. } = &b.split else {
        panic!("{:?}", b.split)
    };
    assert_eq!(tensor_split[2], 0);
    assert!(tensor_split[0] > 0 && tensor_split[1] > 0);
    assert!(why(&b, "offload").contains("GPU2 Gen4 x4"));

    // Same three cards, all on x16: the big card alone holds the model.
    let h = host(vec![
        gpu(0, 16282, 16000, 4, 16),
        gpu(1, 16282, 16000, 4, 16),
        gpu(2, 32 * GIB, 32000, 4, 16),
    ]);
    let b = baseline(&h, &dense_27b_q6(), None);
    assert_eq!(b.split, Split::Single { main_gpu: 2 });
}

#[test]
fn model_without_mtp_gets_no_draft() {
    let b = baseline(&one_big_gpu(), &small_no_mtp(131072), None);
    assert_eq!(b.mtp, None);
    assert!(why(&b, "mtp").contains("no MTP"));
    assert!(!b.args().iter().any(|x| x.starts_with("--spec")));

    let mut h = one_big_gpu();
    h.engine.mtp = false;
    let b = baseline(&h, &dense_9b(), None);
    assert_eq!(b.mtp, None);
    assert!(why(&b, "mtp").contains("no MTP drafting"));
}

#[test]
fn native_context_below_the_hardware_fit_caps_it() {
    let b = baseline(&one_big_gpu(), &small_no_mtp(8192), None);
    assert!(b.fits);
    assert_eq!(b.ctx, 8192);
    assert!(why(&b, "ctx").contains("capped by native context 8192"));
}

#[test]
fn card_context_hints_shape_the_context() {
    // Lesson 2: the quality steps need the card's max output; the context must hold it.
    let card = CardContextHints {
        max_output_tokens: Some(81920),
        ..CardContextHints::default()
    };
    let b = baseline(&one_big_gpu(), &dense_9b(), Some(&card));
    assert!(b.ctx >= 81920 + PROMPT_ROOM, "{}", b.ctx);
    assert!(b.card_output_fits);

    let card = CardContextHints {
        context_tokens: Some(131072),
        ..CardContextHints::default()
    };
    let b = baseline(&one_big_gpu(), &dense_9b(), Some(&card));
    assert!(b.ctx <= 131072);

    // Output longer than any context: flagged, not hidden.
    let card = CardContextHints {
        max_output_tokens: Some(1_000_000),
        min_context_tokens: Some(2_000_000),
        ..CardContextHints::default()
    };
    let b = baseline(&one_big_gpu(), &dense_9b(), Some(&card));
    assert!(!b.card_output_fits);
    assert!(why(&b, "ctx").contains("cut short"));
    assert!(why(&b, "ctx").contains("under the card's minimum context"));
}

#[test]
fn ms02_small_model_fits_one_card() {
    let b = baseline(&modelhost(), &dense_9b(), None);
    assert!(b.fits, "{b:?}");
    assert!(matches!(b.split, Split::Single { .. }));
    assert!(why(&b, "offload").contains("no split"));
}

#[test]
fn full_gpu_with_no_free_memory_is_left_out() {
    let b = baseline(&host(vec![gpu(0, 16282, 0, 4, 16)]), &dense_9b(), None);
    assert_eq!(b.offload, Offload::Cpu);
    assert!(b.reasons.iter().any(|r| r.value == "GPU0 left out"));
}

#[test]
fn fails_closed_on_bad_input() {
    let ok_h = one_big_gpu();
    let ok_m = dense_9b();
    let mut cases: Vec<(HardwareFacts, ModelFacts)> = Vec::new();
    let mut h = ok_h.clone();
    h.cpu.cores = 0;
    cases.push((h, ok_m.clone()));
    let mut h = ok_h.clone();
    h.gpus[0].vram_total_mib = u64::MAX;
    cases.push((h, ok_m.clone()));
    let mut h = ok_h.clone();
    h.gpus[0].index = 3;
    cases.push((h, ok_m.clone()));
    let mut h = ok_h.clone();
    h.ram_total_mib = 0;
    cases.push((h, ok_m.clone()));
    let mut h = ok_h.clone();
    h.gpus = vec![gpu(0, 1, 1, 4, 16); MAX_GPUS + 1];
    cases.push((h, ok_m.clone()));
    let mut m = ok_m.clone();
    m.block_count = 0;
    cases.push((ok_h.clone(), m));
    let mut m = ok_m.clone();
    m.file_bytes = 0;
    cases.push((ok_h.clone(), m));
    let mut m = ok_m.clone();
    m.context_length = u64::MAX;
    cases.push((ok_h.clone(), m));
    let mut m = ok_m.clone();
    m.arch = "x".repeat(MAX_LABEL_BYTES + 1);
    cases.push((ok_h.clone(), m));
    let mut m = ok_m.clone();
    m.head_count_kv = u32::MAX;
    cases.push((ok_h.clone(), m));
    for (h, m) in cases {
        let b = baseline(&h, &m, None);
        assert!(!b.fits && b.fallback.is_some(), "{b:?}");
        assert_eq!(b.offload, Offload::Cpu);
        assert_eq!(b.ctx, MIN_CTX);
        assert!(!b.flash_attn && b.mtp.is_none());
        assert!(has_pair(&b.args(), "-ngl", "0"));
    }
    let card = CardContextHints {
        context_tokens: Some(u64::MAX),
        ..CardContextHints::default()
    };
    assert!(!baseline(&ok_h, &ok_m, Some(&card)).fits);
}

#[test]
fn model_larger_than_the_machine_fails_closed() {
    // 75.8 GB (the two-shard IQ3 build) on one 16 GiB card and 16 GiB of RAM.
    let mut h = host(vec![gpu(0, 16282, 16000, 4, 16)]);
    h.ram_total_mib = 16 * GIB;
    h.ram_free_mib = 14 * GIB;
    let mut m = moe_35b();
    m.file_bytes = 75_800_000_000;
    let b = baseline(&h, &m, None);
    assert!(!b.fits);
    assert!(b.fallback.unwrap().contains("RAM"));
    // CPU only, too small.
    let mut h = host(vec![]);
    h.ram_total_mib = 8 * GIB;
    h.ram_free_mib = 6 * GIB;
    assert!(!baseline(&h, &dense_9b(), None).fits);
}

#[test]
fn header_without_kv_shape_keeps_the_smallest_context() {
    let mut m = small_no_mtp(131072);
    m.head_count = 0;
    m.embedding_length = 0;
    let b = baseline(&one_big_gpu(), &m, None);
    assert!(b.fits);
    assert_eq!(b.ctx, MIN_CTX);
    assert!(why(&b, "ctx").contains("KV size is unknown"));
}

#[test]
fn no_flash_attention_keeps_f16_kv() {
    let mut h = host(vec![gpu(0, 8 * GIB, 7800, 4, 16)]);
    h.engine.flash_attn = false;
    let b = baseline(&h, &dense_9b(), None);
    assert_eq!(b.kv_type, KvType::F16);
    assert!(has_pair(&b.args(), "-fa", "off"));
}

#[test]
fn same_input_same_output() {
    let card = CardContextHints {
        max_output_tokens: Some(32768),
        ..CardContextHints::default()
    };
    for (h, m) in [
        (modelhost(), moe_35b()),
        (one_big_gpu(), dense_9b()),
        (host(vec![]), dense_9b()),
    ] {
        assert_eq!(baseline(&h, &m, Some(&card)), baseline(&h, &m, Some(&card)));
    }
}

const SAMPLING_FLAGS: [&str; 8] = [
    "--temp",
    "--top-k",
    "--top-p",
    "--min-p",
    "--repeat-penalty",
    "--presence-penalty",
    "--samplers",
    "--seed",
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Any values, including zero and absurd ones: no panic, a sane answer, no sampling flags
    /// (those belong in the engine's native request fields, never in the baseline).
    #[test]
    fn never_panics(
        gpus in prop::collection::vec((any::<u64>(), any::<u64>(), 0u8..9, 0u8..40), 0..4),
        ram in (any::<u64>(), any::<u64>()),
        cores in prop_oneof![Just(0u32), 1u32..256, Just(u32::MAX)],
        file in prop_oneof![Just(0u64), 1u64..(200u64 << 30), Just(u64::MAX)],
        layers in prop_oneof![Just(0u32), 1u32..200, Just(u32::MAX)],
        ctx in prop_oneof![Just(0u64), 1u64..2_000_000, Just(u64::MAX)],
        heads in (0u32..128, 0u32..64, 0u64..1024),
        experts in (0u32..512, 0u32..16, 0u32..4),
        fai in 0u32..8,
        out in prop::option::of(any::<u64>()),
        flags in (any::<bool>(), any::<bool>(), any::<bool>()),
    ) {
        let hw = HardwareFacts {
            gpus: gpus
                .iter()
                .enumerate()
                .map(|(i, &(t, f, g, w))| gpu(i as u32, t % (MAX_VRAM_MIB * 2), f % (MAX_VRAM_MIB * 2), g, w))
                .collect(),
            ram_total_mib: ram.0 % (1 << 30),
            ram_free_mib: ram.1 % (1 << 30),
            cpu: CpuFacts { cores, threads: cores, ..CpuFacts::default() },
            engine: EngineFacts {
                build: String::new(),
                backends: vec![Backend::Vulkan],
                flash_attn: flags.0,
                fit: flags.1,
                mtp: flags.2,
            },
        };
        let m = ModelFacts {
            file_bytes: file,
            block_count: layers,
            context_length: ctx,
            head_count: heads.0,
            head_count_kv: heads.1,
            embedding_length: heads.2 * 64,
            expert_count: experts.0,
            expert_used_count: experts.1,
            nextn_predict_layers: experts.2,
            full_attention_interval: fai,
            ..ModelFacts::default()
        };
        let card = CardContextHints { max_output_tokens: out, ..CardContextHints::default() };
        let b = baseline(&hw, &m, Some(&card));
        prop_assert!(b.ctx >= 1 && b.ctx <= MAX_CONTEXT);
        prop_assert!(b.threads >= 1 && b.threads_batch >= 1);
        prop_assert_eq!(b.fits, b.fallback.is_none());
        if b.fits {
            prop_assert!(b.estimate.ram_mib <= b.estimate.ram_usable_mib + 1.0);
        }
        let a = b.args();
        prop_assert!(!a.is_empty());
        prop_assert!(!a.iter().any(|x| SAMPLING_FLAGS.contains(&x.as_str())));
    }
}

// ── Placement modes (the owner's two choices) ────────────────────────────────────────────────

/// Two 16 GB cards and 96 GB of RAM.
fn two_by_sixteen() -> HardwareFacts {
    let gpu = |index| GpuFacts {
        index,
        vram_total_mib: 16 * 1024,
        vram_free_mib: 16 * 1024,
        pcie_gen: 0,
        pcie_width: 0,
    };
    HardwareFacts {
        gpus: vec![gpu(0), gpu(1)],
        ram_total_mib: 96 * 1024,
        ram_free_mib: 96 * 1024,
        cpu: CpuFacts {
            cores: 16,
            threads: 32,
            avx2: true,
            ..CpuFacts::default()
        },
        engine: EngineFacts {
            build: "synthetic".into(),
            backends: vec![Backend::Vulkan],
            flash_attn: true,
            fit: true,
            mtp: true,
        },
    }
}

fn synthetic_moe(gb: u64, layers: u32) -> ModelFacts {
    ModelFacts {
        arch: "synthetic".into(),
        file_bytes: gb * 1_000_000_000,
        context_length: 131_072,
        embedding_length: 4096,
        block_count: layers,
        head_count: 32,
        head_count_kv: 8,
        expert_count: 64,
        expert_used_count: 8,
        ..ModelFacts::default()
    }
}

const ONE: Mode = Mode::SingleGpuSpill { gpu: None };

#[test]
fn a_nine_gigabyte_model_fits_one_card_in_single_mode_and_splits_in_all_mode() {
    let (hw, model) = (two_by_sixteen(), synthetic_moe(9, 40));
    let a = baseline_for(&hw, &model, None, ONE, None);
    assert!(a.fits);
    assert_eq!(a.split, Split::Single { main_gpu: 0 });
    assert_eq!(a.offload, Offload::Full { n_gpu_layers: 41 });
    assert_eq!(
        a.reason("gpu").map(|r| r.value.as_str()),
        Some("GPU1 kept free")
    );
    let preset = a.preset();
    assert!(preset.contains(&("split-mode", "none".into())));
    assert!(preset.contains(&("main-gpu", "0".into())));
    assert!(!preset.iter().any(|(k, _)| *k == "tensor-split"));

    let b = baseline_for(&hw, &model, None, Mode::AllGpus, None);
    assert!(b.fits);
    assert!(
        matches!(&b.split, Split::Layer { tensor_split, .. } if tensor_split.len() == 2 && tensor_split.iter().all(|n| *n > 0))
    );
    assert_eq!(b.offload, Offload::Full { n_gpu_layers: 41 });
    assert!(b.preset().contains(&("split-mode", "layer".into())));
}

#[test]
fn a_twenty_eight_gigabyte_model_spills_from_one_card_and_uses_both_cards_first() {
    let (hw, model) = (two_by_sixteen(), synthetic_moe(28, 40));
    let a = baseline_for(&hw, &model, None, ONE, None);
    assert!(a.fits);
    assert_eq!(a.split, Split::Single { main_gpu: 0 });
    assert!(matches!(a.offload, Offload::Experts { n_cpu_moe, .. } if n_cpu_moe > 0));
    assert!(a.estimate.ram_mib > 10_000.0);
    assert!(a.preset().iter().any(|(k, _)| *k == "n-cpu-moe"));
    assert!(a.preset().contains(&("fit", "on".into())));

    // 28 GB plus the KV does not leave the useful context inside 2 x 16 GB: RAM takes the rest,
    // far less of it than with one card.
    let b = baseline_for(&hw, &model, None, Mode::AllGpus, None);
    assert!(b.fits);
    assert!(matches!(b.split, Split::Layer { .. }));
    assert!(b.estimate.ram_mib < a.estimate.ram_mib);
}

#[test]
fn a_seventy_one_gigabyte_model_needs_ram_in_both_modes() {
    let (hw, model) = (two_by_sixteen(), synthetic_moe(71, 48));
    let a = baseline_for(&hw, &model, None, ONE, None);
    let b = baseline_for(&hw, &model, None, Mode::AllGpus, None);
    for plan in [&a, &b] {
        assert!(plan.fits, "{:?}", plan.fallback);
        assert!(matches!(
            plan.offload,
            Offload::Experts { .. } | Offload::Partial { .. }
        ));
    }
    assert!(matches!(a.split, Split::Single { .. }));
    assert!(matches!(b.split, Split::Layer { .. }));
    assert!(b.estimate.ram_mib < a.estimate.ram_mib);
}

#[test]
fn the_inference_budget_refuses_what_ram_would_hold() {
    let (hw, model) = (two_by_sixteen(), synthetic_moe(71, 48));
    for mode in [ONE, Mode::AllGpus] {
        let plan = baseline_for(&hw, &model, None, mode, Some(48 * 1024));
        assert!(!plan.fits);
        assert!(plan
            .fallback
            .as_deref()
            .is_some_and(|w| w.contains("inference budget")));
        assert!(plan.reason("budget").is_some());
    }
    let small = baseline_for(&hw, &synthetic_moe(9, 40), None, ONE, Some(48 * 1024));
    assert!(small.fits);
    assert!(small.reason("budget").is_some());
}

#[test]
fn a_chosen_card_is_used_and_a_missing_one_fails_closed() {
    let (mut hw, model) = (two_by_sixteen(), synthetic_moe(9, 40));
    let second = baseline_for(
        &hw,
        &model,
        None,
        Mode::SingleGpuSpill { gpu: Some(1) },
        None,
    );
    assert_eq!(second.split, Split::Single { main_gpu: 1 });
    // The card with the most free memory is picked when none is named.
    if let Some(g) = hw.gpus.first_mut() {
        g.vram_free_mib = 8 * 1024;
    }
    let freest = baseline_for(&hw, &model, None, ONE, None);
    assert_eq!(freest.split, Split::Single { main_gpu: 1 });
    let missing = baseline_for(
        &hw,
        &model,
        None,
        Mode::SingleGpuSpill { gpu: Some(7) },
        None,
    );
    assert!(!missing.fits);
    assert_eq!(missing.fallback.as_deref(), Some("GPU7 is not usable"));
}

#[test]
fn auto_mode_is_the_old_baseline() {
    let (hw, model) = (two_by_sixteen(), synthetic_moe(9, 40));
    assert_eq!(
        baseline(&hw, &model, None),
        baseline_for(&hw, &model, None, Mode::Auto, None)
    );
}

#[test]
fn native_128k_target_selected_for_arbitrary_unknown_family_model() {
    // Unknown architecture with 131072 native context on a 24 GiB GPU: selects 128K natively.
    let unknown = ModelFacts {
        arch: "nemotron-custom".into(),
        quant: "Q4_K_M".into(),
        file_bytes: 12_000_000_000,
        context_length: 131_072,
        embedding_length: 4096,
        block_count: 32,
        head_count: 32,
        head_count_kv: 8,
        key_length: 128,
        value_length: 128,
        full_attention_interval: 4,
        ..ModelFacts::default()
    };
    let b = baseline(&one_big_gpu(), &unknown, None);
    assert!(b.fits, "{b:?}");
    assert_eq!(b.ctx, TARGET_CTX);
    assert_eq!(b.split, Split::Single { main_gpu: 0 });

    // GPU+RAM spill with 262K native context targets 128K (not 32K) when VRAM KV budget allows.
    let mut spill_host = host(vec![gpu(0, 8 * GIB, 7800, 4, 16)]);
    spill_host.ram_free_mib = 48 * GIB;
    let b_spill = baseline(&spill_host, &moe_35b(), None);
    assert!(b_spill.fits, "{b_spill:?}");
    assert_eq!(b_spill.ctx, TARGET_CTX);

    // When f16 fits 98304 (< 128K) and q8_0 reaches 131072, q8_0 is picked to hit 128K.
    // 32 layers plain attention with 4 KV heads of dim 128: 32*2*4*128 = 32768 elems/tok.
    // f16 @ 98304 = 6144 MiB, f16 @ 131072 = 8192 MiB, q8_0 @ 131072 = 4352 MiB.
    // With ~6600 MiB KV room: f16 stops at 98304 while q8_0 hits 131072.
    let tight_128k_host = host(vec![gpu(0, 20 * GIB, 20 * GIB, 4, 16)]);
    let tight_128k_model = ModelFacts {
        arch: "unknown-arch-128k".into(),
        quant: "Q4_K_M".into(),
        file_bytes: 12_200_000_000,
        context_length: 131_072,
        embedding_length: 4096,
        block_count: 32,
        head_count: 32,
        head_count_kv: 4,
        key_length: 128,
        value_length: 128,
        ..ModelFacts::default()
    };
    let b_q8 = baseline(&tight_128k_host, &tight_128k_model, None);
    assert!(b_q8.fits, "{b_q8:?}");
    assert_eq!(b_q8.kv_type, KvType::Q8_0);
    assert_eq!(b_q8.ctx, TARGET_CTX);
}

#[test]
fn native_context_below_128k_never_uses_yarn_and_steps_down_gracefully() {
    // Native 65536: never exceeds native context (no YaRN).
    let b = baseline(&one_big_gpu(), &small_no_mtp(65_536), None);
    assert!(b.fits, "{b:?}");
    assert_eq!(b.ctx, 65_536);

    // Tight VRAM where 128K does not fit in half-GPU KV room steps down gracefully without failing.
    let mut small_vram = host(vec![gpu(0, 8 * GIB, 7800, 4, 16)]);
    small_vram.ram_free_mib = 48 * GIB;
    let b_step = baseline(&small_vram, &dense_27b_q4(), None);
    assert!(b_step.fits, "{b_step:?}");
    assert!(
        b_step.ctx >= USEFUL_CTX && b_step.ctx < TARGET_CTX,
        "{b_step:?}"
    );
}

#[test]
fn baseline_with_target_configures_target_and_fails_closed_out_of_bounds() {
    let b = baseline_with_target(
        &host(vec![]),
        &dense_9b(),
        None,
        Mode::Auto,
        None,
        Some(65_536),
    );
    assert!(b.fits, "{b:?}");
    assert_eq!(b.ctx, 65_536);

    let zero = baseline_with_target(&one_big_gpu(), &dense_9b(), None, Mode::Auto, None, Some(0));
    assert!(!zero.fits);
    assert_eq!(
        zero.fallback.as_deref(),
        Some("target context out of range")
    );

    let huge = baseline_with_target(
        &one_big_gpu(),
        &dense_9b(),
        None,
        Mode::Auto,
        None,
        Some(MAX_CONTEXT + 1),
    );
    assert!(!huge.fits);
    assert_eq!(
        huge.fallback.as_deref(),
        Some("target context out of range")
    );
}

#[test]
fn pick_kv_upgrades_to_q8_for_min_useful_preserving_single_gpu_placement() {
    // 32 layers plain attention, 8 KV heads x dim 128 = 65536 elems/tok:
    //   f16 @ 24576 = 3072 MiB, f16 @ 32768 = 4096 MiB
    //   q8_0 @ 32768 = 2176 MiB, q8_0 @ 40960 = 2720 MiB, q8_0 @ 49152 = 3264 MiB
    // GPU0 (16384 MiB, Gen4 x16): usable = 15360 MiB, minus 768 compute = 14592 MiB.
    // Weights = 11442 MiB -> remaining KV room = 3150 MiB:
    //   f16 max is 24576 (< 32768), q8_0 max is 40960 (>= 32768, < 2*24576 = 49152, < 131072).
    // pick_kv MUST upgrade to q8_0 so GPU0 alone meets min_useful (32768) instead of rejecting
    // single-GPU placement and spilling onto the slow Gen4 x4 GPU1.
    let h = host(vec![
        gpu(0, 16 * GIB, 16 * GIB, 4, 16),
        gpu(1, 16 * GIB, 16 * GIB, 4, 4),
    ]);
    let m = ModelFacts {
        arch: "unknown-128k-tight-kv".into(),
        quant: "Q6_K".into(),
        file_bytes: 11_442 * 1024 * 1024,
        context_length: 131_072,
        embedding_length: 4096,
        block_count: 32,
        head_count: 32,
        head_count_kv: 8,
        key_length: 128,
        value_length: 128,
        ..ModelFacts::default()
    };
    let b = baseline(&h, &m, None);
    assert!(b.fits, "{b:?}");
    assert_eq!(b.split, Split::Single { main_gpu: 0 }, "{b:?}");
    assert_eq!(b.offload, Offload::Full { n_gpu_layers: 33 });
    assert_eq!(b.kv_type, KvType::Q8_0);
    assert_eq!(b.ctx, 40_960);

    // Same 3150 MiB KV room band in CPU-only placement also upgrades from f16 @ 24576 to q8_0 @ 40960.
    // RAM total = 20000 MiB -> headroom = max(2048, 2000) = 2048 -> usable = 17952 MiB.
    // Subtract 512 compute + 14290 weights = 3150 MiB KV room.
    let mut cpu_only = host(vec![]);
    cpu_only.ram_total_mib = 20_000;
    cpu_only.ram_free_mib = 20_000;
    let mut m_cpu = m;
    m_cpu.file_bytes = 14_290 * 1024 * 1024;
    let b_cpu = baseline(&cpu_only, &m_cpu, None);
    assert!(b_cpu.fits, "{b_cpu:?}");
    assert_eq!(b_cpu.offload, Offload::Cpu);
    assert_eq!(b_cpu.kv_type, KvType::Q8_0);
    assert_eq!(b_cpu.ctx, 40_960);
}
