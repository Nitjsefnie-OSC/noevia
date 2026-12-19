#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]
//! Unit, invariant, byte-identical OFF-path, and held-out replay tests for the
//! `#4308` calibrated NPU web/tool gating policy (`NOEVIA_NPU_TOOL_GATE_V1`).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use autorouter::cost_model::MachineRegistry;
use autorouter::npu_tool_gate::{
    decide_npu_web_tool_gate, NpuToolGateReason, NpuToolGateSignals, TOOL_GATE_THRESHOLD_MILLI,
    VISION_TOOL_THRESHOLD_MILLI,
};
use autorouter::route_table::RouteTable;
use autorouter::telemetry::RouterMetrics;
use autorouter::types::{
    Attachments, CallerClass, Category, ClassifierCallParams, HistorySummary, MessageFeatures,
    ProjectContext, QueueSnapshot, RouteRequest, RuntimeState, S1Classification, S1Error,
    StaticQueueDepth, SystemOneClassifier, ThinkingPolicyOverlay, ThinkingPolicyProvider,
    ToolGroup, UserSavedRoles,
};
use autorouter::{Autorouter, AutorouterConfig};
use serde::Deserialize;

struct FixedS1(Category);

impl SystemOneClassifier for FixedS1 {
    fn classify(
        &self,
        _req: &RouteRequest,
        _params: ClassifierCallParams,
    ) -> Result<S1Classification, S1Error> {
        Ok(S1Classification {
            category: self.0,
            confidence: 0.92,
            latency_ms: 16,
        })
    }
}

struct NoopThinking;

impl ThinkingPolicyProvider for NoopThinking {
    fn overlay_for(
        &self,
        _role: autorouter::types::Role,
        _category: Category,
    ) -> ThinkingPolicyOverlay {
        ThinkingPolicyOverlay::default()
    }
}

fn base_request(diary: bool) -> RouteRequest {
    RouteRequest {
        features: MessageFeatures {
            est_tokens: 32,
            has_diary_mention: diary,
            ..MessageFeatures::default()
        },
        attachments: Attachments::default(),
        history: HistorySummary::default(),
        project: ProjectContext {
            is_diary: diary,
            is_diary_tainted: diary,
            local_only_policy: false,
            ..ProjectContext::default()
        },
        runtime: RuntimeState::default(),
        user_saved_roles: UserSavedRoles::default(),
        caller_class: CallerClass::UserInteractive,
        allow_cloud_fallback: false,
    }
}

fn resident_sig(category: &str, needs_tools: f32, needs_vision: f32) -> NpuToolGateSignals {
    NpuToolGateSignals {
        resident: true,
        autoload: false,
        latency_ms: 16,
        category: category.to_string(),
        needs_tools,
        needs_vision,
    }
}

#[test]
fn off_flag_is_byte_identical_to_legacy_route() {
    let mut cfg = AutorouterConfig::default();
    assert!(
        !cfg.npu_tool_gate_v1,
        "NOEVIA_NPU_TOOL_GATE_V1 must default OFF"
    );
    cfg.enabled = true;

    let router = Autorouter::new(cfg, RouteTable::default(), MachineRegistry::default());
    let req = base_request(false);
    let s1 = FixedS1(Category::QuickFact);
    let q = StaticQueueDepth(QueueSnapshot::default());
    let tp = NoopThinking;
    let mut m1 = RouterMetrics::new();
    let mut m2 = RouterMetrics::new();

    let mut legacy = router.route(&req, &s1, &q, &tp, &mut m1);
    let high_sig = resident_sig("tool_use", 0.99, 0.95);
    let (mut routed_off, decision) = router.route_with_npu_tool_gate(
        &req,
        &s1,
        &q,
        &tp,
        &mut m2,
        Some(&high_sig),
        "Fetch https://status.example.net/health and check today's weather in Seattle.",
    );

    assert!(decision.is_none(), "OFF path must not apply NPU tool gate");
    // Normalize wall-clock microsecond timer for exact byte comparison.
    legacy.audit.total_latency_us = 0;
    routed_off.audit.total_latency_us = 0;

    let legacy_bytes = serde_json::to_vec(&legacy).expect("serialize legacy");
    let off_bytes = serde_json::to_vec(&routed_off).expect("serialize off");
    assert_eq!(
        off_bytes, legacy_bytes,
        "OFF path TurnPlan must be byte-identical to legacy route()"
    );
}

#[test]
fn on_flag_uses_calibrated_thresholds_cues_and_suppresses_hard_negatives() {
    assert_eq!(TOOL_GATE_THRESHOLD_MILLI, 600);
    assert_eq!(VISION_TOOL_THRESHOLD_MILLI, 500);

    // 1. Borderline coding FP at 0.52 (above old 0.45, below calibrated 0.60) is suppressed.
    let borderline = resident_sig("coding", 0.52, 0.01);
    let d_border = decide_npu_web_tool_gate(
        true,
        Some(&borderline),
        "Add unit tests for an LRU cache covering eviction order.",
        false,
        true,
        true,
    );
    assert!(d_border.applied);
    assert!(!d_border.enable_tools);
    assert!(!d_border.enable_web);
    assert_eq!(d_border.reason, NpuToolGateReason::NpuNoTools);

    // 2. Above calibrated 0.60 threshold turns tools + web ON.
    let above = resident_sig("coding", 0.62, 0.01);
    let d_above = decide_npu_web_tool_gate(
        true,
        Some(&above),
        "Audit every SQL query in this repository.",
        false,
        true,
        true,
    );
    assert!(d_above.enable_tools);
    assert!(d_above.enable_web);
    assert_eq!(d_above.reason, NpuToolGateReason::NpuToolGate);

    // 3. Calibrated vision threshold (0.50) enables screenshot critique at 0.52.
    let vis = resident_sig("design", 0.05, 0.52);
    let d_vis = decide_npu_web_tool_gate(
        true,
        Some(&vis),
        "Compare these UI mockup screenshots side by side.",
        false,
        true,
        true,
    );
    assert!(d_vis.enable_tools);
    assert_eq!(d_vis.reason, NpuToolGateReason::NpuVisionGate);

    // 4. Zero-cost deterministic cues fire even at p_tools = 0.05.
    let low = resident_sig("general", 0.05, 0.0);
    let cue_cases = [
        (
            "Fetch https://status.example.net/health and report status.",
            NpuToolGateReason::DeterministicUrlCue,
        ),
        (
            "Check today's weather forecast in Seattle.",
            NpuToolGateReason::DeterministicRecencyCue,
        ),
        (
            "What is the current stock price of ExampleTech Inc?",
            NpuToolGateReason::DeterministicRecencyCue,
        ),
        (
            "What is the latest breaking news in semiconductor manufacturing today?",
            NpuToolGateReason::DeterministicRecencyCue,
        ),
        (
            "Search GitHub issues for deadlock reports in hyper-util.",
            NpuToolGateReason::DeterministicToolCue,
        ),
        (
            "Use the calculator tool to compute monthly mortgage payment.",
            NpuToolGateReason::DeterministicToolCue,
        ),
        (
            "Spin up a specialist worker to benchmark indexes in the background.",
            NpuToolGateReason::DeterministicBgWorkerCue,
        ),
    ];
    for (msg, expected_reason) in cue_cases {
        let d = decide_npu_web_tool_gate(true, Some(&low), msg, false, true, true);
        assert!(d.enable_tools, "expected tools ON for: {msg}");
        assert_eq!(d.reason, expected_reason, "wrong reason for: {msg}");
    }

    // 5. Adversarial hard negatives stay OFF.
    for neg in [
        "What does URL stand for?",
        "Write a binary search function in Rust that returns Option<usize>.",
        "Explain how a consumer price index is constructed.",
        "How does electric current divide across three parallel resistors?",
        "Write a SQL query to select the latest order per customer.",
        "Explain how a news aggregator ranking algorithm balances freshness.",
        "Why do writers use the phrase 'today is a gift' in personal essays?",
    ] {
        let d = decide_npu_web_tool_gate(true, Some(&low), neg, false, true, true);
        assert!(
            !d.enable_tools,
            "hard negative falsely triggered: {neg} ({d:?})"
        );
    }

    // 6. Wiring into Autorouter::route_with_npu_tool_gate mutates tools ONLY (not thinking/role).
    let cfg_on = AutorouterConfig {
        enabled: true,
        npu_tool_gate_v1: true,
        ..AutorouterConfig::default()
    };
    let router_on = Autorouter::new(cfg_on, RouteTable::default(), MachineRegistry::default());
    let req = base_request(false);
    let s1 = FixedS1(Category::QuickFact);
    let q = StaticQueueDepth(QueueSnapshot::default());
    let tp = NoopThinking;
    let mut m_base = RouterMetrics::new();
    let mut m_on = RouterMetrics::new();
    let base_plan = router_on.route(&req, &s1, &q, &tp, &mut m_base);
    let (on_plan, dec) = router_on.route_with_npu_tool_gate(
        &req,
        &s1,
        &q,
        &tp,
        &mut m_on,
        Some(&low),
        "Check today's weather forecast in Seattle.",
    );
    let dec = dec.expect("ON flag must return decision");
    assert!(dec.enable_tools && dec.enable_web);
    assert!(on_plan.tools.enabled);
    assert!(on_plan.tools.allowed_groups.contains(&ToolGroup::Web));
    assert_eq!(on_plan.thinking, base_plan.thinking);
    assert_eq!(on_plan.role, base_plan.role);
    assert_eq!(on_plan.category, base_plan.category);
}

#[test]
fn hard_invariants_residency_no_evict_deadline_and_diary_seal() {
    // 1. Non-resident or autoload=true is rejected (never load/evict GPU).
    let mut non_res = resident_sig("tool_use", 0.99, 0.0);
    non_res.resident = false;
    let d1 = decide_npu_web_tool_gate(
        true,
        Some(&non_res),
        "https://example.org",
        false,
        true,
        true,
    );
    assert!(!d1.applied);
    assert_eq!(d1.reason, NpuToolGateReason::GuardNonResidentOrAutoload);

    let mut autoload = resident_sig("tool_use", 0.99, 0.0);
    autoload.autoload = true;
    let d2 = decide_npu_web_tool_gate(
        true,
        Some(&autoload),
        "https://example.org",
        false,
        true,
        true,
    );
    assert!(!d2.applied);
    assert_eq!(d2.reason, NpuToolGateReason::GuardNonResidentOrAutoload);

    // 2. Latency > 150 ms fails closed.
    let mut slow = resident_sig("tool_use", 0.99, 0.0);
    slow.latency_ms = 151;
    let d3 = decide_npu_web_tool_gate(true, Some(&slow), "https://example.org", false, true, true);
    assert!(!d3.applied);
    assert_eq!(d3.reason, NpuToolGateReason::GuardDeadlineExceeded);

    // 3. NaN fails closed.
    let nan_sig = resident_sig("general", f32::NAN, 0.0);
    let d4 = decide_npu_web_tool_gate(true, Some(&nan_sig), "hi", false, true, true);
    assert!(!d4.applied);
    assert_eq!(d4.reason, NpuToolGateReason::GuardInvalidSignal);

    // 4. Rung-0 Diary privacy seal overrides URL & weather cues fail-closed.
    let high = resident_sig("tool_use", 0.99, 0.0);
    for sealed in [
        "Check my private diary entry about today's weather.",
        "Review my personal journal notes about https://status.example.net without using the internet.",
    ] {
        let d = decide_npu_web_tool_gate(true, Some(&high), sealed, false, true, true);
        assert!(d.applied);
        assert!(!d.enable_tools);
        assert!(!d.enable_web);
        assert_eq!(d.reason, NpuToolGateReason::Rung0PrivacyLocalLock);
    }

    // 5. DiaryPrivate TurnPlan keeps DiaryOnly fence even when flag ON.
    let cfg_on = AutorouterConfig {
        enabled: true,
        npu_tool_gate_v1: true,
        ..AutorouterConfig::default()
    };
    let router_on = Autorouter::new(cfg_on, RouteTable::default(), MachineRegistry::default());
    let req = base_request(true);
    let s1 = FixedS1(Category::ToolAgent);
    let q = StaticQueueDepth(QueueSnapshot::default());
    let tp = NoopThinking;
    let mut m = RouterMetrics::new();
    let (plan, dec) = router_on.route_with_npu_tool_gate(
        &req,
        &s1,
        &q,
        &tp,
        &mut m,
        Some(&high),
        "Fetch https://status.example.net/health",
    );
    assert_eq!(
        dec.expect("decision").reason,
        NpuToolGateReason::Rung0PrivacyLocalLock
    );
    assert_eq!(plan.category, Category::DiaryPrivate);
    assert_eq!(plan.tools.allowed_groups, vec![ToolGroup::DiaryOnly]);
}

#[derive(Deserialize)]
struct HoldoutFixture {
    cases: Vec<HoldoutCase>,
}

#[derive(Deserialize)]
struct HoldoutCase {
    id: String,
    message: String,
    context: String,
    s1_category: String,
    needs_tools: f32,
    needs_vision: f32,
    latency_ms: u64,
    gold_web_tool_gate: bool,
    ref_4308_web_tool_gate: bool,
}

#[test]
fn held_out_replay_matches_pr4308_numbers() {
    let raw = include_str!("fixtures/npu_tool_gate_holdout_v1.json");
    let fix: HoldoutFixture = serde_json::from_str(raw).expect("parse holdout fixture");
    assert_eq!(fix.cases.len(), 100);

    let (mut tp, mut fp, mut fn_, mut tn) = (0u32, 0u32, 0u32, 0u32);
    for c in &fix.cases {
        let sig = NpuToolGateSignals {
            resident: true,
            autoload: false,
            latency_ms: c.latency_ms,
            category: c.s1_category.clone(),
            needs_tools: c.needs_tools,
            needs_vision: c.needs_vision,
        };
        let d = decide_npu_web_tool_gate(true, Some(&sig), &c.message, false, true, true);
        assert!(d.applied, "case {} did not apply: {:?}", c.id, d);
        assert_eq!(
            d.enable_tools, c.ref_4308_web_tool_gate,
            "Rust policy diverged from #4308 reference on {} ({:?})",
            c.id, d
        );
        match (d.enable_tools, c.gold_web_tool_gate) {
            (true, true) => tp += 1,
            (true, false) => fp += 1,
            (false, true) => fn_ += 1,
            (false, false) => tn += 1,
        }
    }

    let acc = f64::from(tp + tn) / 100.0;
    let f1 = (2.0 * f64::from(tp)) / f64::from(2 * tp + fp + fn_);
    assert_eq!((tp, fp, fn_, tn), (28, 2, 1, 69));
    assert!((acc - 0.97).abs() < 1e-9, "acc={acc}");
    assert!(f1 >= 0.949, "f1={f1}");
}

/// Live NPU held-out replay against loopback `noevia-s1-router` (`127.0.0.1:18096`).
/// Run explicitly under an inbox NPU CLAIM window:
/// `cargo test -p autorouter --test npu_tool_gate_tests live_npu_holdout_replay -- --ignored --nocapture`
#[test]
#[ignore]
fn live_npu_holdout_replay() {
    let raw = include_str!("fixtures/npu_tool_gate_holdout_v1.json");
    let fix: HoldoutFixture = serde_json::from_str(raw).expect("parse holdout fixture");

    let (mut tp, mut fp, mut fn_, mut tn) = (0u32, 0u32, 0u32, 0u32);
    let mut wall_ms = Vec::with_capacity(fix.cases.len());

    for c in &fix.cases {
        let body = serde_json::json!({
            "message": c.message,
            "context": c.context,
        })
        .to_string();
        let req = format!(
            "POST /classify HTTP/1.1\r\nHost: 127.0.0.1:18096\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let t0 = Instant::now();
        let mut stream = TcpStream::connect("127.0.0.1:18096").expect("connect s1-router");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        stream.write_all(req.as_bytes()).expect("write");
        let mut resp = String::new();
        stream.read_to_string(&mut resp).expect("read");
        let dt_ms = t0.elapsed().as_secs_f64() * 1000.0;
        wall_ms.push(dt_ms);

        let json_body = resp
            .split_once("\r\n\r\n")
            .map(|(_, b)| b)
            .expect("http body");
        let v: serde_json::Value = serde_json::from_str(json_body).expect("parse s1 json");
        let sig = NpuToolGateSignals {
            resident: true,
            autoload: false,
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            latency_ms: dt_ms.round() as u64,
            category: v["category"].as_str().unwrap_or("general").to_string(),
            needs_tools: v["flags"]["needs_tools"].as_f64().unwrap_or(0.0) as f32,
            needs_vision: v["flags"]["needs_vision"].as_f64().unwrap_or(0.0) as f32,
        };
        let d = decide_npu_web_tool_gate(true, Some(&sig), &c.message, false, true, true);
        assert!(d.applied, "case {} failed guard: {:?}", c.id, d);
        match (d.enable_tools, c.gold_web_tool_gate) {
            (true, true) => tp += 1,
            (true, false) => fp += 1,
            (false, true) => fn_ += 1,
            (false, false) => tn += 1,
        }
    }

    wall_ms.sort_by(|a, b| a.total_cmp(b));
    let p50 = wall_ms[wall_ms.len() / 2];
    let p95 = wall_ms[(wall_ms.len() * 95) / 100];
    let acc = f64::from(tp + tn) / (fix.cases.len() as f64);
    let f1 = (2.0 * f64::from(tp)) / f64::from(2 * tp + fp + fn_);
    println!(
        "LIVE_NPU_RUST_REPLAY acc={:.3} f1={:.4} tp={} fp={} fn={} tn={} p50_ms={:.2} p95_ms={:.2}",
        acc, f1, tp, fp, fn_, tn, p50, p95
    );
    assert!(acc >= 0.91, "acc={acc} below 0.91");
    assert!(f1 >= 0.82, "f1={f1} below 0.82");
    assert!(p50 <= 20.0, "p50={p50} ms above 20 ms");
}
