//! Wave 4 Autonomy — Mechanic 2: Decide-Then-Speak server pipeline.
//!
//! Wires `autorouter::decide_speak` into `noevia-server` with every security and reliability
//! invariant from Wave 4 PR 1 applied up front:
//! - Default OFF behind strict admin switch `NOEVIA_DECIDE_SPEAK_V1=1` (verified startup constants
//!   digest).
//! - Pause / admin / `allows(user)` / `task_tools_enabled` checks FIRST before any LLM call,
//!   tool execution, or feed emission.
//! - Canonical Diary guards in Rust ONLY (`crate::agents_tick::text_touches_diary_canonical`,
//!   reusing all 5 server Diary guards on candidate inputs, Tier-1 decoded envelopes, Phase-B
//!   receipts, and Phase-C spoken text).
//! - Single-model 16 GB budget & interactive preemption: defers immediately when `svc.busy(now_ms)`
//!   (active Slot-0 interactive owner chat / admission leases) and ONLY reuses the already-loaded
//!   single local model (`max_tokens <= 128`, `temperature = 0.0`, `enable_thinking = false`),
//!   NEVER calling `loader.load()` or swapping models.
//! - Single-flight (`BrainHarnessState::lock_decide_flight`) + CAS (`cas_decide_gen`) so
//!   concurrent state moves/pauses drop stale emissions cleanly.
//! - Phase B (Verify & Execute against `#4245`/`#4268` `ToolHost` + `decide_tool_call(..., "ask")`)
//!   ALWAYS precedes Phase C (Speak), passing an immutable `&ExecutionReceipt`.
//! - Hashes-only persistence in `agent_decision_events` and `agent_repetition_ring` (zero raw
//!   prose or Diary text in audit/ring tables).

use std::sync::Arc;
use std::time::{Duration, Instant};

use autorouter::decide_speak::{
    build_speak_request_body, build_tier1_request_body, finalize_speak_output,
    parse_tier1_envelope_or_silent, render_deterministic_template, tier0_decide, DecideCandidate,
    DecideSpeakError, DecisionEnvelope, DecisionKind, DecisionReasonCode, DecisionTier,
    DecisionUrgency, ExecutionReceipt, MoveResult, RepetitionRingEntry, SpeakOutcome, Tier0Outcome,
};
use autorouter::handover::SessionPrivacy;
use autorouter::tick::TickActionFamily;
use serde_json::{json, Value};
use server_agents::{NewDecisionEvent, NewFeed, NewRepetitionRingEntry};

use crate::agents_runner::Service;
use crate::agents_tick::{text_touches_diary_canonical, RHYTHM_TICK_TRIGGER};
use crate::agents_tools::{decide_tool_call, ToolDecision};
use crate::brain_harness::BrainHarnessState;

const TIER1_TIMEOUT: Duration = Duration::from_secs(15);
const SPEAK_TIMEOUT: Duration = Duration::from_secs(20);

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
    pub latency_ms: u64,
    pub tokens_out: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IdleModelCheck {
    Ready(String),
    OwnerActive,
    NoModelLoaded,
}

fn audit_decide_denied(svc: &Service, user: &str, now_ms: i64, code: &str) {
    let _ = svc.store.audit(
        user,
        now_ms,
        &server_agents::Audit {
            run_id: None,
            actor: "decide_speak",
            action: "decide.denied",
            target: None,
            outcome: "denied",
            detail_code: Some(code),
        },
    );
}

/// Governance check run FIRST before any Tier-1 LLM call, Phase-B execution, or Phase-C Speak.
pub(crate) fn check_decide_governance(
    svc: &Service,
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
    if require_task_tools && !adm.task_tools_enabled {
        return Err(DecidePipelineError::TaskToolsDisabled);
    }
    let settings = svc
        .store
        .settings(user)
        .map_err(|e| DecidePipelineError::StoreError(format!("settings read failed: {e:?}")))?;
    if settings.paused {
        return Err(DecidePipelineError::UserPaused);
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
    .map_err(|_| DecidePipelineError::StoreError("governance_join_failed".to_owned()))?
}

/// Canonical server Diary check across all candidate strings (single Rust authority).
fn verify_candidate_canonical_diary(c: &DecideCandidate) -> Result<(), DecidePipelineError> {
    for s in [
        c.family.as_str(),
        c.target_id.as_str(),
        c.signature.as_str(),
        c.world_state_hash.as_str(),
        c.proposed_rationale.as_str(),
        c.summary_facts.as_str(),
    ] {
        if text_touches_diary_canonical(s) {
            return Err(DecidePipelineError::DiaryForbidden);
        }
    }
    Ok(())
}

/// Canonical server Diary check across all decoded fields of a Tier-1 `DecisionEnvelope`.
fn verify_envelope_canonical_diary(env: &DecisionEnvelope) -> Result<(), DecidePipelineError> {
    if text_touches_diary_canonical(&env.rationale) {
        return Err(DecidePipelineError::DiaryForbidden);
    }
    for mv in &env.moves {
        if text_touches_diary_canonical(&mv.tool) {
            return Err(DecidePipelineError::DiaryForbidden);
        }
        let enc = serde_json::to_string(&mv.args).unwrap_or_default();
        if text_touches_diary_canonical(&enc) {
            return Err(DecidePipelineError::DiaryForbidden);
        }
    }
    Ok(())
}

/// Check interactive owner preemption FIRST (`svc.busy(now_ms)`), then inspect the already-loaded
/// local model without EVER loading or swapping a model.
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
    for m in models {
        let loaded = m
            .pointer("/status/value")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("loaded"));
        if loaded {
            if let Some(id) = m.get("id").and_then(Value::as_str) {
                let id = id.trim();
                if !id.is_empty() && !text_touches_diary_canonical(id) {
                    return IdleModelCheck::Ready(id.to_owned());
                }
            }
        }
    }
    IdleModelCheck::NoModelLoaded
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

/// Phase B: Verify & Execute every move in `envelope.moves` through the governed `#4245`/`#4268`
/// `ToolHost` + `decide_tool_call(..., "ask")` BEFORE Phase C (Speak) can ever run.
async fn execute_phase_b_moves(
    svc: &Arc<Service>,
    harness: &Arc<BrainHarnessState>,
    user: &str,
    loaded_model: &str,
    envelope: &DecisionEnvelope,
    family_wire: &str,
    now_ms: i64,
) -> Result<ExecutionReceipt, DecidePipelineError> {
    if envelope.moves.is_empty() {
        return Ok(ExecutionReceipt {
            run_id: None,
            move_results: Vec::new(),
            pending_approval_id: None,
        });
    }

    // Re-check governance with `require_task_tools = true` before running any move.
    let tools_allowed = check_decide_governance_async(svc, user, true).await.is_ok();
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
        record_phase_b_setback(harness, family_wire, now_ms);
        return Ok(ExecutionReceipt {
            run_id: None,
            move_results: results,
            pending_approval_id: None,
        });
    };
    let resolved = host.resolve(user, loaded_model, None).await;
    let live_policy = host.policy_snapshot(user, None).await;
    let user_dir = host.user_dir(user);

    let mut move_results = Vec::with_capacity(envelope.moves.len());
    let mut pending_approval_id: Option<String> = None;
    let mut any_failed = false;

    for mv in &envelope.moves {
        // Canonical Diary guard on tool name + args right before execution.
        if text_touches_diary_canonical(&mv.tool)
            || text_touches_diary_canonical(&mv.args.to_string())
        {
            audit_decide_denied(svc, user, now_ms, "diary_move");
            return Err(DecidePipelineError::DiaryForbidden);
        }

        let Ok(jargs) = js_json::wtf16::parse(&mv.args.to_string()) else {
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
                    if text_touches_diary_canonical(&out.text) {
                        audit_decide_denied(svc, user, now_ms, "diary_tool_output");
                        return Err(DecidePipelineError::DiaryForbidden);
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
                any_failed = true;
                let aid = format!("pending-{}-{}", mv.tool, now_ms);
                if pending_approval_id.is_none() {
                    pending_approval_id = Some(aid);
                }
                move_results.push(MoveResult {
                    tool: mv.tool.clone(),
                    ok: false,
                    error_code: Some("approval_required".to_owned()),
                    summary: autorouter::decide_speak::clamp_chars(&reason, 160),
                });
            }
            ToolDecision::Deny { message, is_diary } => {
                if is_diary {
                    audit_decide_denied(svc, user, now_ms, "diary_denied");
                    return Err(DecidePipelineError::DiaryForbidden);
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

    if any_failed {
        record_phase_b_setback(harness, family_wire, now_ms);
    }

    Ok(ExecutionReceipt {
        run_id: None,
        move_results,
        pending_approval_id,
    })
}

fn record_phase_b_setback(harness: &BrainHarnessState, family_wire: &str, now_ms: i64) {
    let fam = TickActionFamily::parse_wire(family_wire).unwrap_or(TickActionFamily::HealthCheck);
    let ts = u64::try_from(now_ms.max(0)).unwrap_or(0);
    let _ = harness.record_tick_outcome(SessionPrivacy::StandardLocal, fam, false, false, ts);
}

/// Optional Phase-A Tier-0 pre-filter for `TickProposal` ingestion when `NOEVIA_DECIDE_SPEAK_V1=1`:
/// returns `Ok(true)` if the proposal passes Tier 0, `Ok(false)` if suppressed/deferred at Tier 0
/// (and logged to `agent_decision_events`).
pub(crate) fn gate_tick_proposal_tier0(
    svc: &Service,
    user: &str,
    channel: &str,
    privacy: SessionPrivacy,
    cand: &DecideCandidate,
    now_ms: i64,
) -> Result<bool, DecidePipelineError> {
    verify_candidate_canonical_diary(cand)?;
    let rows = svc
        .store
        .load_repetition_ring(user, channel, now_ms)
        .map_err(|e| DecidePipelineError::StoreError(format!("ring load failed: {e:?}")))?;
    let ring = map_ring_rows(rows);
    match tier0_decide(privacy, cand, &ring, now_ms)? {
        Tier0Outcome::Decided {
            envelope,
            suppressed_by,
        } if matches!(
            envelope.decision,
            DecisionKind::Silent | DecisionKind::DeferToWaitingRoom
        ) =>
        {
            let _ = svc.store.record_decision_event(&NewDecisionEvent {
                user_id: user,
                channel,
                run_id: None,
                at: now_ms,
                tier: 0,
                decision: envelope.decision.as_str(),
                reason_code: envelope.reason_code.as_str(),
                world_state_hash: &cand.world_state_hash,
                latency_ms: 0,
                tokens_out: 0,
                suppressed_by,
            });
            Ok(false)
        }
        _ => Ok(true),
    }
}

/// Full end-to-end **Decide -> Execute -> Speak** flight serialized by `BrainHarnessState::lock_decide_flight`
/// with CAS (`cas_decide_gen`) and optional feed emission (`emit_to_feed`).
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
    if !enabled {
        return Err(DecidePipelineError::Disabled);
    }
    let _digest = harness
        .decide_constants_digest()
        .map_err(|_| DecidePipelineError::ConstantsMismatch)?;

    // 1. Privacy + canonical server Diary guard BEFORE governance/disk/LLM.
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
    verify_candidate_canonical_diary(candidate)?;

    // 2. Pause / admin / allows check FIRST before touching ring/LLM/tools!
    check_decide_governance_async(svc, user, false).await?;

    let started = Instant::now();
    // 3. Single-flight lock + CAS generation snapshot.
    let _flight = harness.lock_decide_flight().await;
    check_decide_governance_async(svc, user, false).await?;
    let snap_gen = harness.current_decide_gen();

    let svc_bg = Arc::clone(svc);
    let user_bg = user.to_owned();
    let chan_bg = channel.to_owned();
    let ring_rows = tokio::task::spawn_blocking(move || {
        svc_bg
            .store
            .load_repetition_ring(&user_bg, &chan_bg, now_ms)
    })
    .await
    .map_err(|_| DecidePipelineError::StoreError("ring_join_failed".to_owned()))?
    .map_err(|e| DecidePipelineError::StoreError(format!("ring load failed: {e:?}")))?;
    let ring = map_ring_rows(ring_rows);

    // 4. Phase A — Tier 0 deterministic rule gate (0 ms, 0 GPU).
    let (tier, envelope, suppressed_tier, tokens_tier1, loaded_model_opt) =
        match tier0_decide(privacy, candidate, &ring, now_ms)? {
            Tier0Outcome::Decided {
                envelope,
                suppressed_by,
            } => (
                DecisionTier::Tier0,
                envelope,
                suppressed_by,
                0_u64,
                None::<String>,
            ),
            Tier0Outcome::Ambiguous { .. } => {
                // Phase A — Tier 1: check interactive owner preemption FIRST!
                match resolve_loaded_local_model_if_idle(svc, now_ms).await {
                    IdleModelCheck::OwnerActive => (
                        DecisionTier::Tier0,
                        DecisionEnvelope {
                            decision: DecisionKind::DeferToWaitingRoom,
                            moves: Vec::new(),
                            reason_code: DecisionReasonCode::OwnerActiveDeferred,
                            rationale: "Deferred while owner chat is active.".to_owned(),
                            urgency: candidate.urgency,
                        },
                        Some("owner_active"),
                        0_u64,
                        None,
                    ),
                    IdleModelCheck::NoModelLoaded => (
                        DecisionTier::Tier0,
                        DecisionEnvelope {
                            decision: DecisionKind::DeferToWaitingRoom,
                            moves: Vec::new(),
                            reason_code: DecisionReasonCode::NoModelLoadedDeferred,
                            rationale: "Deferred because no local model is loaded.".to_owned(),
                            urgency: candidate.urgency,
                        },
                        Some("no_model_loaded"),
                        0_u64,
                        None,
                    ),
                    IdleModelCheck::Ready(loaded_model) => {
                        let req_body =
                            build_tier1_request_body(&loaded_model, candidate, forbidden_phrases)?;
                        let Some(engine) = svc.engine_arc() else {
                            return Err(DecidePipelineError::StoreError(
                                "engine_unavailable".to_owned(),
                            ));
                        };
                        match engine.complete(req_body, TIER1_TIMEOUT).await {
                            Ok(resp) => {
                                let (raw_text, tokens_out) =
                                    extract_completion_text_and_tokens(&resp);
                                if text_touches_diary_canonical(&raw_text) {
                                    audit_decide_denied(svc, user, now_ms, "diary_tier1_output");
                                    return Err(DecidePipelineError::DiaryForbidden);
                                }
                                let (env, suppressed) =
                                    parse_tier1_envelope_or_silent(raw_text.as_bytes())?;
                                verify_envelope_canonical_diary(&env)?;
                                (
                                    DecisionTier::Tier1,
                                    env,
                                    suppressed,
                                    tokens_out,
                                    Some(loaded_model),
                                )
                            }
                            Err(()) => (
                                DecisionTier::Tier1,
                                DecisionEnvelope {
                                    decision: DecisionKind::Silent,
                                    moves: Vec::new(),
                                    reason_code: DecisionReasonCode::Tier1ParseFallback,
                                    rationale: "Suppressed after Tier-1 backend error.".to_owned(),
                                    urgency: DecisionUrgency::Low,
                                },
                                Some("tier1_engine_error"),
                                0_u64,
                                Some(loaded_model),
                            ),
                        }
                    }
                }
            }
        };

    // If Phase A decided Silent or DeferToWaitingRoom -> record ledger event and stop (0 messages!).
    if matches!(
        envelope.decision,
        DecisionKind::Silent | DecisionKind::DeferToWaitingRoom
    ) {
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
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
            tokens_tier1,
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
            latency_ms,
            tokens_out: tokens_tier1,
        });
    }

    // 5. Phase B — Verify & Execute moves BEFORE any Speak step runs!
    let model_for_tools = loaded_model_opt.as_deref().unwrap_or("");
    let receipt = execute_phase_b_moves(
        svc,
        harness,
        user,
        model_for_tools,
        &envelope,
        &candidate.family,
        now_ms,
    )
    .await?;

    // 6. Phase C — Speak (strictly grounded in `&receipt`).
    let mut tokens_total = tokens_tier1;
    let use_template_only = candidate.is_routine_alert
        || loaded_model_opt.is_none()
        || svc.busy(now_ms)
        || svc.engine_arc().is_none();

    let (candidate_text, used_llm) = if use_template_only {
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
        let loaded_model = loaded_model_opt.as_deref().unwrap_or("");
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
                if text_touches_diary_canonical(&txt) {
                    audit_decide_denied(svc, user, now_ms, "diary_speak_output");
                    return Err(DecidePipelineError::DiaryForbidden);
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

    if text_touches_diary_canonical(&spoken.text) {
        audit_decide_denied(svc, user, now_ms, "diary_final_speak");
        return Err(DecidePipelineError::DiaryForbidden);
    }

    // 7. Re-check governance + CAS commit BEFORE emitting any user-facing feed item or mutating ring!
    check_decide_governance_async(svc, user, false).await?;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if !harness.cas_decide_gen(snap_gen) {
        record_ledger_async(
            svc,
            user,
            channel,
            receipt.run_id.as_deref(),
            now_ms,
            tier,
            envelope.decision,
            envelope.reason_code,
            &candidate.world_state_hash,
            latency_ms,
            tokens_total,
            Some("stale_decide_gen"),
        )
        .await;
        return Ok(DecideSpeakFlightOutcome {
            tier,
            envelope,
            receipt: Some(receipt),
            spoken: Some(spoken),
            feed_item_id: None,
            suppressed_by: Some("stale_decide_gen".to_owned()),
            dropped_stale: true,
            latency_ms,
            tokens_out: tokens_total,
        });
    }

    // Persist hashes-only repetition ring + optional feed emission + decision ledger.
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
    let reason_str = envelope.reason_code.as_str();
    let decision_str = envelope.decision.as_str();
    let suppressed_final = spoken.suppressed_by.or(suppressed_tier);
    let run_id_c = receipt.run_id.clone();
    let title_c = if candidate.is_brief {
        "Daily brief".to_owned()
    } else {
        format!("Update ({})", envelope.reason_code.as_str())
    };
    let kind_c = if candidate.is_brief {
        "brief"
    } else {
        "decide_speak"
    };

    let feed_item_id =
        tokio::task::spawn_blocking(move || -> Result<Option<String>, DecidePipelineError> {
            // Final synchronous pause/allows guard right before writing ring + feed.
            check_decide_governance(&svc_commit, &user_c, false)?;
            svc_commit
                .store
                .record_repetition_entry(&NewRepetitionRingEntry {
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
                })
                .map_err(|e| {
                    DecidePipelineError::StoreError(format!("ring record failed: {e:?}"))
                })?;
            let feed_id = if emit_to_feed {
                let body = json!({
                    "markdown": text_c,
                    "reason_code": reason_str,
                    "actor": RHYTHM_TICK_TRIGGER,
                });
                Some(
                    svc_commit
                        .store
                        .add_feed(
                            &user_c,
                            NewFeed {
                                run_id: run_id_c.as_deref(),
                                kind: kind_c,
                                channel: &chan_c,
                                title: &title_c,
                                body: &body,
                            },
                            now_ms,
                        )
                        .map_err(|e| {
                            DecidePipelineError::StoreError(format!("add_feed failed: {e:?}"))
                        })?,
                )
            } else {
                None
            };
            let _ = svc_commit.store.record_decision_event(&NewDecisionEvent {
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
            });
            Ok(feed_id)
        })
        .await
        .map_err(|_| DecidePipelineError::StoreError("commit_join_failed".to_owned()))??;

    Ok(DecideSpeakFlightOutcome {
        tier,
        envelope,
        receipt: Some(receipt),
        spoken: Some(spoken),
        feed_item_id,
        suppressed_by: suppressed_final.map(str::to_owned),
        dropped_stale: false,
        latency_ms,
        tokens_out: tokens_total,
    })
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
    let _ = tokio::task::spawn_blocking(move || {
        let _ = svc_bg.store.record_decision_event(&NewDecisionEvent {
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
        });
    })
    .await;
}
