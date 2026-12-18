//! Wave 4 Mechanic 3: Attention Budget & Waiting Room — Server Integration & NPU Hook.
//!
//! Hard invariants:
//! - Default OFF behind strict admin switch `NOEVIA_ATTENTION_WAITING_ROOM_V1=1` (verified
//!   startup constants digest against embedded `tools/attention-waiting-room/attention_parity.json`).
//!   When OFF: ZERO behavior change, ZERO SQLite DDL, ZERO reads/writes, 404 on waiting-room routes.
//! - Optional resident NPU decision brain hook behind strict switch `NOEVIA_NPU_ATTENTION_HOOK_V1=1`
//!   (default OFF, requires `NOEVIA_ATTENTION_WAITING_ROOM_V1=1`). Enforces `resident == true`,
//!   `autoload == false`, `latency_ms <= 150 ms`, canonical Rust Diary guard BEFORE call, and
//!   bounded tie-break adjustment that can NEVER bypass quiet hours, interruption cap, or privacy.
//! - Owner-started actions (manual runs, owner-started `#4245` approval cards, `POST .../promote`,
//!   `dismiss`, `defer`) are NEVER hidden in the Waiting Room or blocked by interruption budget.
//! - Background self-initiated approval proposals (from `rhythm_tick` / Decide-Then-Speak) park in
//!   the Waiting Room when quiet hours, daily/gap interruption cap, attention cap, or promise cap
//!   applies (Decision A5); promoting one opens a REAL user-scoped approval card + execution waiter.
//! - All quiet-hours calculations evaluate in the owner's configured IANA local timezone (`owner_tz`).
//! - All user-visible text is built strictly from deterministic templates / receipts (never free LLM).

use crate::agents_runner::Service;
use autorouter::attention::{
    can_admit_from_waiting_room, effective_max_load_milli, evaluate_attention_gate,
    evaluate_npu_priority_hint, format_morning_brief_waiting_line, is_quiet_minute,
    kind_weight_milli, kind_wire, next_slot_at_ms, parse_kind_wire,
    render_waiting_room_promoted_feed_markdown, select_waiting_room_offer,
    verify_compiled_constants, verify_text_non_diary, AttentionAction, AttentionBudgetConfig,
    AttentionError, AttentionGateInput, DeferredReason, NpuAttentionSignals, WaitingOfferCandidate,
    ADMIT_RATIO_MILLI, BASE_MAX_LOAD_MILLI, HOUR_MS, MAX_TELEMETRY_BYTES, URGENT_DEDUP_WINDOW_SECS,
};
use autorouter::handover::SessionPrivacy;
use autorouter::mind::MindItemKind;
use chrono::{Datelike as _, Timelike as _};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use server_agents::waiting_room::{
    FadeReport, NewWaitingRoomItem, WaitingRoomItem, WaitingRoomTransition,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Injectable resident NPU decision brain advisor hook (`docs/spec-npu-decision-brain.md`).
///
/// Implementations must NEVER evict GPU weights or pass `autoload = true` and must fail closed
/// to `None` on timeout (`> 150 ms`) or non-resident router state.
pub trait NpuAttentionAdvisor: Send + Sync {
    fn advise(&self, family: &str, kind: &str, title: &str) -> Option<NpuAttentionSignals>;
}

/// Sanitized deferred tool-approval proposal persisted inside `agent_waiting_room.action_payload_json`
/// when a self-initiated background `Ask` parks in the Waiting Room (Decision A5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredToolProposal {
    pub tool: String,
    pub args_json: String,
    pub loaded_model: String,
    pub reason: String,
}

/// Request to evaluate the Attention Budget & Waiting Room gate for a proactive candidate.
pub struct ProactiveGateRequest<'a> {
    pub user: &'a str,
    pub channel: &'a str,
    pub kind: MindItemKind,
    pub family: &'a str,
    pub target_id: &'a str,
    pub signature: &'a str,
    pub title: &'a str,
    pub summary: &'a str,
    pub priority: u8,
    pub is_owner_started: bool,
    pub is_urgent_integrity: bool,
    pub is_brief: bool,
    pub is_night_pass: bool,
    pub source_run_id: Option<&'a str>,
    pub action_payload_json: Option<&'a str>,
    pub now_ms: i64,
}

/// Outcome of `evaluate_and_apply_proactive_gate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProactiveGateOutcome {
    DeliverImmediate {
        reason: &'static str,
    },
    Deliver {
        counts_toward_budget: bool,
    },
    ParkedInWaitingRoom {
        item_id: String,
        reason: DeferredReason,
    },
    SuppressedDuplicateUrgent,
}

/// Outcome of owner-initiated `POST /api/agents/waiting-room/{id}/promote`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromoteOutcome {
    pub item_id: String,
    pub run_id: Option<String>,
    pub approval_id: Option<String>,
    pub feed_item_id: Option<String>,
}

/// Errors returned by Waiting Room owner actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitingActionError {
    FlagDisabled,
    NotFound,
    AlreadyDecided(String),
    DiaryForbidden,
    GovernanceDenied(&'static str),
    Unavailable(String),
}

/// DST-safe local minute of day (`0..1440`) in the owner's configured IANA timezone.
#[must_use]
pub fn local_minute_of_day_in_tz(now_ms: i64, tz: Tz) -> u16 {
    let dt = chrono::DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_else(chrono::Utc::now)
        .with_timezone(&tz);
    let _ = dt.ordinal();
    let hour = u16::try_from(dt.hour()).unwrap_or(12);
    let min = u16::try_from(dt.minute()).unwrap_or(0);
    hour.saturating_mul(60).saturating_add(min).min(1_439)
}

/// Map `server_agents::Settings` into `AttentionBudgetConfig`.
#[must_use]
pub fn budget_config_from_settings(s: &server_agents::Settings) -> AttentionBudgetConfig {
    AttentionBudgetConfig {
        base_max_load_milli: BASE_MAX_LOAD_MILLI,
        max_promises: s.max_promises,
        max_proactive_per_day: s.max_proactive_per_day,
        min_proactive_gap_secs: s.min_proactive_gap_secs,
        quiet_start_min: s.quiet_start_min,
        quiet_end_min: s.quiet_end_min,
        waiting_fade_hours: s.waiting_fade_hours,
    }
}

fn check_constants(svc: &Service) -> Result<(), AttentionError> {
    let _ = verify_compiled_constants()?;
    if let Some(h) = svc.tick_harness_arc() {
        let _ = h.attention_constants_digest()?;
    }
    Ok(())
}

fn current_fatigue_milli(svc: &Service) -> u32 {
    svc.tick_harness_arc()
        .map_or(0, |h| h.current_fatigue_milli())
}

/// Evaluate and atomically apply the coupled Cognitive Attention Cap + Owner Interruption Budget gate.
///
/// When `NOEVIA_ATTENTION_WAITING_ROOM_V1` is OFF, returns `DeliverImmediate` immediately with
/// ZERO SQLite DDL, ZERO reads, and ZERO writes.
pub fn evaluate_and_apply_proactive_gate(
    svc: &Service,
    privacy: SessionPrivacy,
    req: &ProactiveGateRequest<'_>,
) -> Result<ProactiveGateOutcome, AttentionError> {
    if !svc.attention_waiting_room_v1() {
        return Ok(ProactiveGateOutcome::DeliverImmediate { reason: "flag_off" });
    }
    check_constants(svc)?;

    // Canonical Rust Diary + control-char guard on optional deferred tool payload too.
    if let Some(payload) = req.action_payload_json {
        verify_text_non_diary(payload)?;
    }

    // Governance-first checks for autonomous background paths; owner-started actions are never gated.
    let settings = svc
        .store
        .settings(req.user)
        .map_err(|_| AttentionError::InvalidInput("settings_unavailable"))?;
    if !req.is_owner_started {
        let admin = svc
            .store
            .admin()
            .map_err(|_| AttentionError::InvalidInput("admin_unavailable"))?;
        if !admin.enabled || !admin.allows(req.user) {
            return Err(AttentionError::InvalidInput("governance_not_allowed"));
        }
        if settings.paused && !req.is_urgent_integrity {
            return Err(AttentionError::InvalidInput("user_paused"));
        }
    }

    let cfg = budget_config_from_settings(&settings);
    let budget = svc
        .store
        .proactive_budget_snapshot(req.user, req.now_ms)
        .map_err(|_| AttentionError::InvalidInput("budget_read_failed"))?;
    let mind_sum = svc
        .store
        .active_mind_summary(req.user)
        .map_err(|_| AttentionError::InvalidInput("mind_summary_failed"))?;
    let urgent_dup = if req.is_urgent_integrity && !req.signature.is_empty() {
        svc.store
            .urgent_signature_recently_alerted(
                req.user,
                req.signature,
                URGENT_DEDUP_WINDOW_SECS,
                req.now_ms,
            )
            .unwrap_or(false)
    } else {
        false
    };
    let local_min = local_minute_of_day_in_tz(req.now_ms, svc.owner_tz());
    let fatigue_milli = current_fatigue_milli(svc);

    let input = AttentionGateInput {
        kind: req.kind,
        title: req.title.to_owned(),
        summary: req.summary.to_owned(),
        family: req.family.to_owned(),
        target_id: req.target_id.to_owned(),
        signature: req.signature.to_owned(),
        is_owner_started: req.is_owner_started,
        is_urgent_integrity: req.is_urgent_integrity,
        urgent_sig_recently_alerted: urgent_dup,
        is_brief: req.is_brief,
        is_night_pass: req.is_night_pass,
        local_minute_of_day: local_min,
        now_ms: req.now_ms,
        used_in_last_24h: budget.used_in_last_24h,
        last_proactive_at_ms: budget.last_proactive_at_ms,
        active_load_milli: mind_sum.active_load_milli,
        open_promises: mind_sum.open_promises,
        fatigue_milli,
        item_weight_milli: Some(kind_weight_milli(req.kind)),
        config: cfg,
    };

    let dec = evaluate_attention_gate(privacy, &input)?;
    match dec.action {
        AttentionAction::DeliverImmediate => {
            if req.is_urgent_integrity {
                let _ = svc.store.record_proactive_delivery(
                    req.user,
                    req.channel,
                    req.family,
                    req.signature,
                    true,
                    false,
                    req.now_ms,
                );
            }
            Ok(ProactiveGateOutcome::DeliverImmediate { reason: dec.reason })
        }
        AttentionAction::SuppressDuplicateUrgent => {
            Ok(ProactiveGateOutcome::SuppressedDuplicateUrgent)
        }
        AttentionAction::Deliver => {
            svc.store
                .record_proactive_delivery(
                    req.user,
                    req.channel,
                    req.family,
                    req.signature,
                    false,
                    dec.counts_toward_budget,
                    req.now_ms,
                )
                .map_err(|_| AttentionError::InvalidInput("delivery_record_failed"))?;
            if dec.schedule_after_quiet_boost {
                if let Some(h) = svc.tick_harness_arc() {
                    h.schedule_after_quiet_boost(req.family, req.now_ms);
                }
            }
            Ok(ProactiveGateOutcome::Deliver {
                counts_toward_budget: dec.counts_toward_budget,
            })
        }
        AttentionAction::ParkWaitingRoom => {
            let reason = dec.deferred_reason.unwrap_or(DeferredReason::AttentionCap);
            let expires_at = req
                .now_ms
                .saturating_add(i64::from(cfg.waiting_fade_hours.max(1)) * HOUR_MS);
            let bounded_title = autorouter::decide_speak::clamp_chars(req.title.trim(), 120);
            let bounded_summary = autorouter::decide_speak::clamp_chars(req.summary.trim(), 400);
            let item_id = svc
                .store
                .insert_waiting_room_item(&NewWaitingRoomItem {
                    user_id: req.user,
                    channel: req.channel,
                    kind: kind_wire(req.kind),
                    family: req.family,
                    target_id: req.target_id,
                    signature: req.signature,
                    title: &bounded_title,
                    summary: &bounded_summary,
                    load_weight_milli: kind_weight_milli(req.kind),
                    priority: req.priority,
                    status: "waiting",
                    deferred_reason: Some(reason.as_str()),
                    source_run_id: req.source_run_id,
                    approval_id: None,
                    action_payload_json: req.action_payload_json,
                    created_at: req.now_ms,
                    expires_at,
                })
                .map_err(|_| AttentionError::InvalidInput("waiting_room_insert_failed"))?;
            if let Some(h) = svc.tick_harness_arc() {
                h.bump_attention_gen();
            }
            Ok(ProactiveGateOutcome::ParkedInWaitingRoom { item_id, reason })
        }
    }
}

/// Owner-initiated `POST /api/agents/waiting-room/{id}/promote`.
///
/// Bypasses the interruption budget and quiet hours because the owner explicitly asked.
/// Atomically claims the `waiting` item (`single-winner CAS` + `attention_flight`), opens a REAL
/// user-scoped approval card + execution waiter if it holds a deferred tool proposal (Decision A5),
/// or posts a deterministic template feed update otherwise. Reverts to `waiting` if dispatch fails.
pub async fn promote_waiting_room_item(
    svc: &Arc<Service>,
    user: &str,
    id: &str,
    now_ms: i64,
) -> Result<PromoteOutcome, WaitingActionError> {
    if !svc.attention_waiting_room_v1() {
        return Err(WaitingActionError::FlagDisabled);
    }
    check_constants(svc)
        .map_err(|_| WaitingActionError::Unavailable("constants_mismatch".into()))?;

    let flight = svc.tick_harness_arc().map(|h| h.attention_flight());
    let _flight_guard = match flight {
        Some(ref lock) => Some(lock.lock().await),
        None => None,
    };

    let svc_claim = Arc::clone(svc);
    let user_c = user.to_owned();
    let id_c = id.to_owned();
    let item = tokio::task::spawn_blocking(move || {
        svc_claim
            .store
            .transition_waiting_room_item(&user_c, &id_c, "promoted", now_ms)
    })
    .await
    .map_err(|_| WaitingActionError::Unavailable("join_failed".into()))?
    .map_err(|_| WaitingActionError::Unavailable("store_error".into()))?;

    let item = match item {
        WaitingRoomTransition::Transitioned(row) => *row,
        WaitingRoomTransition::NotFound => return Err(WaitingActionError::NotFound),
        WaitingRoomTransition::AlreadyDecided(st) => {
            return Err(WaitingActionError::AlreadyDecided(st));
        }
    };

    // Re-verify canonical Diary guard before surfacing anything.
    if verify_text_non_diary(&item.title).is_err() || verify_text_non_diary(&item.summary).is_err()
    {
        let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
        return Err(WaitingActionError::DiaryForbidden);
    }

    // If this Waiting Room item holds a deferred background tool approval proposal, open a REAL
    // user-scoped approval card + live approval-execute waiter!
    if let Some(ref payload_json) = item.action_payload_json {
        if verify_text_non_diary(payload_json).is_err() {
            let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
            return Err(WaitingActionError::DiaryForbidden);
        }
        let proposal: DeferredToolProposal = match serde_json::from_str(payload_json) {
            Ok(p) => p,
            Err(_) => {
                let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
                return Err(WaitingActionError::Unavailable(
                    "bad_proposal_payload".into(),
                ));
            }
        };
        let admin = svc
            .store
            .admin()
            .map_err(|_| WaitingActionError::Unavailable("admin_read_failed".into()))?;
        if !admin.enabled || !admin.allows(user) || !admin.task_tools_enabled {
            let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
            return Err(WaitingActionError::GovernanceDenied("tools_disabled"));
        }
        let Some(host) = svc.tool_host_arc() else {
            let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
            return Err(WaitingActionError::GovernanceDenied("no_tool_host"));
        };
        let resolved = host.resolve(user, &proposal.loaded_model, None).await;
        let user_dir = host.user_dir(user);
        let jargs = match js_json::wtf16::parse(&proposal.args_json) {
            Ok(v) => v,
            Err(_) => {
                let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
                return Err(WaitingActionError::Unavailable("bad_tool_args".into()));
            }
        };
        let route_kind = Service::approval_kind_for_route(resolved.routes.get(&proposal.tool));
        match svc
            .create_decide_approval_request(
                user,
                &item.channel,
                &item.family,
                &proposal.loaded_model,
                &proposal.tool,
                jargs,
                route_kind,
                user_dir,
                &proposal.reason,
                now_ms,
            )
            .await
        {
            Ok(Some((run_id, approval_id))) => {
                let _ = svc.store.record_waiting_room_promotion_link(
                    user,
                    id,
                    Some(&run_id),
                    Some(&approval_id),
                    None,
                );
                if let Some(h) = svc.tick_harness_arc() {
                    h.bump_attention_gen();
                }
                return Ok(PromoteOutcome {
                    item_id: item.id,
                    run_id: Some(run_id),
                    approval_id: Some(approval_id),
                    feed_item_id: None,
                });
            }
            Ok(None) => {
                let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
                return Err(WaitingActionError::GovernanceDenied("approval_unavailable"));
            }
            Err(_) => {
                let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
                return Err(WaitingActionError::Unavailable(
                    "approval_create_failed".into(),
                ));
            }
        }
    }

    // Plain deferred nudge/item: render deterministic template markdown and post directly to feed!
    let kind = parse_kind_wire(&item.kind).unwrap_or(MindItemKind::Want);
    let md = match render_waiting_room_promoted_feed_markdown(kind, &item.title, &item.summary) {
        Ok(m) => m,
        Err(_) => {
            let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
            return Err(WaitingActionError::DiaryForbidden);
        }
    };
    let body = json!({
        "markdown": md,
        "waiting_room_id": item.id,
        "deferred_reason": item.deferred_reason,
        "actor": "waiting_room_promote",
    });
    let svc_post = Arc::clone(svc);
    let user_p = user.to_owned();
    let chan_p = item.channel.clone();
    let title_p = item.title.clone();
    let feed_id = tokio::task::spawn_blocking(move || {
        svc_post.store.add_feed(
            &user_p,
            server_agents::NewFeed {
                run_id: None,
                kind: "update",
                channel: &chan_p,
                title: &title_p,
                body: &body,
            },
            now_ms,
        )
    })
    .await
    .map_err(|_| WaitingActionError::Unavailable("feed_join_failed".into()))?
    .map_err(|_| {
        let _ = svc.store.revert_waiting_room_promote(user, id, now_ms);
        WaitingActionError::Unavailable("feed_store_failed".into())
    })?;

    if let Some(h) = svc.tick_harness_arc() {
        h.bump_attention_gen();
    }
    Ok(PromoteOutcome {
        item_id: item.id,
        run_id: None,
        approval_id: None,
        feed_item_id: Some(feed_id),
    })
}

/// Owner-initiated `POST /api/agents/waiting-room/{id}/dismiss`.
///
/// Strictly user-scoped (`NotFound` -> 404 for another user's item); feeds a mild habituation
/// signal to Mechanic 1 so the dismissed idea is not immediately re-proposed.
pub fn dismiss_waiting_room_item(
    svc: &Service,
    user: &str,
    id: &str,
    now_ms: i64,
) -> Result<WaitingRoomItem, WaitingActionError> {
    if !svc.attention_waiting_room_v1() {
        return Err(WaitingActionError::FlagDisabled);
    }
    check_constants(svc)
        .map_err(|_| WaitingActionError::Unavailable("constants_mismatch".into()))?;
    match svc
        .store
        .transition_waiting_room_item(user, id, "dismissed", now_ms)
        .map_err(|_| WaitingActionError::Unavailable("store_error".into()))?
    {
        WaitingRoomTransition::Transitioned(row) => {
            if let Some(h) = svc.tick_harness_arc() {
                h.record_waiting_room_dismissal(&row.family, now_ms);
                h.bump_attention_gen();
            }
            Ok(*row)
        }
        WaitingRoomTransition::NotFound => Err(WaitingActionError::NotFound),
        WaitingRoomTransition::AlreadyDecided(st) => Err(WaitingActionError::AlreadyDecided(st)),
    }
}

/// Owner-initiated `POST /api/agents/waiting-room/{id}/defer`.
///
/// Refreshes the fade timer without promoting (`NotFound` -> 404 for another user's item).
pub fn defer_waiting_room_item(
    svc: &Service,
    user: &str,
    id: &str,
    extend_hours: Option<u16>,
    now_ms: i64,
) -> Result<WaitingRoomItem, WaitingActionError> {
    if !svc.attention_waiting_room_v1() {
        return Err(WaitingActionError::FlagDisabled);
    }
    check_constants(svc)
        .map_err(|_| WaitingActionError::Unavailable("constants_mismatch".into()))?;
    let hours = match extend_hours {
        Some(h) => h.clamp(1, 720),
        None => svc
            .store
            .settings(user)
            .map(|s| s.waiting_fade_hours)
            .unwrap_or(server_agents::DEFAULT_WAITING_FADE_HOURS),
    };
    match svc
        .store
        .defer_waiting_room_item(user, id, hours, now_ms)
        .map_err(|_| WaitingActionError::Unavailable("store_error".into()))?
    {
        WaitingRoomTransition::Transitioned(row) => {
            if let Some(h) = svc.tick_harness_arc() {
                h.bump_attention_gen();
            }
            Ok(*row)
        }
        WaitingRoomTransition::NotFound => Err(WaitingActionError::NotFound),
        WaitingRoomTransition::AlreadyDecided(st) => Err(WaitingActionError::AlreadyDecided(st)),
    }
}

/// Run the 72-hour natural fading pass (and 30-day archive prune) emitting ZERO notifications.
pub fn run_waiting_room_fade_pass(
    svc: &Service,
    user_filter: Option<&str>,
    now_ms: i64,
) -> Result<FadeReport, AttentionError> {
    if !svc.attention_waiting_room_v1() {
        return Ok(FadeReport::default());
    }
    check_constants(svc)?;
    let report = svc
        .store
        .fade_expired_waiting_room(user_filter, now_ms)
        .map_err(|_| AttentionError::InvalidInput("fade_failed"))?;
    if report.faded_count > 0 {
        if let Some(h) = svc.tick_harness_arc() {
            h.record_waiting_room_faded(u64::try_from(report.faded_count).unwrap_or(u64::MAX));
            h.bump_attention_gen();
        }
    }
    Ok(report)
}

/// Select the single highest-priority Waiting Room candidate eligible for automatic offer when
/// active load `< 75%` AND interruption budget has headroom.
///
/// Optionally consults the resident NPU decision brain hook ONLY when
/// `NOEVIA_NPU_ATTENTION_HOOK_V1=1` (default OFF) after canonical Rust Diary checks pass.
pub fn select_waiting_room_offer_for_user(
    svc: &Service,
    user: &str,
    is_night_pass: bool,
    now_ms: i64,
) -> Result<Option<WaitingRoomItem>, AttentionError> {
    if !svc.attention_waiting_room_v1() {
        return Ok(None);
    }
    check_constants(svc)?;
    let settings = svc
        .store
        .settings(user)
        .map_err(|_| AttentionError::InvalidInput("settings_unavailable"))?;
    let cfg = budget_config_from_settings(&settings);
    let budget = svc
        .store
        .proactive_budget_snapshot(user, now_ms)
        .map_err(|_| AttentionError::InvalidInput("budget_read_failed"))?;
    let mind_sum = svc
        .store
        .active_mind_summary(user)
        .map_err(|_| AttentionError::InvalidInput("mind_summary_failed"))?;
    let fatigue_milli = current_fatigue_milli(svc);
    let effective_cap = effective_max_load_milli(cfg.base_max_load_milli, fatigue_milli);
    let local_min = local_minute_of_day_in_tz(now_ms, svc.owner_tz());

    if !can_admit_from_waiting_room(mind_sum.active_load_milli, effective_cap) {
        return Ok(None);
    }

    let items = svc
        .store
        .list_waiting_room(user, "waiting", 64)
        .map_err(|_| AttentionError::InvalidInput("waiting_list_failed"))?;
    if items.is_empty() {
        return Ok(None);
    }

    let npu_on = svc.npu_attention_hook_v1();
    let advisor = if npu_on {
        svc.npu_attention_advisor_arc()
    } else {
        None
    };

    let mut candidates = Vec::with_capacity(items.len());
    for it in &items {
        // Canonical Rust Diary check BEFORE any optional NPU advisor call.
        if verify_text_non_diary(&it.title).is_err() || verify_text_non_diary(&it.summary).is_err()
        {
            continue;
        }
        let hint = if let Some(ref adv) = advisor {
            let sig = adv.advise(&it.family, &it.kind, &it.title);
            evaluate_npu_priority_hint(true, sig.as_ref())
        } else {
            0
        };
        candidates.push(WaitingOfferCandidate {
            id: it.id.clone(),
            kind: parse_kind_wire(&it.kind).unwrap_or(MindItemKind::Want),
            load_weight_milli: it.load_weight_milli,
            priority: it.priority,
            created_at_ms: it.created_at,
            npu_priority_hint: hint,
        });
    }

    let picked_id = select_waiting_room_offer(
        &candidates,
        mind_sum.active_load_milli,
        effective_cap,
        mind_sum.open_promises,
        cfg.max_promises,
        local_min,
        now_ms,
        budget.used_in_last_24h,
        budget.last_proactive_at_ms,
        is_night_pass,
        cfg,
    )
    .map(|c| c.id.clone());

    Ok(picked_id.and_then(|pid| items.into_iter().find(|it| it.id == pid)))
}

/// Build the `GET /api/agents/waiting-room` JSON payload (`spec §3.3`).
pub fn build_waiting_room_api_view(
    svc: &Service,
    user: &str,
    now_ms: i64,
) -> Result<Value, AttentionError> {
    check_constants(svc)?;
    let settings = svc
        .store
        .settings(user)
        .map_err(|_| AttentionError::InvalidInput("settings_unavailable"))?;
    let cfg = budget_config_from_settings(&settings);
    let budget = svc
        .store
        .proactive_budget_snapshot(user, now_ms)
        .map_err(|_| AttentionError::InvalidInput("budget_read_failed"))?;
    let mind_sum = svc
        .store
        .active_mind_summary(user)
        .map_err(|_| AttentionError::InvalidInput("mind_summary_failed"))?;
    let items = svc
        .store
        .list_waiting_room(user, "waiting", 64)
        .map_err(|_| AttentionError::InvalidInput("waiting_list_failed"))?;

    let fatigue_milli = current_fatigue_milli(svc);
    let cap_milli = effective_max_load_milli(cfg.base_max_load_milli, fatigue_milli);
    let tz = svc.owner_tz();
    let local_min = local_minute_of_day_in_tz(now_ms, tz);
    let quiet_active = is_quiet_minute(local_min, cfg.quiet_start_min, cfg.quiet_end_min);
    let next_slot = next_slot_at_ms(
        budget.used_in_last_24h,
        u32::from(cfg.max_proactive_per_day),
        budget.last_proactive_at_ms,
        budget.oldest_in_last_24h_ms,
        cfg.min_proactive_gap_secs,
        now_ms,
    );
    let pct_used = if cap_milli > 0 {
        (f64::from(mind_sum.active_load_milli) / f64::from(cap_milli) * 100.0).round()
    } else {
        100.0
    };

    let mut json_items = Vec::with_capacity(items.len());
    for it in &items {
        let age_ms = now_ms.saturating_sub(it.created_at).max(0);
        let rem_ms = it.expires_at.saturating_sub(now_ms).max(0);
        let age_hours = age_ms / HOUR_MS;
        let fades_in_hours = (rem_ms + HOUR_MS - 1) / HOUR_MS;
        json_items.push(json!({
            "id": it.id,
            "kind": it.kind,
            "family": it.family,
            "title": it.title,
            "summary": it.summary,
            "priority": it.priority,
            "load_weight": f64::from(it.load_weight_milli) / 1000.0,
            "deferred_reason": it.deferred_reason,
            "has_action_proposal": it.action_payload_json.is_some(),
            "age_hours": age_hours,
            "fades_in_hours": fades_in_hours,
            "created_at": it.created_at,
            "expires_at": it.expires_at,
        }));
    }

    Ok(json!({
        "attention": {
            "load": f64::from(mind_sum.active_load_milli) / 1000.0,
            "cap": f64::from(cap_milli) / 1000.0,
            "pct_used": pct_used,
            "promises_open": mind_sum.open_promises,
            "max_promises": cfg.max_promises,
            "admit_threshold": f64::from(ADMIT_RATIO_MILLI) / 1000.0,
            "can_admit": can_admit_from_waiting_room(mind_sum.active_load_milli, cap_milli),
            "faded_total": mind_sum.faded_total,
        },
        "interruption_budget": {
            "used_today": budget.used_in_last_24h,
            "daily_cap": cfg.max_proactive_per_day,
            "min_gap_secs": cfg.min_proactive_gap_secs,
            "next_slot_at_utc": next_slot,
            "quiet_hours_active": quiet_active,
            "quiet_start_min": cfg.quiet_start_min,
            "quiet_end_min": cfg.quiet_end_min,
            "owner_tz": tz.name(),
        },
        "npu_hook_enabled": svc.npu_attention_hook_v1(),
        "items": json_items,
    }))
}

/// Build Pino `v1`-compatible scrubbed read-only mind telemetry JSON (`< 16 KiB`, counts/IDs only,
/// zero raw Diary text — `spec §4`).
pub fn build_mind_telemetry_json(
    svc: &Service,
    user: &str,
    now_ms: i64,
) -> Result<Value, AttentionError> {
    check_constants(svc)?;
    let settings = svc
        .store
        .settings(user)
        .map_err(|_| AttentionError::InvalidInput("settings_unavailable"))?;
    let cfg = budget_config_from_settings(&settings);
    let budget = svc
        .store
        .proactive_budget_snapshot(user, now_ms)
        .map_err(|_| AttentionError::InvalidInput("budget_read_failed"))?;
    let mind_sum = svc
        .store
        .active_mind_summary(user)
        .map_err(|_| AttentionError::InvalidInput("mind_summary_failed"))?;
    let waiting = svc
        .store
        .list_waiting_room(user, "waiting", 64)
        .map_err(|_| AttentionError::InvalidInput("waiting_list_failed"))?;
    let active = svc
        .store
        .list_waiting_room(user, "active", 64)
        .map_err(|_| AttentionError::InvalidInput("active_list_failed"))?;

    let mut open_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for k in ["goal", "work_in_progress", "question", "want", "promise"] {
        open_counts.insert(k, 0);
    }
    for row in &active {
        if let Some(kind) = parse_kind_wire(&row.kind) {
            *open_counts.entry(kind_wire(kind)).or_insert(0) += 1;
        }
    }
    let loudest: Vec<String> = active.iter().take(5).map(|r| r.id.clone()).collect();
    let fatigue_milli = current_fatigue_milli(svc);
    let cap_milli = effective_max_load_milli(cfg.base_max_load_milli, fatigue_milli);
    let local_min = local_minute_of_day_in_tz(now_ms, svc.owner_tz());
    let quiet_active = is_quiet_minute(local_min, cfg.quiet_start_min, cfg.quiet_end_min);

    let payload = json!({
        "schema_version": 1,
        "loudest": loudest,
        "open": open_counts,
        "attention": {
            "load": f64::from(mind_sum.active_load_milli) / 1000.0,
            "cap": f64::from(cap_milli) / 1000.0,
            "promises_open": mind_sum.open_promises,
            "max_promises": cfg.max_promises,
            "admit_threshold": f64::from(ADMIT_RATIO_MILLI) / 1000.0,
            "faded_total": mind_sum.faded_total,
        },
        "waiting_room_count": waiting.len(),
        "interruption_budget": {
            "used_today": budget.used_in_last_24h,
            "daily_cap": cfg.max_proactive_per_day,
            "quiet_hours_active": quiet_active,
        },
    });
    let serialized = payload.to_string();
    if serialized.len() >= MAX_TELEMETRY_BYTES {
        return Err(AttentionError::InvalidInput("telemetry_exceeds_16kib"));
    }
    verify_text_non_diary(&serialized)?;
    Ok(payload)
}

/// Pure template 1-line Waiting Room summary for the 8:05 AM morning brief (`spec §3.2`).
/// Returns `None` when `NOEVIA_ATTENTION_WAITING_ROOM_V1` is OFF (zero DB access).
pub fn morning_brief_waiting_room_line(svc: &Service, user: &str, now_ms: i64) -> Option<String> {
    if !svc.attention_waiting_room_v1() {
        return None;
    }
    let items = svc.store.list_waiting_room(user, "waiting", 64).ok()?;
    if items.is_empty() {
        return None;
    }
    let oldest = items.iter().min_by_key(|i| i.created_at)?;
    let age_hours =
        u64::try_from(now_ms.saturating_sub(oldest.created_at).max(0) / HOUR_MS).unwrap_or(0);
    format_morning_brief_waiting_line(items.len(), Some(&oldest.title), age_hours)
        .ok()
        .flatten()
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod tests {
    use super::*;
    use crate::agents_runner::{BoxFut, Engine, Timing};
    use crate::agents_tools::{LivePolicy, ResolvedTaskTools, ToolHost, ToolOutput, ToolRoute};
    use crate::brain_harness::BrainHarnessState;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;

    fn make_service(
        dir: &std::path::Path,
        eng: Option<Arc<dyn Engine>>,
    ) -> (
        Arc<Service>,
        Arc<server_agents::Store>,
        Arc<BrainHarnessState>,
    ) {
        let store = Arc::new(server_agents::Store::open(dir).unwrap());
        store
            .update_admin(|a| {
                a.enabled = true;
                a.task_tools_enabled = true;
                a.allowed_users = vec!["qa-member".to_owned(), "qa-other".to_owned()];
            })
            .unwrap();
        let svc = Service::new(
            Arc::clone(&store),
            eng,
            Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let harness = Arc::new(BrainHarnessState::new(true));
        svc.set_tick_harness(Arc::clone(&harness));
        (svc, store, harness)
    }

    struct AskSearchEngine {
        step: AtomicUsize,
    }
    impl Engine for AskSearchEngine {
        fn models(&self) -> BoxFut<'_, Option<Vec<Value>>> {
            Box::pin(async {
                Some(vec![json!({
                    "id": "synth-model",
                    "status": { "value": "loaded" }
                })])
            })
        }
        fn complete(&self, body: Value, _timeout: Duration) -> BoxFut<'_, Result<Value, ()>> {
            let n = self.step.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n.is_multiple_of(2) {
                    Ok(json!({
                        "model": "synth-model",
                        "usage": { "prompt_tokens": 20, "completion_tokens": 20 },
                        "choices": [{
                            "message": {
                                "content": r#"{"decision":"run_tool_proposal","moves":[{"tool":"tavily_search","args":{"query":"rust"}}],"reason_code":"maintenance","rationale":"Check synthetic rust docs.","urgency":"normal"}"#
                            }
                        }]
                    }))
                } else {
                    let _ = body;
                    Ok(json!({
                        "model": "synth-model",
                        "usage": { "prompt_tokens": 20, "completion_tokens": 16 },
                        "choices": [{
                            "message": {
                                "content": r#"{"summary":"Queued for later.","claims":[{"move_index":0,"tool":"tavily_search","ok":false,"error_code":"parked_waiting_room","pending_approval_id":null}]}"#
                            }
                        }]
                    }))
                }
            })
        }
    }

    struct StubNetworkToolHost {
        executed: Arc<Mutex<Vec<(String, String)>>>,
    }
    impl ToolHost for StubNetworkToolHost {
        fn resolve<'a>(
            &'a self,
            _user: &'a str,
            _model_id: &'a str,
            project_id: Option<&'a str>,
        ) -> BoxFut<'a, ResolvedTaskTools> {
            let tool_val = js_json::wtf16::parse(
                r#"{"type":"function","function":{"name":"tavily_search","description":"synthetic tool","parameters":{"type":"object","properties":{}}}}"#,
            )
            .unwrap();
            let web_box = chat_prepare::toolboxes::Toolbox {
                id: "web-search".to_owned(),
                label: "web-search".to_owned(),
                source: "mcp".to_owned(),
                in_app: false,
                server: Some("tavily".to_owned()),
                tools: vec![tool_val],
                reads: vec!["tavily_search".to_owned()],
            };
            let resolved =
                crate::agents_tools::resolve_task_tools(&crate::agents_tools::ResolveInput {
                    boxes: vec![web_box],
                    writes: std::collections::HashSet::new(),
                    prefs: Some(server_account::ToolPrefs::default()),
                    tool_policies: Some(std::collections::HashMap::new()),
                    code_policy: crate::agents_tools::LivePolicy::default().code_policy,
                    template_allows_tools: true,
                    storage_tools_offered: false,
                    server_auth: Some(std::collections::HashMap::new()),
                    signed_in_servers: std::collections::HashSet::new(),
                    key_ready_servers: std::collections::HashSet::from(["tavily".to_owned()]),
                    project_id: project_id.map(str::to_owned),
                    project_toolboxes: Vec::new(),
                });
            Box::pin(async move { resolved })
        }
        fn policy_snapshot<'a>(
            &'a self,
            _user: &'a str,
            _project_id: Option<&'a str>,
        ) -> BoxFut<'a, LivePolicy> {
            Box::pin(async {
                LivePolicy {
                    tool_policies: Some(std::collections::HashMap::new()),
                    code_policy: code_actions::policy::Known::Profile(
                        code_actions::policy::Profile::default(),
                    ),
                    prefs: Some(server_account::ToolPrefs::default()),
                    storage_tools_offered: false,
                    server_auth: Some(std::collections::HashMap::new()),
                    signed_in_servers: std::collections::HashSet::new(),
                    key_ready_servers: std::collections::HashSet::from(["tavily".to_owned()]),
                    project_toolboxes: Vec::new(),
                }
            })
        }
        fn execute<'a>(
            &'a self,
            _user: &'a str,
            route: &'a ToolRoute,
            _project_id: Option<&'a str>,
            args: js_json::JValue,
            _stopped: Arc<dyn Fn() -> bool + Send + Sync>,
        ) -> BoxFut<'a, ToolOutput> {
            let name = route.name.clone();
            let arg_text = js_json::wtf16::stringify(&args).unwrap_or_default();
            let executed = Arc::clone(&self.executed);
            Box::pin(async move {
                executed.lock().unwrap().push((name, arg_text));
                ToolOutput::ok("Synthetic search completed.".to_owned())
            })
        }
        fn user_dir(&self, _user: &str) -> Option<std::path::PathBuf> {
            None
        }
    }

    #[tokio::test]
    async fn test_attention_flag_off_zero_behavior_and_zero_ddl() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, store, _harness) = make_service(dir.path(), None);
        assert!(!svc.attention_waiting_room_v1());
        assert!(!svc.npu_attention_hook_v1());

        let t0 = 1_766_500_000_000_i64;
        let req = ProactiveGateRequest {
            user: "qa-member",
            channel: "tasks",
            kind: MindItemKind::Want,
            family: "wiki_garden",
            target_id: "t1",
            signature: "sig-1",
            title: "Synthetic check",
            summary: "Should pass straight through with zero DDL when flag OFF.",
            priority: 50,
            is_owner_started: false,
            is_urgent_integrity: false,
            is_brief: false,
            is_night_pass: false,
            source_run_id: None,
            action_payload_json: None,
            now_ms: t0,
        };
        assert_eq!(
            evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::StandardLocal, &req).unwrap(),
            ProactiveGateOutcome::DeliverImmediate { reason: "flag_off" }
        );
        assert!(morning_brief_waiting_room_line(&svc, "qa-member", t0).is_none());
        assert_eq!(
            promote_waiting_room_item(&svc, "qa-member", "missing", t0).await,
            Err(WaitingActionError::FlagDisabled)
        );
        assert_eq!(
            dismiss_waiting_room_item(&svc, "qa-member", "missing", t0),
            Err(WaitingActionError::FlagDisabled)
        );
        assert_eq!(
            defer_waiting_room_item(&svc, "qa-member", "missing", None, t0),
            Err(WaitingActionError::FlagDisabled)
        );
        assert!(
            !store.has_waiting_room_tables().unwrap(),
            "flag OFF must create ZERO Waiting Room tables"
        );
        assert!(
            !store.has_attention_budget_columns().unwrap(),
            "flag OFF must run ZERO attention-budget ALTER TABLE DDL"
        );
    }

    #[tokio::test]
    async fn test_server_interruption_budget_daily_gap_and_owner_tz_quiet_hours() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, store, _harness) = make_service(dir.path(), None);
        svc.set_attention_waiting_room_v1(true);
        svc.set_owner_tz(chrono_tz::America::New_York);

        // Spec §5.1: 6 distinct candidates across 10 hours in America/New_York daytime (09:00..17:30 EST).
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-01-15T14:00:00Z") // 09:00 EST
            .unwrap()
            .timestamp_millis();
        let offsets_min: [i64; 6] = [0, 30, 125, 250, 380, 510];
        let mut outcomes = Vec::new();
        for (i, off) in offsets_min.iter().enumerate() {
            let req = ProactiveGateRequest {
                user: "qa-member",
                channel: "tasks",
                kind: MindItemKind::Want,
                family: "health_check",
                target_id: &format!("c{}", i + 1),
                signature: &format!("sig-{}", i + 1),
                title: &format!("Synthetic check {}", i + 1),
                summary: "Synthetic body.",
                priority: 50,
                is_owner_started: false,
                is_urgent_integrity: false,
                is_brief: false,
                is_night_pass: false,
                source_run_id: None,
                action_payload_json: None,
                now_ms: t0 + off * 60_000,
            };
            outcomes.push(
                evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::StandardLocal, &req)
                    .unwrap(),
            );
        }
        assert!(matches!(
            outcomes[0],
            ProactiveGateOutcome::Deliver {
                counts_toward_budget: true
            }
        ));
        assert!(matches!(
            outcomes[1],
            ProactiveGateOutcome::ParkedInWaitingRoom {
                reason: DeferredReason::InterruptionBudget,
                ..
            }
        ));
        assert!(matches!(
            outcomes[2],
            ProactiveGateOutcome::Deliver {
                counts_toward_budget: true
            }
        ));
        assert!(matches!(
            outcomes[3],
            ProactiveGateOutcome::Deliver {
                counts_toward_budget: true
            }
        ));
        assert!(matches!(
            outcomes[4],
            ProactiveGateOutcome::ParkedInWaitingRoom {
                reason: DeferredReason::InterruptionBudget,
                ..
            }
        ));
        assert!(matches!(
            outcomes[5],
            ProactiveGateOutcome::ParkedInWaitingRoom {
                reason: DeferredReason::InterruptionBudget,
                ..
            }
        ));
        assert_eq!(
            store
                .proactive_budget_snapshot("qa-member", t0 + 510 * 60_000)
                .unwrap()
                .used_in_last_24h,
            3
        );
        assert_eq!(
            store
                .list_waiting_room("qa-member", "waiting", 64)
                .unwrap()
                .len(),
            3
        );

        // Spec §5.2: Owner TZ quiet hours on a fresh day (22:31 EST, 01:45 EST, 07:59 EST all park as quiet_hours).
        for rfc3339 in [
            "2026-01-18T03:31:00Z", // 22:31 EST
            "2026-01-18T06:45:00Z", // 01:45 EST
            "2026-01-18T12:59:00Z", // 07:59 EST (daytime UTC, quiet EST!)
        ] {
            let ts = chrono::DateTime::parse_from_rfc3339(rfc3339)
                .unwrap()
                .timestamp_millis();
            let req = ProactiveGateRequest {
                user: "qa-member",
                channel: "tasks",
                kind: MindItemKind::Question,
                family: "wiki_garden",
                target_id: rfc3339,
                signature: rfc3339,
                title: "Quiet-hours check",
                summary: "Must park in Waiting Room.",
                priority: 40,
                is_owner_started: false,
                is_urgent_integrity: false,
                is_brief: false,
                is_night_pass: false,
                source_run_id: None,
                action_payload_json: None,
                now_ms: ts,
            };
            assert!(matches!(
                evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::StandardLocal, &req)
                    .unwrap(),
                ProactiveGateOutcome::ParkedInWaitingRoom {
                    reason: DeferredReason::QuietHours,
                    ..
                }
            ));
        }

        // Daytime local (17:30 EST = 22:30 UTC, quiet in UTC!) MUST deliver in America/New_York!
        let ts_daytime_est = chrono::DateTime::parse_from_rfc3339("2026-01-18T22:30:00Z")
            .unwrap()
            .timestamp_millis();
        let req_est = ProactiveGateRequest {
            user: "qa-member",
            channel: "tasks",
            kind: MindItemKind::Question,
            family: "wiki_garden",
            target_id: "est-day",
            signature: "est-day",
            title: "Afternoon EST check",
            summary: "17:30 local is daytime in America/New_York.",
            priority: 40,
            is_owner_started: false,
            is_urgent_integrity: false,
            is_brief: false,
            is_night_pass: false,
            source_run_id: None,
            action_payload_json: None,
            now_ms: ts_daytime_est,
        };
        assert!(matches!(
            evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::StandardLocal, &req_est)
                .unwrap(),
            ProactiveGateOutcome::Deliver { .. }
        ));

        // Night pass remains silent EVEN if quiet hours are manually disabled (0..0)!
        let mut s_no_quiet = store.settings("qa-member").unwrap();
        s_no_quiet.quiet_start_min = 0;
        s_no_quiet.quiet_end_min = 0;
        store
            .put_settings_with_flags("qa-member", &s_no_quiet, false, true)
            .unwrap();
        let night_req = ProactiveGateRequest {
            user: "qa-member",
            channel: "tasks",
            kind: MindItemKind::Want,
            family: "wiki_garden",
            target_id: "night-1",
            signature: "night-1",
            title: "Night pass",
            summary: "Must always stay silent.",
            priority: 40,
            is_owner_started: false,
            is_urgent_integrity: false,
            is_brief: false,
            is_night_pass: true,
            source_run_id: None,
            action_payload_json: None,
            now_ms: ts_daytime_est + 10_000_000,
        };
        assert!(matches!(
            evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::StandardLocal, &night_req)
                .unwrap(),
            ProactiveGateOutcome::ParkedInWaitingRoom {
                reason: DeferredReason::QuietHours,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn test_owner_approval_card_never_hidden_while_background_ask_parks_and_promote_executes()
    {
        let dir = tempfile::tempdir().unwrap();
        let eng: Arc<dyn Engine> = Arc::new(AskSearchEngine {
            step: AtomicUsize::new(0),
        });
        let (svc, store, harness) = make_service(dir.path(), Some(eng));
        let executed = Arc::new(Mutex::new(Vec::new()));
        svc.set_tool_host(Arc::new(StubNetworkToolHost {
            executed: Arc::clone(&executed),
        }));
        svc.set_attention_waiting_room_v1(true);
        svc.set_owner_tz(chrono_tz::America::New_York);

        // Exhaust daily interruption cap (3/3) AND enter quiet hours (01:45 EST).
        let t_quiet = chrono::DateTime::parse_from_rfc3339("2026-01-19T06:45:00Z") // 01:45 EST
            .unwrap()
            .timestamp_millis();
        for i in 0..3 {
            store
                .record_proactive_delivery(
                    "qa-member",
                    "tasks",
                    "health_check",
                    &format!("pre-{i}"),
                    false,
                    true,
                    t_quiet - (i + 1) * 7_500_000,
                )
                .unwrap();
        }

        // 1. Owner-started approval MUST deliver immediately (bypass cap + quiet hours, Decision A5)!
        let owner_req = ProactiveGateRequest {
            user: "qa-member",
            channel: "tasks",
            kind: MindItemKind::WorkInProgress,
            family: "owner_task",
            target_id: "owner-ask",
            signature: "owner-ask",
            title: "Owner approval card",
            summary: "Started by owner.",
            priority: 100,
            is_owner_started: true,
            is_urgent_integrity: false,
            is_brief: false,
            is_night_pass: false,
            source_run_id: None,
            action_payload_json: None,
            now_ms: t_quiet,
        };
        assert_eq!(
            evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::StandardLocal, &owner_req)
                .unwrap(),
            ProactiveGateOutcome::DeliverImmediate {
                reason: "owner_started"
            }
        );

        // 2. Self-initiated background Ask proposal from Decide-Then-Speak parks in Waiting Room!
        let cand = autorouter::decide_speak::DecideCandidate {
            family: "wiki_garden".to_owned(),
            target_id: "bg-ask".to_owned(),
            signature: "bg-ask".to_owned(),
            world_state_hash: "c".repeat(64),
            urgency: autorouter::decide_speak::DecisionUrgency::Normal,
            is_brief: false,
            is_routine_alert: false,
            quiet_hours: false, // let Phase B execute & hit Attention Budget A5 gate
            budget_cap_hit: false,
            has_new_external_event: false,
            proposed_rationale: "Background web search proposal".to_owned(),
            summary_facts: "Synthetic doc update.".to_owned(),
        };
        let out = crate::agents_decide::run_decide_execute_speak(
            &svc,
            &harness,
            true,
            "qa-member",
            "tasks",
            SessionPrivacy::StandardLocal,
            &cand,
            &[],
            true,
            t_quiet,
        )
        .await
        .unwrap();
        let rec = out.receipt.expect("receipt");
        assert!(
            rec.pending_approval_id.is_none(),
            "Decision A5: self-initiated background Ask must NOT push an approval card during quiet/cap"
        );
        assert_eq!(
            rec.move_results[0].error_code.as_deref(),
            Some("parked_waiting_room")
        );

        // Verify item is visibly queued in Waiting Room with action payload.
        let waiting = store.list_waiting_room("qa-member", "waiting", 64).unwrap();
        let proposal_item = waiting
            .iter()
            .find(|w| w.action_payload_json.is_some())
            .expect("background Ask proposal must be visibly queued in Waiting Room");
        assert_eq!(
            proposal_item.deferred_reason.as_deref(),
            Some("quiet_hours")
        );

        // 3. Owner promotes it even while cap is 3/3 and quiet hours active -> opens REAL approval card + executes!
        let promoted =
            promote_waiting_room_item(&svc, "qa-member", &proposal_item.id, t_quiet + 1_000)
                .await
                .expect("owner promote must bypass cap & quiet hours");
        let run_id = promoted.run_id.as_deref().expect("real run_id");
        let aid = promoted.approval_id.as_deref().expect("real approval_id");
        assert_eq!(
            svc.approval_kind("qa-member", aid),
            Some(crate::approval_registry::Kind::Network)
        );

        // Double-promote is prevented atomically (AlreadyDecided)!
        assert_eq!(
            promote_waiting_room_item(&svc, "qa-member", &proposal_item.id, t_quiet + 2_000).await,
            Err(WaitingActionError::AlreadyDecided("promoted".to_owned()))
        );

        // Cross-user approval is refused; owner approval REALLY executes tavily_search and terminates "done"!
        assert_eq!(svc.decide_approval("qa-other", aid, true), None);
        assert_eq!(
            svc.decide_approval("qa-member", aid, true),
            Some("approved")
        );
        let mut done = None;
        for _ in 0..50 {
            if let Some(r) = svc.decide_approval_receipt(aid) {
                done = Some(r);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let done = done.expect("promoted approval waiter must execute and finish");
        assert_eq!(done.terminal_state, "done");
        assert!(done.move_result.ok);
        assert_eq!(
            store.run("qa-member", run_id).unwrap().unwrap().state,
            "done"
        );
        assert!(executed
            .lock()
            .unwrap()
            .iter()
            .any(|(t, _)| t == "tavily_search"));
    }

    #[tokio::test]
    async fn test_waiting_room_api_view_cross_user_dismiss_defer_fade_brief_telemetry_and_diary() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, store, harness) = make_service(dir.path(), None);
        svc.set_attention_waiting_room_v1(true);
        svc.set_owner_tz(chrono_tz::America::New_York);

        let t0 = chrono::DateTime::parse_from_rfc3339("2026-01-20T06:00:00Z") // 01:00 EST (quiet)
            .unwrap()
            .timestamp_millis();

        // Diary items fail closed with ZERO rows written!
        let diary_req = ProactiveGateRequest {
            user: "qa-member",
            channel: "tasks",
            kind: MindItemKind::Want,
            family: "wiki_garden",
            target_id: "d1",
            signature: "d1",
            title: "Diary check",
            summary: "Read /var/lib/noevia-diary/today.md",
            priority: 50,
            is_owner_started: false,
            is_urgent_integrity: false,
            is_brief: false,
            is_night_pass: false,
            source_run_id: None,
            action_payload_json: None,
            now_ms: t0,
        };
        assert_eq!(
            evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::DiaryPrivate, &diary_req),
            Err(AttentionError::DiaryForbidden)
        );
        assert_eq!(
            evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::StandardLocal, &diary_req),
            Err(AttentionError::DiaryForbidden)
        );
        assert!(store
            .list_waiting_room("qa-member", "waiting", 64)
            .unwrap()
            .is_empty());

        // Park two valid synthetic items during quiet hours.
        let mut ids = Vec::new();
        for (i, title) in ["Check retrieval bench drift", "Update workspace index"]
            .iter()
            .enumerate()
        {
            let req = ProactiveGateRequest {
                user: "qa-member",
                channel: "tasks",
                kind: MindItemKind::Question,
                family: "wiki_garden",
                target_id: &format!("q-{i}"),
                signature: &format!("q-{i}"),
                title,
                summary: "Synthetic waiting item.",
                priority: 50,
                is_owner_started: false,
                is_urgent_integrity: false,
                is_brief: false,
                is_night_pass: false,
                source_run_id: None,
                action_payload_json: None,
                now_ms: t0 + i64::try_from(i).unwrap() * 60_000,
            };
            match evaluate_and_apply_proactive_gate(&svc, SessionPrivacy::StandardLocal, &req)
                .unwrap()
            {
                ProactiveGateOutcome::ParkedInWaitingRoom { item_id, reason } => {
                    assert_eq!(reason, DeferredReason::QuietHours);
                    ids.push(item_id);
                }
                other => panic!("expected ParkedInWaitingRoom, got {other:?}"),
            }
        }

        // API view returns both items with exact deferred_reason & fades_in_hours; telemetry < 16 KiB.
        let view = build_waiting_room_api_view(&svc, "qa-member", t0 + 18 * HOUR_MS).unwrap();
        assert_eq!(view["items"].as_array().unwrap().len(), 2);
        assert_eq!(view["items"][0]["deferred_reason"], "quiet_hours");
        assert_eq!(view["attention"]["admit_threshold"], 0.75);
        assert_eq!(view["npu_hook_enabled"], false);
        let telem = build_mind_telemetry_json(&svc, "qa-member", t0 + 18 * HOUR_MS).unwrap();
        assert_eq!(telem["waiting_room_count"], 2);
        assert!(telem.to_string().len() < MAX_TELEMETRY_BYTES);

        // Morning brief 1-line template summary.
        assert_eq!(
            morning_brief_waiting_room_line(&svc, "qa-member", t0 + 18 * HOUR_MS).as_deref(),
            Some("Waiting room: 2 queued (oldest: 'Check retrieval bench drift', 18h).")
        );

        // Cross-user isolation: qa-other receives NotFound on promote, dismiss, defer!
        assert_eq!(
            promote_waiting_room_item(&svc, "qa-other", &ids[0], t0 + 18 * HOUR_MS).await,
            Err(WaitingActionError::NotFound)
        );
        assert_eq!(
            dismiss_waiting_room_item(&svc, "qa-other", &ids[0], t0 + 18 * HOUR_MS),
            Err(WaitingActionError::NotFound)
        );
        assert_eq!(
            defer_waiting_room_item(&svc, "qa-other", &ids[0], Some(24), t0 + 18 * HOUR_MS),
            Err(WaitingActionError::NotFound)
        );

        // Dismiss item 0 -> removed cleanly and feeds habituation.
        let dismissed =
            dismiss_waiting_room_item(&svc, "qa-member", &ids[0], t0 + 18 * HOUR_MS).unwrap();
        assert_eq!(dismissed.status, "dismissed");

        // Natural 72h fade of untouched item 1: 71h59m stays waiting, 72h02m fades with ZERO notifications!
        assert_eq!(
            run_waiting_room_fade_pass(&svc, Some("qa-member"), t0 + 71 * HOUR_MS + 59 * 60_000)
                .unwrap()
                .faded_count,
            0
        );
        let feed_before = store.feed_since("qa-member", 0).unwrap().len();
        let faded =
            run_waiting_room_fade_pass(&svc, Some("qa-member"), t0 + 72 * HOUR_MS + 120_000)
                .unwrap();
        assert_eq!(faded.faded_count, 1);
        assert_eq!(store.feed_since("qa-member", 0).unwrap().len(), feed_before);
        assert_eq!(harness.readout_mind(0).unwrap().faded_total, 1);
    }

    #[tokio::test]
    async fn test_npu_attention_hook_default_off_and_bounded_offer_selection() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, store, _harness) = make_service(dir.path(), None);
        svc.set_attention_waiting_room_v1(true);
        svc.set_owner_tz(chrono_tz::America::New_York);

        struct SpyNpuAdvisor {
            calls: AtomicUsize,
            signals_a: Mutex<Option<NpuAttentionSignals>>,
            signals_b: Mutex<Option<NpuAttentionSignals>>,
        }
        impl NpuAttentionAdvisor for SpyNpuAdvisor {
            fn advise(
                &self,
                _family: &str,
                _kind: &str,
                title: &str,
            ) -> Option<NpuAttentionSignals> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if title.contains("Item B") {
                    self.signals_b.lock().unwrap().clone()
                } else {
                    self.signals_a.lock().unwrap().clone()
                }
            }
        }

        let spy = Arc::new(SpyNpuAdvisor {
            calls: AtomicUsize::new(0),
            signals_a: Mutex::new(Some(NpuAttentionSignals {
                resident: true,
                autoload: false,
                latency_ms: 15,
                stakes_index: 0,
                difficulty_index: 0,
                follow_up: 0.0,
            })),
            signals_b: Mutex::new(Some(NpuAttentionSignals {
                resident: true,
                autoload: false,
                latency_ms: 16,
                stakes_index: 3,
                difficulty_index: 4,
                follow_up: 0.9,
            })),
        });
        svc.set_npu_attention_advisor(Some(Arc::clone(&spy) as Arc<dyn NpuAttentionAdvisor>));

        let t_day = chrono::DateTime::parse_from_rfc3339("2026-01-20T16:00:00Z") // 11:00 EST
            .unwrap()
            .timestamp_millis();

        // Insert Item A (priority 52, older) and Item B (priority 50, newer) into Waiting Room.
        store
            .insert_waiting_room_item(&NewWaitingRoomItem {
                user_id: "qa-member",
                channel: "tasks",
                kind: "want",
                family: "wiki_garden",
                target_id: "a",
                signature: "a",
                title: "Item A",
                summary: "Older slightly higher base priority.",
                load_weight_milli: 400,
                priority: 52,
                status: "waiting",
                deferred_reason: Some("attention_cap"),
                source_run_id: None,
                approval_id: None,
                action_payload_json: None,
                created_at: t_day - 60_000,
                expires_at: t_day + 72 * HOUR_MS,
            })
            .unwrap();
        store
            .insert_waiting_room_item(&NewWaitingRoomItem {
                user_id: "qa-member",
                channel: "tasks",
                kind: "want",
                family: "wiki_garden",
                target_id: "b",
                signature: "b",
                title: "Item B",
                summary: "Higher NPU stakes item.",
                load_weight_milli: 400,
                priority: 50,
                status: "waiting",
                deferred_reason: Some("attention_cap"),
                source_run_id: None,
                approval_id: None,
                action_payload_json: None,
                created_at: t_day - 30_000,
                expires_at: t_day + 72 * HOUR_MS,
            })
            .unwrap();

        // 1. NPU hook default OFF: spy is NEVER called (0 calls), base priority picks Item A!
        assert!(!svc.npu_attention_hook_v1());
        let picked_off = select_waiting_room_offer_for_user(&svc, "qa-member", false, t_day)
            .unwrap()
            .expect("offer under 75% load");
        assert_eq!(picked_off.title, "Item A");
        assert_eq!(spy.calls.load(Ordering::SeqCst), 0);

        // 2. Enable NPU hook: daytime under 75% load uses bounded NPU tie-break (50+9=59 > 52-3=49 -> Item B)!
        svc.set_npu_attention_hook_v1(true);
        let picked_on = select_waiting_room_offer_for_user(&svc, "qa-member", false, t_day)
            .unwrap()
            .expect("offer with NPU hook");
        assert_eq!(picked_on.title, "Item B");
        assert_eq!(spy.calls.load(Ordering::SeqCst), 2);

        // 3. Deadline miss (151ms) or autoload=true fails closed to 0 -> back to pure base priority (Item A)!
        spy.signals_b.lock().unwrap().as_mut().unwrap().latency_ms = 151;
        spy.signals_a.lock().unwrap().as_mut().unwrap().autoload = true;
        let picked_fallback = select_waiting_room_offer_for_user(&svc, "qa-member", false, t_day)
            .unwrap()
            .expect("fallback offer");
        assert_eq!(picked_fallback.title, "Item A");

        // 4. NPU hook NEVER bypasses quiet hours or >= 75% load!
        let t_quiet = chrono::DateTime::parse_from_rfc3339("2026-01-20T06:00:00Z") // 01:00 EST
            .unwrap()
            .timestamp_millis();
        assert!(
            select_waiting_room_offer_for_user(&svc, "qa-member", false, t_quiet)
                .unwrap()
                .is_none()
        );
    }
}
