//! Autorouter v2.1 — Unified Harness Router & Specialist Arbiter.
//!
//! Gated behind `AutorouterConfig::enabled` (`autoRouterV2`, default **OFF**).
//! Consumes L2's `QueueDepthProvider` and `ThinkingPolicyProvider` via traits so there is
//! zero file overlap with L2's router priority queue and fast-thinking front rule.
//!
//! Hard invariants:
//! 1. Zero hard-coded model names in code (roles, tiers, capabilities, and config profiles only).
//! 2. `diary_private` / sealed / local-only turns ALWAYS fail closed to `local_only = true`
//!    even during a complete System 1 outage.
//! 3. User-saved role pins ALWAYS win.
//! 4. Every fallback is counted and alertable (zero silent fallback).
//! 5. System 1 classifier calls run with `enable_thinking: false` independently of role defaults
//!    and model IDs, with a measured-p95 deadline.
//! 6. Telemetry and audit records are strictly counts & enum codes — never raw turn text.

pub mod attention;
pub mod cost_model;
pub mod decide_speak;
pub mod decider;
pub mod gate_adapter;
pub mod handover;
pub mod memory_identity;
pub mod mind;
pub mod mode_switch;
pub mod npu_tool_gate;
pub mod route_table;
pub mod shadow;
pub mod telemetry;
pub mod tick;
pub mod types;
pub mod watchdog;

use crate::cost_model::{
    arbitrate_placement, priority_for_caller, MachineRegistry, PlacementInput,
};
use crate::decider::{evaluate_rung0, rung2_score, rung3_static_fallback, rung4_default_category};
use crate::route_table::RouteTable;
use crate::telemetry::{TelemetrySink, TurnTelemetryRecord};
use crate::types::{
    Capability, Category, ClassifierCallParams, QueueDepthProvider, ReasonCode, Role, RouteAudit,
    RouteRequest, Rung, S1Error, SystemOneClassifier, ThinkingConfig, ThinkingPolicyProvider,
    ToolGroup, ToolsPlan, TurnPlan,
};
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// Feature-flag & threshold configuration for Autorouter v2.1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutorouterConfig {
    /// Master feature flag (`autoRouterV2`). Default: `false` (OFF until PR 5 switch-on).
    pub enabled: bool,
    /// Minimum System 1 classifier confidence required to accept Rung 1 (default: `0.60`).
    pub s1_min_confidence: f32,
    /// Calibrated NPU web/tool gating policy (`NOEVIA_NPU_TOOL_GATE_V1`, default: `false`).
    #[serde(default)]
    pub npu_tool_gate_v1: bool,
}

impl Default for AutorouterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            s1_min_confidence: 0.60,
            npu_tool_gate_v1: false,
        }
    }
}

/// A no-op `SystemOneClassifier` representing an unreachable/down System 1 endpoint.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableSystemOne;

impl SystemOneClassifier for UnavailableSystemOne {
    fn classify(
        &self,
        _req: &RouteRequest,
        _params: ClassifierCallParams,
    ) -> Result<crate::types::S1Classification, S1Error> {
        Err(S1Error::Unavailable)
    }
}

/// Core Autorouter v2.1 engine.
#[derive(Debug, Clone)]
pub struct Autorouter {
    pub config: AutorouterConfig,
    pub route_table: RouteTable,
    pub registry: MachineRegistry,
}

impl Default for Autorouter {
    fn default() -> Self {
        Self::new(
            AutorouterConfig::default(),
            RouteTable::default(),
            MachineRegistry::default(),
        )
    }
}

impl Autorouter {
    #[must_use]
    pub const fn new(
        config: AutorouterConfig,
        route_table: RouteTable,
        registry: MachineRegistry,
    ) -> Self {
        Self {
            config,
            route_table,
            registry,
        }
    }

    /// Returns true if `autoRouterV2` is enabled in config.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    /// Route a single turn through Rung 0 -> Rung 1 -> Rung 2 -> Rung 3 -> Rung 4,
    /// apply L2's `ThinkingPolicyProvider`, arbitrate machine/specialist placement,
    /// and emit a counts-only `RouteAudit` to `telemetry`.
    pub fn route<S1, Q, TP, T>(
        &self,
        req: &RouteRequest,
        s1: &S1,
        queue_provider: &Q,
        thinking_policy: &TP,
        telemetry: &mut T,
    ) -> TurnPlan
    where
        S1: SystemOneClassifier,
        Q: QueueDepthProvider,
        TP: ThinkingPolicyProvider,
        T: TelemetrySink,
    {
        let start = Instant::now();
        let rung0 = evaluate_rung0(req);

        // Determine category + rung + reason code (model classifier first; keywords last).
        let (
            category,
            rung,
            reason_code,
            s1_failure_reason,
            fallback_from,
            s1_attempted,
            s1_latency_ms,
            s1_timed_out,
        ) = if let Some(forced_cat) = rung0.forced_category {
            let reason = rung0.reason.unwrap_or(ReasonCode::Rung0DiaryLocalLock);
            (
                forced_cat,
                Rung::Rung0,
                reason,
                None,
                None,
                false,
                None,
                false,
            )
        } else {
            // Rung 1: System 1 CPU classifier with thinking strictly OFF & measured-p95 deadline.
            let deadline_ms = telemetry.current_s1_deadline_ms();
            let params = ClassifierCallParams::thinking_off(deadline_ms);
            match s1.classify(req, params) {
                Ok(cls) if cls.latency_ms > params.deadline_ms => {
                    let s1_rc = ReasonCode::Rung2S1Timeout;
                    let (cat, r, rc) = fallback_after_s1(req, s1_rc);
                    (
                        cat,
                        r,
                        rc,
                        Some(s1_rc),
                        Some(Rung::Rung1),
                        true,
                        Some(cls.latency_ms),
                        true,
                    )
                }
                Ok(cls) if cls.confidence >= self.config.s1_min_confidence => (
                    cls.category,
                    Rung::Rung1,
                    ReasonCode::Rung1S1Ok,
                    None,
                    None,
                    true,
                    Some(cls.latency_ms),
                    false,
                ),
                Ok(cls) => {
                    let s1_rc = ReasonCode::Rung2S1LowConf;
                    let (cat, r, rc) = fallback_after_s1(req, s1_rc);
                    (
                        cat,
                        r,
                        rc,
                        Some(s1_rc),
                        Some(Rung::Rung1),
                        true,
                        Some(cls.latency_ms),
                        false,
                    )
                }
                Err(err) => {
                    let timed_out = err == S1Error::Timeout;
                    let s1_rc = err.to_reason_code();
                    let (cat, r, rc) = fallback_after_s1(req, s1_rc);
                    (
                        cat,
                        r,
                        rc,
                        Some(s1_rc),
                        Some(Rung::Rung1),
                        true,
                        None,
                        timed_out,
                    )
                }
            }
        };

        // Fail-closed privacy invariant BY CONSTRUCTION:
        // `local_only` is ALWAYS `true` unless the user explicitly pinned/overrode a non-local
        // route for this turn AND cloud fallback is allowed AND no Rung 0 privacy lock fired.
        // Phrase rules may only ADD privacy (DiaryPrivate / privacy_locked), never remove local_only.
        let privacy_locked = rung0.local_only_locked || category == Category::DiaryPrivate;
        let final_category = if rung0.local_only_locked && category != Category::DiaryPrivate {
            if req.project.is_diary
                || req.project.is_diary_tainted
                || req.features.has_diary_mention
            {
                Category::DiaryPrivate
            } else {
                category
            }
        } else {
            category
        };

        let mut entry = self.route_table.get(final_category);

        // Rung 0 user pin ALWAYS wins for logical role.
        let mut user_pin_honored = false;
        if let Some(pinned) = rung0.user_pin_role {
            entry.role = pinned;
            user_pin_honored = true;
        } else if req.user_saved_roles.has_explicit_chat_override() {
            user_pin_honored = true;
        }

        let user_explicitly_allowed_non_local =
            req.allow_cloud_fallback && user_pin_honored && entry.role != Role::BackgroundCpu;
        let local_only = privacy_locked || !user_explicitly_allowed_non_local;

        // Enforce required capabilities (add Vision / LocalOnly as needed).
        if rung0.force_vision && !entry.required_caps.contains(&Capability::Vision) {
            entry.required_caps.push(Capability::Vision);
        }
        if local_only && !entry.required_caps.contains(&Capability::LocalOnly) {
            entry.required_caps.push(Capability::LocalOnly);
        }

        // Privacy tool fence: Diary/private turns may ONLY use DiaryOnly tools;
        // any other explicitly privacy-locked turn (e.g. local_only_policy) strips Web AND Full.
        let mut tools = entry.tools;
        if final_category == Category::DiaryPrivate {
            tools = ToolsPlan::scoped(vec![ToolGroup::DiaryOnly]);
        } else if privacy_locked {
            tools.allowed_groups.retain(|g| {
                matches!(
                    g,
                    ToolGroup::Code | ToolGroup::Rag | ToolGroup::DiaryOnly | ToolGroup::FileShell
                )
            });
            tools.enabled = !tools.allowed_groups.is_empty();
        }

        // Consume L2's ThinkingPolicyProvider overlay (never reimplement L2's policy).
        let overlay = thinking_policy.overlay_for(entry.role, final_category);
        let mut thinking = entry.thinking;
        if overlay.force_off_roles.contains(&entry.role) {
            thinking = ThinkingConfig::OFF;
        } else if let Some(cap_effort) = overlay.max_effort_override {
            let capped = thinking.effort.min(cap_effort);
            thinking = ThinkingConfig::on(capped);
        }

        // Context budget scales up if history + docs exceed default budget (clamped at 262_144).
        let needed_ctx = req
            .history
            .history_tokens
            .saturating_add(req.features.est_tokens)
            .saturating_add(req.attachments.total_doc_tokens_est)
            .saturating_add(entry.max_tokens);
        let context_budget = entry.context_budget.max(needed_ctx).min(262_144);

        // Consume L2's QueueDepthProvider snapshot & arbitrate machine/specialist placement.
        let queue = queue_provider.snapshot();
        let queue_priority = priority_for_caller(req.caller_class);
        let placement = arbitrate_placement(
            &self.registry,
            PlacementInput {
                req,
                category: final_category,
                tier: entry.tier,
                required_caps: &entry.required_caps,
                expected_out_tokens: entry.expected_out_tokens,
                local_only,
                queue,
            },
        );

        let final_role = if placement.device_plane == crate::types::DevicePlane::CpuFast
            && !user_pin_honored
            && req.caller_class == crate::types::CallerClass::BackgroundJob
        {
            Role::BackgroundCpu
        } else {
            entry.role
        };

        let elapsed_us = u32::try_from(start.elapsed().as_micros()).unwrap_or(u32::MAX);
        let final_reason = if user_pin_honored && rung == Rung::Rung0 {
            ReasonCode::Rung0UserPin
        } else {
            reason_code
        };

        telemetry.record_turn(TurnTelemetryRecord {
            category: final_category,
            rung,
            reason: final_reason,
            fallback_from,
            s1_attempted,
            s1_latency_ms,
            s1_timed_out,
            swap_avoided: placement.swap_avoided,
        });

        TurnPlan {
            category: final_category,
            role: final_role,
            tier: entry.tier,
            capability_req: entry.required_caps,
            thinking,
            context_budget,
            tools,
            device_plane: placement.device_plane,
            target_machine_id: placement.target_machine_id,
            target_profile_id: placement.target_profile_id,
            local_only,
            speculative_draft: entry.speculative_draft,
            max_tokens: entry.max_tokens,
            queue_priority,
            specialist_action: placement.specialist_action,
            est_ttft_s: placement.est_ttft_s,
            est_total_s: placement.est_total_s,
            audit: RouteAudit {
                rung,
                reason_code: final_reason,
                s1_failure_reason,
                s1_latency_ms,
                total_latency_us: elapsed_us,
                swap_avoided: placement.swap_avoided,
                fallback_occurred: fallback_from.is_some(),
                user_pin_honored,
                privacy_locked_local: privacy_locked,
            },
        }
    }
    /// Route a single turn and, when `self.config.npu_tool_gate_v1` is `true`, apply the
    /// `#4308` calibrated NPU web/tool gating policy to `TurnPlan::tools`.
    ///
    /// When `self.config.npu_tool_gate_v1` is `false` (default OFF), returns the exact
    /// byte-identical `TurnPlan` from [`Self::route`] and `None` without consulting `npu_signals`.
    #[allow(clippy::too_many_arguments)]
    pub fn route_with_npu_tool_gate<S1, Q, TP, T>(
        &self,
        req: &RouteRequest,
        s1: &S1,
        queue_provider: &Q,
        thinking_policy: &TP,
        telemetry: &mut T,
        npu_signals: Option<&crate::npu_tool_gate::NpuToolGateSignals>,
        message: &str,
    ) -> (TurnPlan, Option<crate::npu_tool_gate::NpuToolGateDecision>)
    where
        S1: SystemOneClassifier,
        Q: QueueDepthProvider,
        TP: ThinkingPolicyProvider,
        T: TelemetrySink,
    {
        let mut plan = self.route(req, s1, queue_provider, thinking_policy, telemetry);
        if !self.config.npu_tool_gate_v1 {
            return (plan, None);
        }
        let is_diary_or_local_only = req.project.is_diary
            || req.project.is_diary_tainted
            || req.features.has_diary_mention
            || req.project.local_only_policy
            || plan.category == Category::DiaryPrivate;
        let decision = crate::npu_tool_gate::apply_npu_tool_gate_to_plan(
            &mut plan,
            true,
            npu_signals,
            message,
            is_diary_or_local_only,
            req.caller_class,
        );
        (plan, decision)
    }
}

fn fallback_after_s1(req: &RouteRequest, s1_reason: ReasonCode) -> (Category, Rung, ReasonCode) {
    if let Some((cat, _score)) = rung2_score(req) {
        return (cat, Rung::Rung2, s1_reason);
    }
    if let Some(cat) = rung3_static_fallback(req) {
        return (cat, Rung::Rung3, ReasonCode::Rung3DeciderErr);
    }
    let floor_cat = rung4_default_category(req.user_saved_roles.default_role);
    (floor_cat, Rung::Rung4, ReasonCode::Rung4StaticNoMatch)
}
