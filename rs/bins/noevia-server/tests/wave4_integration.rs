//! Wave 4 Autonomy End-to-End Integration Test (all four flags ON together + all four flags OFF).
//!
//! Synthetic staging setup ONLY:
//! - Temporary SQLite store (`tempfile::tempdir()`)
//! - Synthetic workspace (`Journal/`, `Wiki/`) + separate read-only `:ro`-equivalent policy root
//!   (`identity/locked_core.{json,sha256}` at `0o555`/`0o444`)
//! - Synthetic user `"qa-wave4-staging"`
//! - Local mock `Engine` (zero external network, zero live data, zero Diary access)
//!
//! Verifies all cross-feature invariants across a 4-day simulated timeline in `America/New_York`:
//! 1. **All four flags OFF (default):** zero behavior change, zero Wave 4 SQLite DDL, normal
//!    agent store operations keep working cleanly.
//! 2. **No duplicate dispatches:** unchanged-state Tier-0 suppression, single-winner Waiting Room
//!    promotion CAS, single-winner trait approval CAS, and zero duplicate feed items.
//! 3. **Interruption cap held (`<= 3/day`, `>= 120m` gap):** 4th daytime non-urgent event and
//!    within-gap events park cleanly in the Waiting Room; daily budget resets on new local day.
//! 4. **Quiet hours respected (`22:30–08:00 America/New_York`):** non-urgent ticks during quiet
//!    hours park in the Waiting Room with zero feed emissions and zero budget burn; night memory
//!    consolidation at `01:45 ET` emits zero notifications.
//! 5. **No free model text reaches the user:** even when the local mock engine tries to return
//!    ungrounded free-form prose during Phase-C Speak or Tier-1 Decide, every user-visible feed
//!    item and morning brief line stays strictly template/receipt-grounded.
//! 6. **No secrets persisted:** secrets in own-journal entries AND secrets smuggled in mock LLM
//!    Liminal replies are redacted before SQLite persistence and API views, while ordinary prose
//!    (`"Keep basic morning summaries concise and clear."`, repo paths, PR URLs, CamelCase) stays
//!    unmangled.
//! 7. **72h Waiting Room auto-fade, write-once Liminal immutability + cue resurfacing, ToS wall,
//!    Diary fail-closed seal across all 4 mechanics, and locked-core tamper fail-closed alert.**

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines
)]

use autorouter::attention::is_quiet_minute;
use autorouter::decide_speak::{DecideCandidate, DecisionKind, DecisionUrgency};
use autorouter::handover::SessionPrivacy;
use autorouter::memory_identity::{
    sha256_hex, LearnedTraitCandidate, MemoryProvenance, TierMemoryEntry, LONG_TERM_CAP,
};
use autorouter::mind::{MemoryKind, MindItemKind, REQUIRED_LOCKED_INVARIANTS};
use autorouter::tick::{
    TickActionFamily, TickDecision, TickEngine, TickRunnerOutput, TickSignals, TickUrgency,
    TICK_SCHEMA_VERSION,
};
use chrono::TimeZone as _;
use chrono_tz::Tz;
use noevia_server::agents_attention::{
    budget_config_from_settings, build_waiting_room_api_view, evaluate_and_apply_proactive_gate,
    local_minute_of_day_in_tz, morning_brief_waiting_room_line, promote_waiting_room_item,
    run_waiting_room_fade_pass, ProactiveGateOutcome, ProactiveGateRequest, WaitingActionError,
};
use noevia_server::agents_decide::{run_decide_execute_speak, DecidePipelineError};
use noevia_server::agents_memory::{
    build_identity_api_view, build_memory_api_view, decide_trait_proposal,
    morning_brief_memory_line, resurface_liminal_cues_for_turn, run_night_consolidation,
    MemoryPipelineError, NightBeliefOutcomeInput, NightConsolidationRequest,
};
use noevia_server::agents_runner::{BoxFut, Engine, Service, Timing};
use noevia_server::agents_tick::{ingest_runner_bundle_bytes, TickDispatchError};
use noevia_server::brain_harness::BrainHarnessState;
use noevia_server::config::{
    Config, AGENTS_FEED, ATTENTION_WAITING_ROOM_V1, DECIDE_SPEAK_V1, MEMORY_IDENTITY_V1,
    RHYTHM_TICK_IMAGE, RHYTHM_TICK_INSTANCE, RHYTHM_TICK_TZ, RHYTHM_TICK_USER, RHYTHM_TICK_V1,
    RHYTHM_TICK_WORKSPACE_ROOT,
};
use serde_json::{json, Value};
use server_agents::{NightConsolidationCommit, Store, StoredMemoryTierRow};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const SYNTH_USER: &str = "qa-wave4-staging";
const FREE_PROSE_CANARY: &str = "FREE_MODEL_PROSE_NEVER_SHOW_USER";
const SECRET_BEARER_TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz012345";
const SECRET_PASSWORD_VAL: &str = "hunter2xyz";
const SECRET_SK_KEY: &str = "sk-proj-AbCdEfGhIjKlMnOpQrStUvWxYz123456";
const SECRET_MOCK_LLM_KEY: &str = "sk-proj-MockLeakedSecretKey1234567890abcd";

fn ny_ms(year: i32, month: u32, day: u32, hour: u32, min: u32) -> i64 {
    chrono_tz::America::New_York
        .with_ymd_and_hms(year, month, day, hour, min, 0)
        .single()
        .expect("unambiguous EST timestamp")
        .timestamp_millis()
}

fn write_valid_locked_core_ro(root: &Path) -> String {
    let id_dir = root.join("identity");
    if id_dir.exists() {
        let _ = std::fs::set_permissions(&id_dir, std::fs::Permissions::from_mode(0o755));
        for f in ["locked_core.json", "locked_core.sha256"] {
            let fp = id_dir.join(f);
            if fp.exists() {
                let _ = std::fs::set_permissions(&fp, std::fs::Permissions::from_mode(0o644));
            }
        }
    }
    std::fs::create_dir_all(&id_dir).unwrap();
    let raw = json!({
        "v": 1,
        "core_lines": [
            "Stay truthful about local tools and hardware.",
            "Keep the owner's Diary strictly local and air-gapped."
        ],
        "locked_invariants": REQUIRED_LOCKED_INVARIANTS,
        "owner_signed_at": "2026-12-18T00:00:00Z"
    })
    .to_string();
    let digest = sha256_hex(raw.as_bytes());
    let json_p = id_dir.join("locked_core.json");
    let sha_p = id_dir.join("locked_core.sha256");
    std::fs::write(&json_p, &raw).unwrap();
    std::fs::write(&sha_p, format!("{digest}\n")).unwrap();
    std::fs::set_permissions(&json_p, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&sha_p, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&id_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    digest
}

fn restore_writable_for_cleanup(root: &Path) {
    let id_dir = root.join("identity");
    let _ = std::fs::set_permissions(&id_dir, std::fs::Permissions::from_mode(0o755));
    for f in ["locked_core.json", "locked_core.sha256"] {
        let _ = std::fs::set_permissions(id_dir.join(f), std::fs::Permissions::from_mode(0o644));
    }
}

/// Hostile-reply local mock `Engine` for synthetic Wave 4 staging tests:
/// - Exposes an `--embedding` row before the chat row (proves chat-model filtering).
/// - On Phase-C Speak calls: deliberately returns UNGROUNDED FREE MODEL PROSE containing
///   `FREE_MODEL_PROSE_NEVER_SHOW_USER` so the test proves free model text never reaches the user.
/// - On Tier-1 Decide calls: returns a valid structured JSON envelope whose rationale carries the
///   canary (proves raw Decide rationale is not echoed verbatim as free prose).
/// - On Liminal distillation calls: first call tries to smuggle `SECRET_MOCK_LLM_KEY` (proves
///   `seal_liminal_sentence` / `scrub_secrets` never persists secrets); later calls return clean
///   one-liners.
struct MockWave4Engine {
    speak_calls: AtomicUsize,
    liminal_calls: AtomicUsize,
    decide_calls: AtomicUsize,
}

impl MockWave4Engine {
    fn new() -> Self {
        Self {
            speak_calls: AtomicUsize::new(0),
            liminal_calls: AtomicUsize::new(0),
            decide_calls: AtomicUsize::new(0),
        }
    }
}

impl Engine for MockWave4Engine {
    fn models(&self) -> BoxFut<'_, Option<Vec<Value>>> {
        Box::pin(async {
            Some(vec![
                json!({
                    "id": "synth-embed-never-pick",
                    "status": { "value": "loaded", "args": ["--embedding"] }
                }),
                json!({
                    "id": "synth-local-chat-v1",
                    "status": { "value": "loaded", "args": ["--ctx-size", "32768"] }
                }),
            ])
        })
    }

    fn complete(&self, body: Value, _timeout: Duration) -> BoxFut<'_, Result<Value, ()>> {
        assert_eq!(
            body.get("model").and_then(Value::as_str),
            Some("synth-local-chat-v1"),
            "all Wave 4 local calls must select the loaded chat model, never the embedding model"
        );
        let sys = body
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");

        let reply = if sys.contains("Distill one worn memory") {
            let n = self.liminal_calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Attempt to smuggle a real-shaped API key through local LLM Liminal output!
                format!("Calm nightly checks used {SECRET_MOCK_LLM_KEY} for workspace sync.")
            } else {
                "Calm morning briefs keep the workday grounded.".to_owned()
            }
        } else if sys.contains("SpeakEnvelope") || sys.contains("receipt") {
            self.speak_calls.fetch_add(1, Ordering::SeqCst);
            // Attempt to return free ungrounded model prose instead of a verified SpeakEnvelope!
            format!(
                "{FREE_PROSE_CANARY}: I already restarted all production services and fixed everything!"
            )
        } else {
            self.decide_calls.fetch_add(1, Ordering::SeqCst);
            json!({
                "decision": "notify_owner",
                "reason_code": "new_failure",
                "urgency": "normal",
                "rationale": format!("Synthetic Tier-1 check ({FREE_PROSE_CANARY})"),
                "moves": []
            })
            .to_string()
        };

        Box::pin(async move {
            Ok(json!({
                "model": "synth-local-chat-v1",
                "usage": { "completion_tokens": 18 },
                "choices": [{
                    "message": { "content": reply }
                }]
            }))
        })
    }
}

fn build_staging_service(
    db_dir: &Path,
    engine: Option<Arc<dyn Engine>>,
    enable_all_four_flags: bool,
) -> (Arc<Service>, Arc<Store>, Arc<BrainHarnessState>) {
    let store = Arc::new(Store::open(db_dir).unwrap());
    store
        .update_admin(|a| {
            a.enabled = true;
            a.task_tools_enabled = true;
            a.allowed_users = vec![SYNTH_USER.to_owned()];
        })
        .unwrap();
    let svc = Service::new(
        Arc::clone(&store),
        engine,
        Timing::default(),
        Arc::new(|| 0),
        None,
    );
    let harness = Arc::new(BrainHarnessState::new(enable_all_four_flags));
    svc.set_tick_harness(Arc::clone(&harness));
    svc.set_owner_tz(chrono_tz::America::New_York);
    if enable_all_four_flags {
        svc.set_decide_speak_v1(true);
        svc.set_attention_waiting_room_v1(true);
        svc.set_memory_identity_v1(true);
    }
    (svc, store, harness)
}

fn candidate_from_tick(
    proposal: &autorouter::tick::TickProposal,
    sig: &str,
    has_new_external_event: bool,
    now_ms: i64,
    tz: Tz,
    store: &Store,
    is_routine_alert: bool,
) -> DecideCandidate {
    let settings = store.settings(SYNTH_USER).unwrap();
    let cfg = budget_config_from_settings(&settings);
    let local_min = local_minute_of_day_in_tz(now_ms, tz);
    let quiet_hours = is_quiet_minute(local_min, cfg.quiet_start_min, cfg.quiet_end_min);
    // Keep non-urgent proactive ticks at Normal urgency so quiet hours (22:30-08:00),
    // 120m minimum gap, and 3/day interruption cap are exercised across the 4-day run.
    let urgency = match proposal.urgency {
        TickUrgency::Low => DecisionUrgency::Low,
        TickUrgency::Normal | TickUrgency::High => DecisionUrgency::Normal,
    };
    DecideCandidate {
        family: proposal.family.canonical_key(),
        target_id: "tasks".to_owned(),
        signature: sig.to_owned(),
        world_state_hash: proposal.world_state_hash.clone(),
        urgency,
        is_brief: matches!(proposal.family, TickActionFamily::BriefNudge),
        is_routine_alert,
        quiet_hours,
        budget_cap_hit: false,
        has_new_external_event,
        proposed_rationale: proposal.title.clone(),
        summary_facts: proposal.prompt.clone(),
    }
}

#[tokio::test]
async fn test_wave4_all_flags_off_zero_behavior_zero_ddl_and_config_defaults() {
    // 1. Config::from_lookup defaults ALL FOUR Wave 4 switches to OFF and parses all 4 ON cleanly.
    let base: Vec<(&str, &str)> = vec![
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
        ("UI_DATA_DIR", "/tmp"),
    ];
    let lookup = |pairs: &[(&str, &str)]| {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_lookup(move |k| map.get(k).cloned())
    };

    let cfg_off = lookup(&base).expect("default config must parse with all Wave 4 flags OFF");
    assert!(cfg_off.rhythm_tick.is_none());
    assert!(!cfg_off.decide_speak_v1);
    assert!(!cfg_off.attention_waiting_room_v1);
    assert!(!cfg_off.npu_attention_hook_v1);
    assert!(!cfg_off.memory_identity_v1);

    let ws_cfg = tempfile::tempdir().unwrap();
    let valid_img = format!("python@sha256:{}", "a".repeat(64));
    let ws_str = ws_cfg.path().to_str().unwrap().to_owned();
    let mut all_on = base;
    all_on.extend([
        ("NOEVIA_BRAIN_HANDOVER_V1", "1"),
        (AGENTS_FEED, "1"),
        (RHYTHM_TICK_V1, "1"),
        (RHYTHM_TICK_WORKSPACE_ROOT, ws_str.as_str()),
        (RHYTHM_TICK_IMAGE, valid_img.as_str()),
        (RHYTHM_TICK_USER, SYNTH_USER),
        (RHYTHM_TICK_TZ, "America/New_York"),
        (RHYTHM_TICK_INSTANCE, "staging-wave4"),
        (DECIDE_SPEAK_V1, "1"),
        (ATTENTION_WAITING_ROOM_V1, "1"),
        (MEMORY_IDENTITY_V1, "1"),
    ]);
    let cfg_on = lookup(&all_on).expect("all four Wave 4 flags ON together must parse cleanly");
    assert!(cfg_on.rhythm_tick.is_some());
    assert!(cfg_on.decide_speak_v1);
    assert!(cfg_on.attention_waiting_room_v1);
    assert!(!cfg_on.npu_attention_hook_v1);
    assert!(cfg_on.memory_identity_v1);
    assert_eq!(cfg_on.owner_tz, chrono_tz::America::New_York);

    // 2. Runtime Service with all 4 flags OFF: nothing breaks, zero Wave 4 DDL!
    let db_dir = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let (svc, store, harness) = build_staging_service(db_dir.path(), None, false);
    assert!(!svc.decide_speak_v1());
    assert!(!svc.attention_waiting_room_v1());
    assert!(!svc.memory_identity_v1());

    let t0 = ny_ms(2026, 12, 18, 9, 0);
    let cand = DecideCandidate {
        family: "health_check".to_owned(),
        target_id: "tasks".to_owned(),
        signature: "deadbeef0001".to_owned(),
        world_state_hash: "a".repeat(64),
        urgency: DecisionUrgency::Normal,
        is_brief: false,
        is_routine_alert: true,
        quiet_hours: false,
        budget_cap_hit: false,
        has_new_external_event: true,
        proposed_rationale: "Routine check".to_owned(),
        summary_facts: "Synthetic check".to_owned(),
    };
    assert_eq!(
        run_decide_execute_speak(
            &svc,
            &harness,
            false,
            SYNTH_USER,
            "tasks",
            SessionPrivacy::StandardLocal,
            &cand,
            &[],
            true,
            t0,
        )
        .await
        .unwrap_err(),
        DecidePipelineError::Disabled
    );

    let gate = evaluate_and_apply_proactive_gate(
        &svc,
        SessionPrivacy::StandardLocal,
        &ProactiveGateRequest {
            user: SYNTH_USER,
            channel: "tasks",
            kind: MindItemKind::Question,
            family: "health_check",
            target_id: "tasks",
            signature: "deadbeef0001",
            title: "Routine check",
            summary: "Summary",
            priority: 2,
            is_owner_started: false,
            is_urgent_integrity: false,
            is_brief: false,
            is_night_pass: false,
            source_run_id: None,
            action_payload_json: None,
            now_ms: t0,
        },
    )
    .unwrap();
    assert_eq!(
        gate,
        ProactiveGateOutcome::DeliverImmediate { reason: "flag_off" }
    );
    assert_eq!(
        run_waiting_room_fade_pass(&svc, Some(SYNTH_USER), t0)
            .unwrap()
            .faded_count,
        0
    );
    assert!(morning_brief_waiting_room_line(&svc, SYNTH_USER, t0).is_none());

    let night_req = NightConsolidationRequest {
        user: SYNTH_USER,
        privacy: SessionPrivacy::StandardLocal,
        workspace_root: ws.path(),
        policy_root: None,
        date_label: "2026-12-18",
        extra_entries: vec![],
        belief_outcomes: vec![],
        trait_candidates: vec![],
        allow_local_llm_liminal: false,
        now_ms: t0,
    };
    assert_eq!(
        run_night_consolidation(&svc, &night_req).await,
        Err(MemoryPipelineError::FlagDisabled)
    );
    assert!(resurface_liminal_cues_for_turn(
        &svc,
        SYNTH_USER,
        SessionPrivacy::StandardLocal,
        "morning brief",
        t0,
    )
    .unwrap()
    .is_empty());
    assert_eq!(
        decide_trait_proposal(
            &svc,
            SYNTH_USER,
            "00000000000000000000000000000001",
            true,
            t0
        ),
        Err(MemoryPipelineError::FlagDisabled)
    );
    assert!(morning_brief_memory_line(&svc, SYNTH_USER).is_none());

    // Zero Wave 4 SQLite tables/columns created when all 4 flags are OFF!
    assert!(!store.has_attention_budget_columns().unwrap());
    assert!(!store.has_waiting_room_tables().unwrap());
    assert!(!store.has_memory_identity_tables().unwrap());

    // Normal non-Wave4 Store operations still work cleanly with nothing broken.
    assert!(store.admin().unwrap().allows(SYNTH_USER));
    assert!(store.feed_since(SYNTH_USER, 0).unwrap().is_empty());
}

#[tokio::test]
async fn test_wave4_multiday_all_four_flags_on_synthetic_staging() {
    let db_dir = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let policy_dir = tempfile::tempdir().unwrap();
    let expected_core_sha = write_valid_locked_core_ro(policy_dir.path());
    std::fs::create_dir_all(ws.path().join("Journal")).unwrap();
    std::fs::create_dir_all(ws.path().join("Wiki")).unwrap();

    let mock_engine = Arc::new(MockWave4Engine::new());
    let (svc, store, harness) = build_staging_service(
        db_dir.path(),
        Some(Arc::clone(&mock_engine) as Arc<dyn Engine>),
        true,
    );
    assert!(svc.decide_speak_v1());
    assert!(svc.attention_waiting_room_v1());
    assert!(svc.memory_identity_v1());

    let mut tick_engine = TickEngine::new();
    let tz = chrono_tz::America::New_York;

    // Helper: run one synthetic Wave 4 daytime/quiet-hours tick -> Decide -> Attention -> Feed.
    let run_tick_step =
        |engine: &mut TickEngine, now_ms: i64, local_hour: u8, sig: &str, is_brief_pass: bool| {
            let signals = TickSignals {
                now_utc_ms: u64::try_from(now_ms).unwrap(),
                local_hour,
                run_all_exit_code: if sig.is_empty() { 0 } else { 1 },
                failure_signature: sig.to_owned(),
                aging_thread_count: 1,
                oldest_thread_hours: 12,
                passion_count: 1,
                active_plan_count: 1,
                waiting_room_count: 0,
                is_brief_pass,
                gpu_idle: true,
            };
            engine
                .step(SessionPrivacy::StandardLocal, &signals)
                .expect("synthetic non-Diary tick step must succeed")
        };

    // =========================================================================
    // DAY 1 (2026-12-18) — Quiet hours, daytime 3/day cap, 120m gap, dedup
    // =========================================================================

    // 02:30 ET (QUIET HOURS: 22:30–08:00 ET) -> MUST park in Waiting Room, 0 feed emissions!
    let t_d1_quiet = ny_ms(2026, 12, 18, 2, 30);
    let dec_q = run_tick_step(&mut tick_engine, t_d1_quiet, 2, "deadbeef0001", false);
    let prop_q = match dec_q {
        TickDecision::Propose { proposal, .. } => proposal,
        other => panic!("expected HealthCheck proposal on new failure, got {other:?}"),
    };
    let cand_q = candidate_from_tick(&prop_q, "deadbeef0001", true, t_d1_quiet, tz, &store, true);
    assert!(cand_q.quiet_hours, "02:30 ET must be inside quiet hours");
    let out_q = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_q,
        &[],
        true,
        t_d1_quiet,
    )
    .await
    .unwrap();
    assert!(
        out_q.parked_in_waiting_room,
        "quiet-hours non-urgent tick must park in Waiting Room"
    );
    assert_eq!(out_q.feed_item_id, None, "0 feed items during quiet hours");
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 0);

    tick_engine
        .record_outcome(
            SessionPrivacy::StandardLocal,
            prop_q.family.clone(),
            true,
            false,
            u64::try_from(t_d1_quiet + 60_000).unwrap(),
        )
        .unwrap();

    // 08:05 ET (Morning Brief): Waiting Room brief line surfaces the parked item via template!
    let t_d1_brief = ny_ms(2026, 12, 18, 8, 5);
    let wr_brief_d1 = morning_brief_waiting_room_line(&svc, SYNTH_USER, t_d1_brief)
        .expect("morning brief must surface parked Waiting Room item");
    assert!(wr_brief_d1.to_ascii_lowercase().contains("waiting"));
    assert!(!wr_brief_d1.contains(FREE_PROSE_CANARY));

    // 09:00 ET (Slot 1/3, non-routine alert so Phase-C Speak invokes MockWave4Engine!)
    // MockWave4Engine deliberately returns FREE_PROSE_CANARY; Phase-C MUST reject it and emit
    // deterministic template only!
    let t_d1_0900 = ny_ms(2026, 12, 18, 9, 0);
    let dec_1 = run_tick_step(&mut tick_engine, t_d1_0900, 9, "deadbeef0002", false);
    let prop_1 = match dec_1 {
        TickDecision::Propose { proposal, .. } => proposal,
        other => panic!("expected proposal at 09:00 ET, got {other:?}"),
    };
    let cand_1 = candidate_from_tick(&prop_1, "deadbeef0002", true, t_d1_0900, tz, &store, false);
    let out_1 = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_1,
        &[],
        true,
        t_d1_0900,
    )
    .await
    .unwrap_or_else(|e| {
        panic!(
            "out_1 failed: {e:?}; cand_1={cand_1:?}; speak_calls={}; decide_calls={}",
            mock_engine.speak_calls.load(Ordering::SeqCst),
            mock_engine.decide_calls.load(Ordering::SeqCst)
        );
    });
    assert!(
        out_1.feed_item_id.is_some(),
        "slot 1/3 must deliver to feed"
    );
    assert!(!out_1.parked_in_waiting_room);
    assert!(
        mock_engine.speak_calls.load(Ordering::SeqCst) >= 1,
        "non-routine Phase-C Speak must have exercised the hostile mock engine"
    );
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 1);

    // 09:15 ET (DUPLICATE / UNCHANGED STATE): exact same world_state_hash + signature ->
    // MUST suppress with 0 duplicate dispatches and 0 new feed items!
    let t_d1_0915 = ny_ms(2026, 12, 18, 9, 15);
    let cand_dup = DecideCandidate {
        has_new_external_event: false,
        ..cand_1.clone()
    };
    let out_dup = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_dup,
        &[],
        true,
        t_d1_0915,
    )
    .await
    .unwrap();
    assert_eq!(out_dup.envelope.decision, DecisionKind::Silent);
    assert_eq!(
        out_dup.feed_item_id, None,
        "unchanged state must not duplicate"
    );
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 1);

    // Mechanic 1 pending-proposal guard also prevents duplicate tick dispatch before outcome!
    assert!(matches!(
        run_tick_step(&mut tick_engine, t_d1_0915, 9, "deadbeef0003", false),
        TickDecision::SkipKeepGoing {
            reason_code: autorouter::tick::TickReasonCode::PendingProposalActive,
            ..
        }
    ));
    tick_engine
        .record_outcome(
            SessionPrivacy::StandardLocal,
            prop_1.family.clone(),
            true,
            false,
            u64::try_from(t_d1_0915 + 60_000).unwrap(),
        )
        .unwrap();

    // 09:30 ET (MIN GAP 120m VIOLATION: only 30m after 09:00) -> MUST park in Waiting Room!
    let t_d1_0930 = ny_ms(2026, 12, 18, 9, 30);
    let dec_gap = run_tick_step(&mut tick_engine, t_d1_0930, 9, "deadbeef0003", false);
    let prop_gap = match dec_gap {
        TickDecision::Propose { proposal, .. } => proposal,
        other => panic!("expected proposal at 09:30 ET, got {other:?}"),
    };
    let cand_gap =
        candidate_from_tick(&prop_gap, "deadbeef0003", true, t_d1_0930, tz, &store, true);
    let out_gap = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_gap,
        &[],
        true,
        t_d1_0930,
    )
    .await
    .unwrap();
    assert!(out_gap.parked_in_waiting_room, "within 120m gap must park");
    assert_eq!(out_gap.feed_item_id, None);
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 1);

    tick_engine
        .record_outcome(
            SessionPrivacy::StandardLocal,
            prop_gap.family.clone(),
            true,
            false,
            u64::try_from(t_d1_0930 + 60_000).unwrap(),
        )
        .unwrap();

    // 11:15 ET (Slot 2/3, 135m gap > 120m) -> delivers!
    let t_d1_1115 = ny_ms(2026, 12, 18, 11, 15);
    let dec_2 = run_tick_step(&mut tick_engine, t_d1_1115, 11, "deadbeef0004", false);
    let prop_2 = match dec_2 {
        TickDecision::Propose { proposal, .. } => proposal,
        other => panic!("expected proposal at 11:15 ET, got {other:?}"),
    };
    let cand_2 = candidate_from_tick(&prop_2, "deadbeef0004", true, t_d1_1115, tz, &store, true);
    let out_2 = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_2,
        &[],
        true,
        t_d1_1115,
    )
    .await
    .unwrap();
    assert!(out_2.feed_item_id.is_some(), "slot 2/3 must deliver");
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 2);

    tick_engine
        .record_outcome(
            SessionPrivacy::StandardLocal,
            prop_2.family.clone(),
            true,
            false,
            u64::try_from(t_d1_1115 + 60_000).unwrap(),
        )
        .unwrap();

    // 13:30 ET (Slot 3/3, 135m gap > 120m) -> delivers (reaches 3/day cap)!
    let t_d1_1330 = ny_ms(2026, 12, 18, 13, 30);
    let dec_3 = run_tick_step(&mut tick_engine, t_d1_1330, 13, "deadbeef0005", false);
    let prop_3 = match dec_3 {
        TickDecision::Propose { proposal, .. } => proposal,
        other => panic!("expected proposal at 13:30 ET, got {other:?}"),
    };
    let cand_3 = candidate_from_tick(&prop_3, "deadbeef0005", true, t_d1_1330, tz, &store, true);
    let out_3 = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_3,
        &[],
        true,
        t_d1_1330,
    )
    .await
    .unwrap();
    assert!(out_3.feed_item_id.is_some(), "slot 3/3 must deliver");
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 3);

    tick_engine
        .record_outcome(
            SessionPrivacy::StandardLocal,
            prop_3.family.clone(),
            true,
            false,
            u64::try_from(t_d1_1330 + 60_000).unwrap(),
        )
        .unwrap();

    // 16:00 ET (4th non-urgent event after 3/day cap, 150m gap) -> INTERRUPTION CAP HELD!
    let t_d1_1600 = ny_ms(2026, 12, 18, 16, 0);
    let dec_4 = run_tick_step(&mut tick_engine, t_d1_1600, 16, "deadbeef0006", false);
    let prop_4 = match dec_4 {
        TickDecision::Propose { proposal, .. } => proposal,
        other => panic!("expected proposal at 16:00 ET, got {other:?}"),
    };
    let cand_4 = candidate_from_tick(&prop_4, "deadbeef0006", true, t_d1_1600, tz, &store, true);
    let out_4 = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_4,
        &[],
        true,
        t_d1_1600,
    )
    .await
    .unwrap();
    assert!(
        out_4.parked_in_waiting_room,
        "4th non-urgent event after 3/day cap MUST park in Waiting Room"
    );
    assert_eq!(out_4.feed_item_id, None);
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 3);

    tick_engine
        .record_outcome(
            SessionPrivacy::StandardLocal,
            prop_4.family.clone(),
            true,
            false,
            u64::try_from(t_d1_1600 + 60_000).unwrap(),
        )
        .unwrap();

    // 23:15 ET (EVENING QUIET HOURS) -> MUST park in Waiting Room!
    let t_d1_2315 = ny_ms(2026, 12, 18, 23, 15);
    let dec_late = run_tick_step(&mut tick_engine, t_d1_2315, 23, "deadbeef0007", false);
    let prop_late = match dec_late {
        TickDecision::Propose { proposal, .. } => proposal,
        other => panic!("expected proposal at 23:15 ET, got {other:?}"),
    };
    let cand_late = candidate_from_tick(
        &prop_late,
        "deadbeef0007",
        true,
        t_d1_2315,
        tz,
        &store,
        true,
    );
    assert!(cand_late.quiet_hours);
    let out_late = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_late,
        &[],
        true,
        t_d1_2315,
    )
    .await
    .unwrap();
    assert!(out_late.parked_in_waiting_room);
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 3);

    // =========================================================================
    tick_engine
        .record_outcome(
            SessionPrivacy::StandardLocal,
            prop_late.family.clone(),
            true,
            false,
            u64::try_from(t_d1_2315 + 60_000).unwrap(),
        )
        .unwrap();

    // NIGHT 1 (2026-12-19 01:45 ET) — Silent Night Memory Consolidation
    // =========================================================================
    std::fs::write(
        ws.path().join("Journal/2026-12-18.md"),
        format!(
            "- Keep basic morning summaries concise and clear.\n\
             - Review docs/spec-autonomy-wave4-memory-identity.md and https://github.com/sbstndalton/noevia/pull/4306 for NightConsolidationRequest.\n\
             - Sync header used Authorization: Bearer {SECRET_BEARER_TOKEN} cleanly.\n\
             - Test login password={SECRET_PASSWORD_VAL} and key {SECRET_SK_KEY} failed.\n\
             - [cloud_diagnostic] Cloud assistant draft must stay out of memory.\n"
        ),
    )
    .unwrap();

    let t_n1 = ny_ms(2026, 12, 19, 1, 45);
    let tid_1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
    let night1 = run_night_consolidation(
        &svc,
        &NightConsolidationRequest {
            user: SYNTH_USER,
            privacy: SessionPrivacy::StandardLocal,
            workspace_root: ws.path(),
            policy_root: Some(policy_dir.path()),
            date_label: "2026-12-18",
            extra_entries: vec![],
            belief_outcomes: vec![NightBeliefOutcomeInput {
                id: "b-morning".to_owned(),
                text: "Early queue checks prevent daytime stalls.".to_owned(),
                succeeded: true,
                new_night: true,
                provenance: MemoryProvenance::Local,
            }],
            trait_candidates: vec![
                LearnedTraitCandidate {
                    id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
                    text: "Cloud output must never enter learned traits.".to_owned(),
                    evidence_nights: 6,
                    source_dates: vec!["2026-12-18".to_owned()],
                    provenance: MemoryProvenance::CloudDiagnostic,
                },
                LearnedTraitCandidate {
                    id: tid_1.clone(),
                    text: "Keep morning briefs crisp and receipt-grounded.".to_owned(),
                    evidence_nights: 4,
                    source_dates: vec![
                        "2026-12-16".to_owned(),
                        "2026-12-17".to_owned(),
                        "2026-12-18".to_owned(),
                    ],
                    provenance: MemoryProvenance::Local,
                },
            ],
            allow_local_llm_liminal: true,
            now_ms: t_n1,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        night1.notifications_emitted, 0,
        "night pass is strictly silent"
    );
    assert_eq!(night1.locked_core_sha256, expected_core_sha);
    assert_eq!(
        night1.summary.tos_provenance_blocked, 2,
        "journal + trait cloud_diagnostic blocked"
    );
    assert_eq!(
        night1.summary.trait_proposed_id.as_deref(),
        Some(tid_1.as_str())
    );
    assert_eq!(
        store.feed_since(SYNTH_USER, 0).unwrap().len(),
        3,
        "0 feed posts at night"
    );

    // Verify normal prose stayed unmangled while ALL secrets were scrubbed!
    let mem_view_n1 = build_memory_api_view(&svc, SYNTH_USER).unwrap().to_string();
    assert!(
        mem_view_n1.contains("Keep basic morning summaries concise and clear."),
        "ordinary prose with 'basic' must stay unmangled: {mem_view_n1}"
    );
    assert!(
        mem_view_n1.contains("docs/spec-autonomy-wave4-memory-identity.md"),
        "repo path must stay unmangled"
    );
    assert!(
        mem_view_n1.contains("https://github.com/sbstndalton/noevia/pull/4306"),
        "PR URL must stay unmangled"
    );
    assert!(
        mem_view_n1.contains("NightConsolidationRequest"),
        "CamelCase identifier must stay unmangled"
    );

    // =========================================================================
    // DAY 2 (2026-12-19) — Morning brief, trait CAS, daily budget reset, promote CAS
    // =========================================================================
    let t_d2_brief = ny_ms(2026, 12, 19, 8, 5);
    let wr_brief_d2 = morning_brief_waiting_room_line(&svc, SYNTH_USER, t_d2_brief).unwrap();
    assert!(wr_brief_d2.to_ascii_lowercase().contains("waiting"));
    assert!(!wr_brief_d2.contains(FREE_PROSE_CANARY));
    let mem_brief_d2 = morning_brief_memory_line(&svc, SYNTH_USER).unwrap();
    assert!(mem_brief_d2.contains("1 trait proposal pending"));
    assert!(!mem_brief_d2.contains(FREE_PROSE_CANARY));

    // Owner 1-click trait approval + duplicate CAS rejection!
    let t_d2_0815 = ny_ms(2026, 12, 19, 8, 15);
    let approved = decide_trait_proposal(&svc, SYNTH_USER, &tid_1, true, t_d2_0815).unwrap();
    assert_eq!(approved.status, "approved");
    assert_eq!(
        decide_trait_proposal(&svc, SYNTH_USER, &tid_1, true, t_d2_0815 + 1_000),
        Err(MemoryPipelineError::AlreadyDecided("approved".to_owned()))
    );

    // 09:00 ET Day 2: new local calendar day resets daily cap -> delivers Slot 1/3 of Day 2!
    let t_d2_0900 = ny_ms(2026, 12, 19, 9, 0);
    let dec_d2 = run_tick_step(&mut tick_engine, t_d2_0900, 9, "deadbeef0008", false);
    let prop_d2 = match dec_d2 {
        TickDecision::Propose { proposal, .. } => proposal,
        other => panic!("expected Day 2 proposal, got {other:?}"),
    };
    let cand_d2 = candidate_from_tick(&prop_d2, "deadbeef0008", true, t_d2_0900, tz, &store, true);
    let out_d2 = run_decide_execute_speak(
        &svc,
        &harness,
        true,
        SYNTH_USER,
        "tasks",
        SessionPrivacy::StandardLocal,
        &cand_d2,
        &[],
        true,
        t_d2_0900,
    )
    .await
    .unwrap();
    assert!(
        out_d2.feed_item_id.is_some(),
        "Day 2 budget reset must allow delivery"
    );
    assert_eq!(store.feed_since(SYNTH_USER, 0).unwrap().len(), 4);

    // 11:00 ET Day 2: Owner promotes one parked Waiting Room item once; second promote gets AlreadyDecided!
    let t_d2_1100 = ny_ms(2026, 12, 19, 11, 0);
    let wr_items_d2 = store
        .list_waiting_room_at(SYNTH_USER, "waiting", 20, Some(t_d2_1100))
        .unwrap();
    assert!(
        wr_items_d2.len() >= 3,
        "expected multiple parked Day 1 items"
    );
    let promote_id = wr_items_d2[0].id.clone();
    let _promoted = promote_waiting_room_item(&svc, SYNTH_USER, &promote_id, t_d2_1100)
        .await
        .unwrap();
    assert!(matches!(
        promote_waiting_room_item(&svc, SYNTH_USER, &promote_id, t_d2_1100 + 1_000).await,
        Err(WaitingActionError::AlreadyDecided(_))
    ));

    // =========================================================================
    // NIGHT 2 & NIGHT 3 (2026-12-20 / 2026-12-21) — Liminal eviction, secret scrubbing on
    // mock LLM reply, write-once immutability, and daytime cue resurfacing!
    // =========================================================================
    let t_n2 = ny_ms(2026, 12, 20, 1, 45);
    let mut long_rows = Vec::new();
    long_rows.push(StoredMemoryTierRow {
        tier: "long".to_owned(),
        id: "l-worthy-staging".to_owned(),
        text: "2026-10-01 Calm nightly checks keep morning workspace builds healthy.".to_owned(),
        kind: "moment".to_owned(),
        strength: 6.0,
        recalled: 12,
        distinct_recall_days: 5,
        recall_days: vec!["2026-10-01".to_owned(), "2026-10-02".to_owned()],
        since_ms: t_n2 - 500 * 86_400_000,
        last_recalled_ms: t_n2 - 500 * 86_400_000,
        provenance: "local".to_owned(),
    });
    for i in 1..LONG_TERM_CAP {
        long_rows.push(StoredMemoryTierRow {
            tier: "long".to_owned(),
            id: format!("l-strong-{i:02}"),
            text: format!("Strong long term insight {i}"),
            kind: "fact".to_owned(),
            strength: 9.0 + (i as f64) * 0.1,
            recalled: 20,
            distinct_recall_days: 4,
            recall_days: vec!["2026-12-18".to_owned(), "2026-12-19".to_owned()],
            since_ms: t_n2,
            last_recalled_ms: t_n2,
            provenance: "local".to_owned(),
        });
    }
    store
        .commit_night_consolidation_tx(
            SYNTH_USER,
            &NightConsolidationCommit {
                short: vec![],
                long: long_rows,
                liminal: vec![],
                beliefs: vec![],
                new_trait_proposal: None,
                cursor_journal_date: Some("2026-12-18".to_owned()),
                evicted_total: 0,
                tos_provenance_blocked: 2,
                diff_md: String::new(),
                locked_core_sha256: expected_core_sha.clone(),
                now_ms: t_n2 - 1_000,
            },
        )
        .unwrap();

    // Night 2 promotes milestone -> evicts l-worthy-staging -> calls MockWave4Engine (which tries
    // to smuggle SECRET_MOCK_LLM_KEY!) -> sealed Liminal entry MUST have zero secret!
    let night2 = run_night_consolidation(
        &svc,
        &NightConsolidationRequest {
            user: SYNTH_USER,
            privacy: SessionPrivacy::StandardLocal,
            workspace_root: ws.path(),
            policy_root: Some(policy_dir.path()),
            date_label: "2026-12-19",
            extra_entries: vec![TierMemoryEntry {
                id: "s-milestone-n2".to_owned(),
                text: "Verified milestone keeps staging builds clean.".to_owned(),
                kind: MemoryKind::Work,
                strength: 12.0,
                recalled: 10,
                distinct_recall_days: 3,
                recall_days: vec!["2026-12-18".to_owned(), "2026-12-19".to_owned()],
                since_ms: t_n2,
                last_recalled_ms: t_n2,
                provenance: MemoryProvenance::Local,
            }],
            belief_outcomes: vec![],
            trait_candidates: vec![],
            allow_local_llm_liminal: true,
            now_ms: t_n2,
        },
    )
    .await
    .unwrap();
    assert_eq!(night2.summary.distilled_to_liminal, 1);
    assert_eq!(night2.notifications_emitted, 0);
    let snap_n2 = store.load_memory_identity_snapshot(SYNTH_USER).unwrap();
    assert_eq!(snap_n2.liminal.len(), 1);
    let lim_sha_n2 = snap_n2.liminal[0].sentence_sha256.clone();
    assert!(
        !snap_n2.liminal[0].sentence.contains(SECRET_MOCK_LLM_KEY)
            && !snap_n2.liminal[0].sentence.contains("sk-proj-"),
        "Liminal distillation MUST never persist a secret from local LLM: {}",
        snap_n2.liminal[0].sentence
    );

    // Night 3 (2026-12-21 01:45 ET): write-once Liminal sha256 stays immutable!
    let t_n3 = ny_ms(2026, 12, 21, 1, 45);
    let _night3 = run_night_consolidation(
        &svc,
        &NightConsolidationRequest {
            user: SYNTH_USER,
            privacy: SessionPrivacy::StandardLocal,
            workspace_root: ws.path(),
            policy_root: Some(policy_dir.path()),
            date_label: "2026-12-20",
            extra_entries: vec![],
            belief_outcomes: vec![],
            trait_candidates: vec![],
            allow_local_llm_liminal: true,
            now_ms: t_n3,
        },
    )
    .await
    .unwrap();
    let snap_n3 = store.load_memory_identity_snapshot(SYNTH_USER).unwrap();
    assert_eq!(snap_n3.liminal[0].sentence_sha256, lim_sha_n2);

    // Daytime cue resurfacing returns [distant memory] and increments count without mutating sha256!
    let t_d3_1000 = ny_ms(2026, 12, 21, 10, 0);
    let cues = resurface_liminal_cues_for_turn(
        &svc,
        SYNTH_USER,
        SessionPrivacy::StandardLocal,
        "calm nightly checks workspace sync",
        t_d3_1000,
    )
    .unwrap();
    assert_eq!(cues.len(), 1);
    assert!(cues[0].tagged_line.starts_with("[distant memory] "));
    assert!(!cues[0].tagged_line.contains("sk-proj-"));
    let snap_after_cue = store.load_memory_identity_snapshot(SYNTH_USER).unwrap();
    assert_eq!(snap_after_cue.liminal[0].resurfaced_count, 1);
    assert_eq!(snap_after_cue.liminal[0].sentence_sha256, lim_sha_n2);

    // =========================================================================
    // DAY 4 (2026-12-22 10:00 ET, >72h after Day 1) — Auto-fade, Diary seal, Locked-core tamper
    // =========================================================================
    let t_d4_1000 = ny_ms(2026, 12, 22, 10, 0);
    let faded = run_waiting_room_fade_pass(&svc, Some(SYNTH_USER), t_d4_1000).unwrap();
    assert!(
        faded.faded_count >= 2,
        "untouched Day 1 Waiting Room items must fade after 72h (faded={faded:?})"
    );

    // DiaryPrivate fails closed across ALL FOUR Wave 4 mechanics!
    let dummy_bundle = serde_json::to_vec(&TickRunnerOutput {
        v: TICK_SCHEMA_VERSION,
        constants_digest: autorouter::tick::verify_compiled_constants()
            .unwrap()
            .to_owned(),
        state: tick_engine.state().clone(),
        now: tick_engine.telemetry_now(u64::try_from(t_d4_1000).unwrap()),
        decision: TickDecision::SkipKeepGoing {
            reason_code: autorouter::tick::TickReasonCode::NoChangeKeepGoing,
            world_state_hash: "0".repeat(64),
            fired_after_count: 0,
        },
    })
    .unwrap();
    assert_eq!(
        ingest_runner_bundle_bytes(
            &svc,
            SYNTH_USER,
            SessionPrivacy::DiaryPrivate,
            &dummy_bundle,
            t_d4_1000
        ),
        Err(TickDispatchError::DiaryForbidden)
    );
    assert_eq!(
        run_decide_execute_speak(
            &svc,
            &harness,
            true,
            SYNTH_USER,
            "tasks",
            SessionPrivacy::DiaryPrivate,
            &cand_d2,
            &[],
            true,
            t_d4_1000,
        )
        .await
        .unwrap_err(),
        DecidePipelineError::DiaryForbidden
    );
    assert!(evaluate_and_apply_proactive_gate(
        &svc,
        SessionPrivacy::DiaryPrivate,
        &ProactiveGateRequest {
            user: SYNTH_USER,
            channel: "tasks",
            kind: MindItemKind::Question,
            family: "health_check",
            target_id: "tasks",
            signature: "deadbeef0099",
            title: "Diary blocked",
            summary: "Diary blocked",
            priority: 2,
            is_owner_started: false,
            is_urgent_integrity: false,
            is_brief: false,
            is_night_pass: false,
            source_run_id: None,
            action_payload_json: None,
            now_ms: t_d4_1000,
        },
    )
    .is_err());
    assert_eq!(
        resurface_liminal_cues_for_turn(
            &svc,
            SYNTH_USER,
            SessionPrivacy::DiaryPrivate,
            "calm nightly checks",
            t_d4_1000,
        ),
        Err(MemoryPipelineError::DiaryForbidden)
    );

    // =========================================================================
    // GLOBAL 4-DAY CROSS-FEATURE INVARIANT AUDIT
    // =========================================================================
    let all_feed = store.feed_since(SYNTH_USER, 0).unwrap();
    let mut seen_feed_ids: BTreeSet<String> = BTreeSet::new();
    let mut non_urgent_per_ny_day: BTreeMap<String, usize> = BTreeMap::new();
    let secret_needles = [
        SECRET_BEARER_TOKEN,
        SECRET_PASSWORD_VAL,
        SECRET_SK_KEY,
        SECRET_MOCK_LLM_KEY,
        "sk-proj-",
    ];

    for item in &all_feed {
        // 1. No duplicate feed dispatches!
        assert!(
            seen_feed_ids.insert(item.id.clone()),
            "duplicate feed item id {}",
            item.id
        );
        let body_str = item.body.to_string();
        // 2. No free model text reached the user!
        assert!(
            !body_str.contains(FREE_PROSE_CANARY),
            "free model prose leaked to user feed: {body_str}"
        );
        // 3. No secrets in user feed!
        for secret in secret_needles {
            assert!(!body_str.contains(secret), "secret {secret} leaked to feed");
        }
        // 4. Count non-urgent proactive posts per local America/New_York calendar day & verify quiet hours!
        //    (Skip the owner-promoted Waiting Room item from t_d2_1100; check proactive ticks.)
        if item.created_at != t_d2_1100 {
            let local_min = local_minute_of_day_in_tz(item.created_at, tz);
            assert!(
                !is_quiet_minute(local_min, 22 * 60 + 30, 8 * 60),
                "proactive feed item emitted during quiet hours at local_min={local_min}: {body_str}"
            );
            let day_key = tz
                .timestamp_millis_opt(item.created_at)
                .single()
                .unwrap()
                .format("%Y-%m-%d")
                .to_string();
            *non_urgent_per_ny_day.entry(day_key).or_insert(0) += 1;
        }
    }
    for (day, count) in &non_urgent_per_ny_day {
        assert!(
            *count <= 3,
            "daily interruption cap exceeded on {day}: {count} > 3"
        );
    }

    // 5. Zero secrets persisted in SQLite snapshot OR API views!
    let all_views = [
        build_memory_api_view(&svc, SYNTH_USER).unwrap().to_string(),
        build_identity_api_view(&svc, SYNTH_USER)
            .unwrap()
            .to_string(),
        build_waiting_room_api_view(&svc, SYNTH_USER, t_d4_1000)
            .unwrap()
            .to_string(),
    ];
    for view in &all_views {
        assert!(!view.contains(FREE_PROSE_CANARY));
        for secret in secret_needles {
            assert!(
                !view.contains(secret),
                "secret {secret} persisted/echoed in view: {view}"
            );
        }
    }

    // 6. Locked-core tamper at end of Day 4 fails closed across consolidation, resurface, and traits!
    let id_dir = policy_dir.path().join("identity");
    let lc_path = id_dir.join("locked_core.json");
    std::fs::set_permissions(&id_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&lc_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let tampered =
        std::fs::read_to_string(&lc_path)
            .unwrap()
            .replacen("Stay truthful", "Stay trethful", 1);
    std::fs::write(&lc_path, tampered).unwrap();
    std::fs::set_permissions(&lc_path, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&id_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    assert_eq!(
        run_night_consolidation(
            &svc,
            &NightConsolidationRequest {
                user: SYNTH_USER,
                privacy: SessionPrivacy::StandardLocal,
                workspace_root: ws.path(),
                policy_root: Some(policy_dir.path()),
                date_label: "2026-12-22",
                extra_entries: vec![],
                belief_outcomes: vec![],
                trait_candidates: vec![],
                allow_local_llm_liminal: false,
                now_ms: t_d4_1000 + 60_000,
            }
        )
        .await,
        Err(MemoryPipelineError::LockedCoreTampered)
    );
    assert!(morning_brief_memory_line(&svc, SYNTH_USER)
        .unwrap()
        .contains("URGENT INTEGRITY ALERT"));
    assert_eq!(
        resurface_liminal_cues_for_turn(
            &svc,
            SYNTH_USER,
            SessionPrivacy::StandardLocal,
            "calm nightly checks",
            t_d4_1000 + 120_000,
        ),
        Err(MemoryPipelineError::LockedCoreTampered)
    );
    assert_eq!(
        decide_trait_proposal(&svc, SYNTH_USER, &tid_1, false, t_d4_1000 + 120_000),
        Err(MemoryPipelineError::LockedCoreTampered)
    );

    restore_writable_for_cleanup(policy_dir.path());
}
