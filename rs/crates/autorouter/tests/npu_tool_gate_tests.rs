#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]
//! Unit, invariant, byte-identical OFF-path, narrow-only ceiling, and held-out replay tests
//! for the `#4308` calibrated NPU web/tool gating policy (`NOEVIA_NPU_TOOL_GATE_V1`).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use autorouter::cost_model::MachineRegistry;
use autorouter::npu_tool_gate::{
    apply_npu_tool_gate_to_plan, decide_npu_web_tool_gate, NpuToolGateReason, NpuToolGateSignals,
    TOOL_GATE_THRESHOLD_MILLI, VISION_TOOL_THRESHOLD_MILLI,
};
use autorouter::route_table::RouteTable;
use autorouter::telemetry::RouterMetrics;
use autorouter::types::{
    Attachments, CallerClass, Category, ClassifierCallParams, HistorySummary, MessageFeatures,
    ProjectContext, QueueSnapshot, Role, RouteRequest, RuntimeState, S1Classification, S1Error,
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

fn cloud_allowed_request() -> RouteRequest {
    let mut req = base_request(false);
    req.allow_cloud_fallback = true;
    req.user_saved_roles.pinned_role = Some(Role::Smart);
    req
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

    // 2. Above calibrated 0.60 threshold turns tools ON; coding stays local (enable_web=false).
    let above_coding = resident_sig("coding", 0.62, 0.01);
    let d_coding = decide_npu_web_tool_gate(
        true,
        Some(&above_coding),
        "Audit every SQL query in this repository.",
        false,
        true,
        true,
    );
    assert!(d_coding.enable_tools);
    assert!(
        !d_coding.enable_web,
        "coding tools must not enable web egress"
    );
    assert_eq!(d_coding.reason, NpuToolGateReason::NpuToolGate);

    // 3. Non-coding tool_use above 0.60 enables web ONLY when web_toolbox_selected == true (kills M4).
    let above_tool = resident_sig("tool_use", 0.75, 0.0);
    let d_web_ok =
        decide_npu_web_tool_gate(true, Some(&above_tool), "Check status", false, true, true);
    assert!(d_web_ok.enable_tools && d_web_ok.enable_web);
    let d_web_denied =
        decide_npu_web_tool_gate(true, Some(&above_tool), "Check status", false, false, true);
    assert!(d_web_denied.enable_tools);
    assert!(
        !d_web_denied.enable_web,
        "web_toolbox_selected=false must block enable_web"
    );

    // 4. Calibrated vision threshold (0.50) enables tools at 0.52, WITHOUT enabling web.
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
    assert!(!d_vis.enable_web, "vision cue must not enable web egress");
    assert_eq!(d_vis.reason, NpuToolGateReason::NpuVisionGate);

    // 5. Web cues fire at p_tools=0.05 (web_toolbox_selected=true -> web ON; false -> web OFF).
    let low = resident_sig("general", 0.05, 0.0);
    let web_cues = [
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
            "I'm busy right now, what is the price right now?",
            NpuToolGateReason::DeterministicRecencyCue,
        ),
        (
            "Search GitHub issues for deadlock reports in hyper-util.",
            NpuToolGateReason::DeterministicToolCue,
        ),
    ];
    for (msg, expected_reason) in web_cues {
        let d_on = decide_npu_web_tool_gate(true, Some(&low), msg, false, true, true);
        assert!(
            d_on.enable_tools && d_on.enable_web,
            "expected web ON for: {msg}"
        );
        assert_eq!(d_on.reason, expected_reason, "wrong reason for: {msg}");

        let d_no_web = decide_npu_web_tool_gate(true, Some(&low), msg, false, false, true);
        assert!(d_no_web.enable_tools);
        assert!(
            !d_no_web.enable_web,
            "web_toolbox_selected=false must block web for: {msg}"
        );
    }

    // 6. Local tool cues & bg-worker cues enable tools ONLY (enable_web == false even if web selected).
    let local_cues = [
        (
            "Use the calculator tool to compute monthly mortgage payment.",
            NpuToolGateReason::DeterministicToolCue,
        ),
        (
            "Run pytest on the tests directory.",
            NpuToolGateReason::DeterministicToolCue,
        ),
        (
            "Query the local SQLite database for unpaid invoices.",
            NpuToolGateReason::DeterministicToolCue,
        ),
        (
            "Check if port 5432 is listening on localhost.",
            NpuToolGateReason::DeterministicToolCue,
        ),
        (
            "Spin up a specialist worker to benchmark indexes in the background.",
            NpuToolGateReason::DeterministicBgWorkerCue,
        ),
    ];
    for (msg, expected_reason) in local_cues {
        let d = decide_npu_web_tool_gate(true, Some(&low), msg, false, true, true);
        assert!(d.enable_tools, "expected tools ON for: {msg}");
        assert!(!d.enable_web, "local cue must NOT enable web for: {msg}");
        assert_eq!(d.reason, expected_reason, "wrong reason for: {msg}");
    }

    // 7. Adversarial hard negatives and negated "use ... tool" phrases stay OFF (LOW-3).
    for neg in [
        "What does URL stand for?",
        "Write a binary search function in Rust that returns Option<usize>.",
        "Explain how a consumer price index is constructed.",
        "How does electric current divide across three parallel resistors?",
        "Write a SQL query to select the latest order per customer.",
        "Explain how a news aggregator ranking algorithm balances freshness.",
        "Why do writers use the phrase 'today is a gift' in personal essays?",
        "Do not use any tool for this answer.",
        "Never use the web tool here.",
        "Don't use the calculator tool; solve it by hand.",
    ] {
        let d = decide_npu_web_tool_gate(true, Some(&low), neg, false, true, true);
        assert!(
            !d.enable_tools,
            "hard negative falsely triggered: {neg} ({d:?})"
        );
    }

    // 8. Empty toolbox ceiling (any_toolbox_selected=false) fails closed.
    let d_empty = decide_npu_web_tool_gate(
        true,
        Some(&above_tool),
        "Fetch https://status.example.net/health",
        false,
        true,
        false,
    );
    assert!(!d_empty.enable_tools && !d_empty.enable_web);
    assert_eq!(d_empty.reason, NpuToolGateReason::NoSelectedToolboxes);
}

#[test]
fn narrow_only_ceiling_never_widens_tools_or_clears_local_only() {
    let cfg_on = AutorouterConfig {
        enabled: true,
        npu_tool_gate_v1: true,
        ..AutorouterConfig::default()
    };
    let router_on = Autorouter::new(cfg_on, RouteTable::default(), MachineRegistry::default());
    let q = StaticQueueDepth(QueueSnapshot::default());
    let tp = NoopThinking;
    let high = resident_sig("tool_use", 0.99, 0.0);
    let low = resident_sig("general", 0.05, 0.0);

    // 1. QuickFact (ToolsPlan::off()) + injected URL/weather MUST stay ToolsPlan::off() (never widen).
    let req_local = base_request(false);
    let mut m1 = RouterMetrics::new();
    let mut m2 = RouterMetrics::new();
    let base_qf = router_on.route(&req_local, &FixedS1(Category::QuickFact), &q, &tp, &mut m1);
    let (on_qf, dec_qf) = router_on.route_with_npu_tool_gate(
        &req_local,
        &FixedS1(Category::QuickFact),
        &q,
        &tp,
        &mut m2,
        Some(&high),
        "Fetch https://status.example.net/health and check today's weather in Seattle.",
    );
    assert_eq!(
        dec_qf.expect("dec").reason,
        NpuToolGateReason::NoSelectedToolboxes
    );
    assert!(!on_qf.tools.enabled);
    assert!(on_qf.tools.allowed_groups.is_empty());
    assert_eq!(on_qf.local_only, base_qf.local_only);
    assert!(on_qf.local_only, "local_only must be preserved (kills M3)");
    assert_eq!(on_qf.thinking, base_qf.thinking);
    assert_eq!(on_qf.role, base_qf.role);
    assert_eq!(on_qf.category, base_qf.category);

    // 2. CodeWrite ([Code]) + injected URL MUST NOT add ToolGroup::Web.
    let mut m3 = RouterMetrics::new();
    let (on_code, _) = router_on.route_with_npu_tool_gate(
        &req_local,
        &FixedS1(Category::CodeWrite),
        &q,
        &tp,
        &mut m3,
        Some(&high),
        "Fetch https://status.example.net/health",
    );
    assert!(!on_code.tools.allowed_groups.contains(&ToolGroup::Web));
    assert!(on_code.local_only);

    // 3. ResearchBrowse ([Web]) with default local_only=true MUST strip Web (never egress when local_only).
    let mut m4 = RouterMetrics::new();
    let (on_rb_local, dec_rb_local) = router_on.route_with_npu_tool_gate(
        &req_local,
        &FixedS1(Category::ResearchBrowse),
        &q,
        &tp,
        &mut m4,
        Some(&low),
        "Check today's weather forecast in Seattle.",
    );
    assert!(!dec_rb_local.expect("dec").enable_web);
    assert!(on_rb_local.local_only);
    assert!(!on_rb_local.tools.allowed_groups.contains(&ToolGroup::Web));

    // 4. ResearchBrowse ([Web]) with BackgroundJob caller MUST NOT allow Web even if cloud_allowed.
    let mut req_bg = cloud_allowed_request();
    req_bg.caller_class = CallerClass::BackgroundJob;
    let mut m5 = RouterMetrics::new();
    let (on_rb_bg, dec_rb_bg) = router_on.route_with_npu_tool_gate(
        &req_bg,
        &FixedS1(Category::ResearchBrowse),
        &q,
        &tp,
        &mut m5,
        Some(&low),
        "Fetch https://status.example.net/health",
    );
    assert!(!dec_rb_bg.expect("dec").enable_web);
    assert!(!on_rb_bg.tools.allowed_groups.contains(&ToolGroup::Web));

    // 5. ResearchBrowse ([Web]) with cloud allowed + UserInteractive:
    //    - casual prompt narrows Web -> off()
    //    - weather prompt keeps Web within ceiling
    let req_cloud = cloud_allowed_request();
    let mut m6 = RouterMetrics::new();
    let (on_rb_casual, _) = router_on.route_with_npu_tool_gate(
        &req_cloud,
        &FixedS1(Category::ResearchBrowse),
        &q,
        &tp,
        &mut m6,
        Some(&low),
        "What does HTTP stand for?",
    );
    assert!(!on_rb_casual.tools.enabled);
    assert!(on_rb_casual.tools.allowed_groups.is_empty());

    let mut m7 = RouterMetrics::new();
    let (on_rb_weather, dec_rb_weather) = router_on.route_with_npu_tool_gate(
        &req_cloud,
        &FixedS1(Category::ResearchBrowse),
        &q,
        &tp,
        &mut m7,
        Some(&low),
        "Check today's weather forecast in Seattle.",
    );
    assert!(dec_rb_weather.expect("dec").enable_web);
    assert!(on_rb_weather.tools.enabled);
    assert!(on_rb_weather.tools.allowed_groups.contains(&ToolGroup::Web));
}

#[test]
fn hard_invariants_residency_no_evict_deadline_ranges_and_privacy_seals() {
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

    // 2. Boundary latency_ms == 150 passes; 151 fails closed.
    let mut boundary_ok = resident_sig("tool_use", 0.80, 0.0);
    boundary_ok.latency_ms = 150;
    let d_150 = decide_npu_web_tool_gate(true, Some(&boundary_ok), "hi", false, true, true);
    assert!(d_150.applied && d_150.enable_tools);

    let mut slow = resident_sig("tool_use", 0.99, 0.0);
    slow.latency_ms = 151;
    let d3 = decide_npu_web_tool_gate(true, Some(&slow), "https://example.org", false, true, true);
    assert!(!d3.applied);
    assert_eq!(d3.reason, NpuToolGateReason::GuardDeadlineExceeded);

    // 3. Signals None, NaN, Infinity, and out-of-range finite values (<0.0 or >1.0) fail closed (LOW-4).
    assert_eq!(
        decide_npu_web_tool_gate(true, None, "hi", false, true, true).reason,
        NpuToolGateReason::GuardInvalidSignal
    );
    for bad in [
        resident_sig("general", f32::NAN, 0.0),
        resident_sig("general", 0.0, f32::NAN),
        resident_sig("general", f32::INFINITY, 0.0),
        resident_sig("general", 0.0, f32::INFINITY),
        resident_sig("general", -0.1, 0.0),
        resident_sig("general", 2.5, 0.0),
        resident_sig("general", 0.0, 1.5),
    ] {
        let d = decide_npu_web_tool_gate(true, Some(&bad), "hi", false, true, true);
        assert!(!d.applied, "expected fail-closed for {bad:?}");
        assert_eq!(d.reason, NpuToolGateReason::GuardInvalidSignal);
    }

    // 4. Rung-0 Diary/local privacy seal via decider::extract_features catches broad phrasing (HIGH-2).
    let high = resident_sig("tool_use", 0.99, 0.0);
    for sealed in [
        "Check my private diary entry about today's weather.",
        "Check the diary about today's weather.",
        "Keep this local-only: fetch https://status.example.net",
        "Don't send to the cloud: https://status.example.net",
        "Tagebuch notes about today's weather.",
        "Review my personal journal notes about https://status.example.net without using the internet.",
    ] {
        let d = decide_npu_web_tool_gate(true, Some(&high), sealed, false, true, true);
        assert!(d.applied);
        assert!(!d.enable_tools && !d.enable_web, "failed to seal: {sealed}");
        assert_eq!(d.reason, NpuToolGateReason::Rung0PrivacyLocalLock);
    }

    // 5. Diary message forces local_only=true even when caller passed cloud_allowed_request (HIGH-2 + kills M3).
    let cfg_on = AutorouterConfig {
        enabled: true,
        npu_tool_gate_v1: true,
        ..AutorouterConfig::default()
    };
    let router_on = Autorouter::new(cfg_on, RouteTable::default(), MachineRegistry::default());
    let q = StaticQueueDepth(QueueSnapshot::default());
    let tp = NoopThinking;
    let mut m_d = RouterMetrics::new();
    let (plan_d, dec_d) = router_on.route_with_npu_tool_gate(
        &cloud_allowed_request(),
        &FixedS1(Category::ResearchBrowse),
        &q,
        &tp,
        &mut m_d,
        Some(&high),
        "Check the diary about https://status.example.net",
    );
    assert_eq!(
        dec_d.expect("dec").reason,
        NpuToolGateReason::Rung0PrivacyLocalLock
    );
    assert!(plan_d.local_only, "privacy lock must force local_only=true");
    assert!(plan_d.audit.privacy_locked_local);
    assert!(!plan_d.tools.allowed_groups.contains(&ToolGroup::Web));

    // 6. is_diary_tainted alone keeps DiaryPrivate + DiaryOnly + local_only=true.
    let mut req_tainted = base_request(false);
    req_tainted.project.is_diary_tainted = true;
    let mut m_t = RouterMetrics::new();
    let (plan_t, _) = router_on.route_with_npu_tool_gate(
        &req_tainted,
        &FixedS1(Category::ToolAgent),
        &q,
        &tp,
        &mut m_t,
        Some(&high),
        "Fetch https://status.example.net/health",
    );
    assert!(plan_t.local_only);
    assert_eq!(plan_t.category, Category::DiaryPrivate);
    assert_eq!(plan_t.tools.allowed_groups, vec![ToolGroup::DiaryOnly]);

    // 7. Non-Diary local_only_policy preserves local tools (Code/FileShell) and strips ONLY Web/Full (MED-2).
    let mut req_lop = base_request(false);
    req_lop.project.local_only_policy = true;
    let mut m_lop = RouterMetrics::new();
    let (mut plan_lop, _) = router_on.route_with_npu_tool_gate(
        &req_lop,
        &FixedS1(Category::CodeWrite),
        &q,
        &tp,
        &mut m_lop,
        Some(&high),
        "Write unit tests for parser.",
    );
    assert!(plan_lop.local_only);
    assert!(plan_lop.audit.privacy_locked_local);
    assert!(plan_lop.tools.enabled);
    assert_eq!(plan_lop.tools.allowed_groups, vec![ToolGroup::Code]);

    // Direct call to apply_npu_tool_gate_to_plan on a local_only_policy plan with is_diary_or_local_only=false
    // still honors plan.audit.privacy_locked_local and never adds Web.
    plan_lop.tools.allowed_groups.push(ToolGroup::Web);
    let d_direct = apply_npu_tool_gate_to_plan(
        &mut plan_lop,
        true,
        Some(&high),
        "Fetch https://status.example.net/health",
        false,
        CallerClass::UserInteractive,
    );
    assert_eq!(
        d_direct.expect("dec").reason,
        NpuToolGateReason::Rung0PrivacyLocalLock
    );
    assert!(plan_lop.local_only);
    assert!(!plan_lop.tools.allowed_groups.contains(&ToolGroup::Web));
    assert_eq!(plan_lop.tools.allowed_groups, vec![ToolGroup::Code]);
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
