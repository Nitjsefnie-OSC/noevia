//! Wave 4 Autonomy — Mechanic 2: Decide-Then-Speak server pipeline.
//!
//! Wires `autorouter::decide_speak` into `noevia-server` with every security and reliability
//! invariant enforced fail-closed:
//! - Default OFF behind strict admin switch `NOEVIA_DECIDE_SPEAK_V1=1` (verified startup constants
//!   digest).
//! - Pause / admin / `allows(user)` / `task_tools_enabled` checks FIRST before any LLM call,
//!   tool execution, or feed emission; mid-flight pause/not-allowed propagates immediately (`M1`).
//! - Canonical Diary + control-char guards in Rust ONLY (`text_touches_diary_canonical`) on EVERY
//!   prompt-entering and persisted string: `channel`, candidate fields, `forbidden_phrases`,
//!   `loaded_model`, `feeling_words`, `top_need`, Tier-1 raw + decoded envelope + recursive decoded
//!   `mv.args`, Phase-B `Ask`/`Deny` summaries + tool output, and Phase-C raw + final output (`H3`).
//! - Single-model 16 GB budget & interactive preemption: defers immediately when `svc.busy(now_ms)`
//!   and reuses `agents_runner::pick_model(&models, engine.preferred().as_deref())` so embedding and
//!   rerank rows are filtered out and `preferred()` is honored (`M6`), NEVER calling `loader.load()`.
//! - Single-flight (`BrainHarnessState::lock_decide_flight`) + CAS (`current_decide_gen` /
//!   `cas_decide_gen`) checked before Phase B, before Phase C, on Silent/Defer branches, and before
//!   atomic commit (`H4`).
//! - Phase B (Verify & Execute against governed `ToolHost` + `decide_tool_call(..., "ask")`)
//!   ALWAYS precedes Phase C (Speak), passing an immutable `&ExecutionReceipt`; `ToolDecision::Ask`
//!   opens a real persisted `needs-input` run + `approval_registry` question + approval feed card
//!   (never fabricating an approval ID, `H5`).
//! - Single atomic SQLite `IMMEDIATE` transaction (`Store::commit_decide_speak_emission`) for
//!   `agent_repetition_ring` + optional `feed_items` + `agent_decision_events` using the canonical
//!   fixture retention constants (`H5`, `M5`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use autorouter::decide_speak::{
    build_speak_request_body, build_tier1_request_body, finalize_speak_output,
    parse_tier1_envelope_or_silent, render_deterministic_template, retention_limits, tier0_decide,
    DecideCandidate, DecideSpeakError, DecisionEnvelope, DecisionKind, DecisionReasonCode,
    DecisionTier, DecisionUrgency, ExecutionReceipt, MoveResult, RepetitionRingEntry, SpeakOutcome,
    Tier0Outcome,
};
use autorouter::handover::SessionPrivacy;
use autorouter::tick::TickActionFamily;
use serde_json::{json, Value};
use server_agents::{
    DecideSpeakRetentionLimits, NewDecisionEvent, NewFeed, NewRepetitionRingEntry,
};

use crate::agents_runner::Service;
use crate::agents_tick::{text_touches_diary_canonical, RHYTHM_TICK_TRIGGER};
use crate::agents_tools::{decide_tool_call, ToolDecision};
use crate::brain_harness::BrainHarnessState;

const TIER1_TIMEOUT: Duration = Duration::from_secs(15);
const SPEAK_TIMEOUT: Duration = Duration::from_secs(20);

/// Convert canonical fixture retention constants from `autorouter::decide_speak` into
/// `server_agents::DecideSpeakRetentionLimits` (`M5`: zero hardcoded driftable literals).
pub(crate) fn decide_retention_limits() -> DecideSpeakRetentionLimits {
    let r = retention_limits();
    DecideSpeakRetentionLimits {
        ring_max_entries_per_channel: r.ring_max_entries_per_channel,
        ring_ttl_ms: r.ring_ttl_ms,
        ledger_max_rows: r.ledger_max_rows,
        ledger_ttl_ms: r.ledger_ttl_ms,
    }
}

/// Error returned by the server Decide-Then-Speak orchestrator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecidePipelineError {
    Disabled,
    DiaryForbidden,
    TemporaryNotPersisted,
    ControlCharsForbidden,
    ConstantsMismatch,
    NotAllowed,
    UserPaused,
    TaskToolsDisabled,
    InvalidInput(&'static str),
    StoreError(String),
}

impl From<DecideSpeakError> for DecidePipelineError {
    fn from(e: DecideSpeakError) -> Self {
        match e {
            DecideSpeakError::DiaryForbiddenInBrain => Self::DiaryForbidden,
            DecideSpeakError::TemporaryNotPersisted => Self::TemporaryNotPersisted,
            DecideSpeakError::ControlCharsForbidden => Self::ControlCharsForbidden,
            DecideSpeakError::ConstantsMismatch => Self::ConstantsMismatch,
            DecideSpeakError::InvalidStateHash => Self::InvalidInput("invalid_state_hash"),
            DecideSpeakError::MalformedJson => Self::InvalidInput("malformed_json"),
            DecideSpeakError::InvalidEnvelope(c) => Self::InvalidInput(c),
        }
    }
}

fn map_attention_error(err: autorouter::attention::AttentionError) -> DecidePipelineError {
    match err {
        autorouter::attention::AttentionError::DiaryForbidden => {
            DecidePipelineError::DiaryForbidden
        }
        autorouter::attention::AttentionError::TemporaryNotPersisted => {
            DecidePipelineError::TemporaryNotPersisted
        }
        autorouter::attention::AttentionError::ControlCharsForbidden => {
            DecidePipelineError::ControlCharsForbidden
        }
        autorouter::attention::AttentionError::ConstantsMismatch => {
            DecidePipelineError::ConstantsMismatch
        }
        autorouter::attention::AttentionError::InvalidInput("user_paused") => {
            DecidePipelineError::UserPaused
        }
        autorouter::attention::AttentionError::InvalidInput("agents_disabled") => {
            DecidePipelineError::Disabled
        }
        autorouter::attention::AttentionError::InvalidInput("user_not_allowed") => {
            DecidePipelineError::NotAllowed
        }
        autorouter::attention::AttentionError::InvalidInput(code) => {
            DecidePipelineError::StoreError(format!("attention_gate_failed: {code}"))
        }
    }
}

/// Complete outcome of one Decide -> Execute -> Speak flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideSpeakFlightOutcome {
    pub tier: DecisionTier,
    pub envelope: DecisionEnvelope,
    pub receipt: Option<ExecutionReceipt>,
    pub spoken: Option<SpeakOutcome>,
    pub feed_item_id: Option<String>,
    pub suppressed_by: Option<String>,
    pub dropped_stale: bool,
    pub parked_in_waiting_room: bool,
    pub phase_b_had_setback: bool,
    pub latency_ms: u64,
    pub tokens_out: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IdleModelCheck {
    Ready(String),
    OwnerActive,
    NoModelLoaded,
}

enum PhaseBOutcome {
    Completed {
        receipt: ExecutionReceipt,
        had_setback: bool,
        parked_in_waiting_room: bool,
    },
    DroppedStale {
        ask_run_id: Option<String>,
    },
}

fn audit_decide_denied(svc: &Service, user: &str, now_ms: i64, code: &str) {
    let _ = svc.store.audit(
        user,
        now_ms,
        &server_agents::Audit {
            run_id: None,
            actor: RHYTHM_TICK_TRIGGER,
            action: "decide.denied",
            target: None,
            outcome: "denied",
            detail_code: Some(code),
        },
    );
}

fn contains_non_ws_control_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

/// Canonical Rust Diary + control-char guard applied to every prompt-entering or persisted string (`H3`).
pub(crate) fn verify_str_canonical_diary(s: &str) -> Result<(), DecidePipelineError> {
    if contains_non_ws_control_chars(s) {
        return Err(DecidePipelineError::ControlCharsForbidden);
    }
    let cleaned = s.replace(['\n', '\r', '\t'], " ");
    if text_touches_diary_canonical(&cleaned) {
        return Err(DecidePipelineError::DiaryForbidden);
    }
    Ok(())
}

/// Recursive canonical Diary + control-char scan over decoded JSON strings & object keys (`H3`).
fn verify_json_canonical_diary(val: &Value) -> Result<(), DecidePipelineError> {
    match val {
        Value::String(s) => verify_str_canonical_diary(s),
        Value::Array(items) => {
            for item in items {
                verify_json_canonical_diary(item)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (k, v) in map {
                verify_str_canonical_diary(k)?;
                verify_json_canonical_diary(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Fail-closed governance check BEFORE any LLM call, tool call, or feed write.
pub(crate) fn check_decide_governance(
    svc: &Arc<Service>,
    user: &str,
    require_task_tools: bool,
) -> Result<(), DecidePipelineError> {
    let adm = svc
        .store
        .admin()
        .map_err(|e| DecidePipelineError::StoreError(format!("admin read failed: {e:?}")))?;
    if !adm.enabled || !adm.allows(user) {
        return Err(DecidePipelineError::NotAllowed);
    }
    let settings = svc
        .store
        .settings(user)
        .map_err(|e| DecidePipelineError::StoreError(format!("settings read failed: {e:?}")))?;
    if settings.paused {
        return Err(DecidePipelineError::UserPaused);
    }
    if require_task_tools && !adm.task_tools_enabled {
        return Err(DecidePipelineError::TaskToolsDisabled);
    }
    Ok(())
}

async fn check_decide_governance_async(
    svc: &Arc<Service>,
    user: &str,
    require_task_tools: bool,
) -> Result<(), DecidePipelineError> {
    let svc_bg = Arc::clone(svc);
    let user_bg = user.to_owned();
    tokio::task::spawn_blocking(move || {
        check_decide_governance(&svc_bg, &user_bg, require_task_tools)
    })
    .await
    .map_err(|_| DecidePipelineError::StoreError("governance join failed".to_owned()))?
}

fn verify_inputs_canonical_diary(
    channel: &str,
    cand: &DecideCandidate,
    forbidden_phrases: &[String],
) -> Result<(), DecidePipelineError> {
    verify_str_canonical_diary(channel)?;
    for s in [
        cand.family.as_str(),
        cand.target_id.as_str(),
        cand.signature.as_str(),
        cand.world_state_hash.as_str(),
        cand.proposed_rationale.as_str(),
        cand.summary_facts.as_str(),
    ] {
        verify_str_canonical_diary(s)?;
    }
    for phrase in forbidden_phrases {
        verify_str_canonical_diary(phrase)?;
    }
    Ok(())
}

fn verify_envelope_canonical_diary(env: &DecisionEnvelope) -> Result<(), DecidePipelineError> {
    verify_str_canonical_diary(&env.rationale)?;
    for mv in &env.moves {
        verify_str_canonical_diary(&mv.tool)?;
        verify_json_canonical_diary(&mv.args)?;
    }
    Ok(())
}

/// Check interactive owner preemption FIRST (`svc.busy(now_ms)`), then select the already-loaded
/// local chat model via `agents_runner::pick_model(&models, engine.preferred().as_deref())` so
/// `--embedding` / `--rerank` rows are excluded and `preferred()` is honored (`M6`), without EVER
/// loading or swapping a model.
async fn resolve_loaded_local_model_if_idle(svc: &Service, now_ms: i64) -> IdleModelCheck {
    // D3: Protect Slot-0 interactive owner chat — defer immediately before touching the engine!
    if svc.busy(now_ms) {
        return IdleModelCheck::OwnerActive;
    }
    let Some(engine) = svc.engine_arc() else {
        return IdleModelCheck::NoModelLoaded;
    };
    let Some(models) = engine.models().await else {
        return IdleModelCheck::NoModelLoaded;
    };
    // Re-check busy after async model listing.
    if svc.busy(now_ms) {
        return IdleModelCheck::OwnerActive;
    }
    let preferred = engine.preferred();
    let Some(picked) = crate::agents_runner::pick_model(&models, preferred.as_deref()) else {
        return IdleModelCheck::NoModelLoaded;
    };
    let picked = picked.trim().to_owned();
    if picked.is_empty()
        || contains_non_ws_control_chars(&picked)
        || text_touches_diary_canonical(&picked)
    {
        return IdleModelCheck::NoModelLoaded;
    }
    IdleModelCheck::Ready(picked)
}

fn extract_completion_text_and_tokens(resp: &Value) -> (String, u64) {
    let text = resp
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let tokens = resp
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (text, tokens)
}

fn map_ring_rows(rows: Vec<server_agents::RepetitionRingRow>) -> Vec<RepetitionRingEntry> {
    rows.into_iter()
        .map(|r| RepetitionRingEntry {
            family: r.family,
            target_id: r.target_id,
            signature: r.signature,
            world_state_hash: r.world_state_hash,
            rationale_hash: r.rationale_hash,
            ngram_fp: r.ngram_fp,
            count: u32::try_from(r.count.max(0)).unwrap_or(u32::MAX),
            last_at_ms: r.last_at,
        })
        .collect()
}

async fn cancel_ask_run_async(
    svc: &Arc<Service>,
    user: &str,
    run_id: &str,
    reason: &str,
    now_ms: i64,
) {
    let svc_bg = Arc::clone(svc);
    let user_bg = user.to_owned();
    let rid_bg = run_id.to_owned();
    let reason_bg = reason.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        svc_bg.cancel_decide_approval_run(&user_bg, &rid_bg, &reason_bg, now_ms);
    })
    .await;
}

/// Phase B: Verify & Execute every move in `envelope.moves` through the governed `#4245`/`#4268`
/// `ToolHost` + `decide_tool_call(..., "ask")` BEFORE Phase C (Speak) can ever run.
///
/// - Checks `harness.current_decide_gen() != snap_gen` before starting and before each move (`H4`).
/// - Propagates mid-flight `UserPaused` / `NotAllowed` / `StoreError` immediately (`M1`); ONLY
///   `TaskToolsDisabled` or an absent `ToolHost` maps to `error_code: "task_tools_disabled"`.
/// - On `ToolDecision::Ask`, opens a real persisted run + `approval_registry` question with the
///   tool's real `Kind` (`r2-LOW-4`) + spawned approval-execute waiter (`r2-HIGH-1`), NEVER
///   fabricating an ID. If the flight later aborts/errors/drops stale, cancels that Ask run.
/// - When `defer_setback_to_caller` is `true` (`r2-MED-1`), returns `had_setback` without bumping
///   `tick_gen` mid-flight so the tick runner applies the setback atomically with its state CAS.
#[allow(clippy::too_many_arguments)]
async fn execute_phase_b_moves(
    svc: &Arc<Service>,
    harness: &Arc<BrainHarnessState>,
    user: &str,
    channel: &str,
    loaded_model: &str,
    envelope: &DecisionEnvelope,
    family_wire: &str,
    snap_gen: u64,
    now_ms: i64,
    defer_setback_to_caller: bool,
) -> Result<PhaseBOutcome, DecidePipelineError> {
    if harness.current_decide_gen() != snap_gen {
        return Ok(PhaseBOutcome::DroppedStale { ask_run_id: None });
    }
    if envelope.moves.is_empty() {
        return Ok(PhaseBOutcome::Completed {
            receipt: ExecutionReceipt {
                run_id: None,
                move_results: Vec::new(),
                pending_approval_id: None,
            },
            had_setback: false,
            parked_in_waiting_room: false,
        });
    }

    // M1: Propagate UserPaused / NotAllowed / StoreError immediately — NEVER swallow into
    // `task_tools_disabled`, NEVER record a setback, and NEVER proceed to Phase-C Speak!
    let tools_allowed = match check_decide_governance_async(svc, user, true).await {
        Ok(()) => true,
        Err(DecidePipelineError::TaskToolsDisabled) => false,
        Err(e) => return Err(e),
    };
    if harness.current_decide_gen() != snap_gen {
        return Ok(PhaseBOutcome::DroppedStale { ask_run_id: None });
    }
    let Some(host) = (if tools_allowed {
        svc.tool_host_arc()
    } else {
        None
    }) else {
        let mut results = Vec::with_capacity(envelope.moves.len());
        for mv in &envelope.moves {
            results.push(MoveResult {
                tool: mv.tool.clone(),
                ok: false,
                error_code: Some("task_tools_disabled".to_owned()),
                summary: "Task tools are disabled.".to_owned(),
            });
        }
        if !defer_setback_to_caller {
            record_phase_b_setback(harness, family_wire, now_ms);
        }
        return Ok(PhaseBOutcome::Completed {
            receipt: ExecutionReceipt {
                run_id: None,
                move_results: results,
                pending_approval_id: None,
            },
            had_setback: true,
            parked_in_waiting_room: false,
        });
    };
    let resolved = host.resolve(user, loaded_model, None).await;
    let live_policy = host.policy_snapshot(user, None).await;
    let user_dir = host.user_dir(user);

    let mut move_results = Vec::with_capacity(envelope.moves.len());
    let mut receipt_run_id: Option<String> = None;
    let mut pending_approval_id: Option<String> = None;
    let mut any_failed = false;
    let mut any_parked = false;

    for mv in &envelope.moves {
        // Re-check governance & CAS before every individual tool invocation (`H4`, `M1`).
        match check_decide_governance_async(svc, user, true).await {
            Ok(()) => {}
            Err(DecidePipelineError::TaskToolsDisabled) => {
                any_failed = true;
                move_results.push(MoveResult {
                    tool: mv.tool.clone(),
                    ok: false,
                    error_code: Some("task_tools_disabled".to_owned()),
                    summary: "Task tools are disabled.".to_owned(),
                });
                continue;
            }
            Err(e) => {
                if let Some(ref rid) = receipt_run_id {
                    cancel_ask_run_async(svc, user, rid, "governance_revoked", now_ms).await;
                }
                return Err(e);
            }
        }
        if harness.current_decide_gen() != snap_gen {
            return Ok(PhaseBOutcome::DroppedStale {
                ask_run_id: receipt_run_id,
            });
        }

        // H3: Canonical Diary + control-char guard on tool name + decoded JSON args right before execution.
        if verify_str_canonical_diary(&mv.tool).is_err()
            || verify_json_canonical_diary(&mv.args).is_err()
        {
            if let Some(ref rid) = receipt_run_id {
                cancel_ask_run_async(svc, user, rid, "diary_denied", now_ms).await;
            }
            audit_decide_denied(svc, user, now_ms, "diary_move");
            return Err(DecidePipelineError::DiaryForbidden);
        }

        let args_str = mv.args.to_string();
        let Ok(jargs) = js_json::wtf16::parse(&args_str) else {
            any_failed = true;
            move_results.push(MoveResult {
                tool: mv.tool.clone(),
                ok: false,
                error_code: Some("invalid_args".to_owned()),
                summary: "Move arguments could not be parsed.".to_owned(),
            });
            continue;
        };
        let decision = decide_tool_call(
            &mv.tool,
            &jargs,
            user_dir.as_deref(),
            None,
            &resolved,
            &live_policy,
            "ask",
        );

        match decision {
            ToolDecision::Allow => {
                if let Some(route) = resolved.routes.get(&mv.tool) {
                    let out = host
                        .execute(user, route, None, jargs, Arc::new(|| false))
                        .await;
                    if let Err(err) = verify_str_canonical_diary(&out.text) {
                        if let Some(ref rid) = receipt_run_id {
                            cancel_ask_run_async(svc, user, rid, "diary_denied", now_ms).await;
                        }
                        audit_decide_denied(svc, user, now_ms, "diary_tool_output");
                        return Err(err);
                    }
                    let ok = !out.failed;
                    if !ok {
                        any_failed = true;
                    }
                    let summary = autorouter::decide_speak::clamp_chars(out.text.trim(), 240);
                    move_results.push(MoveResult {
                        tool: mv.tool.clone(),
                        ok,
                        error_code: if ok {
                            None
                        } else {
                            Some("tool_failed".to_owned())
                        },
                        summary,
                    });
                } else {
                    any_failed = true;
                    move_results.push(MoveResult {
                        tool: mv.tool.clone(),
                        ok: false,
                        error_code: Some("tool_not_found".to_owned()),
                        summary: "Tool is not in the active allowlist.".to_owned(),
                    });
                }
            }
            ToolDecision::Ask { reason } => {
                // H3: Check Ask reason before persisting or forwarding into Speak prompt.
                if let Err(err) = verify_str_canonical_diary(&reason) {
                    if let Some(ref rid) = receipt_run_id {
                        cancel_ask_run_async(svc, user, rid, "diary_denied", now_ms).await;
                    }
                    audit_decide_denied(svc, user, now_ms, "diary_ask_reason");
                    return Err(err);
                }
                let safe_reason = autorouter::decide_speak::clamp_chars(&reason, 160);
                let mut ask_payload_json: Option<String> = None;
                // Wave 4 Mechanic 3 (Decision A5 + r2 HIGH-2): self-initiated background Ask
                // proposals MUST fail closed on EVERY AttentionError (Diary, control chars,
                // constants, paused, governance), park in the Waiting Room when blocked, and
                // NEVER burn interruption budget until `create_decide_approval_request` returns `Some`.
                if pending_approval_id.is_none() && svc.attention_waiting_room_v1() {
                    let proposal = crate::agents_attention::DeferredToolProposal {
                        tool: mv.tool.clone(),
                        args_json: args_str.clone(),
                        loaded_model: loaded_model.to_owned(),
                        reason: safe_reason.clone(),
                    };
                    let payload_json = serde_json::to_string(&proposal)
                        .map_err(|_| DecidePipelineError::InvalidInput("proposal_json_failed"))?;
                    let svc_pre = Arc::clone(svc);
                    let user_pre = user.to_owned();
                    let chan_pre = channel.to_owned();
                    let fam_pre = family_wire.to_owned();
                    let tool_pre = mv.tool.clone();
                    let title_pre = format!("Background approval proposal: {}", mv.tool);
                    let reason_pre = safe_reason.clone();
                    let payload_pre = payload_json.clone();
                    let precheck = tokio::task::spawn_blocking(move || {
                        let gate_req = crate::agents_attention::ProactiveGateRequest {
                            user: &user_pre,
                            channel: &chan_pre,
                            kind: autorouter::mind::MindItemKind::WorkInProgress,
                            family: &fam_pre,
                            target_id: &tool_pre,
                            signature: &tool_pre,
                            title: &title_pre,
                            summary: &reason_pre,
                            priority: 60,
                            is_owner_started: false,
                            is_urgent_integrity: false,
                            is_brief: false,
                            is_night_pass: false,
                            source_run_id: None,
                            action_payload_json: Some(&payload_pre),
                            now_ms,
                        };
                        crate::agents_attention::check_or_park_background_ask(
                            &svc_pre,
                            SessionPrivacy::StandardLocal,
                            &gate_req,
                        )
                    })
                    .await
                    .map_err(|_| {
                        DecidePipelineError::StoreError("ask_precheck_join_failed".to_owned())
                    })?;
                    match precheck {
                        Ok(crate::agents_attention::BackgroundAskPrecheck::Allow { .. }) => {
                            ask_payload_json = Some(payload_json);
                        }
                        Ok(
                            crate::agents_attention::BackgroundAskPrecheck::ParkedInWaitingRoom {
                                ..
                            },
                        ) => {
                            any_parked = true;
                            move_results.push(MoveResult {
                                tool: mv.tool.clone(),
                                ok: false,
                                error_code: Some("parked_waiting_room".to_owned()),
                                summary: "Background approval proposal queued in Waiting Room."
                                    .to_owned(),
                            });
                            continue;
                        }
                        Ok(
                            crate::agents_attention::BackgroundAskPrecheck::SuppressedDuplicateUrgent,
                        ) => {
                            move_results.push(MoveResult {
                                tool: mv.tool.clone(),
                                ok: false,
                                error_code: Some("urgent_signature_dedup".to_owned()),
                                summary: "Duplicate urgent approval proposal suppressed."
                                    .to_owned(),
                            });
                            continue;
                        }
                        Err(err) => {
                            if let Some(ref rid) = receipt_run_id {
                                cancel_ask_run_async(
                                    svc,
                                    user,
                                    rid,
                                    "attention_gate_error",
                                    now_ms,
                                )
                                .await;
                            }
                            if matches!(
                                err,
                                autorouter::attention::AttentionError::DiaryForbidden
                            ) {
                                audit_decide_denied(svc, user, now_ms, "diary_ask_attention");
                            }
                            return Err(map_attention_error(err));
                        }
                    }
                }
                any_failed = true;
                // r2-HIGH-1 + r2-LOW-4: Open a REAL persisted run + approval_registry question
                // using the tool's real Kind + spawned approval-execute waiter; never fabricate ID!
                if pending_approval_id.is_none() {
                    let route_kind =
                        Service::approval_kind_for_route(resolved.routes.get(&mv.tool));
                    let created = svc
                        .create_decide_approval_request(
                            user,
                            channel,
                            family_wire,
                            loaded_model,
                            &mv.tool,
                            jargs,
                            route_kind,
                            user_dir.clone(),
                            &safe_reason,
                            now_ms,
                        )
                        .await
                        .map_err(|e| {
                            DecidePipelineError::StoreError(format!(
                                "approval_create_failed: {e:?}"
                            ))
                        })?;
                    if let Some((rid, aid)) = created {
                        // r2 HIGH-2: Record proactive delivery ONLY AFTER approval creation succeeds!
                        // If a concurrent flight raced in, cancel the approval run immediately.
                        if svc.attention_waiting_room_v1() {
                            let svc_rec = Arc::clone(svc);
                            let user_rec = user.to_owned();
                            let chan_rec = channel.to_owned();
                            let fam_rec = family_wire.to_owned();
                            let tool_rec = mv.tool.clone();
                            let title_rec = format!("Background approval proposal: {}", mv.tool);
                            let reason_rec = safe_reason.clone();
                            let rid_rec = rid.clone();
                            let payload_rec = ask_payload_json.clone();
                            let rec_res = tokio::task::spawn_blocking(move || {
                                let gate_req = crate::agents_attention::ProactiveGateRequest {
                                    user: &user_rec,
                                    channel: &chan_rec,
                                    kind: autorouter::mind::MindItemKind::WorkInProgress,
                                    family: &fam_rec,
                                    target_id: &tool_rec,
                                    signature: &tool_rec,
                                    title: &title_rec,
                                    summary: &reason_rec,
                                    priority: 60,
                                    is_owner_started: false,
                                    is_urgent_integrity: false,
                                    is_brief: false,
                                    is_night_pass: false,
                                    source_run_id: Some(&rid_rec),
                                    action_payload_json: payload_rec.as_deref(),
                                    now_ms,
                                };
                                crate::agents_attention::evaluate_and_apply_proactive_gate(
                                    &svc_rec,
                                    SessionPrivacy::StandardLocal,
                                    &gate_req,
                                )
                            })
                            .await
                            .map_err(|_| {
                                DecidePipelineError::StoreError(
                                    "ask_delivery_join_failed".to_owned(),
                                )
                            })?;
                            match rec_res {
                                Ok(
                                    crate::agents_attention::ProactiveGateOutcome::Deliver { .. }
                                    | crate::agents_attention::ProactiveGateOutcome::DeliverImmediate {
                                        ..
                                    },
                                ) => {
                                    receipt_run_id = Some(rid);
                                    pending_approval_id = Some(aid);
                                    move_results.push(MoveResult {
                                        tool: mv.tool.clone(),
                                        ok: false,
                                        error_code: Some("approval_required".to_owned()),
                                        summary: safe_reason,
                                    });
                                }
                                Ok(
                                    crate::agents_attention::ProactiveGateOutcome::ParkedInWaitingRoom {
                                        ..
                                    },
                                ) => {
                                    cancel_ask_run_async(
                                        svc,
                                        user,
                                        &rid,
                                        "attention_gate_raced",
                                        now_ms,
                                    )
                                    .await;
                                    any_parked = true;
                                    move_results.push(MoveResult {
                                        tool: mv.tool.clone(),
                                        ok: false,
                                        error_code: Some("parked_waiting_room".to_owned()),
                                        summary: "Background approval proposal queued in Waiting Room."
                                            .to_owned(),
                                    });
                                }
                                Ok(
                                    crate::agents_attention::ProactiveGateOutcome::SuppressedDuplicateUrgent,
                                ) => {
                                    cancel_ask_run_async(
                                        svc,
                                        user,
                                        &rid,
                                        "attention_gate_raced",
                                        now_ms,
                                    )
                                    .await;
                                    move_results.push(MoveResult {
                                        tool: mv.tool.clone(),
                                        ok: false,
                                        error_code: Some("urgent_signature_dedup".to_owned()),
                                        summary: "Duplicate urgent approval proposal suppressed."
                                            .to_owned(),
                                    });
                                }
                                Err(err) => {
                                    cancel_ask_run_async(
                                        svc,
                                        user,
                                        &rid,
                                        "attention_gate_error",
                                        now_ms,
                                    )
                                    .await;
                                    return Err(map_attention_error(err));
                                }
                            }
                        } else {
                            receipt_run_id = Some(rid);
                            pending_approval_id = Some(aid);
                            move_results.push(MoveResult {
                                tool: mv.tool.clone(),
                                ok: false,
                                error_code: Some("approval_required".to_owned()),
                                summary: safe_reason,
                            });
                        }
                    } else {
                        move_results.push(MoveResult {
                            tool: mv.tool.clone(),
                            ok: false,
                            error_code: Some("approval_unavailable".to_owned()),
                            summary: "Approval queue unavailable; tool was not run.".to_owned(),
                        });
                    }
                } else {
                    move_results.push(MoveResult {
                        tool: mv.tool.clone(),
                        ok: false,
                        error_code: Some("approval_deferred".to_owned()),
                        summary: safe_reason,
                    });
                }
            }
            ToolDecision::Deny { message, is_diary } => {
                if is_diary {
                    if let Some(ref rid) = receipt_run_id {
                        cancel_ask_run_async(svc, user, rid, "diary_denied", now_ms).await;
                    }
                    audit_decide_denied(svc, user, now_ms, "diary_denied");
                    return Err(DecidePipelineError::DiaryForbidden);
                }
                if let Err(err) = verify_str_canonical_diary(&message) {
                    if let Some(ref rid) = receipt_run_id {
                        cancel_ask_run_async(svc, user, rid, "diary_denied", now_ms).await;
                    }
                    audit_decide_denied(svc, user, now_ms, "diary_deny_message");
                    return Err(err);
                }
                any_failed = true;
                move_results.push(MoveResult {
                    tool: mv.tool.clone(),
                    ok: false,
                    error_code: Some("policy_denied".to_owned()),
                    summary: autorouter::decide_speak::clamp_chars(&message, 160),
                });
            }
        }
    }

    if any_failed && !defer_setback_to_caller {
        record_phase_b_setback(harness, family_wire, now_ms);
    }

    let parked_in_waiting_room = any_parked && pending_approval_id.is_none();
    Ok(PhaseBOutcome::Completed {
        receipt: ExecutionReceipt {
            run_id: receipt_run_id,
            move_results,
            pending_approval_id,
        },
        had_setback: any_failed,
        parked_in_waiting_room,
    })
}

fn record_phase_b_setback(harness: &BrainHarnessState, family_wire: &str, now_ms: i64) {
    let fam = TickActionFamily::parse_wire(family_wire).unwrap_or(TickActionFamily::HealthCheck);
    let ts = u64::try_from(now_ms.max(0)).unwrap_or(0);
    let _ = harness.record_tick_outcome_for_decide_flight(
        SessionPrivacy::StandardLocal,
        fam,
        false,
        false,
        ts,
    );
}

#[allow(clippy::too_many_arguments)]
async fn drop_stale_flight(
    svc: &Arc<Service>,
    user: &str,
    channel: &str,
    run_id: Option<&str>,
    now_ms: i64,
    tier: DecisionTier,
    envelope: DecisionEnvelope,
    receipt: Option<ExecutionReceipt>,
    spoken: Option<SpeakOutcome>,
    world_state_hash: &str,
    latency_ms: u64,
    tokens_total: u64,
) -> DecideSpeakFlightOutcome {
    record_ledger_async(
        svc,
        user,
        channel,
        run_id,
        now_ms,
        tier,
        envelope.decision,
        envelope.reason_code,
        world_state_hash,
        latency_ms,
        tokens_total,
        Some("stale_decide_gen"),
    )
    .await;
    DecideSpeakFlightOutcome {
        tier,
        envelope,
        receipt,
        spoken,
        feed_item_id: None,
        suppressed_by: Some("stale_decide_gen".to_owned()),
        dropped_stale: true,
        parked_in_waiting_room: false,
        phase_b_had_setback: false,
        latency_ms,
        tokens_out: tokens_total,
    }
}

/// Full end-to-end **Decide -> Execute -> Speak** flight serialized by `BrainHarnessState::lock_decide_flight`
/// with CAS (`current_decide_gen` / `cas_decide_gen`) and single-transaction atomic commit (`H5`).
#[allow(clippy::too_many_arguments)]
pub async fn run_decide_execute_speak(
    svc: &Arc<Service>,
    harness: &Arc<BrainHarnessState>,
    enabled: bool,
    user: &str,
    channel: &str,
    privacy: SessionPrivacy,
    candidate: &DecideCandidate,
    forbidden_phrases: &[String],
    emit_to_feed: bool,
    now_ms: i64,
) -> Result<DecideSpeakFlightOutcome, DecidePipelineError> {
    run_decide_execute_speak_with_opts(
        svc,
        harness,
        enabled,
        user,
        channel,
        privacy,
        candidate,
        forbidden_phrases,
        emit_to_feed,
        now_ms,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_decide_execute_speak_with_opts(
    svc: &Arc<Service>,
    harness: &Arc<BrainHarnessState>,
    enabled: bool,
    user: &str,
    channel: &str,
    privacy: SessionPrivacy,
    candidate: &DecideCandidate,
    forbidden_phrases: &[String],
    emit_to_feed: bool,
    now_ms: i64,
    defer_setback_to_caller: bool,
) -> Result<DecideSpeakFlightOutcome, DecidePipelineError> {
    if !enabled {
        return Err(DecidePipelineError::Disabled);
    }
    let _digest = harness
        .decide_constants_digest()
        .map_err(|_| DecidePipelineError::ConstantsMismatch)?;

    // 1. Privacy + canonical server Diary/control-char guards on ALL inputs BEFORE governance/disk/LLM (`H3`).
    match privacy {
        SessionPrivacy::StandardLocal => {}
        SessionPrivacy::DiaryPrivate => {
            audit_decide_denied(svc, user, now_ms, "diary_private");
            return Err(DecidePipelineError::DiaryForbidden);
        }
        SessionPrivacy::TemporaryNoRecord => {
            audit_decide_denied(svc, user, now_ms, "temporary_no_record");
            return Err(DecidePipelineError::TemporaryNotPersisted);
        }
    }
    candidate.validate()?;
    verify_inputs_canonical_diary(channel, candidate, forbidden_phrases)?;

    // 2. Pause / admin / allows check FIRST before touching ring/LLM/tools!
    check_decide_governance_async(svc, user, false).await?;

    let started = Instant::now();
    // 3. Single-flight lock + CAS generation snapshot.
    let _flight = harness.lock_decide_flight().await;
    check_decide_governance_async(svc, user, false).await?;
    let snap_gen = harness.current_decide_gen();
    let limits = decide_retention_limits();

    let svc_bg = Arc::clone(svc);
    let user_bg = user.to_owned();
    let chan_bg = channel.to_owned();
    let ring_rows = tokio::task::spawn_blocking(move || {
        svc_bg
            .store
            .load_repetition_ring(&user_bg, &chan_bg, now_ms, limits)
    })
    .await
    .map_err(|_| DecidePipelineError::StoreError("ring load join failed".to_owned()))?
    .map_err(|e| DecidePipelineError::StoreError(format!("ring load failed: {e:?}")))?;
    let ring = map_ring_rows(ring_rows);

    let mut tokens_total: u64 = 0;

    // 4. Phase A — Tier 0 deterministic rules, escalating to Tier 1 ONLY if Ambiguous & idle.
    let (tier, envelope, suppressed_tier, resolved_model): (
        DecisionTier,
        DecisionEnvelope,
        Option<&'static str>,
        Option<String>,
    ) = match tier0_decide(privacy, candidate, &ring, now_ms)? {
        Tier0Outcome::Decided {
            envelope,
            suppressed_by,
        } => (DecisionTier::Tier0, envelope, suppressed_by, None),
        Tier0Outcome::Ambiguous {
            forbidden_rationale_hashes,
        } => match resolve_loaded_local_model_if_idle(svc, now_ms).await {
            IdleModelCheck::OwnerActive => (
                DecisionTier::Tier0,
                DecisionEnvelope {
                    decision: DecisionKind::DeferToWaitingRoom,
                    reason_code: DecisionReasonCode::OwnerActiveDeferred,
                    urgency: candidate.urgency,
                    rationale: "Owner interactive chat is active; deferring Tier-1 Decide."
                        .to_owned(),
                    moves: Vec::new(),
                },
                Some("owner_active_preempt"),
                None,
            ),
            IdleModelCheck::NoModelLoaded => (
                DecisionTier::Tier0,
                DecisionEnvelope {
                    decision: DecisionKind::DeferToWaitingRoom,
                    reason_code: DecisionReasonCode::NoModelLoadedDeferred,
                    urgency: candidate.urgency,
                    rationale: "No local chat model is loaded; deferring Tier-1 Decide.".to_owned(),
                    moves: Vec::new(),
                },
                Some("no_model_loaded"),
                None,
            ),
            IdleModelCheck::Ready(model_id) => {
                // Re-check CAS before issuing Tier-1 LLM call.
                if harness.current_decide_gen() != snap_gen {
                    let latency_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    return Ok(drop_stale_flight(
                        svc,
                        user,
                        channel,
                        None,
                        now_ms,
                        DecisionTier::Tier0,
                        DecisionEnvelope {
                            decision: DecisionKind::Silent,
                            reason_code: DecisionReasonCode::UnchangedState,
                            urgency: DecisionUrgency::Low,
                            rationale: "State moved before Tier-1 Decide.".to_owned(),
                            moves: Vec::new(),
                        },
                        None,
                        None,
                        &candidate.world_state_hash,
                        latency_ms,
                        tokens_total,
                    )
                    .await);
                }
                // L2: pass forbidden_rationale_hashes into Tier-1 prompt body.
                let req = build_tier1_request_body(
                    &model_id,
                    candidate,
                    forbidden_phrases,
                    &forbidden_rationale_hashes,
                )?;
                let resp = if let Some(engine) = svc.engine_arc() {
                    engine.complete(req, TIER1_TIMEOUT).await
                } else {
                    Err(())
                };
                match resp {
                    Ok(v) => {
                        let (raw_text, tok) = extract_completion_text_and_tokens(&v);
                        tokens_total = tokens_total.saturating_add(tok);
                        if let Err(err) = verify_str_canonical_diary(&raw_text) {
                            audit_decide_denied(svc, user, now_ms, "diary_tier1_output");
                            return Err(err);
                        }
                        let (env, sup) = parse_tier1_envelope_or_silent(raw_text.as_bytes())?;
                        verify_envelope_canonical_diary(&env)?;
                        (DecisionTier::Tier1, env, sup, Some(model_id))
                    }
                    Err(()) => (
                        DecisionTier::Tier1,
                        DecisionEnvelope {
                            decision: DecisionKind::Silent,
                            reason_code: DecisionReasonCode::Tier1ParseFallback,
                            urgency: DecisionUrgency::Low,
                            rationale: "Tier-1 model call failed; defaulting silent.".to_owned(),
                            moves: Vec::new(),
                        },
                        Some("tier1_call_failed"),
                        Some(model_id),
                    ),
                }
            }
        },
    };

    // If Phase A decided Silent or DeferToWaitingRoom, zero Phase B / Phase C / feed emission!
    if matches!(
        envelope.decision,
        DecisionKind::Silent | DecisionKind::DeferToWaitingRoom
    ) {
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        // H4: Check staleness even on Silent/DeferToWaitingRoom branches.
        if harness.current_decide_gen() != snap_gen {
            return Ok(drop_stale_flight(
                svc,
                user,
                channel,
                None,
                now_ms,
                tier,
                envelope,
                None,
                None,
                &candidate.world_state_hash,
                latency_ms,
                tokens_total,
            )
            .await);
        }
        let mut parked_tier0 = false;
        if matches!(envelope.decision, DecisionKind::DeferToWaitingRoom)
            && svc.attention_waiting_room_v1()
        {
            let deferred_reason = match envelope.reason_code {
                DecisionReasonCode::QuietHoursDeferred => {
                    autorouter::attention::DeferredReason::QuietHours
                }
                DecisionReasonCode::BudgetCapDeferred => {
                    autorouter::attention::DeferredReason::InterruptionBudget
                }
                _ => autorouter::attention::DeferredReason::AttentionCap,
            };
            let svc_park = Arc::clone(svc);
            let user_park = user.to_owned();
            let chan_park = channel.to_owned();
            let fam_park = candidate.family.clone();
            let target_park = candidate.target_id.clone();
            let sig_park = candidate.signature.clone();
            let title_park = autorouter::decide_speak::clamp_chars(
                if candidate.proposed_rationale.trim().is_empty() {
                    &candidate.family
                } else {
                    &candidate.proposed_rationale
                },
                120,
            );
            let summary_park = autorouter::decide_speak::clamp_chars(
                if candidate.summary_facts.trim().is_empty() {
                    &envelope.rationale
                } else {
                    &candidate.summary_facts
                },
                400,
            );
            let parked_res = tokio::task::spawn_blocking(move || {
                crate::agents_attention::park_tier0_deferred_item(
                    &svc_park,
                    privacy,
                    &user_park,
                    &chan_park,
                    &fam_park,
                    &target_park,
                    &sig_park,
                    &title_park,
                    &summary_park,
                    deferred_reason,
                    now_ms,
                )
            })
            .await
            .map_err(|_| DecidePipelineError::StoreError("tier0_park_join_failed".to_owned()))?
            .map_err(map_attention_error)?;
            parked_tier0 = parked_res.is_some();
        }
        record_ledger_async(
            svc,
            user,
            channel,
            None,
            now_ms,
            tier,
            envelope.decision,
            envelope.reason_code,
            &candidate.world_state_hash,
            latency_ms,
            tokens_total,
            suppressed_tier,
        )
        .await;
        return Ok(DecideSpeakFlightOutcome {
            tier,
            envelope,
            receipt: None,
            spoken: None,
            feed_item_id: None,
            suppressed_by: suppressed_tier.map(str::to_owned),
            dropped_stale: false,
            parked_in_waiting_room: parked_tier0,
            phase_b_had_setback: false,
            latency_ms,
            tokens_out: tokens_total,
        });
    }

    // 5. H4 + M1: Pre-Phase-B governance + CAS staleness check BEFORE any tool side effects!
    check_decide_governance_async(svc, user, false).await?;
    if harness.current_decide_gen() != snap_gen {
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        return Ok(drop_stale_flight(
            svc,
            user,
            channel,
            None,
            now_ms,
            tier,
            envelope,
            None,
            None,
            &candidate.world_state_hash,
            latency_ms,
            tokens_total,
        )
        .await);
    }

    // 6. Phase B — Verify & Execute moves BEFORE Phase C (Speak) can ever run!
    let model_for_b = resolved_model.as_deref().unwrap_or("");
    let (receipt, phase_b_had_setback, phase_b_parked) = match execute_phase_b_moves(
        svc,
        harness,
        user,
        channel,
        model_for_b,
        &envelope,
        &candidate.family,
        snap_gen,
        now_ms,
        defer_setback_to_caller,
    )
    .await?
    {
        PhaseBOutcome::Completed {
            receipt,
            had_setback,
            parked_in_waiting_room,
        } => (receipt, had_setback, parked_in_waiting_room),
        PhaseBOutcome::DroppedStale { ask_run_id } => {
            if let Some(ref rid) = ask_run_id {
                cancel_ask_run_async(svc, user, rid, "stale_decide_gen", now_ms).await;
            }
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Ok(drop_stale_flight(
                svc,
                user,
                channel,
                ask_run_id.as_deref(),
                now_ms,
                tier,
                envelope,
                None,
                None,
                &candidate.world_state_hash,
                latency_ms,
                tokens_total,
            )
            .await);
        }
    };

    // 7..9. r3-LOW-1: Wrap ALL post-Phase-B steps in a single Result block so EVERY error path
    //       (Diary checks, build_speak_request_body, finalize_speak_output, governance revocation,
    //       and final commit/join errors) deterministically cancels any opened Phase-B Ask run.
    let ask_run_id_guard = receipt.run_id.clone();
    let post_phase_b_res: Result<DecideSpeakFlightOutcome, DecidePipelineError> = async {
        // 7. H4 + r2-HIGH-1: Pre-Phase-C governance + CAS staleness check BEFORE Speak LLM call!
        check_decide_governance_async(svc, user, false).await?;
        if harness.current_decide_gen() != snap_gen {
            if let Some(ref rid) = receipt.run_id {
                cancel_ask_run_async(svc, user, rid, "stale_decide_gen", now_ms).await;
            }
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let rid = receipt.run_id.clone();
            return Ok(drop_stale_flight(
                svc,
                user,
                channel,
                rid.as_deref(),
                now_ms,
                tier,
                envelope,
                Some(receipt),
                None,
                &candidate.world_state_hash,
                latency_ms,
                tokens_total,
            )
            .await);
        }

        // 8. Phase C — Speak (deterministic template for routine alerts or when busy/no model;
        //    structured SpeakEnvelope JSON LLM call verified 1-to-1 against `&receipt` otherwise).
        let speak_model = if candidate.is_routine_alert {
            None
        } else if let Some(ref m) = resolved_model {
            if svc.busy(now_ms) {
                None
            } else {
                Some(m.clone())
            }
        } else {
            match resolve_loaded_local_model_if_idle(svc, now_ms).await {
                IdleModelCheck::Ready(m) => Some(m),
                IdleModelCheck::OwnerActive | IdleModelCheck::NoModelLoaded => None,
            }
        };

        let (candidate_text, used_llm) = if candidate.is_routine_alert || speak_model.is_none() {
            (
                render_deterministic_template(
                    &receipt,
                    envelope.reason_code,
                    &candidate.summary_facts,
                    &candidate.world_state_hash,
                    candidate.is_brief,
                ),
                false,
            )
        } else {
            let loaded_model = speak_model.as_deref().unwrap_or("");
            let tick_now = harness.readout_tick_now(u64::try_from(now_ms.max(0)).unwrap_or(0));
            let feeling_words = tick_now
                .as_ref()
                .map(|t| t.feeling.words.as_str())
                .unwrap_or("steady");
            let top_need = tick_now
                .as_ref()
                .map(|t| {
                    let n = &t.needs;
                    let pairs = [
                        ("maintenance", n.maintenance),
                        ("curiosity", n.curiosity),
                        ("follow_through", n.follow_through),
                        ("creation", n.creation),
                        ("quiet", n.quiet),
                    ];
                    pairs
                        .into_iter()
                        .max_by(|a, b| a.1.total_cmp(&b.1))
                        .map_or("maintenance", |(k, _)| k)
                        .to_owned()
                })
                .unwrap_or_else(|| "maintenance".to_owned());

            // H3: Run canonical Diary + control-char guard on EVERY Speak prompt input!
            if let Err(err) = verify_str_canonical_diary(feeling_words)
                .and_then(|()| verify_str_canonical_diary(&top_need))
            {
                audit_decide_denied(svc, user, now_ms, "diary_speak_prompt");
                return Err(err);
            }

            let speak_req = build_speak_request_body(
                loaded_model,
                &receipt,
                feeling_words,
                &top_need,
                &candidate.summary_facts,
                forbidden_phrases,
                candidate.is_brief,
            )?;
            let speak_res = if let Some(engine) = svc.engine_arc() {
                engine.complete(speak_req, SPEAK_TIMEOUT).await
            } else {
                Err(())
            };
            match speak_res {
                Ok(resp) => {
                    let (txt, tok) = extract_completion_text_and_tokens(&resp);
                    tokens_total = tokens_total.saturating_add(tok);
                    if let Err(err) = verify_str_canonical_diary(&txt) {
                        audit_decide_denied(svc, user, now_ms, "diary_speak_output");
                        return Err(err);
                    }
                    (txt, true)
                }
                Err(()) => (
                    render_deterministic_template(
                        &receipt,
                        envelope.reason_code,
                        &candidate.summary_facts,
                        &candidate.world_state_hash,
                        candidate.is_brief,
                    ),
                    false,
                ),
            }
        };

        let spoken = finalize_speak_output(
            &candidate_text,
            &envelope.rationale,
            &receipt,
            envelope.reason_code,
            &candidate.summary_facts,
            &candidate.world_state_hash,
            envelope.urgency,
            candidate.is_brief,
            used_llm,
            now_ms,
            &ring,
        )?;

        if let Err(err) = verify_str_canonical_diary(&spoken.text) {
            audit_decide_denied(svc, user, now_ms, "diary_final_speak");
            return Err(err);
        }

        // 9. Re-check governance + CAS commit BEFORE atomically persisting ring + feed + ledger (`H4`, `H5`).
        check_decide_governance_async(svc, user, false).await?;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if !harness.cas_decide_gen(snap_gen) {
            if let Some(ref rid) = receipt.run_id {
                cancel_ask_run_async(svc, user, rid, "stale_decide_gen", now_ms).await;
            }
            let rid = receipt.run_id.clone();
            return Ok(drop_stale_flight(
                svc,
                user,
                channel,
                rid.as_deref(),
                now_ms,
                tier,
                envelope,
                Some(receipt),
                Some(spoken),
                &candidate.world_state_hash,
                latency_ms,
                tokens_total,
            )
            .await);
        }

        // H5 + M5 + L2 + r2 HIGH-1/HIGH-3: Single atomic SQLite IMMEDIATE transaction for
        // Attention Budget + delivery/park + ring + optional feed + ledger.
        let svc_commit = Arc::clone(svc);
        let user_c = user.to_owned();
        let chan_c = channel.to_owned();
        let fam_c = candidate.family.clone();
        let target_c = candidate.target_id.clone();
        let sig_c = candidate.signature.clone();
        let hash_c = candidate.world_state_hash.clone();
        let rhash_c = spoken.rationale_hash.clone();
        let fps_c = spoken.ngram_fp.clone();
        let text_c = spoken.text.clone();
        let mut envelope_final = envelope;
        let mut should_emit = emit_to_feed && spoken.should_emit;
        let mut suppressed_final = spoken.suppressed_by.or(suppressed_tier);
        let mut parked_in_waiting_room = false;
        if phase_b_parked && receipt.pending_approval_id.is_none() {
            should_emit = false;
            envelope_final.decision = DecisionKind::DeferToWaitingRoom;
            suppressed_final = suppressed_final.or(Some("parked_waiting_room"));
            parked_in_waiting_room = true;
        }
        let reason_str = envelope_final.reason_code.as_str();
        let decision_str = envelope_final.decision.as_str();
        let run_id_c = receipt.run_id.clone();
        let title_c = autorouter::decide_speak::clamp_chars(&candidate.family, 80);
        let couple_attention =
            should_emit && receipt.pending_approval_id.is_none() && svc.attention_waiting_room_v1();
        let priority_c = match envelope_final.urgency {
            autorouter::decide_speak::DecisionUrgency::High => 90,
            autorouter::decide_speak::DecisionUrgency::Normal => 50,
            autorouter::decide_speak::DecisionUrgency::Low => 20,
        };
        let is_urgent_integrity_c = envelope_final.urgency
            == autorouter::decide_speak::DecisionUrgency::High
            && candidate.is_routine_alert;
        let is_brief_c = candidate.is_brief;
        let kind_c = if candidate.is_brief {
            "brief.nudge"
        } else {
            "decide.speak"
        };

        let (commit_feed_id, coupled_parked_reason, coupled_dup_urgent) =
            tokio::task::spawn_blocking(
                move || -> Result<
                    (
                        Option<String>,
                        Option<autorouter::attention::DeferredReason>,
                        bool,
                    ),
                    DecidePipelineError,
                > {
                    let body = json!({
                        "markdown": text_c,
                        "reason_code": reason_str,
                        "actor": RHYTHM_TICK_TRIGGER,
                    });
                    let ring_entry = NewRepetitionRingEntry {
                        user_id: &user_c,
                        channel: &chan_c,
                        family: &fam_c,
                        target_id: &target_c,
                        signature: &sig_c,
                        world_state_hash: &hash_c,
                        rationale_hash: &rhash_c,
                        ngram_fp: &fps_c,
                        count: 1,
                        last_at: now_ms,
                    };
                    let feed_opt = if should_emit {
                        Some((
                            user_c.as_str(),
                            NewFeed {
                                run_id: run_id_c.as_deref(),
                                kind: kind_c,
                                channel: &chan_c,
                                title: &title_c,
                                body: &body,
                            },
                            now_ms,
                        ))
                    } else {
                        None
                    };
                    let decision_event = NewDecisionEvent {
                        user_id: &user_c,
                        channel: &chan_c,
                        run_id: run_id_c.as_deref(),
                        at: now_ms,
                        tier: i64::from(tier as u8),
                        decision: decision_str,
                        reason_code: reason_str,
                        world_state_hash: &hash_c,
                        latency_ms: i64::try_from(latency_ms).unwrap_or(i64::MAX),
                        tokens_out: i64::try_from(tokens_total).unwrap_or(i64::MAX),
                        suppressed_by: suppressed_final,
                    };

                    if couple_attention {
                        let gate_req = crate::agents_attention::ProactiveGateRequest {
                            user: &user_c,
                            channel: &chan_c,
                            kind: autorouter::mind::MindItemKind::Want,
                            family: &fam_c,
                            target_id: &target_c,
                            signature: &sig_c,
                            title: &title_c,
                            summary: &text_c,
                            priority: priority_c,
                            is_owner_started: false,
                            is_urgent_integrity: is_urgent_integrity_c,
                            is_brief: is_brief_c,
                            is_night_pass: false,
                            source_run_id: run_id_c.as_deref(),
                            action_payload_json: None,
                            now_ms,
                        };
                        let coupled =
                            crate::agents_attention::commit_decide_speak_with_attention_gate(
                                &svc_commit,
                                privacy,
                                &gate_req,
                                &ring_entry,
                                feed_opt,
                                &decision_event,
                                limits,
                                || {
                                    #[cfg(test)]
                                    if svc_commit.should_fail_decide_commit() {
                                        return Err(
                                            autorouter::attention::AttentionError::InvalidInput(
                                                "injected_commit_error",
                                            ),
                                        );
                                    }
                                    Ok(())
                                },
                            )
                            .map_err(map_attention_error)?;
                        return Ok((
                            coupled.feed_item_id,
                            coupled.parked_reason,
                            coupled.suppressed_duplicate_urgent,
                        ));
                    }

                    // Final synchronous governance re-check right before writing ring/feed/ledger.
                    check_decide_governance(&svc_commit, &user_c, false)?;
                    #[cfg(test)]
                    if svc_commit.should_fail_decide_commit() {
                        return Err(DecidePipelineError::StoreError(
                            "injected_commit_error".to_owned(),
                        ));
                    }
                    let committed = svc_commit
                        .store
                        .commit_decide_speak_emission(
                            &ring_entry,
                            feed_opt,
                            &decision_event,
                            limits,
                        )
                        .map_err(|e| {
                            DecidePipelineError::StoreError(format!(
                                "atomic decide commit failed: {e:?}"
                            ))
                        })?;
                    Ok((committed.feed_id, None, false))
                },
            )
            .await
            .map_err(|_| DecidePipelineError::StoreError("commit_join_failed".to_owned()))??;

        if let Some(reason) = coupled_parked_reason {
            envelope_final.decision = DecisionKind::DeferToWaitingRoom;
            suppressed_final = Some(reason.as_str());
            parked_in_waiting_room = true;
        } else if coupled_dup_urgent {
            envelope_final.decision = DecisionKind::Silent;
            suppressed_final = Some("urgent_signature_dedup");
        }

        Ok(DecideSpeakFlightOutcome {
            tier,
            envelope: envelope_final,
            receipt: Some(receipt),
            spoken: Some(spoken),
            feed_item_id: commit_feed_id,
            suppressed_by: suppressed_final.map(str::to_owned),
            dropped_stale: false,
            parked_in_waiting_room,
            phase_b_had_setback,
            latency_ms,
            tokens_out: tokens_total,
        })
    }
    .await;

    match post_phase_b_res {
        Ok(outcome) => Ok(outcome),
        Err(err) => {
            if let Some(ref rid) = ask_run_id_guard {
                let reason = cancel_reason_for_post_phase_b_error(&err);
                cancel_ask_run_async(svc, user, rid, reason, now_ms).await;
            }
            Err(err)
        }
    }
}

fn cancel_reason_for_post_phase_b_error(err: &DecidePipelineError) -> &'static str {
    match err {
        DecidePipelineError::DiaryForbidden | DecidePipelineError::ControlCharsForbidden => {
            "diary_denied"
        }
        DecidePipelineError::Disabled
        | DecidePipelineError::NotAllowed
        | DecidePipelineError::UserPaused
        | DecidePipelineError::TaskToolsDisabled => "governance_revoked",
        DecidePipelineError::StoreError(_) => "commit_failed",
        _ => "post_phase_b_error",
    }
}

#[allow(clippy::too_many_arguments)]
async fn record_ledger_async(
    svc: &Arc<Service>,
    user: &str,
    channel: &str,
    run_id: Option<&str>,
    now_ms: i64,
    tier: DecisionTier,
    decision: DecisionKind,
    reason_code: DecisionReasonCode,
    world_state_hash: &str,
    latency_ms: u64,
    tokens_out: u64,
    suppressed_by: Option<&'static str>,
) {
    let svc_bg = Arc::clone(svc);
    let user_bg = user.to_owned();
    let chan_bg = channel.to_owned();
    let rid_bg = run_id.map(str::to_owned);
    let hash_bg = world_state_hash.to_owned();
    let limits = decide_retention_limits();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = svc_bg.store.record_decision_event(
            &NewDecisionEvent {
                user_id: &user_bg,
                channel: &chan_bg,
                run_id: rid_bg.as_deref(),
                at: now_ms,
                tier: i64::from(tier as u8),
                decision: decision.as_str(),
                reason_code: reason_code.as_str(),
                world_state_hash: &hash_bg,
                latency_ms: i64::try_from(latency_ms).unwrap_or(i64::MAX),
                tokens_out: i64::try_from(tokens_out).unwrap_or(i64::MAX),
                suppressed_by,
            },
            limits,
        );
    })
    .await;
}
