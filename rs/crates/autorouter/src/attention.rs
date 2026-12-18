//! Wave 4 Mechanic 3: Attention Budget & Waiting Room — Pure Deterministic Engine.
//!
//! Zero wall-clock I/O, zero network/OS calls, zero hard-coded model names, zero GPU VRAM.
//! Mirrored 1-to-1 by `tools/attention-waiting-room/attention_contract.py` and verified at
//! startup against embedded `tools/attention-waiting-room/attention_parity.json` via SHA-256.
//!
//! Hard invariants:
//! 1. Canonical Rust-only Diary + control-char guards (`SessionPrivacy::StandardLocal` +
//!    `crate::tick::contains_diary_marker` + `contains_non_ws_control_chars`) run FIRST.
//! 2. Owner-started approval cards and urgent integrity alerts NEVER hide in the Waiting Room.
//! 3. Night-pass ticks (`is_night_pass == true`) ALWAYS remain silent even if quiet hours are
//!    manually shortened.
//! 4. Optional resident NPU decision brain hook (`NOEVIA_NPU_ATTENTION_HOOK_V1`, default OFF)
//!    enforces `resident == true`, `autoload == false`, `latency_ms <= 150`, and bounded priority
//!    tie-breaking that can NEVER bypass Diary, quiet hours, interruption cap, or promise cap.
//! 5. All user-visible strings are produced strictly from deterministic templates / receipts.

use crate::handover::SessionPrivacy;
use crate::mind::MindItemKind;
use crate::tick::{contains_diary_marker, contains_non_ws_control_chars};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Embedded shared parity fixture (`tools/attention-waiting-room/attention_parity.json`).
const PARITY_FIXTURE_JSON: &str =
    include_str!("../../../../tools/attention-waiting-room/attention_parity.json");

// Canonical shared constants (mirrored verbatim in tools/attention-waiting-room/attention_contract.py).
pub const SCHEMA_VERSION: u32 = 1;
pub const BASE_MAX_LOAD_MILLI: u32 = 6_000;
pub const FATIGUE_PENALTY_MILLI: u32 = 350;
pub const MIN_LOAD_FLOOR_MILLI: u32 = 1_500;
pub const ADMIT_RATIO_MILLI: u32 = 750;
pub const DEFAULT_MAX_PROMISES: u8 = 4;
pub const MIN_PROMISES: u8 = 1;
pub const MAX_PROMISES_UPPER: u8 = 10;
pub const WEIGHT_GOAL_MILLI: u32 = 1_000;
pub const WEIGHT_WIP_MILLI: u32 = 600;
pub const WEIGHT_QUESTION_MILLI: u32 = 500;
pub const WEIGHT_WANT_MILLI: u32 = 400;
pub const WEIGHT_PROMISE_MILLI: u32 = 350;
pub const DEFAULT_MAX_PROACTIVE_PER_DAY: u8 = 3;
pub const MIN_PROACTIVE_PER_DAY: u8 = 1;
pub const MAX_PROACTIVE_PER_DAY_UPPER: u8 = 24;
pub const DEFAULT_MIN_PROACTIVE_GAP_SECS: i64 = 7_200;
pub const MIN_PROACTIVE_GAP_SECS_LOWER: i64 = 60;
pub const MAX_PROACTIVE_GAP_SECS_UPPER: i64 = 86_400;
pub const DEFAULT_QUIET_START_MIN: u16 = 1_350; // 22:30 local
pub const DEFAULT_QUIET_END_MIN: u16 = 480; // 08:00 local
pub const DEFAULT_WAITING_FADE_HOURS: u16 = 72;
pub const MIN_WAITING_FADE_HOURS: u16 = 1;
pub const MAX_WAITING_FADE_HOURS: u16 = 720;
pub const MAX_WAITING_ITEMS_PER_USER: usize = 64;
pub const ARCHIVE_PRUNE_DAYS: i64 = 30;
pub const URGENT_DEDUP_WINDOW_SECS: i64 = 3_600;
pub const AFTER_QUIET_BOOST_MILLI: u32 = 150;
pub const AFTER_QUIET_DELAY_SECS: i64 = 7_200;
pub const MAX_TELEMETRY_BYTES: usize = 16_384;

/// Resident NPU decision brain hook constants (`docs/spec-npu-decision-brain.md`).
pub const NPU_S1_HARDCODED_RESIDENT: u32 = 1;
pub const NPU_S1_DEADLINE_MS: u64 = 150;
pub const NPU_PRIORITY_BOOST_MAX: i8 = 10;

pub const DAY_MS: i64 = 86_400_000;
pub const HOUR_MS: i64 = 3_600_000;

/// Fail-closed errors for Attention Budget & Waiting Room operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttentionError {
    DiaryForbidden,
    TemporaryNotPersisted,
    ControlCharsForbidden,
    ConstantsMismatch,
    InvalidInput(&'static str),
}

/// Reason a proactive candidate was parked in the Waiting Room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeferredReason {
    QuietHours,
    InterruptionBudget,
    AttentionCap,
    PromiseCap,
}

impl DeferredReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QuietHours => "quiet_hours",
            Self::InterruptionBudget => "interruption_budget",
            Self::AttentionCap => "attention_cap",
            Self::PromiseCap => "promise_cap",
        }
    }

    #[must_use]
    pub fn parse_wire(raw: &str) -> Option<Self> {
        match raw {
            "quiet_hours" => Some(Self::QuietHours),
            "interruption_budget" => Some(Self::InterruptionBudget),
            "attention_cap" => Some(Self::AttentionCap),
            "promise_cap" => Some(Self::PromiseCap),
            _ => None,
        }
    }
}

/// Action returned by `evaluate_attention_gate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionAction {
    DeliverImmediate,
    Deliver,
    ParkWaitingRoom,
    SuppressDuplicateUrgent,
}

impl AttentionAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeliverImmediate => "deliver_immediate",
            Self::Deliver => "deliver",
            Self::ParkWaitingRoom => "park_waiting_room",
            Self::SuppressDuplicateUrgent => "suppress_duplicate_urgent",
        }
    }
}

/// Canonical `MindItemKind` weight in milli-load units (`spec §3.1`).
#[must_use]
pub const fn kind_weight_milli(kind: MindItemKind) -> u32 {
    match kind {
        MindItemKind::Goal => WEIGHT_GOAL_MILLI,
        MindItemKind::WorkInProgress => WEIGHT_WIP_MILLI,
        MindItemKind::Question => WEIGHT_QUESTION_MILLI,
        MindItemKind::Want => WEIGHT_WANT_MILLI,
        MindItemKind::Promise => WEIGHT_PROMISE_MILLI,
    }
}

/// Canonical wire string for `MindItemKind`.
#[must_use]
pub const fn kind_wire(kind: MindItemKind) -> &'static str {
    match kind {
        MindItemKind::Goal => "goal",
        MindItemKind::WorkInProgress => "work_in_progress",
        MindItemKind::Question => "question",
        MindItemKind::Want => "want",
        MindItemKind::Promise => "promise",
    }
}

/// Parse wire string back to `MindItemKind`.
#[must_use]
pub fn parse_kind_wire(raw: &str) -> Option<MindItemKind> {
    match raw {
        "goal" => Some(MindItemKind::Goal),
        "work_in_progress" => Some(MindItemKind::WorkInProgress),
        "question" => Some(MindItemKind::Question),
        "want" => Some(MindItemKind::Want),
        "promise" => Some(MindItemKind::Promise),
        _ => None,
    }
}

/// Build the canonical constant map for cross-language SHA-256 parity.
#[must_use]
pub fn compiled_constants_map() -> BTreeMap<&'static str, i64> {
    let mut m = BTreeMap::new();
    m.insert("schema_version", i64::from(SCHEMA_VERSION));
    m.insert("base_max_load_milli", i64::from(BASE_MAX_LOAD_MILLI));
    m.insert("fatigue_penalty_milli", i64::from(FATIGUE_PENALTY_MILLI));
    m.insert("min_load_floor_milli", i64::from(MIN_LOAD_FLOOR_MILLI));
    m.insert("admit_ratio_milli", i64::from(ADMIT_RATIO_MILLI));
    m.insert("default_max_promises", i64::from(DEFAULT_MAX_PROMISES));
    m.insert("min_promises", i64::from(MIN_PROMISES));
    m.insert("max_promises_upper", i64::from(MAX_PROMISES_UPPER));
    m.insert("weight_goal_milli", i64::from(WEIGHT_GOAL_MILLI));
    m.insert("weight_wip_milli", i64::from(WEIGHT_WIP_MILLI));
    m.insert("weight_question_milli", i64::from(WEIGHT_QUESTION_MILLI));
    m.insert("weight_want_milli", i64::from(WEIGHT_WANT_MILLI));
    m.insert("weight_promise_milli", i64::from(WEIGHT_PROMISE_MILLI));
    m.insert(
        "default_max_proactive_per_day",
        i64::from(DEFAULT_MAX_PROACTIVE_PER_DAY),
    );
    m.insert("min_proactive_per_day", i64::from(MIN_PROACTIVE_PER_DAY));
    m.insert(
        "max_proactive_per_day_upper",
        i64::from(MAX_PROACTIVE_PER_DAY_UPPER),
    );
    m.insert(
        "default_min_proactive_gap_secs",
        DEFAULT_MIN_PROACTIVE_GAP_SECS,
    );
    m.insert("min_proactive_gap_secs_lower", MIN_PROACTIVE_GAP_SECS_LOWER);
    m.insert("max_proactive_gap_secs_upper", MAX_PROACTIVE_GAP_SECS_UPPER);
    m.insert(
        "default_quiet_start_min",
        i64::from(DEFAULT_QUIET_START_MIN),
    );
    m.insert("default_quiet_end_min", i64::from(DEFAULT_QUIET_END_MIN));
    m.insert(
        "default_waiting_fade_hours",
        i64::from(DEFAULT_WAITING_FADE_HOURS),
    );
    m.insert("min_waiting_fade_hours", i64::from(MIN_WAITING_FADE_HOURS));
    m.insert("max_waiting_fade_hours", i64::from(MAX_WAITING_FADE_HOURS));
    m.insert(
        "max_waiting_items_per_user",
        i64::try_from(MAX_WAITING_ITEMS_PER_USER).unwrap_or(64),
    );
    m.insert("archive_prune_days", ARCHIVE_PRUNE_DAYS);
    m.insert("urgent_dedup_window_secs", URGENT_DEDUP_WINDOW_SECS);
    m.insert(
        "after_quiet_boost_milli",
        i64::from(AFTER_QUIET_BOOST_MILLI),
    );
    m.insert("after_quiet_delay_secs", AFTER_QUIET_DELAY_SECS);
    m.insert(
        "max_telemetry_bytes",
        i64::try_from(MAX_TELEMETRY_BYTES).unwrap_or(16_384),
    );
    m.insert(
        "npu_s1_hardcoded_resident",
        i64::from(NPU_S1_HARDCODED_RESIDENT),
    );
    m.insert(
        "npu_s1_deadline_ms",
        i64::try_from(NPU_S1_DEADLINE_MS).unwrap_or(150),
    );
    m.insert("npu_priority_boost_max", i64::from(NPU_PRIORITY_BOOST_MAX));
    m
}

/// Compute canonical SHA-256 hex digest of compiled constants (matches Python `constants_digest()`).
#[must_use]
pub fn compiled_constants_digest() -> String {
    let map = compiled_constants_map();
    let canon = serde_json::to_string(&map).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(canon.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

#[derive(Deserialize)]
struct ParityHeader {
    constants_digest: String,
}

/// Verify compiled Rust constants match embedded `attention_parity.json` at startup.
pub fn verify_compiled_constants() -> Result<&'static str, AttentionError> {
    static VERIFIED: OnceLock<Result<String, AttentionError>> = OnceLock::new();
    let res = VERIFIED.get_or_init(|| {
        let header: ParityHeader = serde_json::from_str(PARITY_FIXTURE_JSON)
            .map_err(|_| AttentionError::ConstantsMismatch)?;
        let computed = compiled_constants_digest();
        if computed == header.constants_digest {
            Ok(computed)
        } else {
            Err(AttentionError::ConstantsMismatch)
        }
    });
    match res {
        Ok(s) => Ok(s.as_str()),
        Err(e) => Err(e.clone()),
    }
}

/// Canonical Rust-only Diary + control-character check for any Attention/Waiting Room string.
pub fn verify_text_non_diary(raw: &str) -> Result<(), AttentionError> {
    if contains_non_ws_control_chars(raw) {
        return Err(AttentionError::ControlCharsForbidden);
    }
    let normalized = raw.replace(['\n', '\r', '\t'], " ");
    if contains_diary_marker(&normalized) {
        return Err(AttentionError::DiaryForbidden);
    }
    Ok(())
}

/// Enforce `SessionPrivacy::StandardLocal` fail-closed.
pub fn check_privacy(privacy: SessionPrivacy) -> Result<(), AttentionError> {
    match privacy {
        SessionPrivacy::StandardLocal => Ok(()),
        SessionPrivacy::DiaryPrivate => Err(AttentionError::DiaryForbidden),
        SessionPrivacy::TemporaryNoRecord => Err(AttentionError::TemporaryNotPersisted),
    }
}

/// Energy-adjusted cognitive attention cap in milli-load units.
///
/// Mirrors `max(min(1.5, base), base * (1.0 - 0.35 * clamp(fatigue, 0, 1)))`.
#[must_use]
pub fn effective_max_load_milli(base_max_load_milli: u32, fatigue_milli: u32) -> u32 {
    let base = if base_max_load_milli > 0 {
        u64::from(base_max_load_milli)
    } else {
        u64::from(MIN_LOAD_FLOOR_MILLI)
    };
    let fat = u64::from(fatigue_milli.min(1_000));
    let floor = u64::from(MIN_LOAD_FLOOR_MILLI).min(base);
    let penalty = u64::from(FATIGUE_PENALTY_MILLI);
    let scaled = base.saturating_mul(1_000_000_u64.saturating_sub(penalty.saturating_mul(fat)))
        / 1_000_000_u64;
    u32::try_from(scaled.max(floor)).unwrap_or(MIN_LOAD_FLOOR_MILLI)
}

/// Convert a floating-point fatigue factor (`0.0..=1.0`, `NaN` -> `1.0` conservative) to milli-units.
#[must_use]
pub fn fatigue_f32_to_milli(fatigue: f32) -> u32 {
    if !fatigue.is_finite() {
        return 1_000;
    }
    let clamped = fatigue.clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (clamped * 1_000.0).round() as u32
    }
}

/// Check whether `local_min` (`0..1440`) falls inside half-open quiet window `[start, end)`.
///
/// Equal `start` and `end` disables quiet hours; wraps cleanly across midnight.
#[must_use]
pub const fn is_quiet_minute(local_min: u16, quiet_start_min: u16, quiet_end_min: u16) -> bool {
    let m = local_min % 1_440;
    let s = quiet_start_min % 1_440;
    let e = quiet_end_min % 1_440;
    if s == e {
        return false;
    }
    if s < e {
        m >= s && m < e
    } else {
        m >= s || m < e
    }
}

/// Strict `< 0.75` admit ratio check (`active_load * 1000 < cap * 750`).
#[must_use]
pub const fn can_admit_from_waiting_room(active_load_milli: u32, cap_milli: u32) -> bool {
    if cap_milli == 0 {
        return false;
    }
    (active_load_milli as u64) * 1_000 < (cap_milli as u64) * (ADMIT_RATIO_MILLI as u64)
}

/// Natural 72-hour fading (`elapsed >= fade_hours * 3_600_000`).
#[must_use]
pub const fn should_fade(last_touched_ms: i64, now_ms: i64, fade_hours: u16) -> bool {
    if fade_hours == 0 {
        return false;
    }
    let fade_ms = (fade_hours as i64) * HOUR_MS;
    let elapsed = now_ms.saturating_sub(last_touched_ms);
    elapsed >= fade_ms
}

/// Compute UTC epoch ms when the next proactive interruption slot opens (if currently throttled).
#[must_use]
pub fn next_slot_at_ms(
    used_in_last_24h: u32,
    daily_cap: u32,
    last_proactive_at_ms: Option<i64>,
    oldest_in_last_24h_ms: Option<i64>,
    min_gap_secs: i64,
    now_ms: i64,
) -> Option<i64> {
    let min_gap_ms = min_gap_secs.max(0).saturating_mul(1_000);
    let gap_until = last_proactive_at_ms
        .map(|t| t.saturating_add(min_gap_ms))
        .filter(|&until| until > now_ms);
    let cap_until = if used_in_last_24h >= daily_cap {
        oldest_in_last_24h_ms
            .map(|t| t.saturating_add(DAY_MS))
            .filter(|&until| until > now_ms)
            .or(Some(now_ms.saturating_add(DAY_MS)))
    } else {
        None
    };
    match (gap_until, cap_until) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Optional signals returned by the permanently resident NPU decision brain (`s1-llm-auto-router`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpuAttentionSignals {
    /// Must be `true` (`S1_HARDCODED_RESIDENT = 1`).
    pub resident: bool,
    /// Must be `false` (`NeverEvictGuard`: background hook never triggers model loads).
    pub autoload: bool,
    /// Measured wall-clock latency in ms; must be `<= NPU_S1_DEADLINE_MS` (150 ms).
    pub latency_ms: u64,
    /// Calibrated stakes head (`0..=3`: negligible..high).
    pub stakes_index: u8,
    /// Calibrated difficulty head (`0..=4`: trivial..frontier).
    pub difficulty_index: u8,
    /// Follow-up probability (`0.0..=1.0`).
    pub follow_up: f32,
}

/// Bounded, fail-closed NPU priority tie-break adjustment in `[-10, +10]`.
///
/// Enforces `docs/spec-npu-decision-brain.md` binding hard invariants:
/// - Default OFF (`hook_enabled == false`) -> `0` (never consulted).
/// - `resident == false` or `autoload == true` -> `0` (fail closed, never evict GPU).
/// - `latency_ms > 150` -> `0` (deadline miss fallback).
/// - Invalid ranges / non-finite floats -> `0`.
/// - Output is strictly clamped to `[-10, +10]` so it can NEVER override Diary, quiet hours,
///   interruption budget, promise cap, or owner-started bypass.
#[must_use]
pub fn evaluate_npu_priority_hint(hook_enabled: bool, signals: Option<&NpuAttentionSignals>) -> i8 {
    if !hook_enabled {
        return 0;
    }
    let Some(sig) = signals else {
        return 0;
    };
    if !sig.resident || sig.autoload || sig.latency_ms > NPU_S1_DEADLINE_MS {
        return 0;
    }
    if sig.stakes_index > 3 || sig.difficulty_index > 4 || !sig.follow_up.is_finite() {
        return 0;
    }
    let fu = sig.follow_up.clamp(0.0, 1.0);
    let stakes_term = (i16::from(sig.stakes_index) - 1) * 3;
    let diff_term = if sig.difficulty_index >= 3 { 1 } else { 0 };
    let fu_term = if fu >= 0.6 { 2 } else { 0 };
    let raw = stakes_term + diff_term + fu_term;
    let cap = i16::from(NPU_PRIORITY_BOOST_MAX);
    #[allow(clippy::cast_possible_truncation)]
    {
        raw.clamp(-cap, cap) as i8
    }
}

/// Per-user Attention Budget & Waiting Room configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionBudgetConfig {
    pub base_max_load_milli: u32,
    pub max_promises: u8,
    pub max_proactive_per_day: u8,
    pub min_proactive_gap_secs: i64,
    pub quiet_start_min: u16,
    pub quiet_end_min: u16,
    pub waiting_fade_hours: u16,
}

impl Default for AttentionBudgetConfig {
    fn default() -> Self {
        Self {
            base_max_load_milli: BASE_MAX_LOAD_MILLI,
            max_promises: DEFAULT_MAX_PROMISES,
            max_proactive_per_day: DEFAULT_MAX_PROACTIVE_PER_DAY,
            min_proactive_gap_secs: DEFAULT_MIN_PROACTIVE_GAP_SECS,
            quiet_start_min: DEFAULT_QUIET_START_MIN,
            quiet_end_min: DEFAULT_QUIET_END_MIN,
            waiting_fade_hours: DEFAULT_WAITING_FADE_HOURS,
        }
    }
}

/// Complete input to `evaluate_attention_gate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionGateInput {
    pub channel: String,
    pub kind: MindItemKind,
    pub title: String,
    pub summary: String,
    pub family: String,
    pub target_id: String,
    pub signature: String,
    pub is_owner_started: bool,
    pub is_urgent_integrity: bool,
    pub urgent_sig_recently_alerted: bool,
    pub is_brief: bool,
    pub is_night_pass: bool,
    /// Owner's local minute of day (`0..1440`) computed in owner's configured IANA timezone.
    pub local_minute_of_day: u16,
    pub now_ms: i64,
    pub used_in_last_24h: u32,
    pub last_proactive_at_ms: Option<i64>,
    pub active_load_milli: u32,
    pub open_promises: usize,
    pub fatigue_milli: u32,
    pub item_weight_milli: Option<u32>,
    pub config: AttentionBudgetConfig,
}

/// Decision returned by `evaluate_attention_gate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttentionGateDecision {
    pub action: AttentionAction,
    pub deferred_reason: Option<DeferredReason>,
    pub counts_toward_budget: bool,
    pub schedule_after_quiet_boost: bool,
    pub reason: &'static str,
    pub effective_cap_milli: u32,
}

/// Evaluate the coupled Cognitive Attention Cap + Owner Interruption Budget gate (`spec §3.2`).
pub fn evaluate_attention_gate(
    privacy: SessionPrivacy,
    input: &AttentionGateInput,
) -> Result<AttentionGateDecision, AttentionError> {
    // 0. Canonical Rust privacy + Diary + control-char guards FIRST.
    check_privacy(privacy)?;
    verify_text_non_diary(&input.channel)?;
    verify_text_non_diary(&input.title)?;
    verify_text_non_diary(&input.summary)?;
    verify_text_non_diary(&input.family)?;
    verify_text_non_diary(&input.target_id)?;
    verify_text_non_diary(&input.signature)?;

    let effective_cap_milli =
        effective_max_load_milli(input.config.base_max_load_milli, input.fatigue_milli);

    // Check 1: Owner-started approval cards & urgent integrity alerts bypass interruption cap.
    if input.is_owner_started {
        return Ok(AttentionGateDecision {
            action: AttentionAction::DeliverImmediate,
            deferred_reason: None,
            counts_toward_budget: false,
            schedule_after_quiet_boost: false,
            reason: "owner_started",
            effective_cap_milli,
        });
    }
    if input.is_urgent_integrity {
        if input.urgent_sig_recently_alerted {
            return Ok(AttentionGateDecision {
                action: AttentionAction::SuppressDuplicateUrgent,
                deferred_reason: None,
                counts_toward_budget: false,
                schedule_after_quiet_boost: false,
                reason: "urgent_signature_dedup",
                effective_cap_milli,
            });
        }
        return Ok(AttentionGateDecision {
            action: AttentionAction::DeliverImmediate,
            deferred_reason: None,
            counts_toward_budget: false,
            schedule_after_quiet_boost: false,
            reason: "urgent_integrity",
            effective_cap_milli,
        });
    }

    // Check 2: Hard night-pass silence (always silent even if quiet window manually shortened).
    if input.is_night_pass {
        return Ok(AttentionGateDecision {
            action: AttentionAction::ParkWaitingRoom,
            deferred_reason: Some(DeferredReason::QuietHours),
            counts_toward_budget: false,
            schedule_after_quiet_boost: false,
            reason: "night_pass_silent",
            effective_cap_milli,
        });
    }

    // Check 3: Quiet hours in owner's local timezone.
    if is_quiet_minute(
        input.local_minute_of_day,
        input.config.quiet_start_min,
        input.config.quiet_end_min,
    ) {
        return Ok(AttentionGateDecision {
            action: AttentionAction::ParkWaitingRoom,
            deferred_reason: Some(DeferredReason::QuietHours),
            counts_toward_budget: false,
            schedule_after_quiet_boost: false,
            reason: "quiet_hours",
            effective_cap_milli,
        });
    }

    // Check 4: Owner interruption budget (daily cap + min gap; morning brief is exempt).
    if !input.is_brief {
        let daily_cap = u32::from(input.config.max_proactive_per_day);
        if input.used_in_last_24h >= daily_cap {
            return Ok(AttentionGateDecision {
                action: AttentionAction::ParkWaitingRoom,
                deferred_reason: Some(DeferredReason::InterruptionBudget),
                counts_toward_budget: false,
                schedule_after_quiet_boost: false,
                reason: "daily_cap_reached",
                effective_cap_milli,
            });
        }
        let min_gap_ms = input
            .config
            .min_proactive_gap_secs
            .max(0)
            .saturating_mul(1_000);
        if let Some(last_at) = input.last_proactive_at_ms {
            if input.now_ms.saturating_sub(last_at) < min_gap_ms {
                return Ok(AttentionGateDecision {
                    action: AttentionAction::ParkWaitingRoom,
                    deferred_reason: Some(DeferredReason::InterruptionBudget),
                    counts_toward_budget: false,
                    schedule_after_quiet_boost: false,
                    reason: "min_gap_active",
                    effective_cap_milli,
                });
            }
        }
    }

    // Check 5: Internal cognitive attention cap & separate promise cap.
    if input.kind == MindItemKind::Promise
        && input.open_promises >= usize::from(input.config.max_promises)
    {
        return Ok(AttentionGateDecision {
            action: AttentionAction::ParkWaitingRoom,
            deferred_reason: Some(DeferredReason::PromiseCap),
            counts_toward_budget: false,
            schedule_after_quiet_boost: false,
            reason: "promise_cap_reached",
            effective_cap_milli,
        });
    }
    let item_weight = input
        .item_weight_milli
        .unwrap_or_else(|| kind_weight_milli(input.kind));
    if input.active_load_milli.saturating_add(item_weight) > effective_cap_milli {
        return Ok(AttentionGateDecision {
            action: AttentionAction::ParkWaitingRoom,
            deferred_reason: Some(DeferredReason::AttentionCap),
            counts_toward_budget: false,
            schedule_after_quiet_boost: false,
            reason: "attention_cap_reached",
            effective_cap_milli,
        });
    }

    Ok(AttentionGateDecision {
        action: AttentionAction::Deliver,
        deferred_reason: None,
        counts_toward_budget: !input.is_brief,
        schedule_after_quiet_boost: true,
        reason: "headroom_open",
        effective_cap_milli,
    })
}

/// Candidate item inside the Waiting Room eligible for automatic offer when load < 75%.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingOfferCandidate {
    pub id: String,
    pub kind: MindItemKind,
    pub load_weight_milli: u32,
    pub priority: u8,
    pub created_at_ms: i64,
    /// Optional bounded NPU tie-break hint (`[-10, +10]`, `0` when hook OFF).
    pub npu_priority_hint: i8,
}

/// Select the single highest-priority (then oldest) Waiting Room candidate to offer once
/// when `active_load / effective_cap < 0.75` AND owner interruption budget has headroom.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn select_waiting_room_offer(
    candidates: &[WaitingOfferCandidate],
    active_load_milli: u32,
    effective_cap_milli: u32,
    open_promises: usize,
    max_promises: u8,
    local_minute_of_day: u16,
    now_ms: i64,
    used_in_last_24h: u32,
    last_proactive_at_ms: Option<i64>,
    is_night_pass: bool,
    cfg: AttentionBudgetConfig,
) -> Option<&WaitingOfferCandidate> {
    if is_night_pass || is_quiet_minute(local_minute_of_day, cfg.quiet_start_min, cfg.quiet_end_min)
    {
        return None;
    }
    if used_in_last_24h >= u32::from(cfg.max_proactive_per_day) {
        return None;
    }
    let min_gap_ms = cfg.min_proactive_gap_secs.max(0).saturating_mul(1_000);
    if let Some(last_at) = last_proactive_at_ms {
        if now_ms.saturating_sub(last_at) < min_gap_ms {
            return None;
        }
    }
    if !can_admit_from_waiting_room(active_load_milli, effective_cap_milli) {
        return None;
    }

    candidates
        .iter()
        .filter(|c| {
            let fits_load =
                active_load_milli.saturating_add(c.load_weight_milli) <= effective_cap_milli;
            let fits_promise =
                c.kind != MindItemKind::Promise || open_promises < usize::from(max_promises);
            fits_load && fits_promise
        })
        .max_by(|a, b| {
            let eff_a = i16::from(a.priority)
                .saturating_add(i16::from(
                    a.npu_priority_hint
                        .clamp(-NPU_PRIORITY_BOOST_MAX, NPU_PRIORITY_BOOST_MAX),
                ))
                .clamp(0, 255);
            let eff_b = i16::from(b.priority)
                .saturating_add(i16::from(
                    b.npu_priority_hint
                        .clamp(-NPU_PRIORITY_BOOST_MAX, NPU_PRIORITY_BOOST_MAX),
                ))
                .clamp(0, 255);
            eff_a
                .cmp(&eff_b)
                .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
                .then_with(|| b.id.cmp(&a.id))
        })
}

/// Pure deterministic 1-line Waiting Room summary for the 8:05 AM morning brief (`spec §3.2`).
///
/// Built strictly from bounded receipt/template values and verified against canonical Diary guard.
pub fn format_morning_brief_waiting_line(
    waiting_count: usize,
    oldest_title: Option<&str>,
    oldest_age_hours: u64,
) -> Result<Option<String>, AttentionError> {
    if waiting_count == 0 {
        return Ok(None);
    }
    let raw_title = oldest_title.unwrap_or("queued item");
    verify_text_non_diary(raw_title)?;
    let collapsed = raw_title.replace(['\n', '\r', '\t'], " ");
    let trimmed = collapsed.trim();
    let bounded = if trimmed.chars().count() > 60 {
        let prefix: String = trimmed.chars().take(57).collect();
        format!("{}...", prefix.trim_end())
    } else if trimmed.is_empty() {
        "queued item".to_owned()
    } else {
        trimmed.to_owned()
    };
    let line =
        format!("Waiting room: {waiting_count} queued (oldest: '{bounded}', {oldest_age_hours}h).");
    verify_text_non_diary(&line)?;
    Ok(Some(line))
}

/// Pure deterministic template for a promoted Waiting Room feed update (zero free model text).
pub fn render_waiting_room_promoted_feed_markdown(
    kind: MindItemKind,
    title: &str,
    summary: &str,
) -> Result<String, AttentionError> {
    verify_text_non_diary(title)?;
    verify_text_non_diary(summary)?;
    let safe_title = title.replace(['\n', '\r'], " ").trim().to_owned();
    let safe_summary = summary.replace(['\n', '\r'], " ").trim().to_owned();
    let kind_label = kind_wire(kind);
    let md = format!("Brought in from Waiting Room ({kind_label}): {safe_title}\n\n{safe_summary}");
    verify_text_non_diary(&md)?;
    Ok(md)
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

    #[derive(Deserialize)]
    struct ParityFixture {
        constants: BTreeMap<String, i64>,
        constants_digest: String,
        effective_load_vectors: Vec<LoadVec>,
        quiet_minute_vectors: Vec<QuietVec>,
        admit_ratio_vectors: Vec<AdmitVec>,
        fade_vectors: Vec<FadeVec>,
        npu_hint_vectors: Vec<NpuVec>,
        gate_vectors: Vec<GateVec>,
    }

    #[derive(Deserialize)]
    struct LoadVec {
        base_max_load_milli: u32,
        fatigue_milli: u32,
        expected_cap_milli: u32,
    }

    #[derive(Deserialize)]
    struct QuietVec {
        local_min: u16,
        start: u16,
        end: u16,
        expected_quiet: bool,
    }

    #[derive(Deserialize)]
    struct AdmitVec {
        active_load_milli: u32,
        cap_milli: u32,
        expected_admit: bool,
    }

    #[derive(Deserialize)]
    struct FadeVec {
        last_touched_ms: i64,
        now_ms: i64,
        fade_hours: u16,
        expected_fade: bool,
    }

    #[derive(Deserialize)]
    struct NpuVec {
        hook_enabled: bool,
        signals: Option<NpuAttentionSignals>,
        expected_hint: i8,
    }

    #[derive(Deserialize)]
    struct GateVec {
        name: String,
        req: serde_json::Value,
        expected_action: String,
        expected_deferred_reason: Option<String>,
        expected_counts_toward_budget: bool,
    }

    fn base_input() -> AttentionGateInput {
        AttentionGateInput {
            channel: "tasks".to_owned(),
            kind: MindItemKind::Want,
            title: "Synthetic maintenance check".to_owned(),
            summary: "Workspace health check summary.".to_owned(),
            family: "health_check".to_owned(),
            target_id: "synth-1".to_owned(),
            signature: "sig-1".to_owned(),
            is_owner_started: false,
            is_urgent_integrity: false,
            urgent_sig_recently_alerted: false,
            is_brief: false,
            is_night_pass: false,
            local_minute_of_day: 720, // 12:00 local
            now_ms: 1_766_500_000_000,
            used_in_last_24h: 0,
            last_proactive_at_ms: None,
            active_load_milli: 0,
            open_promises: 0,
            fatigue_milli: 0,
            item_weight_milli: None,
            config: AttentionBudgetConfig::default(),
        }
    }

    #[test]
    fn shared_parity_fixture_matches_rust_constants_and_vectors() {
        let fixture: ParityFixture =
            serde_json::from_str(PARITY_FIXTURE_JSON).expect("valid parity fixture");
        let rust_consts = compiled_constants_map();
        assert_eq!(fixture.constants.len(), rust_consts.len());
        for (k, v) in &rust_consts {
            assert_eq!(fixture.constants.get(*k), Some(v), "constant mismatch: {k}");
        }
        assert_eq!(compiled_constants_digest(), fixture.constants_digest);
        assert!(verify_compiled_constants().is_ok());

        for v in &fixture.effective_load_vectors {
            assert_eq!(
                effective_max_load_milli(v.base_max_load_milli, v.fatigue_milli),
                v.expected_cap_milli
            );
        }
        for v in &fixture.quiet_minute_vectors {
            assert_eq!(
                is_quiet_minute(v.local_min, v.start, v.end),
                v.expected_quiet
            );
        }
        for v in &fixture.admit_ratio_vectors {
            assert_eq!(
                can_admit_from_waiting_room(v.active_load_milli, v.cap_milli),
                v.expected_admit
            );
        }
        for v in &fixture.fade_vectors {
            assert_eq!(
                should_fade(v.last_touched_ms, v.now_ms, v.fade_hours),
                v.expected_fade
            );
        }
        for v in &fixture.npu_hint_vectors {
            assert_eq!(
                evaluate_npu_priority_hint(v.hook_enabled, v.signals.as_ref()),
                v.expected_hint
            );
        }
        for v in &fixture.gate_vectors {
            let mut inp = base_input();
            let r = &v.req;
            if let Some(b) = r
                .get("is_owner_started")
                .and_then(serde_json::Value::as_bool)
            {
                inp.is_owner_started = b;
            }
            if let Some(b) = r
                .get("is_urgent_integrity")
                .and_then(serde_json::Value::as_bool)
            {
                inp.is_urgent_integrity = b;
            }
            if let Some(b) = r.get("is_brief").and_then(serde_json::Value::as_bool) {
                inp.is_brief = b;
            }
            if let Some(b) = r.get("is_night_pass").and_then(serde_json::Value::as_bool) {
                inp.is_night_pass = b;
            }
            if let Some(u) = r
                .get("used_in_last_24h")
                .and_then(serde_json::Value::as_u64)
            {
                inp.used_in_last_24h = u32::try_from(u).unwrap_or(0);
            }
            if let Some(u) = r
                .get("max_proactive_per_day")
                .and_then(serde_json::Value::as_u64)
            {
                inp.config.max_proactive_per_day = u8::try_from(u).unwrap_or(3);
            }
            if let Some(u) = r
                .get("local_minute_of_day")
                .and_then(serde_json::Value::as_u64)
            {
                inp.local_minute_of_day = u16::try_from(u).unwrap_or(720);
            }
            if let Some(u) = r.get("quiet_start_min").and_then(serde_json::Value::as_u64) {
                inp.config.quiet_start_min = u16::try_from(u).unwrap_or(DEFAULT_QUIET_START_MIN);
            }
            if let Some(u) = r.get("quiet_end_min").and_then(serde_json::Value::as_u64) {
                inp.config.quiet_end_min = u16::try_from(u).unwrap_or(DEFAULT_QUIET_END_MIN);
            }
            if let Some(t) = r
                .get("last_proactive_at_ms")
                .and_then(serde_json::Value::as_i64)
            {
                inp.last_proactive_at_ms = Some(t);
            }
            if let Some(t) = r.get("now_ms").and_then(serde_json::Value::as_i64) {
                inp.now_ms = t;
            }
            if let Some(g) = r
                .get("min_proactive_gap_secs")
                .and_then(serde_json::Value::as_i64)
            {
                inp.config.min_proactive_gap_secs = g;
            }
            if let Some(k) = r.get("kind").and_then(serde_json::Value::as_str) {
                inp.kind = parse_kind_wire(k).unwrap_or(MindItemKind::Want);
            }
            if let Some(u) = r.get("open_promises").and_then(serde_json::Value::as_u64) {
                inp.open_promises = usize::try_from(u).unwrap_or(0);
            }
            if let Some(u) = r.get("max_promises").and_then(serde_json::Value::as_u64) {
                inp.config.max_promises = u8::try_from(u).unwrap_or(DEFAULT_MAX_PROMISES);
            }
            if let Some(u) = r
                .get("active_load_milli")
                .and_then(serde_json::Value::as_u64)
            {
                inp.active_load_milli = u32::try_from(u).unwrap_or(0);
            }
            if let Some(u) = r
                .get("item_weight_milli")
                .and_then(serde_json::Value::as_u64)
            {
                inp.item_weight_milli = Some(u32::try_from(u).unwrap_or(400));
            }
            let out = evaluate_attention_gate(SessionPrivacy::StandardLocal, &inp).unwrap();
            assert_eq!(
                out.action.as_str(),
                v.expected_action,
                "gate vector {}",
                v.name
            );
            assert_eq!(
                out.deferred_reason.map(DeferredReason::as_str),
                v.expected_deferred_reason.as_deref(),
                "gate vector {}",
                v.name
            );
            assert_eq!(
                out.counts_toward_budget, v.expected_counts_toward_budget,
                "gate vector {}",
                v.name
            );
        }
    }

    #[test]
    fn test_interruption_budget_enforces_daily_and_gap_caps() {
        // Spec §5.1 exact 6-candidate 10-hour trace: max_proactive_per_day = 3, min_gap = 7200s.
        let t0 = 1_766_500_000_000_i64;
        let offsets_min: [i64; 6] = [0, 30, 125, 250, 380, 510];
        let mut used_today = 0u32;
        let mut last_at: Option<i64> = None;
        let mut actions = Vec::new();
        let mut reasons = Vec::new();

        for (idx, off_min) in offsets_min.iter().enumerate() {
            let mut inp = base_input();
            inp.target_id = format!("cand-{}", idx + 1);
            inp.local_minute_of_day = 540 + u16::try_from(*off_min).unwrap_or(0); // 09:00..17:30
            inp.now_ms = t0 + off_min * 60_000;
            inp.used_in_last_24h = used_today;
            inp.last_proactive_at_ms = last_at;
            let dec = evaluate_attention_gate(SessionPrivacy::StandardLocal, &inp).unwrap();
            actions.push(dec.action);
            reasons.push(dec.deferred_reason);
            if dec.action == AttentionAction::Deliver && dec.counts_toward_budget {
                used_today += 1;
                last_at = Some(inp.now_ms);
            }
        }

        assert_eq!(
            actions,
            vec![
                AttentionAction::Deliver,         // T+0h
                AttentionAction::ParkWaitingRoom, // T+0h30m (gap)
                AttentionAction::Deliver,         // T+2h05m
                AttentionAction::Deliver,         // T+4h10m
                AttentionAction::ParkWaitingRoom, // T+6h20m (daily cap 3/3)
                AttentionAction::ParkWaitingRoom, // T+8h30m (daily cap 3/3)
            ]
        );
        assert_eq!(used_today, 3);
        assert_eq!(reasons[1], Some(DeferredReason::InterruptionBudget));
        assert_eq!(reasons[4], Some(DeferredReason::InterruptionBudget));
        assert_eq!(reasons[5], Some(DeferredReason::InterruptionBudget));
    }

    #[test]
    fn test_quiet_hours_parks_all_non_urgent_and_night_pass_always_silent() {
        // Spec §5.2: 22:31 (1351), 01:45 (105), 07:59 (479) all park as quiet_hours.
        for local_min in [1351_u16, 105_u16, 479_u16] {
            let mut inp = base_input();
            inp.local_minute_of_day = local_min;
            let dec = evaluate_attention_gate(SessionPrivacy::StandardLocal, &inp).unwrap();
            assert_eq!(dec.action, AttentionAction::ParkWaitingRoom);
            assert_eq!(dec.deferred_reason, Some(DeferredReason::QuietHours));
        }
        // Night pass remains silent even if quiet hours are manually shortened/disabled!
        let mut night = base_input();
        night.is_night_pass = true;
        night.local_minute_of_day = 105;
        night.config.quiet_start_min = 0;
        night.config.quiet_end_min = 0;
        let dec = evaluate_attention_gate(SessionPrivacy::StandardLocal, &night).unwrap();
        assert_eq!(dec.action, AttentionAction::ParkWaitingRoom);
        assert_eq!(dec.deferred_reason, Some(DeferredReason::QuietHours));
    }

    #[test]
    fn test_mind_caps_and_75pct_admit() {
        // Spec §5.4: fatigue 0.0 -> 1.0 shrinks 6.0 -> 3.9 monotonically.
        let c0 = effective_max_load_milli(6_000, 0);
        let c5 = effective_max_load_milli(6_000, 500);
        let c10 = effective_max_load_milli(6_000, 1_000);
        assert_eq!(c0, 6_000);
        assert!(c0 > c5 && c5 > c10);
        assert_eq!(c10, 3_900);

        // Promise cap blocks 5th promise at low load (< 50%), while Question still fits!
        let mut p_inp = base_input();
        p_inp.kind = MindItemKind::Promise;
        p_inp.open_promises = 4;
        p_inp.active_load_milli = 2_000;
        let p_dec = evaluate_attention_gate(SessionPrivacy::StandardLocal, &p_inp).unwrap();
        assert_eq!(p_dec.action, AttentionAction::ParkWaitingRoom);
        assert_eq!(p_dec.deferred_reason, Some(DeferredReason::PromiseCap));

        let mut q_inp = p_inp.clone();
        q_inp.kind = MindItemKind::Question;
        let q_dec = evaluate_attention_gate(SessionPrivacy::StandardLocal, &q_inp).unwrap();
        assert_eq!(q_dec.action, AttentionAction::Deliver);

        // 80% load does NOT admit; 75% does NOT admit; 74% admits highest-priority waiting item!
        let candidates = vec![
            WaitingOfferCandidate {
                id: "low".to_owned(),
                kind: MindItemKind::Want,
                load_weight_milli: 400,
                priority: 10,
                created_at_ms: 100,
                npu_priority_hint: 0,
            },
            WaitingOfferCandidate {
                id: "high".to_owned(),
                kind: MindItemKind::Question,
                load_weight_milli: 500,
                priority: 80,
                created_at_ms: 200,
                npu_priority_hint: 0,
            },
        ];
        let cfg = AttentionBudgetConfig::default();
        assert!(select_waiting_room_offer(
            &candidates,
            4_800,
            6_000,
            0,
            4,
            720,
            10_000,
            0,
            None,
            false,
            cfg
        )
        .is_none());
        assert!(select_waiting_room_offer(
            &candidates,
            4_500,
            6_000,
            0,
            4,
            720,
            10_000,
            0,
            None,
            false,
            cfg
        )
        .is_none());
        let picked = select_waiting_room_offer(
            &candidates,
            4_440,
            6_000,
            0,
            4,
            720,
            10_000,
            0,
            None,
            false,
            cfg,
        )
        .expect("74% load must admit highest-priority waiting item");
        assert_eq!(picked.id, "high");
    }

    #[test]
    fn test_waiting_room_fades_after_72h() {
        // Spec §5.5: 71h59m stays waiting; 72h01m fades.
        assert!(!should_fade(0, 71 * HOUR_MS + 59 * 60_000, 72));
        assert!(should_fade(0, 72 * HOUR_MS + 60_000, 72));
    }

    #[test]
    fn test_waiting_room_rejects_diary_items() {
        let inp = base_input();
        assert_eq!(
            evaluate_attention_gate(SessionPrivacy::DiaryPrivate, &inp),
            Err(AttentionError::DiaryForbidden)
        );
        assert_eq!(
            evaluate_attention_gate(SessionPrivacy::TemporaryNoRecord, &inp),
            Err(AttentionError::TemporaryNotPersisted)
        );
        let mut tainted = base_input();
        tainted.summary = "Check /var/lib/noevia-diary/today.md".to_owned();
        assert_eq!(
            evaluate_attention_gate(SessionPrivacy::StandardLocal, &tainted),
            Err(AttentionError::DiaryForbidden)
        );
        let mut ctrl = base_input();
        ctrl.title = "Bad\x07title".to_owned();
        assert_eq!(
            evaluate_attention_gate(SessionPrivacy::StandardLocal, &ctrl),
            Err(AttentionError::ControlCharsForbidden)
        );
        // LOW-1: channel must also pass canonical Diary + control-char guards!
        let mut diary_chan = base_input();
        diary_chan.channel = "/var/lib/noevia-diary".to_owned();
        assert_eq!(
            evaluate_attention_gate(SessionPrivacy::StandardLocal, &diary_chan),
            Err(AttentionError::DiaryForbidden)
        );
        let mut ctrl_chan = base_input();
        ctrl_chan.channel = "tasks\x07".to_owned();
        assert_eq!(
            evaluate_attention_gate(SessionPrivacy::StandardLocal, &ctrl_chan),
            Err(AttentionError::ControlCharsForbidden)
        );
    }

    #[test]
    fn test_npu_attention_hook_default_off_deadline_and_never_evict() {
        let valid = NpuAttentionSignals {
            resident: true,
            autoload: false,
            latency_ms: 16,
            stakes_index: 3,
            difficulty_index: 4,
            follow_up: 0.9,
        };
        // Default OFF -> always 0.
        assert_eq!(evaluate_npu_priority_hint(false, Some(&valid)), 0);
        // ON + valid resident NPU -> bounded positive hint.
        assert_eq!(evaluate_npu_priority_hint(true, Some(&valid)), 9);
        // Non-resident or autoload=true or >150ms deadline -> fail closed to 0!
        let mut bad = valid.clone();
        bad.resident = false;
        assert_eq!(evaluate_npu_priority_hint(true, Some(&bad)), 0);
        bad.resident = true;
        bad.autoload = true;
        assert_eq!(evaluate_npu_priority_hint(true, Some(&bad)), 0);
        bad.autoload = false;
        bad.latency_ms = 151;
        assert_eq!(evaluate_npu_priority_hint(true, Some(&bad)), 0);
        bad.latency_ms = 16;
        bad.follow_up = f32::NAN;
        assert_eq!(evaluate_npu_priority_hint(true, Some(&bad)), 0);
    }
}
