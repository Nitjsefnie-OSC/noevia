//! Server wiring for Autorouter v2.2 Brain Handover, Mode 1<->2 Arbiter, and Bounded Mind Harness.
//!
//! Gated behind `NOEVIA_BRAIN_HANDOVER_V1` (strict bool, default **OFF**).
//! When OFF: every `/api/brain/harness/*` endpoint returns `404 Not Found` and performs zero work.
//! When ON: administrator-only, read-only 5-view local readout (`/now`, `/feed`, `/mind`,
//! `/memories`, `/who`), plus atomic `0o600` local-only `FileHandoverStore`.
//!
//! Hard invariants:
//! - Strictly local-only; Diary/journal and temporary (`record: false`) sessions are rejected by
//!   `autorouter::handover::HandoverCoordinator` and `autorouter::mind::MindHarness`.
//! - Zero prompt/goal/context text in logs or `/feed`.
//! - Zero hard-coded model names.

use crate::{identity, reply, App};
use autorouter::handover::SessionPrivacy;
use autorouter::handover::{HandoverCoordinator, HandoverStore};
use autorouter::mind::{
    FeedView, MemoriesView, MindHarness, MindReadout, MindView, NowView, WhoView,
};
use autorouter::mode_switch::{BrainHarnessConfig, ModeSwitchArbiter};
use autorouter::tick::{
    verify_compiled_constants, TickActionFamily, TickEngine, TickError, TickNowTelemetry, TickState,
};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

pub const SWITCH: &str = "NOEVIA_BRAIN_HANDOVER_V1";
pub const NOW: &str = "/api/brain/harness/now";
pub const FEED: &str = "/api/brain/harness/feed";
pub const MIND: &str = "/api/brain/harness/mind";
pub const MEMORIES: &str = "/api/brain/harness/memories";
pub const WHO: &str = "/api/brain/harness/who";
pub const TICK: &str = "/api/brain/harness/tick";

pub const PATHS: [&str; 6] = [NOW, FEED, MIND, MEMORIES, WHO, TICK];

const GATE_PERMITS: usize = 32;
/// Hard cap on a single persisted handover JSON file read from disk (256 KiB).
const MAX_HANDOVER_FILE_BYTES: u64 = 256 * 1024;

/// Validate `handover_id` strictly to prevent path traversal (`[A-Za-z0-9_-]{1,128}`).
pub fn validate_handover_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 128 {
        return Err("invalid handover_id length".to_owned());
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("invalid handover_id characters".to_owned());
    }
    Ok(())
}

/// Atomic local-only `HandoverStore` implementation (`0o600` temp file + `sync_all` + rename).
#[derive(Debug, Clone)]
pub struct FileHandoverStore {
    root: PathBuf,
}

impl FileHandoverStore {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_for(&self, handover_id: &str) -> Result<PathBuf, String> {
        validate_handover_id(handover_id)?;
        Ok(self.root.join(format!("{handover_id}.json")))
    }

    fn tmp_path_for(&self, handover_id: &str) -> Result<PathBuf, String> {
        validate_handover_id(handover_id)?;
        Ok(self.root.join(format!("{handover_id}.json.tmp")))
    }
}

impl HandoverStore for FileHandoverStore {
    fn save_json(&mut self, handover_id: &str, json: &str) -> Result<(), String> {
        if (json.len() as u64) > MAX_HANDOVER_FILE_BYTES {
            return Err("handover payload exceeds 256 KiB cap".to_owned());
        }
        let final_path = self.path_for(handover_id)?;
        let tmp_path = self.tmp_path_for(handover_id)?;
        fs::create_dir_all(&self.root).map_err(|e| format!("create_dir_all failed: {e}"))?;

        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut file = opts
            .open(&tmp_path)
            .map_err(|e| format!("open temp handover failed: {e}"))?;
        file.write_all(json.as_bytes())
            .map_err(|e| format!("write temp handover failed: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("sync temp handover failed: {e}"))?;
        drop(file);

        fs::rename(&tmp_path, &final_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("atomic rename handover failed: {e}")
        })?;
        Ok(())
    }

    fn load_json(&self, handover_id: &str) -> Result<Option<String>, String> {
        let path = self.path_for(handover_id)?;
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("stat handover failed: {e}")),
        };
        if !meta.is_file() {
            return Err("handover path is not a regular file".to_owned());
        }
        if meta.len() > MAX_HANDOVER_FILE_BYTES {
            return Err("handover file exceeds 256 KiB cap".to_owned());
        }
        let raw = fs::read_to_string(&path).map_err(|e| format!("read handover failed: {e}"))?;
        Ok(Some(raw))
    }
}

/// Process-local runtime state for the Brain Handover + Mode 1<->2 + Bounded Mind harness.
pub struct BrainHarnessState {
    pub arbiter: Mutex<ModeSwitchArbiter>,
    pub coordinator: Mutex<HandoverCoordinator>,
    pub mind: Mutex<MindHarness>,
    pub tick: Mutex<TickEngine>,
    tick_gen: AtomicU64,
    tick_flight: Arc<tokio::sync::Mutex<()>>,
    tick_constants_digest: Result<&'static str, TickError>,
    decide_gen: AtomicU64,
    decide_flight: Arc<tokio::sync::Mutex<()>>,
    decide_constants_digest: Result<&'static str, autorouter::decide_speak::DecideSpeakError>,
    attention_gen: AtomicU64,
    attention_flight: Arc<tokio::sync::Mutex<()>>,
    attention_constants_digest: Result<&'static str, autorouter::attention::AttentionError>,
    memory_gen: AtomicU64,
    memory_flight: Arc<tokio::sync::Mutex<()>>,
    memory_identity_constants_digest:
        Result<&'static str, autorouter::memory_identity::MemoryIdentityError>,
    gate: Arc<Semaphore>,
}

impl BrainHarnessState {
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        // R4-3 / R5-4: Verify compiled Rust tick constants against embedded parity_cases.v1.json at startup.
        Self::with_constants_digest(enabled, verify_compiled_constants())
    }

    #[must_use]
    pub(crate) fn with_constants_digest(
        enabled: bool,
        tick_constants_digest: Result<&'static str, TickError>,
    ) -> Self {
        let cfg = BrainHarnessConfig {
            enabled,
            ..BrainHarnessConfig::default()
        };
        Self {
            arbiter: Mutex::new(ModeSwitchArbiter::new(cfg)),
            coordinator: Mutex::new(HandoverCoordinator::default()),
            mind: Mutex::new(MindHarness::default()),
            tick: Mutex::new(TickEngine::new()),
            tick_gen: AtomicU64::new(1),
            tick_flight: Arc::new(tokio::sync::Mutex::new(())),
            tick_constants_digest,
            decide_gen: AtomicU64::new(1),
            decide_flight: Arc::new(tokio::sync::Mutex::new(())),
            decide_constants_digest: autorouter::decide_speak::verify_compiled_constants(),
            attention_gen: AtomicU64::new(1),
            attention_flight: Arc::new(tokio::sync::Mutex::new(())),
            attention_constants_digest: autorouter::attention::verify_compiled_constants(),
            memory_gen: AtomicU64::new(1),
            memory_flight: Arc::new(tokio::sync::Mutex::new(())),
            memory_identity_constants_digest:
                autorouter::memory_identity::verify_compiled_constants(),
            gate: Arc::new(Semaphore::new(GATE_PERMITS)),
        }
    }

    /// Acquire the single-flight async mutex serializing `snapshot -> container -> CAS apply`.
    pub async fn lock_tick_flight(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.tick_flight).lock_owned().await
    }

    /// Startup-verified 64-char SHA-256 digest of the shared tick constants.
    pub fn tick_constants_digest(&self) -> Result<&'static str, TickError> {
        self.tick_constants_digest.clone()
    }

    /// Acquire the single-flight async mutex serializing Decide -> Execute -> Speak flights.
    pub async fn lock_decide_flight(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.decide_flight).lock_owned().await
    }

    /// Startup-verified 64-char SHA-256 digest of the shared Decide-Then-Speak constants.
    pub fn decide_constants_digest(
        &self,
    ) -> Result<&'static str, autorouter::decide_speak::DecideSpeakError> {
        self.decide_constants_digest.clone()
    }

    /// Current monotonic CAS generation for Decide-Then-Speak flights.
    #[must_use]
    pub fn current_decide_gen(&self) -> u64 {
        self.decide_gen.load(Ordering::SeqCst)
    }

    /// Bump the Decide-Then-Speak CAS generation (invalidating any in-flight stale decision).
    pub fn bump_decide_gen(&self) -> u64 {
        self.decide_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Compare-and-swap the Decide-Then-Speak generation; returns `true` only if unchanged.
    #[must_use]
    pub fn cas_decide_gen(&self, expected: u64) -> bool {
        self.decide_gen
            .compare_exchange(
                expected,
                expected.saturating_add(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_attention_constants_error(enabled: bool) -> Self {
        let mut h = Self::new(enabled);
        h.attention_constants_digest =
            Err(autorouter::attention::AttentionError::ConstantsMismatch);
        h
    }

    /// Startup-verified 64-char SHA-256 digest of the shared Attention & Waiting Room constants.
    pub fn attention_constants_digest(
        &self,
    ) -> Result<&'static str, autorouter::attention::AttentionError> {
        self.attention_constants_digest.clone()
    }

    /// Single-flight mutex serializing Waiting Room promote transitions.
    #[must_use]
    pub fn attention_flight(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(&self.attention_flight)
    }

    /// Current monotonic CAS generation for Attention Budget & Waiting Room state.
    #[must_use]
    pub fn current_attention_gen(&self) -> u64 {
        self.attention_gen.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_memory_constants_error(enabled: bool) -> Self {
        let mut h = Self::new(enabled);
        h.memory_identity_constants_digest =
            Err(autorouter::memory_identity::MemoryIdentityError::ConstantsMismatch);
        h
    }

    /// Startup-verified 64-char SHA-256 digest of Wave 4 Mechanic 4 Memory & Identity constants.
    pub fn memory_identity_constants_digest(
        &self,
    ) -> Result<&'static str, autorouter::memory_identity::MemoryIdentityError> {
        self.memory_identity_constants_digest.clone()
    }

    /// Single-flight async mutex serializing silent night consolidation passes.
    pub async fn lock_memory_flight(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.memory_flight).lock_owned().await
    }

    /// Current monotonic CAS generation for Wave 4 Mechanic 4 Memory & Identity state.
    #[must_use]
    pub fn current_memory_gen(&self) -> u64 {
        self.memory_gen.load(Ordering::SeqCst)
    }

    /// Compare-and-swap the Memory & Identity generation before committing night consolidation (`MED-2`).
    pub fn cas_memory_gen(&self, expected: u64) -> bool {
        self.memory_gen
            .compare_exchange(
                expected,
                expected.saturating_add(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    /// Advance the monotonic Memory & Identity state generation after commit or trait approval.
    pub fn bump_memory_gen(&self) -> u64 {
        self.memory_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Bump the Attention & Waiting Room CAS generation.
    pub fn bump_attention_gen(&self) -> u64 {
        self.attention_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Compare-and-swap the Attention & Waiting Room generation; returns `true` only if unchanged.
    #[must_use]
    pub fn cas_attention_gen(&self, expected: u64) -> bool {
        self.attention_gen
            .compare_exchange(
                expected,
                expected.saturating_add(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    /// Current fatigue factor in milli-units (`0..=1000`), derived fail-closed from `TickEngine`.
    #[must_use]
    pub fn current_fatigue_milli(&self) -> u32 {
        let f = self.tick.lock().map(|t| t.fatigue_factor()).unwrap_or(1.0);
        autorouter::attention::fatigue_f32_to_milli(f)
    }

    /// Schedule Mechanic 1 delayed `after` effect (`quiet += 0.15` in 2h) after a proactive delivery.
    pub fn schedule_after_quiet_boost(&self, family_wire: &str, now_ms: i64) {
        let fam =
            TickActionFamily::parse_wire(family_wire).unwrap_or(TickActionFamily::HealthCheck);
        let due = u64::try_from(
            now_ms
                .max(0)
                .saturating_add(autorouter::attention::AFTER_QUIET_DELAY_SECS * 1_000),
        )
        .unwrap_or(u64::MAX);
        let mut need_deltas = std::collections::BTreeMap::new();
        need_deltas.insert(
            autorouter::tick::NeedKind::Quiet,
            f64::from(autorouter::attention::AFTER_QUIET_BOOST_MILLI) / 1000.0,
        );
        let eff = autorouter::tick::DelayedEffect {
            id: "proactive_quiet_boost".to_owned(),
            due_at_utc_ms: due,
            family: fam,
            mood_delta: 0.0,
            need_deltas,
            felt: "settling after proactive update".to_owned(),
        };
        if let Ok(mut tick) = self.tick.lock() {
            let _ = tick.schedule_after_effect(SessionPrivacy::StandardLocal, eff);
            self.tick_gen.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Feed a mild habituation signal to Mechanic 1 when the owner dismisses a Waiting Room item.
    pub fn record_waiting_room_dismissal(&self, family_wire: &str, now_ms: i64) {
        let fam =
            TickActionFamily::parse_wire(family_wire).unwrap_or(TickActionFamily::HealthCheck);
        let ts = u64::try_from(now_ms.max(0)).unwrap_or(0);
        let _ = self.record_tick_outcome(SessionPrivacy::StandardLocal, fam, false, false, ts);
    }

    /// Sync naturally faded Waiting Room count into `MindHarness::faded_total`.
    pub fn record_waiting_room_faded(&self, count: u64) {
        if let Ok(mut mind) = self.mind.lock() {
            mind.faded_total = mind.faded_total.saturating_add(count);
        }
    }

    /// Read the current monotonic CAS generation for `TickState`.
    #[must_use]
    pub fn current_tick_gen(&self) -> u64 {
        self.tick_gen.load(Ordering::SeqCst)
    }

    /// Snapshot the current persisted `TickState` and its monotonic CAS generation.
    #[must_use]
    pub fn snapshot_tick_state_with_gen(&self) -> Option<(TickState, u64)> {
        let tick = self.tick.lock().ok()?;
        let gen = self.tick_gen.load(Ordering::SeqCst);
        Some((tick.state().clone(), gen))
    }

    /// Snapshot the current persisted `TickState` from the server store.
    #[must_use]
    pub fn snapshot_tick_state(&self) -> Option<TickState> {
        self.snapshot_tick_state_with_gen().map(|(s, _)| s)
    }

    /// Atomically replace server `TickEngine` state with a verified runner state ONLY if the
    /// generation still matches `expected_gen`. Returns `Ok(false)` (dropping the stale runner
    /// state) if a concurrent outcome (e.g. owner rejection setback) moved the state meanwhile.
    pub fn apply_verified_tick_state_cas(
        &self,
        expected_gen: u64,
        state: TickState,
    ) -> Result<bool, TickError> {
        self.apply_verified_tick_state_cas_with_setback(expected_gen, state, None, 0)
    }

    /// Atomically replace server `TickEngine` state with a verified runner state ONLY if
    /// `tick_gen == expected_gen`, and optionally apply a Phase-B setback onto the newly committed
    /// state in the **same** lock acquisition (`r2-MED-1`: a Phase-B failed/Ask move never causes
    /// the tick runner's state CAS to fail or lose `TickState`).
    pub fn apply_verified_tick_state_cas_with_setback(
        &self,
        expected_gen: u64,
        state: TickState,
        setback_family: Option<TickActionFamily>,
        now_ms: u64,
    ) -> Result<bool, TickError> {
        self.tick_constants_digest.as_ref().map_err(|e| e.clone())?;
        let mut engine = TickEngine::try_from_state(state)?;
        if let Some(fam) = setback_family {
            engine.record_outcome(SessionPrivacy::StandardLocal, fam, false, false, now_ms)?;
        }
        let fatigue = engine.fatigue_factor();
        {
            let mut tick = self
                .tick
                .lock()
                .map_err(|_| TickError::InvalidNumericField("tick_lock"))?;
            if self.tick_gen.load(Ordering::SeqCst) != expected_gen {
                return Ok(false);
            }
            *tick = engine;
            self.tick_gen.fetch_add(1, Ordering::SeqCst);
        }
        self.bump_decide_gen();
        if let Ok(mut mind) = self.mind.lock() {
            mind.set_fatigue_factor(fatigue);
        }
        Ok(true)
    }

    /// Snapshot the full 5-view local-only readout (fail-closed if any mutex is poisoned).
    #[must_use]
    pub fn snapshot(&self, now_ms: u64, in_rest_window: bool) -> Option<MindReadout> {
        let (mode, card1_free) = {
            let guard = self.arbiter.lock().ok()?;
            (guard.mode().clone(), guard.card1_free_for_specialist())
        };
        let fatigue = self.tick.lock().ok()?.fatigue_factor();
        let mut mind = self.mind.lock().ok()?;
        mind.set_fatigue_factor(fatigue);
        Some(mind.readout(mode, card1_free, in_rest_window, now_ms))
    }

    #[must_use]
    pub fn readout_now(&self, now_ms: u64) -> Option<NowView> {
        self.snapshot(now_ms, false).map(|r| r.now)
    }

    #[must_use]
    pub fn readout_feed(&self, now_ms: u64) -> Option<FeedView> {
        self.snapshot(now_ms, false).map(|r| r.feed)
    }

    #[must_use]
    pub fn readout_mind(&self, now_ms: u64) -> Option<MindView> {
        self.snapshot(now_ms, false).map(|r| r.mind)
    }

    #[must_use]
    pub fn readout_memories(&self, now_ms: u64) -> Option<MemoriesView> {
        self.snapshot(now_ms, false).map(|r| r.memories)
    }

    #[must_use]
    pub fn readout_who(&self, now_ms: u64) -> Option<WhoView> {
        self.snapshot(now_ms, false).map(|r| r.who)
    }

    #[must_use]
    pub fn readout_tick_now(&self, now_ms: u64) -> Option<TickNowTelemetry> {
        if self.tick_constants_digest.is_err() {
            return None;
        }
        let tick = self.tick.lock().ok()?;
        Some(tick.telemetry_now(now_ms))
    }

    /// Record a background tick run outcome (or approval rejection), bump `decide_gen` so any
    /// in-flight Decide-Then-Speak flight sees the state change (`H4`), and sync fatigue to MindHarness.
    pub fn record_tick_outcome(
        &self,
        privacy: SessionPrivacy,
        family: TickActionFamily,
        ok: bool,
        rejected_approval: bool,
        now_ms: u64,
    ) -> Result<(), TickError> {
        self.record_tick_outcome_inner(privacy, family, ok, rejected_approval, now_ms, true)
    }

    /// Record a Phase-B setback originating from the currently executing Decide-Then-Speak flight
    /// without bumping `decide_gen` (avoids self-invalidating the active flight's own `snap_gen`
    /// while still updating `TickEngine` backoff, `tick_gen`, and `MindHarness` fatigue).
    pub(crate) fn record_tick_outcome_for_decide_flight(
        &self,
        privacy: SessionPrivacy,
        family: TickActionFamily,
        ok: bool,
        rejected_approval: bool,
        now_ms: u64,
    ) -> Result<(), TickError> {
        self.record_tick_outcome_inner(privacy, family, ok, rejected_approval, now_ms, false)
    }

    fn record_tick_outcome_inner(
        &self,
        privacy: SessionPrivacy,
        family: TickActionFamily,
        ok: bool,
        rejected_approval: bool,
        now_ms: u64,
        bump_decide: bool,
    ) -> Result<(), TickError> {
        let fatigue = {
            let mut tick = self
                .tick
                .lock()
                .map_err(|_| TickError::InvalidNumericField("tick_lock"))?;
            tick.record_outcome(privacy, family, ok, rejected_approval, now_ms)?;
            self.tick_gen.fetch_add(1, Ordering::SeqCst);
            tick.fatigue_factor()
        };
        if bump_decide {
            self.bump_decide_gen();
        }
        if let Ok(mut mind) = self.mind.lock() {
            mind.set_fatigue_factor(fatigue);
        }
        Ok(())
    }
}

/// Serve read-only administrator endpoints `/api/brain/harness/{now,feed,mind,memories,who}`.
/// Returns 404 when `NOEVIA_BRAIN_HANDOVER_V1` is OFF (zero harness work).
pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let allow_old = app
        .identity
        .authenticator()
        .is_none_or(|a| a.config().old_cookie_names);
    if app.identity.authenticator().is_some()
        && !server_auth::request::could_authenticate_with(&creds, allow_old)
    {
        return identity::Rejection::Refused(server_auth::Refusal::Unauthorized).into_response();
    }
    let Ok(permit) = Arc::clone(&app.brain_harness.gate).try_acquire_owned() else {
        return reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Brain harness view is busy. Try again shortly.",
            true,
        );
    };
    let layer = Arc::clone(&app.identity);
    let now_i64 = identity::now_ms();
    let auth_path = path.clone();
    let gated = tokio::task::spawn_blocking(move || {
        let _p = permit;
        layer.gate_blocking(&creds, &auth_path, now_i64)
    })
    .await;
    let account = match gated {
        Ok(Ok(account)) => account,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if !app.config.brain_handover_v1 {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    }
    if parts.method != Method::GET {
        return reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true);
    }
    if account.user.role != server_auth::Role::Admin {
        return reply::error(StatusCode::FORBIDDEN, "Administrator required", true);
    }

    let now_ms = u64::try_from(now_i64).unwrap_or(0);
    let Some(readout) = app.brain_harness.snapshot(now_ms, false) else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true);
    };

    let val = match path.as_str() {
        NOW => serde_json::to_value(&readout.now),
        FEED => serde_json::to_value(&readout.feed),
        MIND => serde_json::to_value(&readout.mind),
        MEMORIES => serde_json::to_value(&readout.memories),
        WHO => serde_json::to_value(&readout.who),
        TICK => {
            if app.brain_harness.tick_constants_digest().is_err() {
                return reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "tick_constants_mismatch",
                    true,
                );
            }
            let Some(tick_now) = app.brain_harness.readout_tick_now(now_ms) else {
                return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true);
            };
            serde_json::to_value(&tick_now)
        }
        _ => return reply::error(StatusCode::NOT_FOUND, "Not found", true),
    };
    match val {
        Ok(body) => reply::json(StatusCode::OK, &body, true),
        Err(_) => reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autorouter::handover::{
        BoundedFact, ContextArtifact, GoalsArtifact, HandoverError, HandoverInput, HandoverReason,
        MethodsArtifact, SessionPrivacy, DEFAULT_HYDRATION_MAX_CHARS,
    };
    use autorouter::mind::REQUIRED_LOCKED_INVARIANTS;

    fn sample_input(id: &str) -> HandoverInput {
        HandoverInput {
            handover_id: id.to_owned(),
            session_id: "sess-b".to_owned(),
            reason: HandoverReason::Mode1ToMode2,
            created_utc_ms: 1_700_000_000_000,
            context: ContextArtifact {
                facts: vec![BoundedFact {
                    key: "k".to_owned(),
                    value: "v".to_owned(),
                }],
                file_refs: vec!["rs/bins/noevia-server/src/brain_harness.rs".to_owned()],
                decisions: vec!["default OFF".to_owned()],
                constraints: vec!["local_only".to_owned()],
            },
            goals: GoalsArtifact {
                objective: "Verify atomic FileHandoverStore".to_owned(),
                completed: vec![],
                remaining: vec!["ship PR B".to_owned()],
                next_concrete_step: "Run cargo test".to_owned(),
            },
            methods: MethodsArtifact {
                approach: "Atomic rename with 0600 mode".to_owned(),
                conventions: vec![],
                method_ids: vec![],
            },
        }
    }

    #[test]
    fn file_handover_store_roundtrips_atomically_with_0600_mode_and_rejects_traversal() {
        let dir =
            std::env::temp_dir().join(format!("noevia-brain-harness-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut store = FileHandoverStore::new(dir.clone());
        let mut coord = HandoverCoordinator::default();

        // Path traversal rejected before touching filesystem.
        assert!(store.save_json("../escape", "{}").is_err());
        assert!(store.save_json("a/b", "{}").is_err());
        assert!(store.save_json("", "{}").is_err());
        assert!(store.load_json("../escape").is_err());

        // Diary and temporary sessions rejected by coordinator; zero files written.
        assert_eq!(
            coord.commit(
                &mut store,
                SessionPrivacy::DiaryPrivate,
                sample_input("ho-diary")
            ),
            Err(HandoverError::DiaryForbiddenInBrain)
        );
        assert_eq!(
            coord.commit(
                &mut store,
                SessionPrivacy::TemporaryNoRecord,
                sample_input("ho-temp")
            ),
            Err(HandoverError::TemporaryNotPersisted)
        );
        assert_eq!(store.load_json("ho-diary"), Ok(None));
        assert_eq!(store.load_json("ho-temp"), Ok(None));

        // StandardLocal commits atomically and hydrates cleanly.
        let committed = coord.commit(
            &mut store,
            SessionPrivacy::StandardLocal,
            sample_input("ho_valid-1"),
        );
        assert!(committed.is_ok());
        assert!(!dir.join("ho_valid-1.json.tmp").exists());
        let final_path = dir.join("ho_valid-1.json");
        assert!(final_path.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = fs::metadata(&final_path) {
                assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            }
        }

        let loaded = coord.load_and_hydrate(
            &store,
            SessionPrivacy::StandardLocal,
            "ho_valid-1",
            DEFAULT_HYDRATION_MAX_CHARS,
            1_700_000_001_000,
        );
        assert!(loaded.is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn brain_harness_state_default_is_off_and_readouts_carry_locked_invariants() {
        let state = BrainHarnessState::new(false);
        let snap = state.snapshot(1_700_000_000_000, false);
        assert!(snap.is_some());
        if let Some(readout) = snap {
            assert_eq!(
                readout.who.locked_invariants.len(),
                REQUIRED_LOCKED_INVARIANTS.len()
            );
            assert!(!readout.now.card1_free_for_specialist);
            assert!(readout.feed.entries.is_empty());
        }
    }
    #[test]
    fn tick_telemetry_route_is_registered_and_rejection_syncs_fatigue_to_mind() {
        assert!(PATHS.contains(&TICK));
        let state = BrainHarnessState::new(false);
        let t0 = 1_766_000_000_000_u64;
        let before_mind = state.readout_mind(t0);
        assert!(before_mind.is_some());
        let res = state.record_tick_outcome(
            SessionPrivacy::StandardLocal,
            TickActionFamily::PassionExplore,
            false,
            true,
            t0,
        );
        assert!(res.is_ok());
        let tick_now = state.readout_tick_now(t0 + 1_000);
        assert!(tick_now.is_some());
        let after_mind = state.readout_mind(t0 + 1_000);
        assert!(after_mind.is_some());
        if let (Some(bm), Some(tn), Some(am)) = (before_mind, tick_now, after_mind) {
            assert_eq!(tn.v, 1);
            assert!((tn.feeling.mood - (-0.1)).abs() < 1e-9);
            assert!(tn
                .backed_off_families
                .contains(&"passion_explore".to_owned()));
            assert!(
                am.effective_max_load < bm.effective_max_load,
                "setback energy drop must lower MindHarness effective_max_load ({} -> {})",
                bm.effective_max_load,
                am.effective_max_load
            );
        }
    }

    #[tokio::test]
    async fn tick_telemetry_http_route_enforces_flag_auth_role_method_and_scrubbed_body(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use http_body_util::BodyExt as _;
        use server_store::{db_path, rusqlite::Connection};

        let make_app = |flag_on: bool| -> Result<
            (tempfile::TempDir, Connection, Arc<App>),
            Box<dyn std::error::Error>,
        > {
            let dir = tempfile::tempdir()?;
            let db = Connection::open(db_path(dir.path()))?;
            db.execute_batch(include_str!(
                "../../../crates/server-store/tests/fixtures/node-schema.sql"
            ))?;
            let now = crate::identity::now_ms();
            let uid = "00000000-0000-4000-8000-000000000042";
            db.execute(
                "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,'Synth','synth','Synth','admin','unused','wa',?2,?2)",
                (uid, now),
            )?;
            db.execute(
                "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip) VALUES(?1,?2,?3,?4,?4,?5,'Synth','127.0.0.1')",
                (
                    server_auth::js::digest("synth-tick-session"),
                    uid,
                    server_auth::js::digest("synth-tick-csrf"),
                    now,
                    now + 60_000,
                ),
            )?;
            db.execute(
                "INSERT INTO settings(key,value) VALUES('feature:nativeClientAuth','true')",
                [],
            )?;
            let flag_val = if flag_on { "1" } else { "0" };
            let cfg = crate::config::Config::from_lookup(|key| match key {
                "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
                "UI_DATA_DIR" => Some(dir.path().to_string_lossy().into_owned()),
                "NOEVIA_START_ID" => Some("22222222222222222222222222222222".into()),
                "PUBLIC_ORIGIN" => Some("https://noevia.example.test".into()),
                "TRUST_PROXY" => Some("true".into()),
                "NOEVIA_BRAIN_HANDOVER_V1" => Some(flag_val.into()),
                _ => None,
            })?;
            Ok((dir, db, App::new(cfg)))
        };

        let make_req =
            |method: &str, signed: bool| -> Result<Request<Body>, Box<dyn std::error::Error>> {
                let mut b = Request::builder()
                    .method(method)
                    .uri(TICK)
                    .header("origin", "https://noevia.example.test");
                if signed {
                    b = b
                        .header(
                            "cookie",
                            "cowork_session=synth-tick-session; cowork_csrf=synth-tick-csrf",
                        )
                        .header("x-csrf-token", "synth-tick-csrf");
                }
                Ok(b.body(Body::empty())?)
            };

        // 1. Feature flag OFF (default): unauthenticated -> 401; authenticated admin -> 404.
        let (_dir_off, _db_off, app_off) = make_app(false)?;
        let r_unauth_off = serve(&app_off, make_req("GET", false)?, TICK.to_owned()).await;
        assert_eq!(r_unauth_off.status(), StatusCode::UNAUTHORIZED);
        let r_admin_off = serve(&app_off, make_req("GET", true)?, TICK.to_owned()).await;
        assert_eq!(r_admin_off.status(), StatusCode::NOT_FOUND);

        // 2. Feature flag ON: 401 unauth, 403 member, 405 POST admin, 200 GET admin.
        let (_dir_on, db_on, app_on) = make_app(true)?;
        let r_unauth_on = serve(&app_on, make_req("GET", false)?, TICK.to_owned()).await;
        assert_eq!(r_unauth_on.status(), StatusCode::UNAUTHORIZED);

        db_on.execute("UPDATE users SET role='member'", [])?;
        let r_member = serve(&app_on, make_req("GET", true)?, TICK.to_owned()).await;
        assert_eq!(r_member.status(), StatusCode::FORBIDDEN);

        db_on.execute("UPDATE users SET role='admin'", [])?;
        let r_post = serve(&app_on, make_req("POST", true)?, TICK.to_owned()).await;
        assert_eq!(r_post.status(), StatusCode::METHOD_NOT_ALLOWED);

        let now_u64 = u64::try_from(crate::identity::now_ms()).unwrap_or(0);
        assert!(app_on
            .brain_harness
            .record_tick_outcome(
                SessionPrivacy::StandardLocal,
                TickActionFamily::HealthCheck,
                false,
                true,
                now_u64,
            )
            .is_ok());
        let r_ok = serve(&app_on, make_req("GET", true)?, TICK.to_owned()).await;
        assert_eq!(r_ok.status(), StatusCode::OK);
        let body_bytes = r_ok.into_body().collect().await?.to_bytes();
        let tel: autorouter::tick::TickNowTelemetry = serde_json::from_slice(&body_bytes)?;
        assert_eq!(tel.v, 1);
        assert!(tel.backed_off_families.contains(&"health_check".to_owned()));
        assert!(tel
            .backed_off_needs
            .contains(&autorouter::tick::NeedKind::Maintenance));
        Ok(())
    }

    #[tokio::test]
    async fn tick_telemetry_http_route_surfaces_503_on_startup_constants_mismatch(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use http_body_util::BodyExt as _;
        use server_store::{db_path, rusqlite::Connection};

        let dir = tempfile::tempdir()?;
        let db = Connection::open(db_path(dir.path()))?;
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))?;
        let now = crate::identity::now_ms();
        let uid = "00000000-0000-4000-8000-000000000043";
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,'Synth2','synth2','Synth2','admin','unused','wa',?2,?2)",
            (uid, now),
        )?;
        db.execute(
            "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip) VALUES(?1,?2,?3,?4,?4,?5,'Synth2','127.0.0.1')",
            (
                server_auth::js::digest("synth-mismatch-session"),
                uid,
                server_auth::js::digest("synth-mismatch-csrf"),
                now,
                now + 60_000,
            ),
        )?;
        db.execute(
            "INSERT INTO settings(key,value) VALUES('feature:nativeClientAuth','true')",
            [],
        )?;
        let cfg = crate::config::Config::from_lookup(|key| match key {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(dir.path().to_string_lossy().into_owned()),
            "NOEVIA_START_ID" => Some("33333333333333333333333333333333".into()),
            "PUBLIC_ORIGIN" => Some("https://noevia.example.test".into()),
            "TRUST_PROXY" => Some("true".into()),
            "NOEVIA_BRAIN_HANDOVER_V1" => Some("1".into()),
            _ => None,
        })?;
        // Build BrainHarnessState with a simulated startup constants mismatch.
        let bad_harness = Arc::new(BrainHarnessState::with_constants_digest(
            true,
            Err(TickError::ConstantsMismatch),
        ));
        assert!(bad_harness.readout_tick_now(1_766_000_000_000).is_none());
        assert_eq!(
            bad_harness.apply_verified_tick_state_cas(1, TickState::default()),
            Err(TickError::ConstantsMismatch)
        );
        // Swap into an App-like test harness by constructing a fresh App with mismatched harness:
        let mut app_owned =
            Arc::try_unwrap(App::new(cfg)).map_err(|_| "expected unique App Arc")?;
        app_owned.brain_harness = bad_harness;
        let app = Arc::new(app_owned);
        let req = Request::builder()
            .method("GET")
            .uri(TICK)
            .header("origin", "https://noevia.example.test")
            .header(
                "cookie",
                "cowork_session=synth-mismatch-session; cowork_csrf=synth-mismatch-csrf",
            )
            .header("x-csrf-token", "synth-mismatch-csrf")
            .body(Body::empty())?;
        let resp = serve(&app, req, TICK.to_owned()).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = resp.into_body().collect().await?.to_bytes();
        let body = std::str::from_utf8(&bytes)?;
        assert!(body.contains("tick_constants_mismatch"), "got {body}");
        Ok(())
    }
}
