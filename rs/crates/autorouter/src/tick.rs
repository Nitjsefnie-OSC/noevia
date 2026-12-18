//! Wave 4 Mechanic 1: Zero-LLM Background Check-In with Needs, 7.5x Loss Aversion,
//! Habituation, Delayed `after` Effects, and Deterministic Change-Detection Wake Gate.
//!
//! Pure deterministic Rust — zero I/O, zero network, zero model calls, zero hard-coded model names.
//!
//! Hard invariants:
//! 1. Every state-mutating entrypoint requires `SessionPrivacy::StandardLocal` and rejects
//!    `DiaryPrivate` and `TemporaryNoRecord` unconditionally, plus fail-closed Diary-marker scans.
//! 2. All float inputs (`mood`, `energy`, `needs.*`, `mood_delta`, `need_deltas`) are clamped
//!    fail-closed against `NaN`/`Inf`/out-of-range values.
//! 3. Setbacks weigh `7.5x` wins (`+0.04` win vs `-0.30` setback).
//! 4. Habituation scales repeated-family relief by `max(0.15, 0.5^n)` over a rolling 24h window
//!    and raises that family's wake threshold by `+0.25` once relief drops to `<= 0.25`.
//! 5. Unchanged world state with no need crossing its effective threshold returns
//!    `TickDecision::SkipKeepGoing` (0 model calls, 0 proposals).

use crate::handover::SessionPrivacy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Schema version for persisted tick state and Pino `v1`-compatible telemetry snapshots.
pub const TICK_SCHEMA_VERSION: u32 = 1;

/// Base positive mood delta on a verified win (scaled by habituation factor `h(n)`).
pub const WIN_MOOD_DELTA: f64 = 0.04;
/// Asymmetric loss-aversion multiplier (Pino: a setback weighs 7.5 times a win).
pub const LOSS_AVERSION_RATIO: f64 = 7.5;
/// Mood delta on a setback / error / rejected approval (`-0.04 * 7.5 = -0.30`).
pub const SETBACK_MOOD_DELTA: f64 = -(WIN_MOOD_DELTA * LOSS_AVERSION_RATIO);
/// Energy cost applied on a setback.
pub const SETBACK_ENERGY_DELTA: f64 = -0.10;
/// Energy cost applied on a normal productive action.
pub const WIN_ENERGY_DELTA: f64 = -0.04;
/// Energy recovery when tidying/gardening succeeds.
pub const GARDEN_ENERGY_DELTA: f64 = 0.08;

/// Multiplicative decay base per recent repeat of the same action family (`0.5^n`).
pub const HABITUATION_DECAY_BASE: f64 = 0.5;
/// Minimum emotional relief multiplier after heavy repetition.
pub const HABITUATION_FLOOR: f64 = 0.15;
/// Relief threshold at or below which habituation lockout adds a wake-threshold penalty.
pub const HABITUATION_LOCKOUT_RELIEF: f64 = 0.25;
/// Extra need threshold required to wake an already-habituated action family.
pub const HABITUATION_THRESHOLD_PENALTY: f64 = 0.25;
/// Rolling window for habituation repeat counting (24 hours in ms).
pub const HABITUATION_WINDOW_MS: u64 = 86_400_000;

/// Quiet need level at or above which non-urgent wakes are suppressed.
pub const QUIET_SUPPRESS_THRESHOLD: f64 = 0.70;
/// Default need level required to trigger a proactive wake without a new world failure/brief.
pub const DEFAULT_WAKE_THRESHOLD: f64 = 0.75;
/// Default delay for post-brief quiet `after` effect (120 minutes in ms).
pub const BRIEF_AFTER_DELAY_MS: u64 = 7_200_000;

/// Hard bounds on persisted queues so state remains `< 32 KiB`.
pub const MAX_DELAYED_EFFECTS: usize = 32;
pub const MAX_ACTION_HISTORY: usize = 64;

/// Provenance tag (ToS-clean gate: only local/owner/synthetic records are valid).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TickProvenance {
    Local,
    Owner,
    Synthetic,
}

/// Urgency class for a tick proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TickUrgency {
    Low,
    Normal,
    High,
}

/// Action family tracked for habituation and need mapping.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TickActionFamily {
    HealthCheck,
    BriefNudge,
    PassionExplore,
    ThreadFollowup,
    WikiGarden,
    ToolTask(String),
}

impl TickActionFamily {
    #[must_use]
    pub fn canonical_key(&self) -> String {
        match self {
            Self::HealthCheck => "health_check".to_owned(),
            Self::BriefNudge => "brief_nudge".to_owned(),
            Self::PassionExplore => "passion_explore".to_owned(),
            Self::ThreadFollowup => "thread_followup".to_owned(),
            Self::WikiGarden => "wiki_garden".to_owned(),
            Self::ToolTask(box_id) => format!("tool_task:{}", sanitize_slug(box_id)),
        }
    }

    #[must_use]
    pub fn primary_need(&self) -> NeedKind {
        match self {
            Self::HealthCheck | Self::WikiGarden => NeedKind::Maintenance,
            Self::BriefNudge | Self::ThreadFollowup => NeedKind::FollowThrough,
            Self::PassionExplore => NeedKind::Curiosity,
            Self::ToolTask(_) => NeedKind::Creation,
        }
    }
}

/// Five continuous Noevia needs (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedKind {
    Maintenance,
    Curiosity,
    Creation,
    FollowThrough,
    Quiet,
}

impl NeedKind {
    pub const ALL: [Self; 5] = [
        Self::Maintenance,
        Self::Curiosity,
        Self::Creation,
        Self::FollowThrough,
        Self::Quiet,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Maintenance => "maintenance",
            Self::Curiosity => "curiosity",
            Self::Creation => "creation",
            Self::FollowThrough => "follow_through",
            Self::Quiet => "quiet",
        }
    }
}

/// Bounded continuous needs vector (`0.0..=1.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NeedsState {
    pub maintenance: f64,
    pub curiosity: f64,
    pub creation: f64,
    pub follow_through: f64,
    pub quiet: f64,
}

impl Default for NeedsState {
    fn default() -> Self {
        Self {
            maintenance: 0.25,
            curiosity: 0.35,
            creation: 0.30,
            follow_through: 0.25,
            quiet: 0.20,
        }
    }
}

impl NeedsState {
    #[must_use]
    pub fn get(&self, kind: NeedKind) -> f64 {
        match kind {
            NeedKind::Maintenance => self.maintenance,
            NeedKind::Curiosity => self.curiosity,
            NeedKind::Creation => self.creation,
            NeedKind::FollowThrough => self.follow_through,
            NeedKind::Quiet => self.quiet,
        }
    }

    pub fn set(&mut self, kind: NeedKind, val: f64) {
        let clamped = clamp_unit(val, 0.25);
        match kind {
            NeedKind::Maintenance => self.maintenance = clamped,
            NeedKind::Curiosity => self.curiosity = clamped,
            NeedKind::Creation => self.creation = clamped,
            NeedKind::FollowThrough => self.follow_through = clamped,
            NeedKind::Quiet => self.quiet = clamped,
        }
    }

    pub fn add(&mut self, kind: NeedKind, delta: f64) {
        if delta.is_finite() {
            let next = self.get(kind) + delta;
            self.set(kind, next);
        }
    }

    pub fn normalize(&mut self) {
        self.maintenance = clamp_unit(self.maintenance, 0.25);
        self.curiosity = clamp_unit(self.curiosity, 0.35);
        self.creation = clamp_unit(self.creation, 0.30);
        self.follow_through = clamp_unit(self.follow_through, 0.25);
        self.quiet = clamp_unit(self.quiet, 0.20);
    }

    /// Return the strongest non-quiet action need (deterministic tie-break by `NeedKind` order).
    #[must_use]
    pub fn top_action_need(&self) -> (NeedKind, f64) {
        let candidates = [
            NeedKind::Maintenance,
            NeedKind::FollowThrough,
            NeedKind::Creation,
            NeedKind::Curiosity,
        ];
        let mut best = (NeedKind::Maintenance, self.maintenance);
        for k in candidates {
            let v = self.get(k);
            if v.total_cmp(&best.1).is_gt() {
                best = (k, v);
            }
        }
        best
    }

    /// Return the single highest need across all 5 needs (including `Quiet`).
    #[must_use]
    pub fn top_need(&self) -> (NeedKind, f64) {
        let mut best = (NeedKind::Maintenance, self.maintenance);
        for k in NeedKind::ALL {
            let v = self.get(k);
            if v.total_cmp(&best.1).is_gt() {
                best = (k, v);
            }
        }
        best
    }
}

/// Bounded mood (`-1..=1`), energy (`-1..=1`), and deterministic somatic words.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeelingState {
    pub mood: f64,
    pub energy: f64,
    pub words: String,
}

impl Default for FeelingState {
    fn default() -> Self {
        let needs = NeedsState::default();
        let mood = 0.20;
        let energy = 0.60;
        Self {
            mood,
            energy,
            words: describe_feeling(mood, energy, &needs),
        }
    }
}

/// Deterministic somatic feeling summary (zero LLM).
#[must_use]
pub fn describe_feeling(mood: f64, energy: f64, needs: &NeedsState) -> String {
    let mood_phrase = if mood >= 0.35 {
        "Steady and buoyant."
    } else if mood >= 0.0 {
        "Calm and even."
    } else if mood >= -0.35 {
        "Cautious after a recent setback."
    } else {
        "Low morale; keep the next step small and concrete."
    };

    let energy_phrase = if energy >= 0.45 {
        "Alert with room to work."
    } else if energy >= 0.0 {
        "Energy is moderate."
    } else {
        "Running low on steam; keep it light."
    };

    let (top_kind, top_val) = needs.top_need();
    let need_phrase = if top_val < 0.35 {
        "Needs feel balanced."
    } else {
        match top_kind {
            NeedKind::Maintenance => "Pull toward checking health and tidying notes.",
            NeedKind::Curiosity => "Pull toward exploring an open curiosity.",
            NeedKind::Creation => "Pull toward advancing a concrete build step.",
            NeedKind::FollowThrough => "Pull toward closing an aging thread or promise.",
            NeedKind::Quiet => "Pull toward staying quiet and giving space.",
        }
    };

    format!("{mood_phrase} {energy_phrase} {need_phrase}")
}

/// A delayed felt after-effect evaluated deterministically on subsequent ticks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DelayedEffect {
    pub id: String,
    pub due_at_utc_ms: u64,
    pub family: TickActionFamily,
    pub mood_delta: f64,
    #[serde(default)]
    pub need_deltas: BTreeMap<NeedKind, f64>,
    pub felt: String,
}

/// One historical invocation used to compute rolling 24h habituation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionHistoryEntry {
    pub family: TickActionFamily,
    pub at_utc_ms: u64,
    pub ok: bool,
}

/// Structural, zero-prose world signals sensed on a tick.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TickSignals {
    pub now_utc_ms: u64,
    /// Local hour of day (`0..=23`, supplied by caller's timezone).
    pub local_hour: u8,
    /// Exit code from `run_all.py` (0 = green, nonzero = failure).
    pub run_all_exit_code: i32,
    /// Stable hex hash of sorted failure lines when `run_all_exit_code != 0` (empty when green).
    #[serde(default)]
    pub failure_signature: String,
    /// Count of unresolved awaiting/pending markers in `Wiki/decisions.md` + `Wiki/open-threads.md`.
    pub aging_thread_count: u32,
    /// Age in hours of the oldest unresolved marker.
    pub oldest_thread_hours: u32,
    /// Count of items in `Journal/passions.md`.
    pub passion_count: u32,
    /// Count of active project/plan bullets in `Shared/plans.md`.
    pub active_plan_count: u32,
    /// Count of items currently sitting in the Waiting Room.
    pub waiting_room_count: u32,
    /// True when invoked by the 8:05 AM `noevia-rhythm-brief` timer.
    pub is_brief_pass: bool,
    /// True when the single local GPU is currently idle (counts/flag only).
    pub gpu_idle: bool,
}

impl TickSignals {
    /// Deterministic SHA-256 fingerprint over all structural world signals (excluding wall clock).
    #[must_use]
    pub fn world_state_hash(&self) -> String {
        let canonical = format!(
            "run_all={}|sig={}|aging={}|oldest_h={}|passions={}|plans={}|waiting={}|brief={}",
            self.run_all_exit_code,
            self.failure_signature,
            self.aging_thread_count,
            self.oldest_thread_hours,
            self.passion_count,
            self.active_plan_count,
            self.waiting_room_count,
            u8::from(self.is_brief_pass),
        );
        let digest = Sha256::digest(canonical.as_bytes());
        hex_encode(&digest)
    }
}

/// Counts/codes-only reason why a tick woke or stayed silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TickReasonCode {
    NoChangeKeepGoing,
    QuietSuppressed,
    HabituationCooledDown,
    NewFailureSignature,
    ScheduledBrief,
    NeedThresholdCrossed,
}

/// Typed proposal emitted when a zero-LLM tick decides something warrants downstream handling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TickProposal {
    pub schema_version: u32,
    pub at_utc_ms: u64,
    pub family: TickActionFamily,
    pub reason_code: TickReasonCode,
    pub urgency: TickUrgency,
    pub title: String,
    pub prompt: String,
    pub world_state_hash: String,
    pub top_need: NeedKind,
    pub top_need_value: f64,
    pub feeling_words: String,
    pub habituation_relief: f64,
    pub provenance: TickProvenance,
}

/// Outcome of one zero-LLM tick step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum TickDecision {
    SkipKeepGoing {
        reason_code: TickReasonCode,
        world_state_hash: String,
        fired_after_count: usize,
    },
    Propose {
        proposal: Box<TickProposal>,
        fired_after_count: usize,
    },
}

/// Pino `v1`-compatible scrubbed read-only telemetry snapshot (`now.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TickNowTelemetry {
    pub v: u32,
    pub at_utc_ms: u64,
    pub feeling: FeelingState,
    pub needs: NeedsState,
    pub wake_skipped_total: u64,
    pub proposals_emitted_total: u64,
    pub pending_after_count: usize,
    pub habituated_families: Vec<String>,
    pub last_reason_code: TickReasonCode,
}

/// Typed errors for `TickEngine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TickError {
    DiaryForbidden,
    TemporaryNotPersisted,
    DiaryMarkerDetected,
    InvalidNumericField(&'static str),
}

/// Serializable state for `TickEngine` (persisted atomically in `tick_state.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TickState {
    pub v: u32,
    pub updated_at_utc_ms: u64,
    pub feeling: FeelingState,
    pub needs: NeedsState,
    pub wake_threshold: f64,
    #[serde(default)]
    pub last_world_state_hash: Option<String>,
    #[serde(default)]
    pub last_failure_signature: Option<String>,
    #[serde(default)]
    pub action_history: Vec<ActionHistoryEntry>,
    #[serde(default)]
    pub delayed_effects: Vec<DelayedEffect>,
    #[serde(default)]
    pub last_habituation_note: Option<String>,
    pub last_reason_code: TickReasonCode,
    pub wake_skipped_total: u64,
    pub proposals_emitted_total: u64,
}

impl Default for TickState {
    fn default() -> Self {
        Self {
            v: TICK_SCHEMA_VERSION,
            updated_at_utc_ms: 0,
            feeling: FeelingState::default(),
            needs: NeedsState::default(),
            wake_threshold: DEFAULT_WAKE_THRESHOLD,
            last_world_state_hash: None,
            last_failure_signature: None,
            action_history: Vec::new(),
            delayed_effects: Vec::new(),
            last_habituation_note: None,
            last_reason_code: TickReasonCode::NoChangeKeepGoing,
            wake_skipped_total: 0,
            proposals_emitted_total: 0,
        }
    }
}

impl TickState {
    /// Fail-closed normalization clamping every numeric field and bounding queues.
    pub fn normalize(&mut self) {
        self.v = TICK_SCHEMA_VERSION;
        self.needs.normalize();
        self.feeling.mood = clamp_signed(self.feeling.mood, 0.20);
        self.feeling.energy = clamp_signed(self.feeling.energy, 0.60);
        self.feeling.words = describe_feeling(self.feeling.mood, self.feeling.energy, &self.needs);
        self.wake_threshold = clamp_range(self.wake_threshold, 0.30, 0.98, DEFAULT_WAKE_THRESHOLD);

        if self.action_history.len() > MAX_ACTION_HISTORY {
            let drain = self.action_history.len() - MAX_ACTION_HISTORY;
            self.action_history.drain(..drain);
        }
        for eff in &mut self.delayed_effects {
            eff.mood_delta = clamp_range(eff.mood_delta, -0.5, 0.5, 0.0);
            for val in eff.need_deltas.values_mut() {
                *val = clamp_range(*val, -0.5, 0.5, 0.0);
            }
        }
        if self.delayed_effects.len() > MAX_DELAYED_EFFECTS {
            self.delayed_effects.truncate(MAX_DELAYED_EFFECTS);
        }
    }
}

/// Deterministic zero-LLM tick engine.
#[derive(Debug, Clone, Default)]
pub struct TickEngine {
    state: TickState,
}

impl TickEngine {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_state(mut state: TickState) -> Self {
        state.normalize();
        Self { state }
    }

    #[must_use]
    pub fn state(&self) -> &TickState {
        &self.state
    }

    /// Fatigue factor (`0.0..=1.0`) suitable for `MindHarness::set_fatigue_factor`.
    #[must_use]
    pub fn fatigue_factor(&self) -> f32 {
        let f = ((1.0 - self.state.feeling.energy) / 2.0).clamp(0.0, 1.0);
        f as f32
    }

    /// Count recent invocations of `family` within the rolling 24-hour habituation window.
    #[must_use]
    pub fn recent_family_count(&self, family: &TickActionFamily, now_utc_ms: u64) -> u32 {
        let cutoff = now_utc_ms.saturating_sub(HABITUATION_WINDOW_MS);
        let key = family.canonical_key();
        let count = self
            .state
            .action_history
            .iter()
            .filter(|e| e.at_utc_ms >= cutoff && e.family.canonical_key() == key)
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Emotional relief multiplier `h(n) = max(0.15, 0.5^n)` for `n` recent repeats in 24h.
    #[must_use]
    pub fn habituation_relief(&self, family: &TickActionFamily, now_utc_ms: u64) -> f64 {
        let n = self.recent_family_count(family, now_utc_ms);
        habituation_relief_for_count(n)
    }

    /// Effective wake threshold for `family`, adding `+0.25` when habituated (`h(n) <= 0.25`).
    #[must_use]
    pub fn effective_wake_threshold(&self, family: &TickActionFamily, now_utc_ms: u64) -> f64 {
        let relief = self.habituation_relief(family, now_utc_ms);
        let penalty = if relief <= HABITUATION_LOCKOUT_RELIEF + f64::EPSILON {
            HABITUATION_THRESHOLD_PENALTY
        } else {
            0.0
        };
        (self.state.wake_threshold + penalty).min(0.99)
    }

    /// Queue a delayed `after` felt effect (evaluated on subsequent ticks; capped at 32).
    pub fn schedule_after_effect(
        &mut self,
        privacy: SessionPrivacy,
        mut effect: DelayedEffect,
    ) -> Result<(), TickError> {
        check_privacy(privacy)?;
        if contains_diary_marker(&effect.felt) || contains_diary_marker(&effect.id) {
            return Err(TickError::DiaryMarkerDetected);
        }
        if !effect.mood_delta.is_finite() {
            return Err(TickError::InvalidNumericField("mood_delta"));
        }
        for &v in effect.need_deltas.values() {
            if !v.is_finite() {
                return Err(TickError::InvalidNumericField("need_deltas"));
            }
        }
        effect.mood_delta = clamp_range(effect.mood_delta, -0.5, 0.5, 0.0);
        for v in effect.need_deltas.values_mut() {
            *v = clamp_range(*v, -0.5, 0.5, 0.0);
        }
        if self.state.delayed_effects.len() >= MAX_DELAYED_EFFECTS {
            self.state.delayed_effects.remove(0);
        }
        self.state.delayed_effects.push(effect);
        Ok(())
    }

    /// Advance one zero-LLM tick (`Sense -> Feel -> Habituation -> WakeGate`).
    pub fn step(
        &mut self,
        privacy: SessionPrivacy,
        signals: &TickSignals,
    ) -> Result<TickDecision, TickError> {
        check_privacy(privacy)?;
        if contains_diary_marker(&signals.failure_signature) {
            return Err(TickError::DiaryMarkerDetected);
        }

        self.state.normalize();
        let now = signals.now_utc_ms;

        // 1. Fire any delayed `after` effects whose deadline has arrived (each fires once).
        let fired_after_count = self.apply_due_after_effects(now);

        // 2. Apply deterministic time-based need drift (capped per tick for clock jumps).
        let elapsed_ms = if self.state.updated_at_utc_ms == 0 {
            0
        } else {
            now.saturating_sub(self.state.updated_at_utc_ms)
        };
        let elapsed_hours = ((elapsed_ms as f64) / 3_600_000.0).min(4.0);
        let world_hash = signals.world_state_hash();
        let state_changed =
            self.state.last_world_state_hash.as_deref() != Some(world_hash.as_str());

        if elapsed_hours > 0.0 {
            self.state
                .needs
                .add(NeedKind::Curiosity, 0.01 * elapsed_hours);
            self.state
                .needs
                .add(NeedKind::Creation, 0.01 * elapsed_hours);
            // Quiet relaxes gradually during daytime when undisturbed, rises late evening.
            if signals.local_hour >= 22 || signals.local_hour < 8 {
                self.state.needs.add(NeedKind::Quiet, 0.15 * elapsed_hours);
            } else {
                self.state.needs.add(NeedKind::Quiet, -0.05 * elapsed_hours);
            }
            // Gentle energy recovery during quiet ticks.
            self.state.feeling.energy =
                clamp_signed(self.state.feeling.energy + 0.02 * elapsed_hours, 0.60);
        }

        // 3. Sense structural world deltas into needs (no LLM).
        let new_failure = signals.run_all_exit_code != 0
            && !signals.failure_signature.is_empty()
            && self.state.last_failure_signature.as_deref()
                != Some(signals.failure_signature.as_str());
        if signals.run_all_exit_code == 0 {
            self.state.last_failure_signature = None;
        } else if new_failure {
            self.state.needs.add(NeedKind::Maintenance, 0.45);
        }

        if state_changed && signals.aging_thread_count > 0 && signals.oldest_thread_hours >= 24 {
            let bump = (0.04 * f64::from(signals.aging_thread_count.min(5))).min(0.20);
            self.state.needs.add(NeedKind::FollowThrough, bump);
        }
        if state_changed && signals.active_plan_count > 0 {
            self.state.needs.add(NeedKind::Creation, 0.02);
        }

        self.state.updated_at_utc_ms = now;
        self.state.feeling.words = describe_feeling(
            self.state.feeling.mood,
            self.state.feeling.energy,
            &self.state.needs,
        );

        // 4. Wake Gate: urgent failure & scheduled brief first, then quiet/habituation/unchanged gates.
        if new_failure {
            self.state.last_failure_signature = Some(signals.failure_signature.clone());
            self.state.last_world_state_hash = Some(world_hash.clone());
            return Ok(self.emit_proposal(
                now,
                TickActionFamily::HealthCheck,
                TickReasonCode::NewFailureSignature,
                TickUrgency::High,
                "Background workspace health check failed",
                format!(
                    "The sandboxed workspace check exited with code {} (signature {}). Inspect the latest read-only report and summarize what changed.",
                    signals.run_all_exit_code, signals.failure_signature
                ),
                world_hash,
                fired_after_count,
            ));
        }

        if signals.is_brief_pass {
            self.state.last_world_state_hash = Some(world_hash.clone());
            return Ok(self.emit_proposal(
                now,
                TickActionFamily::BriefNudge,
                TickReasonCode::ScheduledBrief,
                TickUrgency::Normal,
                "Morning brief check-in",
                "Prepare today's concise morning brief from the overnight workspace summary and waiting room count."
                    .to_owned(),
                world_hash,
                fired_after_count,
            ));
        }

        // Quiet suppression blocks non-urgent wakes.
        if self.state.needs.quiet >= QUIET_SUPPRESS_THRESHOLD {
            self.state.last_world_state_hash = Some(world_hash.clone());
            return Ok(self.emit_skip(
                TickReasonCode::QuietSuppressed,
                world_hash,
                fired_after_count,
            ));
        }

        // Determine strongest non-quiet need and its mapped family.
        let (top_kind, top_val) = self.state.needs.top_action_need();
        let candidate_family = family_for_need(top_kind);
        let eff_threshold = self.effective_wake_threshold(&candidate_family, now);

        // If world state did not change AND no need crossed its effective threshold -> SkipKeepGoing.
        if !state_changed && top_val < eff_threshold {
            return Ok(self.emit_skip(
                TickReasonCode::NoChangeKeepGoing,
                world_hash,
                fired_after_count,
            ));
        }

        // Even if state changed slightly (e.g. first tick or minor count change), do not wake
        // unless the need actually crosses its habituation-adjusted threshold.
        self.state.last_world_state_hash = Some(world_hash.clone());
        if top_val < eff_threshold {
            let reason = if top_val >= self.state.wake_threshold {
                TickReasonCode::HabituationCooledDown
            } else {
                TickReasonCode::NoChangeKeepGoing
            };
            return Ok(self.emit_skip(reason, world_hash, fired_after_count));
        }

        let (title, prompt) = proposal_copy_for_need(top_kind, signals);
        Ok(self.emit_proposal(
            now,
            candidate_family,
            TickReasonCode::NeedThresholdCrossed,
            TickUrgency::Low,
            title,
            prompt,
            world_hash,
            fired_after_count,
        ))
    }

    /// Record the verified outcome of an executed action (or approval rejection) back into Feel state.
    pub fn record_outcome(
        &mut self,
        privacy: SessionPrivacy,
        family: TickActionFamily,
        ok: bool,
        rejected_approval: bool,
        now_utc_ms: u64,
    ) -> Result<(), TickError> {
        check_privacy(privacy)?;
        self.state.normalize();

        let relief = self.habituation_relief(&family, now_utc_ms);
        let is_setback = !ok || rejected_approval;

        if is_setback {
            // 7.5x asymmetric loss aversion.
            self.state.feeling.mood =
                clamp_signed(self.state.feeling.mood + SETBACK_MOOD_DELTA, 0.0);
            self.state.feeling.energy =
                clamp_signed(self.state.feeling.energy + SETBACK_ENERGY_DELTA, 0.0);
            // Step back after rejection/failure.
            self.state.needs.add(NeedKind::Quiet, 0.25);
        } else {
            self.state.feeling.mood =
                clamp_signed(self.state.feeling.mood + WIN_MOOD_DELTA * relief, 0.0);
            let e_delta = if matches!(family, TickActionFamily::WikiGarden) {
                GARDEN_ENERGY_DELTA
            } else {
                WIN_ENERGY_DELTA
            };
            self.state.feeling.energy = clamp_signed(self.state.feeling.energy + e_delta, 0.0);
            // Diminishing need relief under habituation.
            self.state.needs.add(family.primary_need(), -0.35 * relief);
            if matches!(family, TickActionFamily::BriefNudge) {
                let mut nd = BTreeMap::new();
                nd.insert(NeedKind::Quiet, 0.15);
                let _ = self.schedule_after_effect(
                    privacy,
                    DelayedEffect {
                        id: format!("brief-after-{now_utc_ms}"),
                        due_at_utc_ms: now_utc_ms.saturating_add(BRIEF_AFTER_DELAY_MS),
                        family: TickActionFamily::BriefNudge,
                        mood_delta: 0.0,
                        need_deltas: nd,
                        felt: "Morning brief settled; giving quiet space unless engaged."
                            .to_owned(),
                    },
                );
            }
        }

        // Push to rolling habituation history (capped at MAX_ACTION_HISTORY).
        self.state.action_history.push(ActionHistoryEntry {
            family: family.clone(),
            at_utc_ms: now_utc_ms,
            ok: !is_setback,
        });
        if self.state.action_history.len() > MAX_ACTION_HISTORY {
            let drain = self.state.action_history.len() - MAX_ACTION_HISTORY;
            self.state.action_history.drain(..drain);
        }

        let new_relief = self.habituation_relief(&family, now_utc_ms);
        if new_relief <= HABITUATION_LOCKOUT_RELIEF + f64::EPSILON {
            self.state.last_habituation_note = Some(format!(
                "{} did less than earlier (repeated recently); stepping back.",
                family.canonical_key()
            ));
        }

        self.state.updated_at_utc_ms = self.state.updated_at_utc_ms.max(now_utc_ms);
        self.state.feeling.words = describe_feeling(
            self.state.feeling.mood,
            self.state.feeling.energy,
            &self.state.needs,
        );
        Ok(())
    }

    /// Build a scrubbed Pino `v1`-compatible `now.json` telemetry snapshot (zero raw prompts/secrets).
    #[must_use]
    pub fn telemetry_now(&self, now_utc_ms: u64) -> TickNowTelemetry {
        let mut habituated = Vec::new();
        let families = [
            TickActionFamily::HealthCheck,
            TickActionFamily::BriefNudge,
            TickActionFamily::PassionExplore,
            TickActionFamily::ThreadFollowup,
            TickActionFamily::WikiGarden,
        ];
        for fam in families {
            if self.habituation_relief(&fam, now_utc_ms)
                <= HABITUATION_LOCKOUT_RELIEF + f64::EPSILON
            {
                habituated.push(fam.canonical_key());
            }
        }
        TickNowTelemetry {
            v: TICK_SCHEMA_VERSION,
            at_utc_ms: now_utc_ms,
            feeling: self.state.feeling.clone(),
            needs: self.state.needs.clone(),
            wake_skipped_total: self.state.wake_skipped_total,
            proposals_emitted_total: self.state.proposals_emitted_total,
            pending_after_count: self.state.delayed_effects.len(),
            habituated_families: habituated,
            last_reason_code: self.state.last_reason_code,
        }
    }

    fn apply_due_after_effects(&mut self, now_utc_ms: u64) -> usize {
        let mut remaining = Vec::with_capacity(self.state.delayed_effects.len());
        let mut fired = 0usize;
        for eff in self.state.delayed_effects.drain(..) {
            if eff.due_at_utc_ms <= now_utc_ms {
                self.state.feeling.mood =
                    clamp_signed(self.state.feeling.mood + eff.mood_delta, 0.0);
                for (k, delta) in &eff.need_deltas {
                    self.state.needs.add(*k, *delta);
                }
                fired = fired.saturating_add(1);
            } else {
                remaining.push(eff);
            }
        }
        self.state.delayed_effects = remaining;
        fired
    }

    fn emit_skip(
        &mut self,
        reason_code: TickReasonCode,
        world_state_hash: String,
        fired_after_count: usize,
    ) -> TickDecision {
        self.state.wake_skipped_total = self.state.wake_skipped_total.saturating_add(1);
        self.state.last_reason_code = reason_code;
        TickDecision::SkipKeepGoing {
            reason_code,
            world_state_hash,
            fired_after_count,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_proposal(
        &mut self,
        now_utc_ms: u64,
        family: TickActionFamily,
        reason_code: TickReasonCode,
        urgency: TickUrgency,
        title: &str,
        prompt: String,
        world_state_hash: String,
        fired_after_count: usize,
    ) -> TickDecision {
        let top_need = family.primary_need();
        let top_need_value = self.state.needs.get(top_need);
        let habituation_relief = self.habituation_relief(&family, now_utc_ms);
        self.state.proposals_emitted_total = self.state.proposals_emitted_total.saturating_add(1);
        self.state.last_reason_code = reason_code;
        TickDecision::Propose {
            proposal: Box::new(TickProposal {
                schema_version: TICK_SCHEMA_VERSION,
                at_utc_ms: now_utc_ms,
                family,
                reason_code,
                urgency,
                title: title.to_owned(),
                prompt,
                world_state_hash,
                top_need,
                top_need_value,
                feeling_words: self.state.feeling.words.clone(),
                habituation_relief,
                provenance: TickProvenance::Local,
            }),
            fired_after_count,
        }
    }
}

/// Pure habituation relief formula: `max(0.15, 0.5^n)`.
#[must_use]
pub fn habituation_relief_for_count(recent_count: u32) -> f64 {
    let exp = i32::try_from(recent_count.min(16)).unwrap_or(16);
    HABITUATION_DECAY_BASE.powi(exp).max(HABITUATION_FLOOR)
}

/// Fail-closed check for forbidden Diary references in tick signals/effects.
#[must_use]
pub fn contains_diary_marker(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("diary-reader")
        || low.contains("/diary")
        || low.contains("diary.db")
        || low.contains("noevia-diary")
        || low.contains("diaryro")
}

fn check_privacy(privacy: SessionPrivacy) -> Result<(), TickError> {
    match privacy {
        SessionPrivacy::StandardLocal => Ok(()),
        SessionPrivacy::DiaryPrivate => Err(TickError::DiaryForbidden),
        SessionPrivacy::TemporaryNoRecord => Err(TickError::TemporaryNotPersisted),
    }
}

fn family_for_need(kind: NeedKind) -> TickActionFamily {
    match kind {
        NeedKind::Maintenance => TickActionFamily::WikiGarden,
        NeedKind::Curiosity => TickActionFamily::PassionExplore,
        NeedKind::Creation => TickActionFamily::ToolTask("project-docs".to_owned()),
        NeedKind::FollowThrough | NeedKind::Quiet => TickActionFamily::ThreadFollowup,
    }
}

fn proposal_copy_for_need(kind: NeedKind, signals: &TickSignals) -> (&'static str, String) {
    match kind {
        NeedKind::Maintenance => (
            "Workspace tidying check",
            "Review workspace status and note any stale links or checks needing attention (read-only)."
                .to_owned(),
        ),
        NeedKind::Curiosity => (
            "Curiosity thread check-in",
            format!(
                "Inspect the oldest open curiosity item ({} tracked) and draft one concise follow-up note.",
                signals.passion_count
            ),
        ),
        NeedKind::Creation => (
            "Active plan next step",
            format!(
                "Check active project plan bullets ({} tracked) and suggest one bounded, verifiable next step.",
                signals.active_plan_count
            ),
        ),
        NeedKind::FollowThrough | NeedKind::Quiet => (
            "Aging thread follow-up",
            format!(
                "Inspect {} unresolved decision/thread marker(s) (oldest {}h) and propose one clear resolution.",
                signals.aging_thread_count, signals.oldest_thread_hours
            ),
        ),
    }
}

fn clamp_unit(v: f64, fallback: f64) -> f64 {
    clamp_range(v, 0.0, 1.0, fallback)
}

fn clamp_signed(v: f64, fallback: f64) -> f64 {
    clamp_range(v, -1.0, 1.0, fallback)
}

fn clamp_range(v: f64, lo: f64, hi: f64, fallback: f64) -> f64 {
    if !v.is_finite() {
        return fallback;
    }
    round4(v.clamp(lo, hi))
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn sanitize_slug(raw: &str) -> String {
    let out: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    if out.is_empty() {
        "unknown".to_owned()
    } else {
        out.to_ascii_lowercase()
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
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

    fn base_signals(now_utc_ms: u64) -> TickSignals {
        TickSignals {
            now_utc_ms,
            local_hour: 11,
            run_all_exit_code: 0,
            failure_signature: String::new(),
            aging_thread_count: 1,
            oldest_thread_hours: 12,
            passion_count: 2,
            active_plan_count: 1,
            waiting_room_count: 0,
            is_brief_pass: false,
            gpu_idle: true,
        }
    }

    #[test]
    fn twenty_unchanged_ticks_skip_with_zero_proposals() {
        let mut engine = TickEngine::new();
        let t0 = 1_766_000_000_000_u64;
        for i in 0..20_u64 {
            let sig = base_signals(t0 + i * 1_800_000);
            let decision = engine
                .step(SessionPrivacy::StandardLocal, &sig)
                .expect("standard local allowed");
            assert!(
                matches!(decision, TickDecision::SkipKeepGoing { .. }),
                "tick {i} must stay silent when nothing crosses threshold: {decision:?}"
            );
        }
        assert_eq!(engine.state().wake_skipped_total, 20);
        assert_eq!(engine.state().proposals_emitted_total, 0);
    }

    #[test]
    fn loss_aversion_weighs_setback_7_5x_win_and_normalizes_nan() {
        let mut win_eng = TickEngine::new();
        let start_mood = win_eng.state().feeling.mood;
        win_eng
            .record_outcome(
                SessionPrivacy::StandardLocal,
                TickActionFamily::PassionExplore,
                true,
                false,
                1_766_000_000_000,
            )
            .unwrap();
        let win_delta = win_eng.state().feeling.mood - start_mood;

        let mut loss_eng = TickEngine::new();
        loss_eng
            .record_outcome(
                SessionPrivacy::StandardLocal,
                TickActionFamily::PassionExplore,
                false,
                false,
                1_766_000_000_000,
            )
            .unwrap();
        let loss_delta = start_mood - loss_eng.state().feeling.mood;

        assert!((win_delta - 0.04).abs() < 1e-6, "win_delta={win_delta}");
        assert!((loss_delta - 0.30).abs() < 1e-6, "loss_delta={loss_delta}");
        assert!(
            ((loss_delta / win_delta) - LOSS_AVERSION_RATIO).abs() < 1e-6,
            "expected exact 7.5x ratio"
        );

        // NaN / Inf / out-of-range fail-closed clamping.
        let mut bad = TickState::default();
        bad.feeling.mood = f64::NAN;
        bad.feeling.energy = f64::INFINITY;
        bad.needs.maintenance = -99.0;
        bad.needs.curiosity = 999.0;
        bad.needs.quiet = f64::NEG_INFINITY;
        bad.normalize();
        assert!((-1.0..=1.0).contains(&bad.feeling.mood));
        assert!((-1.0..=1.0).contains(&bad.feeling.energy));
        assert_eq!(bad.needs.maintenance, 0.0);
        assert_eq!(bad.needs.curiosity, 1.0);
        assert!((0.0..=1.0).contains(&bad.needs.quiet));
    }

    #[test]
    fn habituation_decays_relief_and_raises_wake_threshold() {
        let mut engine = TickEngine::new();
        let t0 = 1_766_000_000_000_u64;
        let fam = TickActionFamily::PassionExplore;

        let expected = [1.0, 0.50, 0.25, 0.15, 0.15];
        for (idx, exp) in expected.iter().enumerate() {
            let got = engine.habituation_relief(&fam, t0 + (idx as u64) * 60_000);
            assert!(
                (got - exp).abs() < 1e-6,
                "repeat {idx}: expected {exp}, got {got}"
            );
            engine
                .record_outcome(
                    SessionPrivacy::StandardLocal,
                    fam.clone(),
                    true,
                    false,
                    t0 + (idx as u64) * 60_000,
                )
                .unwrap();
        }

        // After >=2 repeats, effective wake threshold has +0.25 penalty (0.75 -> 0.99 capped).
        let eff = engine.effective_wake_threshold(&fam, t0 + 600_000);
        assert!(
            eff >= 0.99 - 1e-6,
            "habituated family must require penalized threshold, got {eff}"
        );

        // Set curiosity to 0.85 (above base 0.75, below penalized 0.99) -> must skip due to habituation.
        let mut st = engine.state().clone();
        st.needs.curiosity = 0.85;
        st.needs.quiet = 0.10;
        let mut penalized = TickEngine::from_state(st);
        let dec = penalized
            .step(SessionPrivacy::StandardLocal, &base_signals(t0 + 600_000))
            .unwrap();
        assert!(
            matches!(
                dec,
                TickDecision::SkipKeepGoing {
                    reason_code: TickReasonCode::HabituationCooledDown,
                    ..
                }
            ),
            "expected HabituationCooledDown, got {dec:?}"
        );

        // 25 hours later, habituation window expires and relief returns to 1.0.
        let after_window = t0 + HABITUATION_WINDOW_MS + 3_600_000;
        assert!((penalized.habituation_relief(&fam, after_window) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn delayed_after_effect_fires_once_at_due_time() {
        let mut engine = TickEngine::new();
        let t0 = 1_766_000_000_000_u64;
        let due = t0 + BRIEF_AFTER_DELAY_MS;
        let mut nd = BTreeMap::new();
        nd.insert(NeedKind::Quiet, 0.20);
        engine
            .schedule_after_effect(
                SessionPrivacy::StandardLocal,
                DelayedEffect {
                    id: "tea-wears-off".to_owned(),
                    due_at_utc_ms: due,
                    family: TickActionFamily::BriefNudge,
                    mood_delta: -0.05,
                    need_deltas: nd,
                    felt: "Quiet settles after the morning brief.".to_owned(),
                },
            )
            .unwrap();

        // 1 minute before due -> must NOT fire.
        let before = engine
            .step(SessionPrivacy::StandardLocal, &base_signals(due - 60_000))
            .unwrap();
        assert!(matches!(
            before,
            TickDecision::SkipKeepGoing {
                fired_after_count: 0,
                ..
            }
        ));
        assert_eq!(engine.state().delayed_effects.len(), 1);
        let mood_before = engine.state().feeling.mood;

        // Exactly at due -> fires once and is removed.
        let at_due = engine
            .step(SessionPrivacy::StandardLocal, &base_signals(due))
            .unwrap();
        assert!(matches!(
            at_due,
            TickDecision::SkipKeepGoing {
                fired_after_count: 1,
                ..
            }
        ));
        assert_eq!(engine.state().delayed_effects.len(), 0);
        assert!(engine.state().feeling.mood < mood_before);

        // Next tick -> does NOT fire again.
        let after = engine
            .step(SessionPrivacy::StandardLocal, &base_signals(due + 60_000))
            .unwrap();
        assert!(matches!(
            after,
            TickDecision::SkipKeepGoing {
                fired_after_count: 0,
                ..
            }
        ));
    }

    #[test]
    fn new_failure_signature_wakes_once_then_suppresses_repeat_until_changed() {
        let mut engine = TickEngine::new();
        let t0 = 1_766_000_000_000_u64;
        let mut sig = base_signals(t0);
        sig.run_all_exit_code = 1;
        sig.failure_signature = "abc123def456".to_owned();

        let d1 = engine.step(SessionPrivacy::StandardLocal, &sig).unwrap();
        assert!(matches!(
            d1,
            TickDecision::Propose { ref proposal, .. }
                if proposal.reason_code == TickReasonCode::NewFailureSignature
                    && proposal.urgency == TickUrgency::High
                    && proposal.provenance == TickProvenance::Local
        ));

        // Same failure signature 30m later -> does NOT re-alert.
        sig.now_utc_ms = t0 + 1_800_000;
        let d2 = engine.step(SessionPrivacy::StandardLocal, &sig).unwrap();
        assert!(matches!(d2, TickDecision::SkipKeepGoing { .. }));

        // Different failure signature -> wakes again.
        sig.now_utc_ms = t0 + 3_600_000;
        sig.failure_signature = "999888777666".to_owned();
        let d3 = engine.step(SessionPrivacy::StandardLocal, &sig).unwrap();
        assert!(matches!(
            d3,
            TickDecision::Propose { ref proposal, .. }
                if proposal.reason_code == TickReasonCode::NewFailureSignature
        ));
    }

    #[test]
    fn diary_privacy_and_markers_fail_closed() {
        let mut engine = TickEngine::new();
        let sig = base_signals(1_766_000_000_000);
        assert_eq!(
            engine.step(SessionPrivacy::DiaryPrivate, &sig),
            Err(TickError::DiaryForbidden)
        );
        assert_eq!(
            engine.step(SessionPrivacy::TemporaryNoRecord, &sig),
            Err(TickError::TemporaryNotPersisted)
        );

        let mut bad_sig = sig;
        bad_sig.failure_signature = "err in /diary/2026.md".to_owned();
        assert_eq!(
            engine.step(SessionPrivacy::StandardLocal, &bad_sig),
            Err(TickError::DiaryMarkerDetected)
        );

        assert_eq!(
            engine.record_outcome(
                SessionPrivacy::DiaryPrivate,
                TickActionFamily::HealthCheck,
                true,
                false,
                1_766_000_000_000,
            ),
            Err(TickError::DiaryForbidden)
        );
    }

    #[test]
    fn shared_parity_fixture_matches_rust_engine() {
        let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tools/rhythm-tick/parity_cases.v1.json");
        let raw = std::fs::read_to_string(&fixture_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", fixture_path.display()));
        let doc: serde_json::Value = serde_json::from_str(&raw).expect("valid parity JSON");

        for case in doc["habituation_cases"].as_array().unwrap() {
            let n = u32::try_from(case["recent_count"].as_u64().unwrap()).unwrap();
            let expected = case["expected_relief"].as_f64().unwrap();
            let got = habituation_relief_for_count(n);
            assert!(
                (got - expected).abs() < 1e-6,
                "habituation parity n={n}: expected {expected}, got {got}"
            );
        }

        for case in doc["loss_aversion_cases"].as_array().unwrap() {
            let mut st = TickState::default();
            st.feeling.mood = case["start_mood"].as_f64().unwrap();
            let mut eng = TickEngine::from_state(st);
            let ok = case["ok"].as_bool().unwrap();
            let rejected = case["rejected_approval"].as_bool().unwrap();
            eng.record_outcome(
                SessionPrivacy::StandardLocal,
                TickActionFamily::PassionExplore,
                ok,
                rejected,
                1_766_000_000_000,
            )
            .unwrap();
            let expected_mood = case["expected_mood"].as_f64().unwrap();
            assert!(
                (eng.state().feeling.mood - expected_mood).abs() < 1e-6,
                "loss_aversion parity {}: expected {expected_mood}, got {}",
                case["name"],
                eng.state().feeling.mood
            );
        }
    }
}
