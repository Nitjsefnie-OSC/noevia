//! Wave 4 Mechanic 1: Zero-LLM Tick Dispatch Bridge into the `#4245`/`#4268` Agents Action Layer.
//!
//! Translates a validated `autorouter::tick::TickProposal` into a governed `server-agents` task
//! run via `agents_runner::Service::create_task_triggered_checked(..., RHYTHM_TICK_TRIGGER, true)`:
//! - **Canonical Diary isolation:** rejects `DiaryPrivate`, `TemporaryNoRecord`, and any Diary
//!   marker in raw `title`, raw `prompt`, or raw unsanitized `proposal.family` (BEFORE
//!   `sanitize_slug`) using `noevia-server`'s canonical Diary guards (`web_search_routes::is_diary_blocked_text`,
//!   `agents_routes::touches_diary`, `agents_tools::is_diary_tool`, `brain_path_deny::brain_path_refusal`,
//!   and `autorouter::tick::contains_diary_marker`).
//! - **Atomic governance admission (no TOCTOU):** checks `admin.allows(user)`,
//!   `admin.task_tools_enabled`, and `!settings.paused` inside `server_agents::Store::create_run_checked`'s
//!   SQLite `IMMEDIATE` transaction.
//! - **Single-model 16 GB budget (`#4085`):** uses non-manual trigger `"rhythm_tick"` so
//!   `agents_runner` NEVER loads or swaps a GPU model automatically, and halts (never falls back
//!   to plain toolless LLM completion) if `task_tools_enabled` turns off mid-flight.
//! - **Reuses `#4245`/`#4268` walls unchanged:** `harness = "auto"`, `approval = "ask"`,
//!   Round 0 starts with `CORE_READ_TOOLS + find_tools`, and any `Ask`-tier tool pauses on a
//!   full-argument approval card (`POST /api/agents/approvals/{id}`).

use crate::agents_runner::{Service, TaskSpec};
use crate::agents_tools;
use crate::brain_path_deny;
use crate::web_search_routes;
use autorouter::handover::SessionPrivacy;
use autorouter::tick::{
    contains_diary_marker, TickActionFamily, TickDecision, TickEngine, TickError, TickProposal,
    TickRunnerOutput,
};
use js_json::JValue;
use std::sync::Arc;

/// Trigger recorded on runs spawned by the zero-LLM background tick.
/// Non-manual trigger guarantees `#4085`: never loads or swaps a GPU model automatically.
pub const RHYTHM_TICK_TRIGGER: &str = "rhythm_tick";

/// Typed refusal reasons for tick dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TickDispatchError {
    DiaryForbidden,
    TemporaryNotPersisted,
    NotAllowed,
    TaskToolsDisabled,
    UserPaused,
    InvalidProposal(&'static str),
    NonUtf8Input,
    ControlCharsForbidden,
    Refused(server_agents::Refusal),
    StoreError(String),
}

fn text_touches_diary_canonical(raw: &str) -> bool {
    contains_diary_marker(raw)
        || web_search_routes::is_diary_blocked_text(raw)
        || crate::agents_routes::touches_diary(Some(raw), Some(raw))
        || agents_tools::is_diary_tool(raw)
        || brain_path_deny::brain_path_refusal(Some(false), None, &JValue::Str(raw.to_owned()))
            .is_some()
}

/// Validate and dispatch a `TickProposal` through the `#4245`/`#4268` Agents action layer.
///
/// Atomically checks `admin.allows(user)`, `admin.task_tools_enabled`, and `!settings.paused`
/// inside `server_agents::Store::create_run_checked`'s SQLite `IMMEDIATE` transaction.
pub fn dispatch_tick_proposal(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    proposal: &TickProposal,
    now_ms: i64,
) -> Result<String, TickDispatchError> {
    match privacy {
        SessionPrivacy::StandardLocal => {}
        SessionPrivacy::DiaryPrivate => {
            audit_denied(svc, user, now_ms, "diary_private");
            return Err(TickDispatchError::DiaryForbidden);
        }
        SessionPrivacy::TemporaryNoRecord => {
            audit_denied(svc, user, now_ms, "temporary_no_record");
            return Err(TickDispatchError::TemporaryNotPersisted);
        }
    }

    let title = proposal.title.trim();
    let prompt = proposal.prompt.trim();
    if title.is_empty() || title.chars().count() > 80 {
        return Err(TickDispatchError::InvalidProposal("bad_title"));
    }
    if prompt.is_empty() || prompt.chars().count() > 8192 {
        return Err(TickDispatchError::InvalidProposal("bad_prompt"));
    }

    // Single-authority fail-closed check: reject control characters and canonical Diary markers
    // on raw unsanitized family BEFORE `sanitize_slug`, plus title/prompt/hash/feeling_words.
    match proposal.validate_no_diary() {
        Ok(()) => {}
        Err(TickError::ControlCharsForbidden) => {
            audit_denied(svc, user, now_ms, "control_chars");
            return Err(TickDispatchError::ControlCharsForbidden);
        }
        Err(_) => {
            audit_denied(svc, user, now_ms, "diary_marker");
            return Err(TickDispatchError::DiaryForbidden);
        }
    }
    if let Some(raw_box) = proposal.family.raw_box_id() {
        if text_touches_diary_canonical(raw_box) {
            audit_denied(svc, user, now_ms, "diary_marker");
            return Err(TickDispatchError::DiaryForbidden);
        }
    }
    let family_key = proposal.family.canonical_key();
    if text_touches_diary_canonical(title)
        || text_touches_diary_canonical(prompt)
        || text_touches_diary_canonical(&family_key)
    {
        audit_denied(svc, user, now_ms, "diary_marker");
        return Err(TickDispatchError::DiaryForbidden);
    }

    let spec = TaskSpec {
        prompt: prompt.to_owned(),
        harness: "auto".to_owned(),
        effort: "low".to_owned(),
        approval: "ask".to_owned(),
        client_sent_at: None,
        time_zone: None,
        channel: None,
        channel_context: None,
        reply_scope: None,
    };

    // Atomic IMMEDIATE SQLite admission checking allows + task_tools_enabled + !paused together.
    match svc.create_tick_task(user, title, spec, proposal.family.clone()) {
        Ok(Ok(run_id)) => {
            let _ = svc.store.audit(
                user,
                now_ms,
                &server_agents::Audit {
                    run_id: Some(&run_id),
                    actor: RHYTHM_TICK_TRIGGER,
                    action: "tick.dispatch",
                    target: Some(&family_key),
                    outcome: "accepted",
                    detail_code: Some("ask"),
                },
            );
            Ok(run_id)
        }
        Ok(Err(server_agents::Refusal::NotAllowed)) => {
            audit_denied(svc, user, now_ms, "not_allowed");
            Err(TickDispatchError::NotAllowed)
        }
        Ok(Err(server_agents::Refusal::TaskToolsDisabled)) => {
            audit_denied(svc, user, now_ms, "task_tools_disabled");
            Err(TickDispatchError::TaskToolsDisabled)
        }
        Ok(Err(server_agents::Refusal::Paused)) => {
            audit_denied(svc, user, now_ms, "user_paused");
            Err(TickDispatchError::UserPaused)
        }
        Ok(Err(refusal)) => {
            audit_denied(svc, user, now_ms, refusal.code());
            Err(TickDispatchError::Refused(refusal))
        }
        Err(err) => Err(TickDispatchError::StoreError(format!(
            "create_task_triggered_checked failed: {err:?}"
        ))),
    }
}

/// Single-authority fail-closed server ingress for raw runner-emitted `tick_proposal.json` bytes.
///
/// Rejects non-UTF-8 bytes, control characters, oversized payloads, and any canonical Diary marker
/// BEFORE constructing or dispatching a governed Agents run.
pub fn dispatch_tick_proposal_bytes(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    raw_proposal_bytes: &[u8],
    now_ms: i64,
) -> Result<String, TickDispatchError> {
    let proposal = match TickProposal::from_json_bytes(raw_proposal_bytes) {
        Ok(p) => p,
        Err(TickError::NonUtf8Input) => {
            audit_denied(svc, user, now_ms, "non_utf8");
            return Err(TickDispatchError::NonUtf8Input);
        }
        Err(TickError::ControlCharsForbidden) => {
            audit_denied(svc, user, now_ms, "control_chars");
            return Err(TickDispatchError::ControlCharsForbidden);
        }
        Err(TickError::DiaryMarkerDetected | TickError::DiaryForbidden) => {
            audit_denied(svc, user, now_ms, "diary_marker");
            return Err(TickDispatchError::DiaryForbidden);
        }
        Err(TickError::StateTooLarge) => {
            audit_denied(svc, user, now_ms, "proposal_too_large");
            return Err(TickDispatchError::InvalidProposal("proposal_too_large"));
        }
        Err(_) => {
            audit_denied(svc, user, now_ms, "invalid_proposal_json");
            return Err(TickDispatchError::InvalidProposal("invalid_proposal_json"));
        }
    };
    dispatch_tick_proposal(svc, user, privacy, &proposal, now_ms)
}

/// Single-authority fail-closed ingestion of the sealed container's bounded STDOUT JSON bundle
/// (`<= 32 KiB`, zero `:rw` host mounts). Validates the entire bundle via `TickRunnerOutput::from_json_bytes`
/// BEFORE inspecting or dispatching any proposal through `dispatch_tick_proposal`.
pub fn ingest_runner_bundle_bytes(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    raw_stdout_bytes: &[u8],
    now_ms: i64,
) -> Result<(TickRunnerOutput, Option<String>), TickDispatchError> {
    let bundle = match TickRunnerOutput::from_json_bytes(raw_stdout_bytes) {
        Ok(b) => b,
        Err(TickError::NonUtf8Input) => {
            audit_denied(svc, user, now_ms, "non_utf8");
            return Err(TickDispatchError::NonUtf8Input);
        }
        Err(TickError::ControlCharsForbidden) => {
            audit_denied(svc, user, now_ms, "control_chars");
            return Err(TickDispatchError::ControlCharsForbidden);
        }
        Err(TickError::DiaryMarkerDetected | TickError::DiaryForbidden) => {
            audit_denied(svc, user, now_ms, "diary_marker");
            return Err(TickDispatchError::DiaryForbidden);
        }
        Err(TickError::StateTooLarge) => {
            audit_denied(svc, user, now_ms, "bundle_too_large");
            return Err(TickDispatchError::InvalidProposal("bundle_too_large"));
        }
        Err(_) => {
            audit_denied(svc, user, now_ms, "invalid_bundle_json");
            return Err(TickDispatchError::InvalidProposal("invalid_bundle_json"));
        }
    };
    let dispatched = match &bundle.decision {
        TickDecision::Propose { proposal, .. } => Some(dispatch_tick_proposal(
            svc, user, privacy, proposal, now_ms,
        )?),
        TickDecision::SkipKeepGoing { .. } => None,
    };
    Ok((bundle, dispatched))
}

/// Feed a completed run or approval decision back into `TickEngine` (`7.5x` setback +
/// per-family failure backoff on failure or approval rejection).
pub fn record_tick_dispatch_outcome(
    engine: &mut TickEngine,
    privacy: SessionPrivacy,
    family: TickActionFamily,
    ok: bool,
    rejected_approval: bool,
    now_utc_ms: u64,
) -> Result<(), TickError> {
    engine.record_outcome(privacy, family, ok, rejected_approval, now_utc_ms)
}

fn audit_denied(svc: &Arc<Service>, user: &str, now_ms: i64, reason: &str) {
    let _ = svc.store.audit(
        user,
        now_ms,
        &server_agents::Audit {
            run_id: None,
            actor: RHYTHM_TICK_TRIGGER,
            action: "tick.denied",
            target: None,
            outcome: "denied",
            detail_code: Some(reason),
        },
    );
}
