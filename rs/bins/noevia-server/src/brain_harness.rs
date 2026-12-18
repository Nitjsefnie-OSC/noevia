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
use autorouter::tick::{TickActionFamily, TickEngine, TickError, TickNowTelemetry};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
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
    gate: Arc<Semaphore>,
}

impl BrainHarnessState {
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        let cfg = BrainHarnessConfig {
            enabled,
            ..BrainHarnessConfig::default()
        };
        Self {
            arbiter: Mutex::new(ModeSwitchArbiter::new(cfg)),
            coordinator: Mutex::new(HandoverCoordinator::default()),
            mind: Mutex::new(MindHarness::default()),
            tick: Mutex::new(TickEngine::new()),
            gate: Arc::new(Semaphore::new(GATE_PERMITS)),
        }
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
        let tick = self.tick.lock().ok()?;
        Some(tick.telemetry_now(now_ms))
    }

    /// Record a background tick run outcome (or approval rejection) and sync fatigue to MindHarness.
    pub fn record_tick_outcome(
        &self,
        privacy: SessionPrivacy,
        family: TickActionFamily,
        ok: bool,
        rejected_approval: bool,
        now_ms: u64,
    ) -> Result<(), TickError> {
        let fatigue = {
            let mut tick = self
                .tick
                .lock()
                .map_err(|_| TickError::InvalidNumericField("tick_lock"))?;
            tick.record_outcome(privacy, family, ok, rejected_approval, now_ms)?;
            tick.fatigue_factor()
        };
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
    if app.identity.authenticator().is_some() && !server_auth::request::could_authenticate(&creds) {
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
}
