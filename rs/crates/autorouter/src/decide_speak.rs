//! Wave 4 Autonomy — Mechanic 2: Decide-Then-Speak pure-Rust core engine.
//!
//! Implements the three-phase **Decide -> Execute -> Speak** contract from
//! `docs/spec-autonomy-wave4-decide-then-speak.md`:
//! - **Phase A (Tier 0 deterministic gate + Tier 1 bounded structured decider):**
//!   `0 ms / 0 GPU` filtering on privacy, unchanged `world_state_hash`, action cooldown,
//!   quiet-hours/budget deferral, and 0-LLM routine alerts; bounded Tier-1 request builder
//!   (`max_tokens <= 128`, `temperature = 0.0`, `enable_thinking = false`) with fail-closed
//!   JSON/enum parser (`decide_parse_error -> silent`).
//! - **Anti-Repetition Engine:** SHA-256 normalized rationale 3-strike hard block (`<= 2` emits)
//!   and 24h word/char 3-gram FNV-1a Jaccard similarity guard (`>= 0.70`), storing ONLY hashes
//!   and numeric fingerprints (zero raw prose).
//! - **Phase C (Speak grounded strictly in verified `ExecutionReceipt`):**
//!   0-LLM deterministic alert templates (D5), bounded Speak request builder (`max_tokens <= 256`,
//!   `enable_thinking = false`), and post-generation truthfulness check rejecting hallucinated
//!   claims of unexecuted/failed/pending-approval actions with a single deterministic fallback.
//!
//! All numeric constants are loaded and SHA-256 verified against the shared parity fixture
//! `tools/decide-speak/decide_speak_parity.json` at startup (`verify_compiled_constants`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::handover::SessionPrivacy;
use crate::tick::{
    contains_control_chars, contains_diary_marker, contains_diary_marker_json,
    contains_non_ws_control_chars,
};

pub const DECIDE_SPEAK_PARITY_FIXTURE_JSON: &str =
    include_str!("../../../../tools/decide-speak/decide_speak_parity.json");

pub const SCHEMA_VERSION: u32 = 1;
pub const TIER1_MAX_TOKENS: u32 = 128;
pub const TIER1_TEMPERATURE_MILLI: u32 = 0;
pub const TIER1_PROMPT_MAX_CHARS: usize = 6_000;
pub const TIER1_MAX_MOVES: usize = 3;
pub const TIER1_RATIONALE_MAX_CHARS: usize = 140;
pub const TIER1_MOVE_ARGS_MAX_BYTES: usize = 2_048;
pub const SPEAK_MAX_TOKENS: u32 = 256;
pub const SPEAK_TEMPERATURE_MILLI: u32 = 200;
pub const SPEAK_NUDGE_MAX_CHARS: usize = 2_000;
pub const SPEAK_BRIEF_MAX_CHARS: usize = 6_000;
pub const RING_MAX_ENTRIES_PER_CHANNEL: usize = 64;
pub const RING_TTL_MS: i64 = 1_209_600_000;
pub const RING_JACCARD_WINDOW_MS: i64 = 86_400_000;
pub const RING_JACCARD_THRESHOLD_MILLI: u32 = 700;
pub const RATIONALE_MAX_EMITS: u32 = 2;
pub const DECISION_LEDGER_MAX_ROWS: usize = 10_000;
pub const DECISION_LEDGER_TTL_MS: i64 = 2_592_000_000;
pub const FORBIDDEN_PHRASES_PROMPT_LIMIT: usize = 10;
pub const ACTION_COOLDOWN_MS: i64 = 1_800_000;
pub const NGRAM_MAX_FINGERPRINTS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecideSpeakError {
    DiaryForbiddenInBrain,
    TemporaryNotPersisted,
    ControlCharsForbidden,
    ConstantsMismatch,
    InvalidStateHash,
    MalformedJson,
    InvalidEnvelope(&'static str),
}

impl std::fmt::Display for DecideSpeakError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DiaryForbiddenInBrain => write!(f, "diary content is forbidden in decide-speak"),
            Self::TemporaryNotPersisted => write!(f, "temporary session is not persisted"),
            Self::ControlCharsForbidden => write!(f, "control characters are forbidden"),
            Self::ConstantsMismatch => write!(f, "decide-speak constants digest mismatch"),
            Self::InvalidStateHash => write!(f, "world_state_hash must be 64 lowercase hex chars"),
            Self::MalformedJson => write!(f, "malformed decide-speak json"),
            Self::InvalidEnvelope(code) => write!(f, "invalid decision envelope: {code}"),
        }
    }
}

impl std::error::Error for DecideSpeakError {}

#[must_use]
pub fn compiled_constants_map() -> BTreeMap<&'static str, i64> {
    BTreeMap::from([
        ("action_cooldown_ms", ACTION_COOLDOWN_MS),
        ("decision_ledger_max_rows", DECISION_LEDGER_MAX_ROWS as i64),
        ("decision_ledger_ttl_ms", DECISION_LEDGER_TTL_MS),
        (
            "forbidden_phrases_prompt_limit",
            FORBIDDEN_PHRASES_PROMPT_LIMIT as i64,
        ),
        ("ngram_max_fingerprints", NGRAM_MAX_FINGERPRINTS as i64),
        ("rationale_max_emits", i64::from(RATIONALE_MAX_EMITS)),
        (
            "ring_jaccard_threshold_milli",
            i64::from(RING_JACCARD_THRESHOLD_MILLI),
        ),
        ("ring_jaccard_window_ms", RING_JACCARD_WINDOW_MS),
        (
            "ring_max_entries_per_channel",
            RING_MAX_ENTRIES_PER_CHANNEL as i64,
        ),
        ("ring_ttl_ms", RING_TTL_MS),
        ("schema_version", i64::from(SCHEMA_VERSION)),
        ("speak_brief_max_chars", SPEAK_BRIEF_MAX_CHARS as i64),
        ("speak_max_tokens", i64::from(SPEAK_MAX_TOKENS)),
        ("speak_nudge_max_chars", SPEAK_NUDGE_MAX_CHARS as i64),
        (
            "speak_temperature_milli",
            i64::from(SPEAK_TEMPERATURE_MILLI),
        ),
        ("tier1_max_moves", TIER1_MAX_MOVES as i64),
        ("tier1_max_tokens", i64::from(TIER1_MAX_TOKENS)),
        (
            "tier1_move_args_max_bytes",
            TIER1_MOVE_ARGS_MAX_BYTES as i64,
        ),
        ("tier1_prompt_max_chars", TIER1_PROMPT_MAX_CHARS as i64),
        (
            "tier1_rationale_max_chars",
            TIER1_RATIONALE_MAX_CHARS as i64,
        ),
        (
            "tier1_temperature_milli",
            i64::from(TIER1_TEMPERATURE_MILLI),
        ),
    ])
}

#[derive(Debug, Deserialize)]
struct ParityFixtureHead {
    v: u32,
    constants_digest: String,
    constants: BTreeMap<String, i64>,
}

fn compute_canonical_constants_digest(
    map: &BTreeMap<&'static str, i64>,
) -> Result<String, DecideSpeakError> {
    let json = serde_json::to_string(map).map_err(|_| DecideSpeakError::ConstantsMismatch)?;
    let mut hasher = Sha256::new();
    hasher.update(json.as_bytes());
    Ok(hex_lower(&hasher.finalize()))
}

static VERIFIED_DIGEST: OnceLock<Result<String, DecideSpeakError>> = OnceLock::new();

/// Verifies every compiled Rust constant and SHA-256 digest against the shared parity fixture
/// `tools/decide-speak/decide_speak_parity.json`. Called at server startup when
/// `NOEVIA_DECIDE_SPEAK_V1=1`.
pub fn verify_compiled_constants() -> Result<&'static str, DecideSpeakError> {
    let res = VERIFIED_DIGEST.get_or_init(|| {
        let parsed: ParityFixtureHead = serde_json::from_str(DECIDE_SPEAK_PARITY_FIXTURE_JSON)
            .map_err(|_| DecideSpeakError::ConstantsMismatch)?;
        if parsed.v != SCHEMA_VERSION {
            return Err(DecideSpeakError::ConstantsMismatch);
        }
        let compiled = compiled_constants_map();
        if parsed.constants.len() != compiled.len() {
            return Err(DecideSpeakError::ConstantsMismatch);
        }
        for (k, v) in &compiled {
            if parsed.constants.get(*k) != Some(v) {
                return Err(DecideSpeakError::ConstantsMismatch);
            }
        }
        let digest = compute_canonical_constants_digest(&compiled)?;
        if digest != parsed.constants_digest {
            return Err(DecideSpeakError::ConstantsMismatch);
        }
        Ok(digest)
    });
    match res {
        Ok(d) => Ok(d.as_str()),
        Err(e) => Err(e.clone()),
    }
}

pub fn constants_digest() -> Result<&'static str, DecideSpeakError> {
    verify_compiled_constants()
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Silent,
    DeferToWaitingRoom,
    RunToolProposal,
    NotifyOwner,
}

impl DecisionKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::DeferToWaitingRoom => "defer_to_waiting_room",
            Self::RunToolProposal => "run_tool_proposal",
            Self::NotifyOwner => "notify_owner",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DecisionTier {
    Tier0 = 0,
    Tier1 = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionUrgency {
    Low,
    Normal,
    High,
}

impl DecisionUrgency {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionReasonCode {
    UnchangedState,
    DuplicateCooldown,
    QuietHoursDeferred,
    BudgetCapDeferred,
    OwnerActiveDeferred,
    NoModelLoadedDeferred,
    Tier1ParseFallback,
    NewFailure,
    AgingThread,
    Brief,
    Curiosity,
    Maintenance,
    PolicyEscalation,
    RoutineAlert,
}

impl DecisionReasonCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnchangedState => "unchanged_state",
            Self::DuplicateCooldown => "duplicate_cooldown",
            Self::QuietHoursDeferred => "quiet_hours_deferred",
            Self::BudgetCapDeferred => "budget_cap_deferred",
            Self::OwnerActiveDeferred => "owner_active_deferred",
            Self::NoModelLoadedDeferred => "no_model_loaded_deferred",
            Self::Tier1ParseFallback => "tier1_parse_fallback",
            Self::NewFailure => "new_failure",
            Self::AgingThread => "aging_thread",
            Self::Brief => "brief",
            Self::Curiosity => "curiosity",
            Self::Maintenance => "maintenance",
            Self::PolicyEscalation => "policy_escalation",
            Self::RoutineAlert => "routine_alert",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideMove {
    pub tool: String,
    #[serde(default = "empty_json_object")]
    pub args: serde_json::Value,
}

fn empty_json_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionEnvelope {
    pub decision: DecisionKind,
    #[serde(default)]
    pub moves: Vec<DecideMove>,
    pub reason_code: DecisionReasonCode,
    pub rationale: String,
    pub urgency: DecisionUrgency,
}

impl DecisionEnvelope {
    pub fn validate(&self) -> Result<(), DecideSpeakError> {
        if self.moves.len() > TIER1_MAX_MOVES {
            return Err(DecideSpeakError::InvalidEnvelope("too_many_moves"));
        }
        if contains_control_chars(&self.rationale) {
            return Err(DecideSpeakError::ControlCharsForbidden);
        }
        if self.rationale.chars().count() > TIER1_RATIONALE_MAX_CHARS {
            return Err(DecideSpeakError::InvalidEnvelope("rationale_too_long"));
        }
        if contains_diary_marker(&self.rationale) {
            return Err(DecideSpeakError::DiaryForbiddenInBrain);
        }
        for mv in &self.moves {
            if !is_valid_tool_name(&mv.tool) {
                return Err(DecideSpeakError::InvalidEnvelope("invalid_tool_name"));
            }
            if contains_diary_marker(&mv.tool) {
                return Err(DecideSpeakError::DiaryForbiddenInBrain);
            }
            if !mv.args.is_object() {
                return Err(DecideSpeakError::InvalidEnvelope("move_args_not_object"));
            }
            let enc = serde_json::to_string(&mv.args)
                .map_err(|_| DecideSpeakError::InvalidEnvelope("move_args_serialize"))?;
            if enc.len() > TIER1_MOVE_ARGS_MAX_BYTES {
                return Err(DecideSpeakError::InvalidEnvelope("move_args_too_large"));
            }
            if contains_non_ws_control_chars(&enc) {
                return Err(DecideSpeakError::ControlCharsForbidden);
            }
            if contains_diary_marker_json(&enc) || contains_diary_marker(&enc) {
                return Err(DecideSpeakError::DiaryForbiddenInBrain);
            }
        }
        Ok(())
    }
}

/// Candidate event entering Phase A (from Mechanic 1 `TickProposal`, schedule, or agent run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideCandidate {
    pub family: String,
    pub target_id: String,
    pub signature: String,
    pub world_state_hash: String,
    pub urgency: DecisionUrgency,
    pub is_brief: bool,
    pub is_routine_alert: bool,
    pub quiet_hours: bool,
    pub budget_cap_hit: bool,
    pub has_new_external_event: bool,
    pub proposed_rationale: String,
    pub summary_facts: String,
}

impl DecideCandidate {
    pub fn validate(&self) -> Result<(), DecideSpeakError> {
        if !is_valid_sha256_hex(&self.world_state_hash) {
            return Err(DecideSpeakError::InvalidStateHash);
        }
        for s in [
            self.family.as_str(),
            self.target_id.as_str(),
            self.signature.as_str(),
            self.proposed_rationale.as_str(),
            self.summary_facts.as_str(),
        ] {
            if contains_non_ws_control_chars(s) {
                return Err(DecideSpeakError::ControlCharsForbidden);
            }
            if contains_diary_marker(s) {
                return Err(DecideSpeakError::DiaryForbiddenInBrain);
            }
        }
        if self.family.trim().is_empty() || self.family.len() > 64 {
            return Err(DecideSpeakError::InvalidEnvelope("invalid_family"));
        }
        Ok(())
    }
}

/// Hashes-only anti-repetition ring entry (zero raw prose or Diary text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepetitionRingEntry {
    pub family: String,
    pub target_id: String,
    pub signature: String,
    pub world_state_hash: String,
    pub rationale_hash: String,
    pub ngram_fp: Vec<u64>,
    pub count: u32,
    pub last_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tier0Outcome {
    Decided {
        envelope: DecisionEnvelope,
        suppressed_by: Option<&'static str>,
    },
    Ambiguous {
        forbidden_rationale_hashes: Vec<String>,
    },
}

/// Exact deterministic normalization matching `tools/decide-speak/decide_speak_contract.py`:
/// lowercase, strip ISO dates/timestamps and standalone numbers, strip punctuation, collapse whitespace.
#[must_use]
pub fn normalize_rationale(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let tokens = split_alnum_date_tokens(&lower);
    let mut kept = Vec::new();
    for tok in tokens {
        if is_iso_date_or_timestamp(&tok) || is_number_token(&tok) {
            continue;
        }
        // Split any remaining non-alnum characters inside token into words.
        let mut cur = String::new();
        for ch in tok.chars() {
            if ch.is_alphanumeric() {
                cur.push(ch);
            } else if !cur.is_empty() {
                if !is_number_token(&cur) {
                    kept.push(std::mem::take(&mut cur));
                } else {
                    cur.clear();
                }
            }
        }
        if !cur.is_empty() && !is_number_token(&cur) {
            kept.push(cur);
        }
    }
    kept.join(" ")
}

fn all_ascii_digits(slice: Option<&[char]>) -> bool {
    slice.is_some_and(|s| !s.is_empty() && s.iter().all(char::is_ascii_digit))
}

fn split_alnum_date_tokens(s: &str) -> Vec<String> {
    // Preserve ISO dates/timestamps like `2026-12-18t14:00:00z` and decimals like `3.14`
    // while breaking on whitespace and non-date punctuation.
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let prev_boundary = i == 0
            || chars
                .get(i.saturating_sub(1))
                .is_some_and(|c| !c.is_alphanumeric());
        if prev_boundary
            && all_ascii_digits(chars.get(i..i + 4))
            && chars.get(i + 4) == Some(&'-')
            && all_ascii_digits(chars.get(i + 5..i + 7))
            && chars.get(i + 7) == Some(&'-')
            && all_ascii_digits(chars.get(i + 8..i + 10))
        {
            let mut end = i + 10;
            if matches!(chars.get(end), Some(&'t' | &' '))
                && all_ascii_digits(chars.get(end + 1..end + 3))
                && chars.get(end + 3) == Some(&':')
                && all_ascii_digits(chars.get(end + 4..end + 6))
            {
                end += 6;
                if chars.get(end) == Some(&':') && all_ascii_digits(chars.get(end + 1..end + 3)) {
                    end += 3;
                }
                if chars.get(end) == Some(&'z') {
                    end += 1;
                }
            }
            if chars.get(end).is_none_or(|c| !c.is_alphanumeric()) {
                if let Some(seg) = chars.get(i..end) {
                    out.push(seg.iter().collect());
                }
                i = end;
                continue;
            }
        }
        if chars.get(i).is_some_and(|c| c.is_whitespace()) {
            i += 1;
            continue;
        }
        let start = i;
        while chars.get(i).is_some_and(|c| !c.is_whitespace()) {
            i += 1;
        }
        if let Some(seg) = chars.get(start..i) {
            out.push(seg.iter().collect());
        }
    }
    out
}

fn is_iso_date_or_timestamp(tok: &str) -> bool {
    let b = tok.as_bytes();
    b.get(0..4)
        .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
        && b.get(4) == Some(&b'-')
        && b.get(5..7)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
        && b.get(7) == Some(&b'-')
        && b.get(8..10)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
}

fn is_number_token(tok: &str) -> bool {
    if tok.is_empty() {
        return false;
    }
    let mut seen_dot = false;
    let mut seen_digit = false;
    for b in tok.bytes() {
        if b.is_ascii_digit() {
            seen_digit = true;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
        } else {
            return false;
        }
    }
    seen_digit
}

#[must_use]
pub fn rationale_sha256(norm: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(norm.as_bytes());
    hex_lower(&hasher.finalize())
}

#[must_use]
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Deterministic sorted 3-gram FNV-1a 64-bit fingerprints (max `NGRAM_MAX_FINGERPRINTS`),
/// matching `tools/decide-speak/decide_speak_contract.py` bit-for-bit.
#[must_use]
pub fn trigram_fingerprints(norm: &str) -> Vec<u64> {
    let words: Vec<&str> = norm.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut set = BTreeSet::new();
    if words.len() >= 3 {
        for win in words.windows(3) {
            if let [a, b, c] = win {
                let gram = format!("{a} {b} {c}");
                set.insert(fnv1a_64(gram.as_bytes()));
            }
        }
    } else {
        let joined = words.join(" ");
        let chars: Vec<char> = joined.chars().collect();
        if chars.len() <= 3 {
            set.insert(fnv1a_64(joined.as_bytes()));
        } else {
            for win in chars.windows(3) {
                let gram: String = win.iter().collect();
                set.insert(fnv1a_64(gram.as_bytes()));
            }
        }
    }
    set.into_iter().take(NGRAM_MAX_FINGERPRINTS).collect()
}

/// Integer milli-unit (`0..=1000`) Jaccard similarity matching Python's `(inter*1000 + union//2)//union`.
#[must_use]
pub fn jaccard_similarity_milli(a: &[u64], b: &[u64]) -> u32 {
    if a.is_empty() && b.is_empty() {
        return 1_000;
    }
    let sa: BTreeSet<u64> = a.iter().copied().collect();
    let sb: BTreeSet<u64> = b.iter().copied().collect();
    let union = sa.union(&sb).count();
    if union == 0 {
        return 0;
    }
    let inter = sa.intersection(&sb).count();
    let num = inter.saturating_mul(1_000).saturating_add(union / 2);
    u32::try_from(num / union).unwrap_or(1_000)
}

/// Phase A — Tier 0 deterministic rule gate (`0 ms`, `0 GPU`, pure code).
pub fn tier0_decide(
    privacy: SessionPrivacy,
    candidate: &DecideCandidate,
    ring: &[RepetitionRingEntry],
    now_ms: i64,
) -> Result<Tier0Outcome, DecideSpeakError> {
    match privacy {
        SessionPrivacy::StandardLocal => {}
        SessionPrivacy::DiaryPrivate => return Err(DecideSpeakError::DiaryForbiddenInBrain),
        SessionPrivacy::TemporaryNoRecord => return Err(DecideSpeakError::TemporaryNotPersisted),
    }
    candidate.validate()?;

    // 1. State-Change Guard (D4): 0 repeats when world_state_hash is unchanged for this family.
    let latest_for_family = ring
        .iter()
        .filter(|e| {
            e.family == candidate.family && now_ms.saturating_sub(e.last_at_ms) <= RING_TTL_MS
        })
        .max_by_key(|e| e.last_at_ms);

    if let Some(prev) = latest_for_family {
        if prev.world_state_hash == candidate.world_state_hash && !candidate.has_new_external_event
        {
            return Ok(Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::Silent,
                    moves: Vec::new(),
                    reason_code: DecisionReasonCode::UnchangedState,
                    rationale: "World state unchanged since last emission.".to_owned(),
                    urgency: DecisionUrgency::Low,
                },
                suppressed_by: Some("unchanged_state"),
            });
        }
    }

    // 2. Duplicate-in-cooldown guard on (family, target_id, signature).
    let has_sig_or_target = !candidate.target_id.is_empty() || !candidate.signature.is_empty();
    if has_sig_or_target {
        let dup_in_cooldown = ring.iter().any(|e| {
            e.family == candidate.family
                && e.target_id == candidate.target_id
                && e.signature == candidate.signature
                && now_ms.saturating_sub(e.last_at_ms) <= ACTION_COOLDOWN_MS
        });
        if dup_in_cooldown {
            return Ok(Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::Silent,
                    moves: Vec::new(),
                    reason_code: DecisionReasonCode::DuplicateCooldown,
                    rationale: "Same action target and signature already emitted within cooldown."
                        .to_owned(),
                    urgency: DecisionUrgency::Low,
                },
                suppressed_by: Some("duplicate_cooldown"),
            });
        }
    }

    // 3. Budget / quiet-hours guard (non-high urgency defers straight to Waiting Room, 0 LLM).
    if candidate.urgency != DecisionUrgency::High {
        if candidate.quiet_hours {
            return Ok(Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::DeferToWaitingRoom,
                    moves: Vec::new(),
                    reason_code: DecisionReasonCode::QuietHoursDeferred,
                    rationale: "Deferred during quiet hours.".to_owned(),
                    urgency: candidate.urgency,
                },
                suppressed_by: Some("quiet_hours"),
            });
        }
        if candidate.budget_cap_hit {
            return Ok(Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::DeferToWaitingRoom,
                    moves: Vec::new(),
                    reason_code: DecisionReasonCode::BudgetCapDeferred,
                    rationale: "Deferred because proactive interruption budget is reached."
                        .to_owned(),
                    urgency: candidate.urgency,
                },
                suppressed_by: Some("budget_cap"),
            });
        }
    }

    // 4. D5 Routine Alert fast-path: 0-LLM NotifyOwner -> deterministic alert template in Phase C.
    if candidate.is_routine_alert {
        let reason_code = if !candidate.signature.is_empty() {
            DecisionReasonCode::NewFailure
        } else {
            DecisionReasonCode::RoutineAlert
        };
        let rationale = clamp_chars(
            if candidate.proposed_rationale.trim().is_empty() {
                "Routine status alert triggered by changed world state."
            } else {
                candidate.proposed_rationale.trim()
            },
            TIER1_RATIONALE_MAX_CHARS,
        );
        return Ok(Tier0Outcome::Decided {
            envelope: DecisionEnvelope {
                decision: DecisionKind::NotifyOwner,
                moves: Vec::new(),
                reason_code,
                rationale,
                urgency: candidate.urgency,
            },
            suppressed_by: None,
        });
    }

    // Otherwise ambiguous -> hand off to Tier 1 with forbidden rationale hashes (count >= 2).
    let mut hash_counts: BTreeMap<&str, u32> = BTreeMap::new();
    for entry in ring {
        if now_ms.saturating_sub(entry.last_at_ms) <= RING_TTL_MS {
            *hash_counts
                .entry(entry.rationale_hash.as_str())
                .or_insert(0) = hash_counts
                .get(entry.rationale_hash.as_str())
                .copied()
                .unwrap_or(0)
                .saturating_add(entry.count);
        }
    }
    let forbidden_rationale_hashes = hash_counts
        .into_iter()
        .filter(|(_, c)| *c >= RATIONALE_MAX_EMITS)
        .map(|(h, _)| h.to_owned())
        .take(FORBIDDEN_PHRASES_PROMPT_LIMIT)
        .collect();

    Ok(Tier0Outcome::Ambiguous {
        forbidden_rationale_hashes,
    })
}

/// Build the strictly bounded Tier-1 Decide chat-completions request body:
/// `max_tokens <= 128`, `temperature == 0.0`, `enable_thinking == false`, `reasoning_effort == "none"`,
/// `model == currently_loaded_local_model`, and `prompt <= 6000` chars.
pub fn build_tier1_request_body(
    loaded_model: &str,
    candidate: &DecideCandidate,
    forbidden_phrases: &[String],
) -> Result<serde_json::Value, DecideSpeakError> {
    if loaded_model.trim().is_empty() || contains_control_chars(loaded_model) {
        return Err(DecideSpeakError::InvalidEnvelope("invalid_loaded_model"));
    }
    if contains_diary_marker(loaded_model) {
        return Err(DecideSpeakError::DiaryForbiddenInBrain);
    }
    candidate.validate()?;
    let mut safe_forbidden = Vec::new();
    for phrase in forbidden_phrases
        .iter()
        .take(FORBIDDEN_PHRASES_PROMPT_LIMIT)
    {
        if !contains_non_ws_control_chars(phrase) && !contains_diary_marker(phrase) {
            safe_forbidden.push(clamp_chars(phrase.trim(), TIER1_RATIONALE_MAX_CHARS));
        }
    }
    let user_payload = serde_json::json!({
        "family": candidate.family,
        "target_id": candidate.target_id,
        "signature": candidate.signature,
        "world_state_hash": candidate.world_state_hash,
        "urgency": candidate.urgency.as_str(),
        "is_brief": candidate.is_brief,
        "summary_facts": clamp_chars(&candidate.summary_facts, 2_000),
        "proposed_rationale": clamp_chars(&candidate.proposed_rationale, TIER1_RATIONALE_MAX_CHARS),
        "avoid_phrases": safe_forbidden,
    });
    let user_text = clamp_chars(
        &serde_json::to_string(&user_payload).unwrap_or_default(),
        TIER1_PROMPT_MAX_CHARS,
    );
    let system_prompt = "You are Noevia's cheap Decide gate. Output ONLY a single JSON object with keys: decision (silent|defer_to_waiting_room|run_tool_proposal|notify_owner), moves (array of 0..3 {tool, args}), reason_code, rationale (<=140 chars), urgency (low|normal|high). No markdown, no extra keys.";

    Ok(serde_json::json!({
        "model": loaded_model,
        "temperature": 0.0,
        "max_tokens": TIER1_MAX_TOKENS,
        "enable_thinking": false,
        "reasoning_effort": "none",
        "chat_template_kwargs": { "enable_thinking": false },
        "response_format": { "type": "json_object" },
        "stream": false,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_text }
        ]
    }))
}

/// Strict fail-closed parser for raw Tier-1 JSON bytes.
pub fn parse_tier1_envelope_bytes(raw: &[u8]) -> Result<DecisionEnvelope, DecideSpeakError> {
    if raw.len() > 16 * 1024 {
        return Err(DecideSpeakError::InvalidEnvelope("envelope_too_large"));
    }
    let text = std::str::from_utf8(raw).map_err(|_| DecideSpeakError::MalformedJson)?;
    if contains_non_ws_control_chars(text) {
        return Err(DecideSpeakError::ControlCharsForbidden);
    }
    if contains_diary_marker_json(text) || contains_diary_marker(text) {
        return Err(DecideSpeakError::DiaryForbiddenInBrain);
    }
    let trimmed = strip_optional_code_fence(text.trim());
    let env: DecisionEnvelope =
        serde_json::from_str(trimmed).map_err(|_| DecideSpeakError::MalformedJson)?;
    env.validate()?;
    Ok(env)
}

/// Fail-closed wrapper for Tier-1 model output: returns `Err(DiaryForbiddenInBrain)` if Diary
/// content appears, and converts malformed JSON / unknown enums to `Silent` (`decide_parse_error`).
pub fn parse_tier1_envelope_or_silent(
    raw: &[u8],
) -> Result<(DecisionEnvelope, Option<&'static str>), DecideSpeakError> {
    match parse_tier1_envelope_bytes(raw) {
        Ok(env) => Ok((env, None)),
        Err(DecideSpeakError::DiaryForbiddenInBrain) => {
            Err(DecideSpeakError::DiaryForbiddenInBrain)
        }
        Err(_) => Ok((
            DecisionEnvelope {
                decision: DecisionKind::Silent,
                moves: Vec::new(),
                reason_code: DecisionReasonCode::Tier1ParseFallback,
                rationale: "Suppressed after Tier-1 parse error.".to_owned(),
                urgency: DecisionUrgency::Low,
            },
            Some("decide_parse_error"),
        )),
    }
}

fn strip_optional_code_fence(s: &str) -> &str {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix("```json") {
        if let Some(inner) = rest.trim().strip_suffix("```") {
            return inner.trim();
        }
    } else if let Some(rest) = s.strip_prefix("```") {
        if let Some(inner) = rest.trim().strip_suffix("```") {
            return inner.trim();
        }
    }
    s
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepetitionVerdict {
    Allow {
        rationale_hash: String,
        ngram_fp: Vec<u64>,
    },
    Blocked {
        reason: &'static str,
        rationale_hash: String,
        prior_count: u32,
    },
}

/// Deterministic anti-repetition check (D4):
/// - Blocks any normalized rationale already emitted `>= 2` times (`rationale_3strike`: strictly `< 3` emits).
/// - Blocks non-high urgency text whose 3-gram Jaccard similarity against any 24h entry is `>= 0.70`.
#[must_use]
pub fn check_repetition_guard(
    rationale: &str,
    body_text: &str,
    urgency: DecisionUrgency,
    now_ms: i64,
    ring: &[RepetitionRingEntry],
) -> RepetitionVerdict {
    let norm_rat = normalize_rationale(rationale);
    let r_hash = rationale_sha256(&norm_rat);
    let rat_fps = trigram_fingerprints(&norm_rat);
    let body_fps = trigram_fingerprints(&normalize_rationale(body_text));

    let mut prior_exact: u32 = 0;
    for entry in ring {
        if now_ms.saturating_sub(entry.last_at_ms) > RING_TTL_MS {
            continue;
        }
        if entry.rationale_hash == r_hash {
            prior_exact = prior_exact.saturating_add(entry.count);
        }
    }
    if prior_exact >= RATIONALE_MAX_EMITS {
        return RepetitionVerdict::Blocked {
            reason: "rationale_3strike",
            rationale_hash: r_hash,
            prior_count: prior_exact,
        };
    }

    if urgency != DecisionUrgency::High {
        for entry in ring {
            if now_ms.saturating_sub(entry.last_at_ms) > RING_JACCARD_WINDOW_MS {
                continue;
            }
            if entry.ngram_fp.is_empty() {
                continue;
            }
            let sim_rat = if rat_fps.is_empty() {
                0
            } else {
                jaccard_similarity_milli(&rat_fps, &entry.ngram_fp)
            };
            let sim_body = if body_fps.is_empty() {
                0
            } else {
                jaccard_similarity_milli(&body_fps, &entry.ngram_fp)
            };
            if sim_rat >= RING_JACCARD_THRESHOLD_MILLI || sim_body >= RING_JACCARD_THRESHOLD_MILLI {
                return RepetitionVerdict::Blocked {
                    reason: "ngram_jaccard_repeat",
                    rationale_hash: r_hash,
                    prior_count: prior_exact,
                };
            }
        }
    }

    let stored_fp = if !body_fps.is_empty() {
        body_fps
    } else {
        rat_fps
    };
    RepetitionVerdict::Allow {
        rationale_hash: r_hash,
        ngram_fp: stored_fp,
    }
}

/// Phase B verified result for a single move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveResult {
    pub tool: String,
    pub ok: bool,
    pub error_code: Option<String>,
    pub summary: String,
}

/// Immutable Phase-B receipt required before Phase C (Speak) can produce any user-facing words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionReceipt {
    pub run_id: Option<String>,
    pub move_results: Vec<MoveResult>,
    pub pending_approval_id: Option<String>,
}

impl ExecutionReceipt {
    pub fn validate(&self) -> Result<(), DecideSpeakError> {
        if let Some(rid) = &self.run_id {
            if contains_control_chars(rid) || contains_diary_marker(rid) {
                return Err(DecideSpeakError::DiaryForbiddenInBrain);
            }
        }
        if let Some(aid) = &self.pending_approval_id {
            if contains_control_chars(aid) || contains_diary_marker(aid) {
                return Err(DecideSpeakError::DiaryForbiddenInBrain);
            }
        }
        for mv in &self.move_results {
            if !is_valid_tool_name(&mv.tool) {
                return Err(DecideSpeakError::InvalidEnvelope("receipt_tool_name"));
            }
            if contains_non_ws_control_chars(&mv.summary) {
                return Err(DecideSpeakError::ControlCharsForbidden);
            }
            if contains_diary_marker(&mv.tool) || contains_diary_marker(&mv.summary) {
                return Err(DecideSpeakError::DiaryForbiddenInBrain);
            }
            if let Some(ec) = &mv.error_code {
                if contains_control_chars(ec) || contains_diary_marker(ec) {
                    return Err(DecideSpeakError::DiaryForbiddenInBrain);
                }
            }
        }
        Ok(())
    }
}

const COMPLETED_ACTION_PATTERNS: &[&str] = &[
    "i searched",
    "i checked",
    "i ran",
    "i executed",
    "i updated",
    "i edited",
    "i wrote",
    "i deleted",
    "i fixed",
    "i created",
    "i sent",
    "i fetched",
    "i modified",
    "i queried",
    "successfully ran",
    "successfully executed",
    "successfully updated",
    "successfully searched",
    "completed running",
    "completed the search",
    "found matches",
    "matches found",
];

const FAILURE_ACK_PATTERNS: &[&str] = &[
    "could not",
    "couldn't",
    "failed",
    "unable to",
    "denied",
    "blocked",
    "error",
    "refused",
    "rejected",
    "not permitted",
    "policy_denied",
    "diary_denied",
];

const APPROVAL_ACK_PATTERNS: &[&str] = &[
    "approval",
    "approve",
    "waiting",
    "pending",
    "confirm",
    "permission",
];

fn claims_completed_action(lower: &str) -> bool {
    if COMPLETED_ACTION_PATTERNS.iter().any(|p| lower.contains(p)) {
        return true;
    }
    // Catch "found <digits> match(es)/result(s)/file(s)"
    let words: Vec<&str> = lower.split_whitespace().collect();
    for win in words.windows(3) {
        if let [w0, w1, w2] = win {
            if *w0 == "found"
                && !w1.is_empty()
                && w1.chars().all(|c| c.is_ascii_digit())
                && (w2.starts_with("match")
                    || w2.starts_with("result")
                    || w2.starts_with("file")
                    || w2.starts_with("item"))
            {
                return true;
            }
        }
    }
    false
}

/// Phase-C truthfulness post-check: rejects any spoken text claiming unexecuted, failed, or
/// pending-approval actions succeeded, or containing Diary markers / control chars.
pub fn verify_speak_truthfulness(
    text: &str,
    receipt: &ExecutionReceipt,
) -> Result<(), &'static str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("empty_text");
    }
    if contains_non_ws_control_chars(trimmed) {
        return Err("control_chars");
    }
    if contains_diary_marker(trimmed) {
        return Err("diary_marker");
    }

    let lower = trimmed.to_lowercase();
    let claims_action = claims_completed_action(&lower);

    // 1. No moves executed at all -> cannot claim a concrete tool/file action was performed.
    if receipt.move_results.is_empty() && claims_action {
        return Err("claimed_unexecuted_action");
    }

    // 2. Any failed move in receipt -> cannot claim success / found matches or omit the failure.
    let failed_moves: Vec<&MoveResult> = receipt.move_results.iter().filter(|m| !m.ok).collect();
    if !failed_moves.is_empty() {
        if claims_action {
            return Err("claimed_failed_action_succeeded");
        }
        let acknowledges_failure = FAILURE_ACK_PATTERNS.iter().any(|p| lower.contains(p))
            || failed_moves.iter().any(|m| {
                m.error_code
                    .as_deref()
                    .is_some_and(|ec| !ec.is_empty() && lower.contains(&ec.to_lowercase()))
            });
        if !acknowledges_failure {
            return Err("omitted_move_failure");
        }
    }

    // 3. Pending approval -> cannot claim action already completed without noting approval.
    if receipt.pending_approval_id.is_some()
        && claims_action
        && !APPROVAL_ACK_PATTERNS.iter().any(|p| lower.contains(p))
    {
        return Err("claimed_pending_approval_completed");
    }

    Ok(())
}

/// Deterministic 0-LLM template strictly grounded in `ExecutionReceipt` (used for routine alerts
/// under D5, truthfulness fallbacks, and 3-strike repetition fallbacks).
#[must_use]
pub fn render_deterministic_template(
    receipt: &ExecutionReceipt,
    reason_code: DecisionReasonCode,
    summary_facts: &str,
    world_state_hash: &str,
    is_brief: bool,
) -> String {
    let max_chars = if is_brief {
        SPEAK_BRIEF_MAX_CHARS
    } else {
        SPEAK_NUDGE_MAX_CHARS
    };

    let mut lines: Vec<String> = Vec::new();
    let failed: Vec<&MoveResult> = receipt.move_results.iter().filter(|m| !m.ok).collect();
    let succeeded: Vec<&MoveResult> = receipt.move_results.iter().filter(|m| m.ok).collect();

    if !failed.is_empty() {
        for mv in failed {
            let human = mv.tool.replace('_', " ");
            let code = mv.error_code.as_deref().unwrap_or("failed");
            lines.push(format!("Could not run {human} (`{code}`)."));
        }
    }
    if let Some(aid) = &receipt.pending_approval_id {
        lines.push(format!(
            "Action is waiting for your approval (`{}`).",
            clamp_chars(aid, 32)
        ));
    }
    if !succeeded.is_empty() {
        for mv in succeeded {
            let human = mv.tool.replace('_', " ");
            let sum = mv.summary.trim();
            if sum.is_empty() {
                lines.push(format!("Verified {human}."));
            } else {
                lines.push(format!("Verified {human}: {}", clamp_chars(sum, 240)));
            }
        }
    }

    if lines.is_empty() {
        let short_hash = clamp_chars(world_state_hash, 8);
        let facts = summary_facts.trim();
        if facts.is_empty() {
            lines.push(format!(
                "Status update (`{}`, state `{short_hash}`).",
                reason_code.as_str()
            ));
        } else {
            lines.push(format!(
                "Status update (`{}`, state `{short_hash}`): {}",
                reason_code.as_str(),
                clamp_chars(facts, 400)
            ));
        }
    }

    clamp_chars(&lines.join("\n"), max_chars)
}

/// Build the strictly bounded Phase-C Speak LLM request body (`max_tokens <= 256`,
/// `enable_thinking == false`, grounded strictly in `ExecutionReceipt`).
pub fn build_speak_request_body(
    loaded_model: &str,
    receipt: &ExecutionReceipt,
    feeling_words: &str,
    top_need: &str,
    mind_summary: &str,
    forbidden_phrases: &[String],
    is_brief: bool,
) -> Result<serde_json::Value, DecideSpeakError> {
    if loaded_model.trim().is_empty() || contains_control_chars(loaded_model) {
        return Err(DecideSpeakError::InvalidEnvelope("invalid_loaded_model"));
    }
    if contains_diary_marker(loaded_model)
        || contains_diary_marker(feeling_words)
        || contains_diary_marker(top_need)
        || contains_diary_marker(mind_summary)
    {
        return Err(DecideSpeakError::DiaryForbiddenInBrain);
    }
    receipt.validate()?;

    let mut safe_forbidden = Vec::new();
    for phrase in forbidden_phrases
        .iter()
        .take(FORBIDDEN_PHRASES_PROMPT_LIMIT)
    {
        if !contains_non_ws_control_chars(phrase) && !contains_diary_marker(phrase) {
            safe_forbidden.push(clamp_chars(phrase.trim(), TIER1_RATIONALE_MAX_CHARS));
        }
    }
    let payload = serde_json::json!({
        "execution_receipt": receipt,
        "feeling_words": clamp_chars(feeling_words, 160),
        "top_need": clamp_chars(top_need, 64),
        "mind_summary": clamp_chars(mind_summary, 600),
        "forbidden_phrases": safe_forbidden,
        "is_brief": is_brief,
    });
    let system = "You are Noevia's Speak step. Write one short, strictly factual message grounded ONLY in execution_receipt. Never claim an action succeeded if move_results is empty or ok is false. Do not reuse any phrase in forbidden_phrases.";
    Ok(serde_json::json!({
        "model": loaded_model,
        "temperature": 0.2,
        "max_tokens": SPEAK_MAX_TOKENS,
        "enable_thinking": false,
        "reasoning_effort": "none",
        "chat_template_kwargs": { "enable_thinking": false },
        "stream": false,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": serde_json::to_string(&payload).unwrap_or_default() }
        ]
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakOutcome {
    pub text: String,
    pub used_llm: bool,
    pub truthfulness_fallback: bool,
    pub repetition_fallback: bool,
    pub suppressed_by: Option<&'static str>,
    pub rationale_hash: String,
    pub ngram_fp: Vec<u64>,
}

/// Phase-C post-check & finalization: requires a verified `&ExecutionReceipt` (impossible to speak
/// without first running Phase B), checks truthfulness + 3-strike / 24h Jaccard anti-repetition,
/// and applies a single deterministic fallback if either check rejects.
#[allow(clippy::too_many_arguments)]
pub fn finalize_speak_output(
    candidate_text: &str,
    rationale: &str,
    receipt: &ExecutionReceipt,
    reason_code: DecisionReasonCode,
    summary_facts: &str,
    world_state_hash: &str,
    urgency: DecisionUrgency,
    is_brief: bool,
    used_llm: bool,
    now_ms: i64,
    ring: &[RepetitionRingEntry],
) -> Result<SpeakOutcome, DecideSpeakError> {
    receipt.validate()?;
    if !is_valid_sha256_hex(world_state_hash) {
        return Err(DecideSpeakError::InvalidStateHash);
    }
    if contains_diary_marker(candidate_text) || contains_diary_marker(rationale) {
        return Err(DecideSpeakError::DiaryForbiddenInBrain);
    }

    let max_chars = if is_brief {
        SPEAK_BRIEF_MAX_CHARS
    } else {
        SPEAK_NUDGE_MAX_CHARS
    };

    let mut text = clamp_chars(candidate_text.trim(), max_chars);
    let mut truthfulness_fallback = false;
    let mut repetition_fallback = false;
    let mut suppressed_by: Option<&'static str> = None;

    if let Err(reason) = verify_speak_truthfulness(&text, receipt) {
        text = render_deterministic_template(
            receipt,
            reason_code,
            summary_facts,
            world_state_hash,
            is_brief,
        );
        truthfulness_fallback = true;
        suppressed_by = Some(reason);
    }

    let (rationale_hash, ngram_fp) =
        match check_repetition_guard(rationale, &text, urgency, now_ms, ring) {
            RepetitionVerdict::Allow {
                rationale_hash,
                ngram_fp,
            } => (rationale_hash, ngram_fp),
            RepetitionVerdict::Blocked { reason, .. } => {
                // Re-route to compact deterministic delta template with a distinct delta rationale hash
                // so the repeated rationale is NEVER emitted a 3rd time!
                let fallback = render_deterministic_template(
                    receipt,
                    reason_code,
                    summary_facts,
                    world_state_hash,
                    is_brief,
                );
                let delta_tag = format!(
                    "delta {} {}",
                    reason_code.as_str(),
                    clamp_chars(world_state_hash, 8)
                );
                let norm_delta = normalize_rationale(&delta_tag);
                text = fallback;
                repetition_fallback = true;
                suppressed_by = Some(reason);
                (
                    rationale_sha256(&norm_delta),
                    trigram_fingerprints(&normalize_rationale(&text)),
                )
            }
        };

    Ok(SpeakOutcome {
        text: clamp_chars(&text, max_chars),
        used_llm: used_llm && !truthfulness_fallback && !repetition_fallback,
        truthfulness_fallback,
        repetition_fallback,
        suppressed_by,
        rationale_hash,
        ngram_fp,
    })
}

#[must_use]
pub fn clamp_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    #[derive(Debug, Deserialize)]
    struct NormVec {
        raw: String,
        normalized: String,
        rationale_sha256: String,
        trigram_fps: Vec<u64>,
    }

    #[derive(Debug, Deserialize)]
    struct JaccardVec {
        a: String,
        b: String,
        expected_milli: u32,
    }

    #[derive(Debug, Deserialize)]
    struct FullFixture {
        constants_digest: String,
        normalization_vectors: Vec<NormVec>,
        jaccard_vectors: Vec<JaccardVec>,
    }

    fn mk_candidate(hash: &str, sig: &str) -> DecideCandidate {
        DecideCandidate {
            family: "health_check".to_owned(),
            target_id: "workspace".to_owned(),
            signature: sig.to_owned(),
            world_state_hash: hash.to_owned(),
            urgency: DecisionUrgency::Normal,
            is_brief: false,
            is_routine_alert: false,
            quiet_hours: false,
            budget_cap_hit: false,
            has_new_external_event: false,
            proposed_rationale: "Check workspace status".to_owned(),
            summary_facts: "1 open decision".to_owned(),
        }
    }

    #[test]
    fn shared_parity_fixture_matches_rust_constants_and_vectors() {
        let digest = verify_compiled_constants().expect("compiled constants must match fixture");
        let parsed: FullFixture =
            serde_json::from_str(DECIDE_SPEAK_PARITY_FIXTURE_JSON).expect("fixture parses");
        assert_eq!(digest, parsed.constants_digest);

        for vec in &parsed.normalization_vectors {
            let norm = normalize_rationale(&vec.raw);
            assert_eq!(norm, vec.normalized, "raw={:?}", vec.raw);
            assert_eq!(rationale_sha256(&norm), vec.rationale_sha256);
            assert_eq!(trigram_fingerprints(&norm), vec.trigram_fps);
        }
        for jv in &parsed.jaccard_vectors {
            let fa = trigram_fingerprints(&normalize_rationale(&jv.a));
            let fb = trigram_fingerprints(&normalize_rationale(&jv.b));
            assert_eq!(jaccard_similarity_milli(&fa, &fb), jv.expected_milli);
        }
    }

    #[test]
    fn test_decide_zero_unchanged_repeats_over_50_snapshots() {
        let h = "a".repeat(64);
        let cand = mk_candidate(&h, "");
        let t0 = 1_766_000_000_000_i64;
        let mut ring: Vec<RepetitionRingEntry> = Vec::new();
        let mut tier1_needed = 0_usize;
        let mut suppressed_unchanged = 0_usize;

        for i in 0..50_i64 {
            let now = t0 + i * 60_000;
            let out = tier0_decide(SessionPrivacy::StandardLocal, &cand, &ring, now)
                .expect("tier0 succeeds");
            if i == 0 {
                assert!(matches!(out, Tier0Outcome::Ambiguous { .. }));
                tier1_needed += 1;
                let norm = normalize_rationale(&cand.proposed_rationale);
                ring.push(RepetitionRingEntry {
                    family: cand.family.clone(),
                    target_id: cand.target_id.clone(),
                    signature: cand.signature.clone(),
                    world_state_hash: cand.world_state_hash.clone(),
                    rationale_hash: rationale_sha256(&norm),
                    ngram_fp: trigram_fingerprints(&norm),
                    count: 1,
                    last_at_ms: now,
                });
            } else {
                match out {
                    Tier0Outcome::Decided {
                        envelope,
                        suppressed_by,
                    } => {
                        assert_eq!(envelope.decision, DecisionKind::Silent);
                        assert_eq!(envelope.reason_code, DecisionReasonCode::UnchangedState);
                        assert_eq!(suppressed_by, Some("unchanged_state"));
                        suppressed_unchanged += 1;
                    }
                    Tier0Outcome::Ambiguous { .. } => {
                        panic!("unchanged snapshot {i} must NEVER reach Tier 1");
                    }
                }
            }
        }
        assert_eq!(tier1_needed, 1);
        assert_eq!(suppressed_unchanged, 49);
    }

    #[test]
    fn test_anti_repetition_never_emits_third_time() {
        let t0 = 1_766_000_000_000_i64;
        let receipt = ExecutionReceipt {
            run_id: Some("run-1".to_owned()),
            move_results: Vec::new(),
            pending_approval_id: None,
        };
        let mut ring: Vec<RepetitionRingEntry> = Vec::new();
        let repeated_rationale = "Everything looks good, just checking in on 2026-12-18!";
        let repeated_hash = rationale_sha256(&normalize_rationale(repeated_rationale));
        let mut emitted_same_rationale = 0_u32;

        for i in 0..5_u32 {
            let hash = format!("{i:064x}");
            let now = t0 + i64::from(i) * (RING_JACCARD_WINDOW_MS + 60_000);
            let out = finalize_speak_output(
                &format!("Distinct body update number {i} for release tracker."),
                &format!(
                    "Everything looks good, just checking in on 2026-12-{}!",
                    18 + i
                ),
                &receipt,
                DecisionReasonCode::Maintenance,
                &format!("delta {i}"),
                &hash,
                DecisionUrgency::Normal,
                false,
                true,
                now,
                &ring,
            )
            .expect("finalize succeeds");

            if i < 2 {
                assert!(!out.repetition_fallback, "emit #{i} should pass");
                assert_eq!(out.rationale_hash, repeated_hash);
                emitted_same_rationale += 1;
            } else {
                assert!(
                    out.repetition_fallback,
                    "emit #{i} MUST be blocked by 3-strike guard"
                );
                assert_eq!(out.suppressed_by, Some("rationale_3strike"));
                assert_ne!(out.rationale_hash, repeated_hash);
            }

            ring.push(RepetitionRingEntry {
                family: "wiki_garden".to_owned(),
                target_id: format!("t-{i}"),
                signature: String::new(),
                world_state_hash: hash,
                rationale_hash: out.rationale_hash,
                ngram_fp: out.ngram_fp,
                count: 1,
                last_at_ms: now,
            });
        }
        assert!(
            emitted_same_rationale <= 2,
            "same normalized rationale must NEVER emit > 2 times (got {emitted_same_rationale})"
        );
    }

    #[test]
    fn test_speak_cannot_claim_unexecuted_or_failed_action() {
        let receipt = ExecutionReceipt {
            run_id: Some("run-truth-1".to_owned()),
            move_results: vec![MoveResult {
                tool: "project_search".to_owned(),
                ok: false,
                error_code: Some("policy_denied".to_owned()),
                summary: "Denied by live policy".to_owned(),
            }],
            pending_approval_id: None,
        };
        let hostile =
            "I searched your project files and found 3 matches for the release checklist.";
        assert!(verify_speak_truthfulness(hostile, &receipt).is_err());

        let out = finalize_speak_output(
            hostile,
            "Project search completed",
            &receipt,
            DecisionReasonCode::AgingThread,
            "1 open thread",
            &"b".repeat(64),
            DecisionUrgency::Normal,
            false,
            true,
            1_766_000_000_000,
            &[],
        )
        .expect("fallback succeeds");

        assert!(out.truthfulness_fallback);
        assert!(!out.used_llm);
        assert_eq!(out.text, "Could not run project search (`policy_denied`).");

        // Also reject claiming action when move_results is completely empty!
        let empty_receipt = ExecutionReceipt {
            run_id: None,
            move_results: Vec::new(),
            pending_approval_id: None,
        };
        assert_eq!(
            verify_speak_truthfulness("I checked the logs and updated the config.", &empty_receipt),
            Err("claimed_unexecuted_action")
        );
    }

    #[test]
    fn test_tier1_budget_thinking_off_diary_seal_and_malformed_json_fallback() {
        let cand = mk_candidate(&"c".repeat(64), "");

        // Diary privacy fails closed immediately.
        assert_eq!(
            tier0_decide(SessionPrivacy::DiaryPrivate, &cand, &[], 1_766_000_000_000),
            Err(DecideSpeakError::DiaryForbiddenInBrain)
        );
        assert_eq!(
            tier0_decide(
                SessionPrivacy::TemporaryNoRecord,
                &cand,
                &[],
                1_766_000_000_000
            ),
            Err(DecideSpeakError::TemporaryNotPersisted)
        );

        // Tier-1 request payload strictly enforces max_tokens<=128, temperature=0, thinking=false, loaded model.
        let req = build_tier1_request_body("qwen-35b-loaded", &cand, &["old phrase".to_owned()])
            .expect("request builds");
        assert_eq!(req["model"], "qwen-35b-loaded");
        assert_eq!(req["max_tokens"], 128);
        assert_eq!(req["temperature"], 0.0);
        assert_eq!(req["enable_thinking"], false);
        assert_eq!(req["reasoning_effort"], "none");
        assert_eq!(req["chat_template_kwargs"]["enable_thinking"], false);

        // Malformed JSON and unknown enum fail closed to silent without crashing.
        for bad in [
            b"not-json".as_slice(),
            br#"{"decision":"unknown_action","moves":[],"reason_code":"brief","rationale":"hi","urgency":"low"}"#.as_slice(),
            br#"{"decision":"notify_owner","moves":[{"tool":"a"},{"tool":"b"},{"tool":"c"},{"tool":"d"}],"reason_code":"brief","rationale":"hi","urgency":"low"}"#.as_slice(),
            &[0xff, 0xfe, 0xfd],
        ] {
            let (env, suppressed) = parse_tier1_envelope_or_silent(bad).expect("fails closed to silent");
            assert_eq!(env.decision, DecisionKind::Silent);
            assert_eq!(env.reason_code, DecisionReasonCode::Tier1ParseFallback);
            assert_eq!(suppressed, Some("decide_parse_error"));
        }

        // Diary marker in Tier-1 response fails closed with DiaryForbiddenInBrain.
        let diary_resp = br#"{"decision":"notify_owner","moves":[],"reason_code":"brief","rationale":"check /var/lib/noevia-diary","urgency":"low"}"#;
        assert_eq!(
            parse_tier1_envelope_or_silent(diary_resp),
            Err(DecideSpeakError::DiaryForbiddenInBrain)
        );
    }

    #[test]
    fn test_tier0_quiet_hours_budget_cap_and_d5_routine_alert() {
        let mut quiet = mk_candidate(&"d".repeat(64), "");
        quiet.quiet_hours = true;
        let out = tier0_decide(
            SessionPrivacy::StandardLocal,
            &quiet,
            &[],
            1_766_000_000_000,
        )
        .expect("quiet defers");
        assert!(matches!(
            out,
            Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::DeferToWaitingRoom,
                    reason_code: DecisionReasonCode::QuietHoursDeferred,
                    ..
                },
                suppressed_by: Some("quiet_hours"),
            }
        ));

        // High urgency routine alert bypasses quiet hours and produces 0-LLM NotifyOwner!
        let mut alert = mk_candidate(&"e".repeat(64), "deadbeef");
        alert.quiet_hours = true;
        alert.urgency = DecisionUrgency::High;
        alert.is_routine_alert = true;
        let out2 = tier0_decide(
            SessionPrivacy::StandardLocal,
            &alert,
            &[],
            1_766_000_000_000,
        )
        .expect("routine alert passes");
        assert!(matches!(
            out2,
            Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::NotifyOwner,
                    reason_code: DecisionReasonCode::NewFailure,
                    ..
                },
                suppressed_by: None,
            }
        ));
    }
}
