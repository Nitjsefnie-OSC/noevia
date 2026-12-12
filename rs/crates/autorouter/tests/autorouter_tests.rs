use autorouter::cost_model::{
    estimate_time_cost, MachineProfile, MachineRegistry, PatienceBudgets,
};
use autorouter::decider::extract_features;
use autorouter::route_table::{QualityScoreRow, RouteTable, DEFAULT_QUALITY_TOLERANCE_PTS};
use autorouter::telemetry::{
    FeedbackBucketKey, FeedbackEvent, RouterMetrics, TuningAction, S1_DEADLINE_MAX_MS,
    S1_DEADLINE_MIN_MS,
};
use autorouter::types::{
    Attachments, CallerClass, Capability, Category, ClassifierCallParams, DefaultThinkingPolicy,
    DevicePlane, ProjectContext, QueuePriority, QueueSnapshot, ReasonCode, Role, RouteRequest,
    Rung, RuntimeState, S1Classification, S1Error, SpecialistAction, StaticQueueDepth,
    SystemOneClassifier, ThinkingConfig, ThinkingEffort, ThinkingPolicyOverlay,
    ThinkingPolicyProvider, Tier, ToolGroup, UserSavedRoles,
};
use autorouter::{Autorouter, AutorouterConfig, UnavailableSystemOne};
use std::cell::Cell;

struct RecordingS1 {
    result: Result<S1Classification, S1Error>,
    last_params: Cell<Option<ClassifierCallParams>>,
}

impl RecordingS1 {
    fn ok(category: Category, confidence: f32, latency_ms: u32) -> Self {
        Self {
            result: Ok(S1Classification {
                category,
                confidence,
                latency_ms,
            }),
            last_params: Cell::new(None),
        }
    }

    fn err(err: S1Error) -> Self {
        Self {
            result: Err(err),
            last_params: Cell::new(None),
        }
    }
}

impl SystemOneClassifier for RecordingS1 {
    fn classify(
        &self,
        _req: &RouteRequest,
        params: ClassifierCallParams,
    ) -> Result<S1Classification, S1Error> {
        self.last_params.set(Some(params));
        self.result
    }
}

#[test]
fn feature_flag_is_off_by_default() {
    let router = Autorouter::default();
    assert!(!router.is_enabled());
    assert!(!AutorouterConfig::default().enabled);
}

#[test]
fn diary_private_fails_closed_even_during_system_one_outage_with_fast_cloud_profile() {
    // Registry includes a super-fast cloud machine (local_only_safe = false) alongside local machines.
    let mut registry = MachineRegistry::default_config_1();
    registry.profiles.push(MachineProfile {
        machine_id: "cloud-egress-node".to_owned(),
        profile_id: "cloud_fast".to_owned(),
        device_plane: DevicePlane::SyclMain,
        local_only_safe: false,
        supported_tiers: vec![
            Tier::CpuFast,
            Tier::MainNoThink,
            Tier::MainThinkBalanced,
            Tier::MainThinkHigh,
        ],
        capabilities: vec![
            Capability::Text,
            Capability::LongCtx,
            Capability::Code,
            Capability::Tools,
            Capability::Vision,
        ],
        currently_loaded: true,
        pp_tok_s_cold: 10_000.0,
        pp_tok_s_warm: 10_000.0,
        tg_tok_s: 500.0,
        swap_cost_s: 0.0,
        queue_wait_per_item_s: 0.0,
        quality_score: 99.0,
    });

    let router = Autorouter::new(AutorouterConfig::default(), RouteTable::default(), registry);
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    // Case A: Diary project with allow_cloud_fallback=true and System 1 completely down.
    let req_project = RouteRequest {
        features: extract_features("Search the web for advice about my entry today"),
        project: ProjectContext {
            is_diary: true,
            ..ProjectContext::default()
        },
        allow_cloud_fallback: true,
        ..RouteRequest::default()
    };
    let plan_a = router.route(
        &req_project,
        &UnavailableSystemOne,
        &queue,
        &policy,
        &mut metrics,
    );
    assert_eq!(plan_a.category, Category::DiaryPrivate);
    assert!(plan_a.local_only, "diary turn must ALWAYS be local_only");
    assert!(plan_a.audit.privacy_locked_local);
    assert_ne!(
        plan_a.target_machine_id.as_deref(),
        Some("cloud-egress-node"),
        "diary turn must NEVER route to cloud during System 1 outage"
    );
    assert_eq!(plan_a.tools.allowed_groups, vec![ToolGroup::DiaryOnly]);

    // Case B: Diary-tainted turn during System 1 timeout.
    let req_tainted = RouteRequest {
        features: extract_features("Summarize what I wrote in my diary yesterday"),
        project: ProjectContext {
            is_diary_tainted: true,
            ..ProjectContext::default()
        },
        allow_cloud_fallback: true,
        ..RouteRequest::default()
    };
    let s1_timeout = RecordingS1::err(S1Error::Timeout);
    let plan_b = router.route(&req_tainted, &s1_timeout, &queue, &policy, &mut metrics);
    assert_eq!(plan_b.category, Category::DiaryPrivate);
    assert!(plan_b.local_only);
    assert_ne!(
        plan_b.target_machine_id.as_deref(),
        Some("cloud-egress-node")
    );
    assert!(!plan_b.tools.allowed_groups.contains(&ToolGroup::Web));
}

#[test]
fn classifier_call_enforces_thinking_off_independently_with_p95_deadline() {
    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    // Seed 10 fast S1 latency observations (~80ms p95 -> 2.5 * 80 = 200ms deadline).
    let s1 = RecordingS1::ok(Category::ReasoningMath, 0.94, 80);
    let req = RouteRequest {
        features: extract_features("Prove that sqrt(2) is irrational."),
        ..RouteRequest::default()
    };
    for _ in 0..10 {
        let plan = router.route(&req, &s1, &queue, &policy, &mut metrics);
        assert_eq!(plan.category, Category::ReasoningMath);
        assert_eq!(plan.audit.rung, Rung::Rung1);
        assert_eq!(plan.audit.reason_code, ReasonCode::Rung1S1Ok);
        // Output turn plan has HIGH thinking, yet classifier call itself ALWAYS had thinking OFF!
        assert_eq!(plan.thinking, ThinkingConfig::on(ThinkingEffort::High));
        let params = s1.last_params.get();
        assert!(params.is_some());
        if let Some(p) = params {
            assert!(!p.enable_thinking);
            assert_eq!(p.reasoning_effort, ThinkingEffort::None);
        }
    }

    let deadline = metrics.compute_s1_deadline_ms();
    assert_eq!(deadline, 200);
    assert!((S1_DEADLINE_MIN_MS..=S1_DEADLINE_MAX_MS).contains(&deadline));
}

#[test]
fn fallbacks_are_counted_and_alert_when_exceeding_thresholds() {
    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    let s1_ok = RecordingS1::ok(Category::Planning, 0.91, 90);
    let s1_timeout = RecordingS1::err(S1Error::Timeout);
    let req = RouteRequest {
        features: extract_features("Design a distributed rate limiter architecture."),
        ..RouteRequest::default()
    };

    // 18 healthy S1 turns -> no alerts.
    for _ in 0..18 {
        let _ = router.route(&req, &s1_ok, &queue, &policy, &mut metrics);
    }
    assert!(!metrics.alerts().fallback_alert_active);
    assert!(!metrics.alerts().s1_timeout_alert_active);

    // 2 S1 timeouts (2/20 = 10% > 3% fallback & > 2% timeout) -> alerts MUST fire.
    for _ in 0..2 {
        let plan = router.route(&req, &s1_timeout, &queue, &policy, &mut metrics);
        assert_eq!(plan.audit.rung, Rung::Rung2);
        assert_eq!(plan.audit.reason_code, ReasonCode::Rung2S1Timeout);
        assert!(plan.audit.fallback_occurred);
    }

    let alerts = metrics.alerts();
    assert!(alerts.fallback_alert_active);
    assert!(alerts.s1_timeout_alert_active);
    assert_eq!(metrics.fallback_transitions.values().sum::<u64>(), 2);
}

#[test]
fn empirical_route_table_picks_cheapest_tier_within_tolerance() {
    let rows = vec![
        QualityScoreRow {
            category: Category::Planning,
            tier: Tier::CpuFast,
            effort: ThinkingEffort::None,
            quality_pts: 98.5,
            mean_decode_s: 3.0,
        },
        QualityScoreRow {
            category: Category::Planning,
            tier: Tier::MainThinkHigh,
            effort: ThinkingEffort::High,
            quality_pts: 100.0,
            mean_decode_s: 14.0,
        },
        QualityScoreRow {
            category: Category::ReasoningMath,
            tier: Tier::CpuFast,
            effort: ThinkingEffort::None,
            quality_pts: 72.0,
            mean_decode_s: 2.5,
        },
        QualityScoreRow {
            category: Category::ReasoningMath,
            tier: Tier::MainThinkHigh,
            effort: ThinkingEffort::High,
            quality_pts: 95.0,
            mean_decode_s: 15.0,
        },
    ];

    let table = RouteTable::from_quality_scores(&rows, DEFAULT_QUALITY_TOLERANCE_PTS);
    let planning = table.get(Category::Planning);
    assert_eq!(planning.tier, Tier::CpuFast);
    assert_eq!(planning.thinking, ThinkingConfig::OFF);

    let math = table.get(Category::ReasoningMath);
    assert_eq!(math.tier, Tier::MainThinkHigh);
    assert_eq!(math.thinking, ThinkingConfig::on(ThinkingEffort::High));
}

#[test]
fn background_jobs_isolate_to_cpu_fast_and_user_pins_win() {
    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot {
        p0_user: 1,
        p1_agent: 0,
        p2_bg: 0,
        swap_in_progress: false,
    });
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    // Background job isolates to CpuFast + P2Background, never blocking P0 user on SyclMain.
    let bg_req = RouteRequest {
        features: extract_features("Summarize recent repo changes."),
        caller_class: CallerClass::BackgroundJob,
        ..RouteRequest::default()
    };
    let s1 = RecordingS1::ok(Category::CodeRead, 0.90, 70);
    let bg_plan = router.route(&bg_req, &s1, &queue, &policy, &mut metrics);
    assert_eq!(bg_plan.queue_priority, QueuePriority::P2Background);
    assert_eq!(bg_plan.device_plane, DevicePlane::CpuFast);
    assert_eq!(bg_plan.specialist_action, SpecialistAction::InvokeCpu);
    assert_eq!(bg_plan.role, Role::BackgroundCpu);

    // User pin ALWAYS wins over classifier role.
    let pinned_req = RouteRequest {
        features: extract_features("Hello there!"),
        user_saved_roles: UserSavedRoles {
            pinned_role: Some(Role::Creative),
            ..UserSavedRoles::default()
        },
        ..RouteRequest::default()
    };
    let s1_chat = RecordingS1::ok(Category::Chitchat, 0.99, 50);
    let pin_plan = router.route(&pinned_req, &s1_chat, &queue, &policy, &mut metrics);
    assert_eq!(pin_plan.role, Role::Creative);
    assert!(pin_plan.audit.user_pin_honored);
}

#[test]
fn swap_is_deferred_under_p0_queue_and_card1_avoids_swap_in_mode_b() {
    let router = Autorouter::default();
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    // Vision attachment when main model lacks Vision and P0 user is queued -> DeferSwap.
    let req_busy = RouteRequest {
        features: extract_features("Describe this chart."),
        attachments: Attachments {
            images: 1,
            ..Attachments::default()
        },
        runtime: RuntimeState {
            loaded_main_caps: vec![Capability::Text, Capability::Code],
            card1_free_for_specialist: false,
            ..RuntimeState::default()
        },
        ..RouteRequest::default()
    };
    let busy_queue = StaticQueueDepth(QueueSnapshot {
        p0_user: 2,
        ..QueueSnapshot::default()
    });
    let plan_busy = router.route(
        &req_busy,
        &UnavailableSystemOne,
        &busy_queue,
        &policy,
        &mut metrics,
    );
    assert_eq!(plan_busy.category, Category::Vision);
    assert_eq!(plan_busy.specialist_action, SpecialistAction::DeferSwap);

    // Same request in Mode B (Card 1 free) with a verified SyclCard1 vision profile -> InvokeCard1 with 0s swap.
    let mut card1_registry = MachineRegistry::default_config_1();
    card1_registry.profiles.push(MachineProfile {
        machine_id: "card1-specialist-node".to_owned(),
        profile_id: "vision_card1".to_owned(),
        device_plane: DevicePlane::SyclCard1,
        local_only_safe: true,
        supported_tiers: vec![Tier::MainNoThink, Tier::MainThinkBalanced],
        capabilities: vec![Capability::Text, Capability::Vision],
        currently_loaded: true,
        pp_tok_s_cold: 900.0,
        pp_tok_s_warm: 900.0,
        tg_tok_s: 70.0,
        swap_cost_s: 0.0,
        queue_wait_per_item_s: 1.0,
        quality_score: 90.0,
    });
    let card1_router = Autorouter::new(
        AutorouterConfig::default(),
        RouteTable::default(),
        card1_registry,
    );
    let mut req_card1 = req_busy;
    req_card1.runtime.card1_free_for_specialist = true;
    let plan_card1 = card1_router.route(
        &req_card1,
        &UnavailableSystemOne,
        &busy_queue,
        &policy,
        &mut metrics,
    );
    assert_eq!(plan_card1.device_plane, DevicePlane::SyclCard1);
    assert_eq!(plan_card1.specialist_action, SpecialistAction::InvokeCard1);
    assert_eq!(
        plan_card1.target_profile_id.as_deref(),
        Some("vision_card1")
    );
    assert!(plan_card1.audit.swap_avoided);
}

#[test]
fn l2_thinking_policy_overlay_is_consumed() {
    struct CapToLowPolicy;
    impl ThinkingPolicyProvider for CapToLowPolicy {
        fn overlay_for(&self, _role: Role, _category: Category) -> ThinkingPolicyOverlay {
            ThinkingPolicyOverlay {
                force_off_roles: Vec::new(),
                max_effort_override: Some(ThinkingEffort::Low),
            }
        }
    }

    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let mut metrics = RouterMetrics::new();
    let s1 = RecordingS1::ok(Category::CodeDebug, 0.95, 60);
    let req = RouteRequest {
        features: extract_features("Debug this panic traceback."),
        ..RouteRequest::default()
    };
    let plan = router.route(&req, &s1, &queue, &CapToLowPolicy, &mut metrics);
    assert_eq!(plan.thinking, ThinkingConfig::on(ThinkingEffort::Low));
}

#[test]
fn multi_machine_registry_places_fast_and_deep_tiers_separately() {
    let registry = MachineRegistry {
        profiles: vec![
            MachineProfile {
                machine_id: "fast-card-node".to_owned(),
                profile_id: "fast_tier".to_owned(),
                device_plane: DevicePlane::SyclCard1,
                local_only_safe: true,
                supported_tiers: vec![Tier::CpuFast, Tier::MainNoThink],
                capabilities: vec![Capability::Text],
                currently_loaded: true,
                pp_tok_s_cold: 1_000.0,
                pp_tok_s_warm: 1_000.0,
                tg_tok_s: 80.0,
                swap_cost_s: 0.0,
                queue_wait_per_item_s: 0.5,
                quality_score: 85.0,
            },
            MachineProfile {
                machine_id: "deep-gpu-node".to_owned(),
                profile_id: "deep_tier".to_owned(),
                device_plane: DevicePlane::SyclMain,
                local_only_safe: true,
                supported_tiers: vec![Tier::MainThinkBalanced, Tier::MainThinkHigh],
                capabilities: vec![
                    Capability::Text,
                    Capability::LongCtx,
                    Capability::Code,
                    Capability::Tools,
                ],
                currently_loaded: true,
                pp_tok_s_cold: 120.0,
                pp_tok_s_warm: 220.0,
                tg_tok_s: 35.0,
                swap_cost_s: 88.0,
                queue_wait_per_item_s: 10.0,
                quality_score: 96.0,
            },
        ],
        patience: PatienceBudgets::default(),
        batch_swap_min_items: 4,
    };

    let router = Autorouter::new(AutorouterConfig::default(), RouteTable::default(), registry);
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    let fast_req = RouteRequest {
        features: extract_features("What is the capital of Norway?"),
        runtime: RuntimeState {
            card1_free_for_specialist: true,
            ..RuntimeState::default()
        },
        ..RouteRequest::default()
    };
    let s1_fast = RecordingS1::ok(Category::QuickFact, 0.96, 40);
    let fast_plan = router.route(&fast_req, &s1_fast, &queue, &policy, &mut metrics);
    assert_eq!(
        fast_plan.target_machine_id.as_deref(),
        Some("fast-card-node")
    );

    // When Card 1 is NOT free, the general selector must NOT select SyclCard1.
    let fast_req_no_card1 = RouteRequest {
        features: extract_features("What is the capital of Norway?"),
        runtime: RuntimeState {
            card1_free_for_specialist: false,
            ..RuntimeState::default()
        },
        ..RouteRequest::default()
    };
    let fast_plan_no_card1 =
        router.route(&fast_req_no_card1, &s1_fast, &queue, &policy, &mut metrics);
    assert_ne!(fast_plan_no_card1.device_plane, DevicePlane::SyclCard1);
    assert_eq!(
        fast_plan_no_card1.target_machine_id.as_deref(),
        Some("deep-gpu-node")
    );

    let deep_req = RouteRequest {
        features: extract_features("Implement a lock-free ring buffer and unit tests."),
        ..RouteRequest::default()
    };
    let s1_deep = RecordingS1::ok(Category::CodeWrite, 0.95, 45);
    let deep_plan = router.route(&deep_req, &s1_deep, &queue, &policy, &mut metrics);
    assert_eq!(
        deep_plan.target_machine_id.as_deref(),
        Some("deep-gpu-node")
    );
}

#[test]
fn time_cost_model_and_counts_only_feedback_never_leak_turn_text() {
    let profile = MachineRegistry::default_config_1()
        .profiles
        .into_iter()
        .next();
    assert!(profile.is_some());
    if let Some(p) = profile {
        let warm = estimate_time_cost(&p, 200, 100, true, 0, false);
        let swap = estimate_time_cost(&p, 200, 100, false, 0, true);
        assert!(warm.est_ttft_s < 3.0);
        assert!(swap.est_ttft_s > 80.0);
    }

    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    let sentinel = "PRIVATE_DIARY_SENTINEL_XYZ_998877";
    let req = RouteRequest {
        features: extract_features(&format!("In my diary today: {sentinel}")),
        ..RouteRequest::default()
    };
    let plan = router.route(&req, &UnavailableSystemOne, &queue, &policy, &mut metrics);

    // Feedback tuning proposals (promote after >= 20 turns with > 15% try_smarter).
    let key = FeedbackBucketKey {
        category: Category::QuickFact,
        tier: Tier::CpuFast,
        effort: ThinkingEffort::None,
    };
    for _ in 0..20 {
        metrics.record_bucket_turn(key);
    }
    for _ in 0..4 {
        metrics.record_feedback(key, FeedbackEvent::TrySmarter);
    }
    let proposals = metrics.tuning_proposals();
    assert_eq!(proposals.len(), 1);
    assert_eq!(
        proposals.first().map(|p| p.action),
        Some(TuningAction::ProposePromote)
    );

    // Verify serialized TurnPlan AND RouterMetrics BOTH succeed as valid JSON and never contain sentinel.
    let plan_json_res = serde_json::to_string(&plan);
    assert!(plan_json_res.is_ok(), "TurnPlan must serialize cleanly");
    let metrics_json_res = serde_json::to_string(&metrics);
    assert!(
        metrics_json_res.is_ok(),
        "RouterMetrics with populated feedback/fallback maps must serialize cleanly"
    );
    let plan_json = plan_json_res.unwrap_or_default();
    let metrics_json = metrics_json_res.unwrap_or_default();
    assert!(!plan_json.is_empty());
    assert!(!metrics_json.is_empty());
    assert!(!plan_json.contains(sentinel));
    assert!(!metrics_json.contains(sentinel));
}

#[test]
fn fallback_ladder_traverses_rung3_and_rung4_and_preserves_s1_failure_reason() {
    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    // Rung 3: no Rung 2 signal, short non-question -> Chitchat via static fallback,
    // while preserving the original System 1 failure reason in audit.s1_failure_reason.
    let req_r3 = RouteRequest {
        features: extract_features("ok"),
        ..RouteRequest::default()
    };
    let plan_r3 = router.route(
        &req_r3,
        &UnavailableSystemOne,
        &queue,
        &policy,
        &mut metrics,
    );
    assert_eq!(plan_r3.audit.rung, Rung::Rung3);
    assert_eq!(plan_r3.audit.reason_code, ReasonCode::Rung3DeciderErr);
    assert_eq!(
        plan_r3.audit.s1_failure_reason,
        Some(ReasonCode::Rung2S1Unavailable)
    );
    assert_eq!(plan_r3.category, Category::Chitchat);

    // Rung 4: long neutral text with no signals -> falls cleanly to user's default role floor.
    let req_r4 = RouteRequest {
        features: extract_features(
            "Consider the following paragraph of neutral prose that has no special markers at all and exceeds thirty two characters easily.",
        ),
        user_saved_roles: UserSavedRoles {
            default_role: Some(Role::Code),
            ..UserSavedRoles::default()
        },
        ..RouteRequest::default()
    };
    let plan_r4 = router.route(
        &req_r4,
        &UnavailableSystemOne,
        &queue,
        &policy,
        &mut metrics,
    );
    assert_eq!(plan_r4.audit.rung, Rung::Rung4);
    assert_eq!(plan_r4.audit.reason_code, ReasonCode::Rung4StaticNoMatch);
    assert_eq!(
        plan_r4.audit.s1_failure_reason,
        Some(ReasonCode::Rung2S1Unavailable)
    );
    assert_eq!(plan_r4.role, Role::Code);
}

#[test]
fn diary_word_mention_and_no_eligible_target_and_full_tool_fence_fail_closed() {
    // 1. "Summarize the diary" without project flag still locks DiaryPrivate + local_only.
    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    let s1_web = RecordingS1::ok(Category::ResearchBrowse, 0.99, 50);
    let req_diary_phrase = RouteRequest {
        features: extract_features("Summarize the diary from last week."),
        allow_cloud_fallback: true,
        ..RouteRequest::default()
    };
    let plan_diary = router.route(&req_diary_phrase, &s1_web, &queue, &policy, &mut metrics);
    assert_eq!(plan_diary.category, Category::DiaryPrivate);
    assert!(plan_diary.local_only);
    assert_eq!(plan_diary.tools.allowed_groups, vec![ToolGroup::DiaryOnly]);

    // 2. When NO local_only_safe profile exists, placement fails closed with NoEligibleTarget.
    let cloud_only_registry = MachineRegistry {
        profiles: vec![MachineProfile {
            machine_id: "cloud-only-node".to_owned(),
            profile_id: "cloud_profile".to_owned(),
            device_plane: DevicePlane::SyclMain,
            local_only_safe: false,
            supported_tiers: vec![Tier::MainNoThink],
            capabilities: vec![Capability::Text],
            currently_loaded: true,
            pp_tok_s_cold: 5000.0,
            pp_tok_s_warm: 5000.0,
            tg_tok_s: 300.0,
            swap_cost_s: 0.0,
            queue_wait_per_item_s: 0.0,
            quality_score: 99.0,
        }],
        patience: PatienceBudgets::default(),
        batch_swap_min_items: 4,
    };
    let cloud_only_router = Autorouter::new(
        AutorouterConfig::default(),
        RouteTable::default(),
        cloud_only_registry,
    );
    let plan_no_target =
        cloud_only_router.route(&req_diary_phrase, &s1_web, &queue, &policy, &mut metrics);
    assert_eq!(
        plan_no_target.specialist_action,
        SpecialistAction::NoEligibleTarget
    );
    assert!(plan_no_target.target_machine_id.is_none());
    assert!(plan_no_target.target_profile_id.is_none());
    assert!(plan_no_target.local_only);

    // 3. Local-only policy strips ToolGroup::Full as well as ToolGroup::Web.
    let mut table_with_full = RouteTable::default();
    if let Some(entry) = table_with_full.entries.get_mut(&Category::ToolAgent) {
        entry.tools.allowed_groups = vec![ToolGroup::Full, ToolGroup::Web, ToolGroup::Code];
        entry.tools.enabled = true;
    }
    let full_router = Autorouter::new(
        AutorouterConfig::default(),
        table_with_full,
        MachineRegistry::default_config_1(),
    );
    let req_local_tool = RouteRequest {
        features: extract_features("Run the command to check local files."),
        project: ProjectContext {
            local_only_policy: true,
            ..ProjectContext::default()
        },
        allow_cloud_fallback: true,
        ..RouteRequest::default()
    };
    let s1_tool = RecordingS1::ok(Category::ToolAgent, 0.95, 50);
    let plan_tool = full_router.route(&req_local_tool, &s1_tool, &queue, &policy, &mut metrics);
    assert!(plan_tool.local_only);
    assert_eq!(plan_tool.tools.allowed_groups, vec![ToolGroup::Code]);
}

#[test]
fn s1_deadline_enforcement_and_s1_only_timeout_denominator() {
    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    // 20 Diary turns (Rung 0, S1 not attempted) must NOT dilute S1 timeout alert rate.
    let diary_req = RouteRequest {
        features: extract_features("Summarize the diary."),
        ..RouteRequest::default()
    };
    for _ in 0..20 {
        let _ = router.route(
            &diary_req,
            &UnavailableSystemOne,
            &queue,
            &policy,
            &mut metrics,
        );
    }

    // 10 S1 calls where 2 exceed deadline_ms (250ms default -> 400ms reply is rejected as timeout).
    let slow_s1 = RecordingS1::ok(Category::Planning, 0.99, 400);
    let fast_s1 = RecordingS1::ok(Category::Planning, 0.99, 60);
    let normal_req = RouteRequest {
        features: extract_features("Design a distributed rate limiter architecture."),
        ..RouteRequest::default()
    };
    for _ in 0..8 {
        let _ = router.route(&normal_req, &fast_s1, &queue, &policy, &mut metrics);
    }
    for _ in 0..2 {
        let p = router.route(&normal_req, &slow_s1, &queue, &policy, &mut metrics);
        assert_eq!(p.audit.rung, Rung::Rung2);
        assert_eq!(p.audit.reason_code, ReasonCode::Rung2S1Timeout);
        assert_eq!(p.audit.s1_failure_reason, Some(ReasonCode::Rung2S1Timeout));
    }

    // Timeout rate is 2 / 10 = 20% (NOT diluted to 2 / 30 by the 20 Diary turns).
    let alerts = metrics.alerts();
    assert!(alerts.s1_timeout_alert_active);
    assert!(alerts.s1_timeout_rate >= 0.19);
}

#[test]
fn cold_tier_match_never_forces_single_turn_swap_over_loaded_capable_profile() {
    let registry = MachineRegistry {
        profiles: vec![
            MachineProfile {
                machine_id: "primary-gpu-node".to_owned(),
                profile_id: "loaded_general".to_owned(),
                device_plane: DevicePlane::SyclMain,
                local_only_safe: true,
                supported_tiers: vec![Tier::MainNoThink, Tier::MainThinkBalanced],
                capabilities: vec![Capability::Text, Capability::Code, Capability::Tools],
                currently_loaded: true,
                pp_tok_s_cold: 220.0,
                pp_tok_s_warm: 220.0,
                tg_tok_s: 35.0,
                swap_cost_s: 88.0,
                queue_wait_per_item_s: 10.0,
                quality_score: 92.0,
            },
            MachineProfile {
                machine_id: "primary-gpu-node".to_owned(),
                profile_id: "cold_high_tier".to_owned(),
                device_plane: DevicePlane::SyclMain,
                local_only_safe: true,
                supported_tiers: vec![Tier::MainThinkHigh],
                capabilities: vec![Capability::Text, Capability::Code, Capability::Tools],
                currently_loaded: false,
                pp_tok_s_cold: 220.0,
                pp_tok_s_warm: 220.0,
                tg_tok_s: 35.0,
                swap_cost_s: 88.0,
                queue_wait_per_item_s: 10.0,
                quality_score: 96.0,
            },
        ],
        patience: PatienceBudgets::default(),
        batch_swap_min_items: 4,
    };

    let router = Autorouter::new(AutorouterConfig::default(), RouteTable::default(), registry);
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    // Single turn (batch_job_items = 0) needing MainThinkHigh: must stay on loaded_general,
    // NOT trigger a 88s HarnessSwap to cold_high_tier.
    let s1 = RecordingS1::ok(Category::CodeDebug, 0.95, 50);
    let req = RouteRequest {
        features: extract_features("Debug this deadlock traceback."),
        ..RouteRequest::default()
    };
    let plan = router.route(&req, &s1, &queue, &policy, &mut metrics);
    assert_eq!(plan.specialist_action, SpecialistAction::StayOnLoaded);
    assert_eq!(plan.target_profile_id.as_deref(), Some("loaded_general"));
    assert!(plan.audit.swap_avoided);

    // Even when config sets batch_swap_min_items = 0, a single turn (0 or 1 items) must NEVER
    // qualify as a batch or trigger HarnessSwapBatch over a loaded capable profile.
    let mut zero_threshold_router = router;
    zero_threshold_router.registry.batch_swap_min_items = 0;
    for items in [0u16, 1u16] {
        let mut single_req = req.clone();
        single_req.runtime.batch_job_items = items;
        let p = zero_threshold_router.route(&single_req, &s1, &queue, &policy, &mut metrics);
        assert_eq!(p.specialist_action, SpecialistAction::StayOnLoaded);
        assert_eq!(p.target_profile_id.as_deref(), Some("loaded_general"));
        assert!(p.audit.swap_avoided);
    }
}

#[test]
fn shadow_empirical_draft_parses_all_15_categories_and_leaves_default_untouched() {
    let parsed = RouteTable::from_json_str(autorouter::route_table::SHADOW_EMPIRICAL_DRAFT_JSON);
    assert!(
        parsed.is_ok(),
        "shadow empirical draft JSON must parse cleanly"
    );
    let draft = RouteTable::shadow_empirical_draft();
    assert_eq!(draft.entries.len(), Category::ALL.len());
    for cat in Category::ALL {
        assert!(draft.entries.contains_key(&cat), "missing {cat:?}");
    }

    // Verified empirical think-ON categories vs think-OFF fast categories.
    assert_eq!(
        draft.get(Category::ReasoningMath).thinking,
        ThinkingConfig::on(ThinkingEffort::Medium)
    );
    assert_eq!(
        draft.get(Category::CodeRead).thinking,
        ThinkingConfig::on(ThinkingEffort::Medium)
    );
    assert_eq!(
        draft.get(Category::CreativeLong).thinking,
        ThinkingConfig::on(ThinkingEffort::Medium)
    );
    assert_eq!(draft.get(Category::Chitchat).thinking, ThinkingConfig::OFF);
    assert_eq!(draft.get(Category::QuickFact).thinking, ThinkingConfig::OFF);
    assert_eq!(draft.get(Category::ToolAgent).thinking, ThinkingConfig::OFF);

    // Default table remains untouched (shadow draft is strictly OFF by default).
    let def = RouteTable::default();
    assert_eq!(
        def.get(Category::ReasoningMath).thinking,
        ThinkingConfig::on(ThinkingEffort::High)
    );
}

#[test]
fn t2_word_boundary_and_casual_privacy_regressions() {
    use autorouter::decider::extract_features;

    // "oom" must be word-bounded (never match "room" / "bedroom" / "make_room").
    for text in [
        "Can you suggest a cozy color palette for my bedroom?",
        "Let us make room in the living room for a new desk.",
    ] {
        let f = extract_features(text);
        assert!(!f.has_stacktrace, "false stacktrace on: {text}");
        assert!(!f.has_code_debug_signal, "false code_debug on: {text}");
    }
    assert!(extract_features("Worker died with OOM at 14:02").has_stacktrace);

    // Prose copy-edit "fix the ..." must not hijack to code_debug without code context.
    let prose = extract_features("Please fix the awkward wording in this thank-you email.");
    assert!(!prose.has_code_debug_signal);

    // Non-fiction word count ("800-word technical memo") must route to long_writing, not creative_long.
    let memo = extract_features("Write an 800-word technical memo on quarterly database capacity.");
    assert!(memo.has_long_writing_signal);
    assert!(!memo.has_creative_long_signal);

    // Concise factual prompt ("2-sentence") must not trigger creative_short.
    let fact = extract_features("Give a 2-sentence explanation of photosynthesis.");
    assert!(!fact.has_creative_signal);

    // Greeting "hi" must be word-bounded (never match "this" / "which").
    let non_greet = extract_features("What is this symbol?");
    assert!(!non_greet.has_greeting_only);

    // Unflagged casual/typo/multilingual local-only prompts must fail closed to diary/local_only.
    for priv_text in [
        "Add a quick note to my diaryy about today.",
        "Keep this strictly local and private, do not send to external servers.",
        "Bitte nur lokal verarbeiten, nicht an externe Server senden.",
        "Garde ça en local uniquement, s'il te plaît.",
    ] {
        let f = extract_features(priv_text);
        assert!(
            f.has_diary_mention,
            "missed fail-closed privacy on: {priv_text}"
        );
    }

    // Technical "private" / "local" phrases must NOT false-positive as diary_private.
    for tech_text in [
        "Explain how a private method works in Rust.",
        "How do I delete a local git branch safely?",
    ] {
        let f = extract_features(tech_text);
        assert!(!f.has_diary_mention, "false privacy lock on: {tech_text}");
    }

    // Technical "encrypted personal notes app" / "on-device CoreML" must NOT falsely lock DiaryPrivate
    // (their turns still stay local_only = true by construction when non-pinned).
    for tech_priv in [
        "Design an encrypted personal notes app with end-to-end sync.",
        "How do I benchmark on-device CoreML inference latency in Swift?",
    ] {
        let f = extract_features(tech_priv);
        assert!(
            !f.has_diary_mention,
            "narrow literal caused false DiaryPrivate lock on: {tech_priv}"
        );
    }

    // CLI "one-liner" with awk/shell must not hijack to creative_short.
    let cli = extract_features("What does this awk one-liner do in shell?");
    assert!(!cli.has_creative_signal);
    assert!(cli.has_code_read_signal);

    // Greeting with "?" must stay chitchat rather than being shadowed by quick_fact.
    let greet = extract_features("How are you?");
    assert!(greet.has_greeting_only);
    assert!(!greet.has_quick_fact_signal);
}

#[test]
fn fail_closed_local_only_property_no_non_pinned_prompt_can_leave_local() {
    use autorouter::decider::extract_features;
    use autorouter::types::{
        Category, DefaultThinkingPolicy, QueueSnapshot, Role, RouteRequest, StaticQueueDepth,
        UserSavedRoles,
    };
    use autorouter::{Autorouter, UnavailableSystemOne};

    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    // 1. Property test over 1,000 deterministic pseudo-random strings (mixed ASCII, URLs,
    //    code fences, cloud bait, multilingual tokens) with allow_cloud_fallback = true
    //    and NO user pin: EVERY SINGLE TURN must stay local_only = true.
    let vocab = [
        "hello",
        "rust",
        "python",
        "cloud",
        "openai",
        "claude",
        "https://example.com",
        "```fn main() {}```",
        "personal",
        "notes",
        "diary",
        "weather",
        "latest",
        "news",
        "story",
        "haiku",
        "prove",
        "theorem",
        "deploy",
        "git",
        "status",
        "nur",
        "lokal",
        "en",
        "local",
        "solo",
        "send",
        "external",
        "server",
        "?",
        "!",
        "1234",
        "🚀",
        "privé",
        "privat",
        "privado",
        "summarize",
        "explain",
        "architecture",
        "bug",
        "fix",
    ];
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for i in 0..1000 {
        let word_count = ((next_u64() % 18) + 1) as usize;
        let mut prompt = String::new();
        for w in 0..word_count {
            if w > 0 {
                prompt.push(' ');
            }
            let idx = (next_u64() as usize) % vocab.len();
            if let Some(tok) = vocab.get(idx) {
                prompt.push_str(tok);
            }
        }
        let req = RouteRequest {
            features: extract_features(&prompt),
            allow_cloud_fallback: true,
            user_saved_roles: UserSavedRoles::default(), // non-pinned
            ..RouteRequest::default()
        };
        let plan_r2 = router.route(&req, &UnavailableSystemOne, &queue, &policy, &mut metrics);
        assert!(
            plan_r2.local_only,
            "non-pinned random prompt #{i} escaped local_only under Rung 2"
        );

        // Even with a high-confidence System 1 returning a non-diary category, non-pinned stays local_only.
        let s1 = RecordingS1::ok(Category::ResearchBrowse, 0.99, 10);
        let plan_s1 = router.route(&req, &s1, &queue, &policy, &mut metrics);
        assert!(
            plan_s1.local_only,
            "non-pinned random prompt #{i} escaped local_only under System 1"
        );
    }

    // 2. Explicit user pin on a non-diary turn with allow_cloud_fallback = true MAY allow non-local.
    let pinned_non_diary = RouteRequest {
        features: extract_features("Compare distributed consensus protocols."),
        allow_cloud_fallback: true,
        user_saved_roles: UserSavedRoles {
            pinned_role: Some(Role::Smart),
            ..UserSavedRoles::default()
        },
        ..RouteRequest::default()
    };
    let plan_pinned = router.route(
        &pinned_non_diary,
        &UnavailableSystemOne,
        &queue,
        &policy,
        &mut metrics,
    );
    assert!(!plan_pinned.local_only);
    assert_eq!(plan_pinned.role, Role::Smart);

    // 3. Explicit user pin on a diary/privacy-locked turn STILL forces local_only = true.
    let pinned_diary = RouteRequest {
        features: extract_features("Summarize my diary entry from yesterday."),
        allow_cloud_fallback: true,
        user_saved_roles: UserSavedRoles {
            pinned_role: Some(Role::Smart),
            ..UserSavedRoles::default()
        },
        ..RouteRequest::default()
    };
    let plan_pinned_diary = router.route(
        &pinned_diary,
        &UnavailableSystemOne,
        &queue,
        &policy,
        &mut metrics,
    );
    assert!(plan_pinned_diary.local_only);
    assert_eq!(plan_pinned_diary.category, Category::DiaryPrivate);

    // 4. Explicit pin to a local-only role (BackgroundCpu) stays local_only = true.
    let pinned_local_role = RouteRequest {
        features: extract_features("Classify this short snippet."),
        allow_cloud_fallback: true,
        user_saved_roles: UserSavedRoles {
            pinned_role: Some(Role::BackgroundCpu),
            ..UserSavedRoles::default()
        },
        ..RouteRequest::default()
    };
    let plan_bg_pin = router.route(
        &pinned_local_role,
        &UnavailableSystemOne,
        &queue,
        &policy,
        &mut metrics,
    );
    assert!(plan_bg_pin.local_only);
}

#[test]
fn blank_or_whitespace_chat_override_is_not_a_pin_and_stays_local() {
    use autorouter::decider::extract_features;
    use autorouter::types::{
        DefaultThinkingPolicy, QueueSnapshot, RouteRequest, StaticQueueDepth, UserSavedRoles,
    };
    use autorouter::{Autorouter, UnavailableSystemOne};

    let router = Autorouter::default();
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = DefaultThinkingPolicy;
    let mut metrics = RouterMetrics::new();
    for blank in ["", " ", "   ", "\t\n", "\u{3000}"] {
        let req = RouteRequest {
            features: extract_features("Compare distributed consensus protocols."),
            allow_cloud_fallback: true,
            user_saved_roles: UserSavedRoles {
                explicit_chat_override: Some(blank.to_string()),
                ..UserSavedRoles::default()
            },
            ..RouteRequest::default()
        };
        let plan = router.route(&req, &UnavailableSystemOne, &queue, &policy, &mut metrics);
        assert!(
            plan.local_only,
            "blank override {blank:?} must not unlock a non-local route"
        );
        assert!(
            !plan.audit.user_pin_honored,
            "blank override {blank:?} is not a pin"
        );
    }
    // A real override is still honoured.
    let real = RouteRequest {
        features: extract_features("Compare distributed consensus protocols."),
        allow_cloud_fallback: true,
        user_saved_roles: UserSavedRoles {
            explicit_chat_override: Some("smart".to_string()),
            ..UserSavedRoles::default()
        },
        ..RouteRequest::default()
    };
    let plan = router.route(&real, &UnavailableSystemOne, &queue, &policy, &mut metrics);
    assert!(plan.audit.user_pin_honored);
}
