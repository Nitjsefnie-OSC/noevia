//! Wave 4 Mechanic 1: Zero-LLM Tick Dispatch Bridge into the `#4245`/`#4268` Agents Action Layer.
//!
//! Translates a validated `autorouter::tick::TickProposal` into a governed `server-agents` task
//! run via `agents_runner::Service::create_task_triggered(..., RHYTHM_TICK_TRIGGER)`:
//! - **Zero Diary access:** rejects `DiaryPrivate`, `TemporaryNoRecord`, and any Diary marker in
//!   title/prompt/family fail-closed (audited `tick.denied`).
//! - **Live governance checks:** verifies `admin.allows(user)`, `admin.task_tools_enabled`, and
//!   `!settings.paused` before creating any run.
//! - **Single-model 16 GB budget (`#4085`):** uses non-manual trigger `"rhythm_tick"` so
//!   `agents_runner` NEVER loads or swaps a GPU model on its own.
//! - **Reuses `#4245`/`#4268` walls unchanged:** `harness = "auto"`, `approval = "ask"`,
//!   Round 0 starts with `CORE_READ_TOOLS + find_tools`, and any `Ask`-tier tool pauses on a
//!   full-argument approval card (`POST /api/agents/approvals/{id}`).
//! - **7.5x feedback:** `record_tick_dispatch_outcome` feeds rejections and failures back into
//!   `TickEngine` as `7.5x` setbacks with habituation tracking.

use crate::agents_runner::{Service, TaskSpec};
use crate::agents_tools;
use autorouter::handover::SessionPrivacy;
use autorouter::tick::{
    contains_diary_marker, TickActionFamily, TickEngine, TickError, TickProposal,
};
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
    Refused(server_agents::Refusal),
    StoreError(String),
}

/// Validate and dispatch a `TickProposal` through the `#4245`/`#4268` Agents action layer.
///
/// Never widens the tool allowlist, never skips required approvals (`approval: "ask"`), and
/// never loads/swaps a local GPU model (`trigger: "rhythm_tick"`).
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

    let family_key = proposal.family.canonical_key();
    if contains_diary_marker(title)
        || contains_diary_marker(prompt)
        || contains_diary_marker(&family_key)
        || agents_tools::is_diary_tool(title)
        || agents_tools::is_diary_tool(&family_key)
    {
        audit_denied(svc, user, now_ms, "diary_marker");
        return Err(TickDispatchError::DiaryForbidden);
    }

    let admin = svc
        .store
        .admin()
        .map_err(|e| TickDispatchError::StoreError(format!("admin read failed: {e:?}")))?;
    if !admin.allows(user) {
        audit_denied(svc, user, now_ms, "not_allowed");
        return Err(TickDispatchError::NotAllowed);
    }
    if !admin.task_tools_enabled {
        audit_denied(svc, user, now_ms, "task_tools_disabled");
        return Err(TickDispatchError::TaskToolsDisabled);
    }

    let settings = svc
        .store
        .settings(user)
        .map_err(|e| TickDispatchError::StoreError(format!("settings read failed: {e:?}")))?;
    if settings.paused {
        audit_denied(svc, user, now_ms, "user_paused");
        return Err(TickDispatchError::UserPaused);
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

    match svc.create_task_triggered(user, title, spec, RHYTHM_TICK_TRIGGER) {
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
        Ok(Err(refusal)) => Err(TickDispatchError::Refused(refusal)),
        Err(err) => Err(TickDispatchError::StoreError(format!(
            "create_task_triggered failed: {err:?}"
        ))),
    }
}

/// Feed a completed run or approval decision back into `TickEngine` (`7.5x` setback on
/// failure or approval rejection).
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
