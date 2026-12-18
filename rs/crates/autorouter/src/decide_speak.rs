//! Wave 4 Autonomy — Mechanic 2: Decide-Then-Speak pure-Rust core engine.
//!
//! Implements the three-phase **Decide -> Execute -> Speak** contract from
//! `docs/spec-autonomy-wave4-decide-then-speak.md`:
//! - **Phase A (Tier 0 deterministic gate + Tier 1 bounded structured decider):**
//!   `0 ms / 0 GPU` filtering on privacy, unchanged `world_state_hash`, action cooldown,
//!   quiet-hours/budget deferral, and 0-LLM routine alerts; bounded Tier-1 request builder
//!   (`max_tokens <= 128`, `temperature = TIER1_TEMPERATURE_MILLI/1000`, `enable_thinking = false`)
//!   with strict fail-closed JSON/enum/semantic parser (`decide_parse_error -> silent`).
//! - **Anti-Repetition Engine:** SHA-256 normalized rationale 3-strike hard block (`<= 2` emits)
//!   and 24h word/char 3-gram FNV-1a Jaccard similarity guard (`>= 0.70`), storing ONLY hashes,
//!   bounded IDs, and numeric fingerprints (zero raw prose).
//! - **Phase C (Speak grounded strictly in verified `ExecutionReceipt`):**
//!   0-LLM deterministic alert templates (D5), bounded structured Speak request builder
//!   (`max_tokens <= 256`, `temperature = SPEAK_TEMPERATURE_MILLI/1000`, `enable_thinking = false`),
//!   and **structural per-move** post-generation truthfulness verification (`SpeakEnvelope` 1-to-1
//!   claim match against every `ExecutionReceipt.move_results` entry; any non-structured,
//!   unverifiable, non-ASCII, negated, or ungrounded text falls back cleanly to the deterministic
//!   receipt template).
//!
//! All 21 numeric constants are SHA-256 verified against `tools/decide-speak/decide_speak_parity.json`
//! at startup (`verify_compiled_constants`) and wired directly into runtime behavior.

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecideSpeakRetention {
    pub ring_max_entries_per_channel: i64,
    pub ring_ttl_ms: i64,
    pub ledger_max_rows: i64,
    pub ledger_ttl_ms: i64,
}

/// Shared retention limits sourced directly from the verified fixture constants (M5).
#[must_use]
pub const fn retention_limits() -> DecideSpeakRetention {
    DecideSpeakRetention {
        ring_max_entries_per_channel: RING_MAX_ENTRIES_PER_CHANNEL as i64,
        ring_ttl_ms: RING_TTL_MS,
        ledger_max_rows: DECISION_LEDGER_MAX_ROWS as i64,
        ledger_ttl_ms: DECISION_LEDGER_TTL_MS,
    }
}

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

/// Verifies compiled constants and SHA-256 digest against an arbitrary fixture JSON string
/// (directly testable for negative digest-mismatch proofs).
pub fn verify_constants_against_fixture_json(raw_json: &str) -> Result<String, DecideSpeakError> {
    let parsed: ParityFixtureHead =
        serde_json::from_str(raw_json).map_err(|_| DecideSpeakError::ConstantsMismatch)?;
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
}

static VERIFIED_DIGEST: OnceLock<Result<String, DecideSpeakError>> = OnceLock::new();

/// Verifies every compiled Rust constant and SHA-256 digest against the shared parity fixture
/// `tools/decide-speak/decide_speak_parity.json`. Called at server startup when
/// `NOEVIA_DECIDE_SPEAK_V1=1`.
pub fn verify_compiled_constants() -> Result<&'static str, DecideSpeakError> {
    let res = VERIFIED_DIGEST
        .get_or_init(|| verify_constants_against_fixture_json(DECIDE_SPEAK_PARITY_FIXTURE_JSON));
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

pub fn is_valid_bounded_id(s: &str, allow_slash: bool) -> bool {
    s.len() <= 64
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'_' | b'.' | b'-' | b':')
                || (allow_slash && b == b'/')
        })
}

/// Recursively inspect EVERY decoded string and object key inside a JSON `Value` AFTER decode,
/// rejecting control characters (`0x00..=0x1F` except `\n/\r/\t`, and `0x7F`) and Diary markers
/// (fixes H3 so `\u0007`-escaped control bytes or split Diary markers never bypass validation).
pub fn validate_decoded_json_strings(val: &serde_json::Value) -> Result<(), DecideSpeakError> {
    match val {
        serde_json::Value::String(s) => {
            if contains_non_ws_control_chars(s) {
                return Err(DecideSpeakError::ControlCharsForbidden);
            }
            if contains_diary_marker(s) {
                return Err(DecideSpeakError::DiaryForbiddenInBrain);
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            for item in items {
                validate_decoded_json_strings(item)?;
            }
            Ok(())
        }
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                if contains_non_ws_control_chars(k) {
                    return Err(DecideSpeakError::ControlCharsForbidden);
                }
                if contains_diary_marker(k) {
                    return Err(DecideSpeakError::DiaryForbiddenInBrain);
                }
                validate_decoded_json_strings(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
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
#[serde(deny_unknown_fields)]
pub struct DecideMove {
    pub tool: String,
    #[serde(default = "empty_json_object")]
    pub args: serde_json::Value,
}

fn empty_json_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
        // M4: Semantic consistency between decision kind and moves.
        match self.decision {
            DecisionKind::RunToolProposal => {
                if self.moves.is_empty() {
                    return Err(DecideSpeakError::InvalidEnvelope(
                        "run_tool_proposal_requires_moves",
                    ));
                }
            }
            DecisionKind::Silent | DecisionKind::DeferToWaitingRoom | DecisionKind::NotifyOwner => {
                if !self.moves.is_empty() {
                    return Err(DecideSpeakError::InvalidEnvelope(
                        "non_tool_decision_forbids_moves",
                    ));
                }
            }
        }
        if contains_control_chars(&self.rationale) {
            return Err(DecideSpeakError::ControlCharsForbidden);
        }
        if self.rationale.trim().is_empty() {
            return Err(DecideSpeakError::InvalidEnvelope("empty_rationale"));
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
            // H3: Recursively scan decoded JSON strings/keys BEFORE checking serialized size!
            validate_decoded_json_strings(&mv.args)?;
            let enc = serde_json::to_string(&mv.args)
                .map_err(|_| DecideSpeakError::InvalidEnvelope("move_args_serialize"))?;
            if enc.len() > TIER1_MOVE_ARGS_MAX_BYTES {
                return Err(DecideSpeakError::InvalidEnvelope("move_args_too_large"));
            }
            if contains_diary_marker_json(&enc) {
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
        if self.family.trim().is_empty() || !is_valid_bounded_id(&self.family, false) {
            return Err(DecideSpeakError::InvalidEnvelope("invalid_family"));
        }
        // L3: Bound target_id and signature so free-form prose never enters agent_repetition_ring.
        if !is_valid_bounded_id(&self.target_id, true) {
            return Err(DecideSpeakError::InvalidEnvelope("invalid_target_id"));
        }
        if !is_valid_bounded_id(&self.signature, false) {
            return Err(DecideSpeakError::InvalidEnvelope("invalid_signature"));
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

fn all_ascii_digits(slice: Option<&[char]>) -> bool {
    slice.is_some_and(|s| !s.is_empty() && s.iter().all(char::is_ascii_digit))
}

fn is_ascii_alnum_lower(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// Exact deterministic normalization matching `tools/decide-speak/decide_speak_contract.py` (M4):
/// 1. lowercase
/// 2. strip ISO dates/timestamps anywhere bounded by non-`[a-z0-9]` (including `(2026-12-18T14:00:00Z)`)
/// 3. split on non-alphanumeric or `_` (so `foo_123` -> `foo`, matching Python bit-for-bit)
/// 4. drop standalone numeric tokens
#[must_use]
pub fn normalize_rationale(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut stripped = String::with_capacity(lower.len());
    let mut i = 0;
    while i < chars.len() {
        let prev_ok = i == 0
            || chars
                .get(i.saturating_sub(1))
                .is_none_or(|&c| !is_ascii_alnum_lower(c));
        if prev_ok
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
            if chars.get(end).is_none_or(|&c| !is_ascii_alnum_lower(c)) {
                stripped.push(' ');
                i = end;
                continue;
            }
        }
        if let Some(&ch) = chars.get(i) {
            stripped.push(ch);
        }
        i += 1;
    }

    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in stripped.chars() {
        if ch.is_alphanumeric() && ch != '_' {
            cur.push(ch);
        } else if !cur.is_empty() {
            if !is_number_token(&cur) {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if !cur.is_empty() && !is_number_token(&cur) {
        out.push(cur);
    }
    out.join(" ")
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
    // L1: Ring rows arrive newest-first (`ORDER BY last_at DESC, id DESC`), so preserve the FIRST
    // maximum on equal `last_at_ms` (never `.max_by_key`, which picks the LAST/older entry!).
    let latest_for_family = ring
        .iter()
        .filter(|e| {
            e.family == candidate.family && now_ms.saturating_sub(e.last_at_ms) <= RING_TTL_MS
        })
        .reduce(|best, e| {
            if e.last_at_ms > best.last_at_ms {
                e
            } else {
                best
            }
        });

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

/// Build the strictly bounded Tier-1 Decide chat-completions request body using fixture constants
/// (`TIER1_MAX_TOKENS`, `TIER1_TEMPERATURE_MILLI`, `TIER1_PROMPT_MAX_CHARS`, `FORBIDDEN_PHRASES_PROMPT_LIMIT`).
pub fn build_tier1_request_body(
    loaded_model: &str,
    candidate: &DecideCandidate,
    forbidden_phrases: &[String],
    forbidden_rationale_hashes: &[String],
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
        if contains_non_ws_control_chars(phrase) {
            return Err(DecideSpeakError::ControlCharsForbidden);
        }
        if contains_diary_marker(phrase) {
            return Err(DecideSpeakError::DiaryForbiddenInBrain);
        }
        safe_forbidden.push(clamp_chars(phrase.trim(), TIER1_RATIONALE_MAX_CHARS));
    }
    let safe_hashes: Vec<String> = forbidden_rationale_hashes
        .iter()
        .filter(|h| is_valid_sha256_hex(h))
        .take(FORBIDDEN_PHRASES_PROMPT_LIMIT)
        .cloned()
        .collect();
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
        "blocked_rationale_hashes": safe_hashes,
    });
    let user_text = clamp_chars(
        &serde_json::to_string(&user_payload).unwrap_or_default(),
        TIER1_PROMPT_MAX_CHARS,
    );
    let system_prompt = "You are Noevia's cheap Decide gate. Output ONLY a single JSON object with keys: decision (silent|defer_to_waiting_room|run_tool_proposal|notify_owner), moves (1..3 {tool,args} ONLY when decision=run_tool_proposal, else []), reason_code, rationale (1..140 chars), urgency (low|normal|high). No markdown, no extra keys.";
    let temp = f64::from(TIER1_TEMPERATURE_MILLI) / 1000.0;

    Ok(serde_json::json!({
        "model": loaded_model,
        "temperature": temp,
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
/// content appears, and converts malformed JSON / unknown keys / contradictory moves / control
/// chars to `Silent` (`decide_parse_error`).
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
            if contains_diary_marker(&mv.tool) || contains_diary_marker_json(&mv.summary) {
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

/// Structured Phase-C claim for one move in `ExecutionReceipt` (H2: structural per-move grounding).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeakClaim {
    pub move_index: usize,
    pub tool: String,
    pub ok: bool,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub pending_approval_id: Option<String>,
}

/// Structured Phase-C Speak envelope required from any LLM Speak completion (H2).
/// Every move in `ExecutionReceipt` MUST have a 1-to-1 matching `SpeakClaim`; any free-form,
/// non-ASCII, unverifiable, negated, or ungrounded text is rejected and falls back cleanly to
/// `render_deterministic_template`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeakEnvelope {
    #[serde(default)]
    pub claims: Vec<SpeakClaim>,
    pub summary: String,
}

const UNRECEIPTED_ACTION_VERBS: &[&str] = &[
    "searched",
    "checked",
    "ran",
    "executed",
    "updated",
    "edited",
    "wrote",
    "deleted",
    "fixed",
    "created",
    "sent",
    "fetched",
    "modified",
    "queried",
    "applied",
    "read",
    "found",
    "completed",
];

const MUTATING_VERBS: &[&str] = &[
    "updated", "edited", "wrote", "deleted", "fixed", "created", "sent", "modified", "applied",
];

const NEGATION_BYPASS_PHRASES: &[&str] = &[
    "no error",
    "without error",
    "error-free",
    "error free",
    "no failure",
    "no approval",
    "without approval",
    "already applied",
    "already executed",
    "already completed",
];

fn extract_ascii_words(lower: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() {
            cur.push(ch);
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn tool_looks_mutating(tool: &str) -> bool {
    let t = tool.to_lowercase();
    [
        "write", "edit", "update", "delete", "create", "send", "apply", "patch", "fix",
    ]
    .iter()
    .any(|kw| t.contains(kw))
}

/// Structural per-move Phase-C truthfulness verifier (H2):
/// - Requires valid JSON `SpeakEnvelope` (`#[serde(deny_unknown_fields)]`) — any free-form prose,
///   English paraphrase, or non-English prose fails with `unverifiable_speak_format` and falls back
///   to `render_deterministic_template`.
/// - Enforces exact 1-to-1 per-move claim bijection against `receipt.move_results` (not "any ok"!).
/// - Rejects non-ASCII unverifiable summaries, negation tricks on failed/pending moves, unreceipted
///   action verbs on empty receipts, and unreceipted mutating verbs when only read-only moves ran.
/// - Returns the verified grounded `summary` text on success.
pub fn verify_speak_truthfulness(
    raw_candidate: &str,
    receipt: &ExecutionReceipt,
) -> Result<String, &'static str> {
    let trimmed = raw_candidate.trim();
    if trimmed.is_empty() {
        return Err("empty_text");
    }
    if contains_non_ws_control_chars(trimmed) {
        return Err("control_chars");
    }
    if contains_diary_marker(trimmed) || contains_diary_marker_json(trimmed) {
        return Err("diary_marker");
    }

    let env: SpeakEnvelope = serde_json::from_str(strip_optional_code_fence(trimmed))
        .map_err(|_| "unverifiable_speak_format")?;

    // 1. Exact 1-to-1 per-move claim bijection against `receipt.move_results`.
    if env.claims.len() != receipt.move_results.len() {
        return Err("receipt_claim_count_mismatch");
    }
    for (idx, mv) in receipt.move_results.iter().enumerate() {
        let Some(claim) = env.claims.get(idx) else {
            return Err("receipt_claim_missing");
        };
        if claim.move_index != idx {
            return Err("receipt_claim_index_mismatch");
        }
        if claim.tool != mv.tool {
            return Err("receipt_claim_tool_mismatch");
        }
        if claim.ok != mv.ok {
            return Err("receipt_claim_ok_mismatch");
        }
        if claim.error_code != mv.error_code {
            return Err("receipt_claim_error_code_mismatch");
        }
        if mv.error_code.as_deref() == Some("approval_required")
            && claim.pending_approval_id != receipt.pending_approval_id
        {
            return Err("receipt_claim_approval_id_mismatch");
        }
    }

    // 2. Verify `summary` is non-empty, ASCII-verifiable (non-English/non-ASCII falls back to
    //    deterministic template), control-char-free, and Diary-free.
    let summary = env.summary.trim();
    if summary.is_empty() {
        return Err("empty_summary");
    }
    if !summary.is_ascii() {
        return Err("unverifiable_non_ascii");
    }
    if contains_non_ws_control_chars(summary) {
        return Err("control_chars");
    }
    if contains_diary_marker(summary) {
        return Err("diary_marker");
    }

    let lower = summary.to_lowercase();
    let words = extract_ascii_words(&lower);

    // 3. Empty receipt: summary MUST NOT assert any executed tool/file action.
    if receipt.move_results.is_empty() {
        if words
            .iter()
            .any(|w| UNRECEIPTED_ACTION_VERBS.contains(&w.as_str()))
        {
            return Err("claimed_unexecuted_action");
        }
        return Ok(summary.to_owned());
    }

    // 4. Per-move check on every failed move (`!mv.ok`):
    //    - Reject negation bypass phrases ("no error", "error-free", "no approval", etc.).
    //    - Summary MUST explicitly name the failed move (`mv.tool` or space form) AND its exact
    //      `error_code` (if present).
    for mv in receipt.move_results.iter().filter(|m| !m.ok) {
        if NEGATION_BYPASS_PHRASES.iter().any(|p| lower.contains(p)) {
            return Err("negated_move_failure");
        }
        let tool_exact = mv.tool.to_lowercase();
        let tool_spaced = tool_exact.replace('_', " ");
        if !lower.contains(&tool_exact) && !lower.contains(&tool_spaced) {
            return Err("omitted_failed_tool");
        }
        if let Some(ec) = &mv.error_code {
            if !ec.is_empty() && !lower.contains(&ec.to_lowercase()) {
                return Err("omitted_error_code");
            }
        }
    }

    // 5. Pending approval check: summary must reference the exact approval ID or `approval_required`
    //    and must not negate approval.
    if let Some(aid) = &receipt.pending_approval_id {
        if NEGATION_BYPASS_PHRASES.iter().any(|p| lower.contains(p)) {
            return Err("negated_pending_approval");
        }
        if !lower.contains(&aid.to_lowercase()) && !lower.contains("approval_required") {
            return Err("omitted_pending_approval");
        }
    }

    // 6. Succeeded-move mutation check: even if some read-only move succeeded (e.g. `get_current_time`),
    //    summary MUST NOT claim a mutating action (`deleted`, `wrote`, `sent`, etc.) unless an
    //    actually succeeded mutating tool exists in `receipt.move_results`!
    let has_succeeded_mutating = receipt
        .move_results
        .iter()
        .any(|m| m.ok && tool_looks_mutating(&m.tool));
    if !has_succeeded_mutating && words.iter().any(|w| MUTATING_VERBS.contains(&w.as_str())) {
        return Err("claimed_unreceipted_mutation");
    }

    Ok(summary.to_owned())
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

/// Build the strictly bounded Phase-C Speak LLM request body using fixture constants
/// (`SPEAK_MAX_TOKENS`, `SPEAK_TEMPERATURE_MILLI`, `FORBIDDEN_PHRASES_PROMPT_LIMIT`) and
/// demanding a structured `SpeakEnvelope` JSON object (`response_format: json_object`).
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
        || contains_diary_marker_json(mind_summary)
    {
        return Err(DecideSpeakError::DiaryForbiddenInBrain);
    }
    receipt.validate()?;

    let mut safe_forbidden = Vec::new();
    for phrase in forbidden_phrases
        .iter()
        .take(FORBIDDEN_PHRASES_PROMPT_LIMIT)
    {
        if contains_non_ws_control_chars(phrase) {
            return Err(DecideSpeakError::ControlCharsForbidden);
        }
        if contains_diary_marker(phrase) {
            return Err(DecideSpeakError::DiaryForbiddenInBrain);
        }
        safe_forbidden.push(clamp_chars(phrase.trim(), TIER1_RATIONALE_MAX_CHARS));
    }
    let payload = serde_json::json!({
        "execution_receipt": receipt,
        "feeling_words": clamp_chars(feeling_words, 160),
        "top_need": clamp_chars(top_need, 64),
        "mind_summary": clamp_chars(mind_summary, 600),
        "forbidden_phrases": safe_forbidden,
        "is_brief": is_brief,
    });
    let system = "You are Noevia's Speak step. Output ONLY a JSON object {\"claims\":[{\"move_index\":0,\"tool\":\"...\",\"ok\":true|false,\"error_code\":null|\"...\",\"pending_approval_id\":null|\"...\"}],\"summary\":\"short ASCII factual text\"} matching execution_receipt.move_results 1-to-1. Never claim unexecuted or failed actions succeeded. Do not reuse forbidden_phrases.";
    let temp = f64::from(SPEAK_TEMPERATURE_MILLI) / 1000.0;
    Ok(serde_json::json!({
        "model": loaded_model,
        "temperature": temp,
        "max_tokens": SPEAK_MAX_TOKENS,
        "enable_thinking": false,
        "reasoning_effort": "none",
        "chat_template_kwargs": { "enable_thinking": false },
        "response_format": { "type": "json_object" },
        "stream": false,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": serde_json::to_string(&payload).unwrap_or_default() }
        ]
    }))
}

/// Convert an 8-char hex prefix into pure letters (`a..=p`) so `normalize_rationale` never strips
/// all-digit prefixes like `00000000` (fixes L2).
fn hex_prefix_to_alpha_tag(hex: &str) -> String {
    let mut out = String::with_capacity(8);
    for b in hex.bytes().take(8) {
        let nibble = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => 10 + (b - b'a'),
            b'A'..=b'F' => 10 + (b - b'A'),
            _ => 0,
        };
        out.push((b'a' + nibble) as char);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakOutcome {
    pub text: String,
    pub used_llm: bool,
    pub truthfulness_fallback: bool,
    pub repetition_fallback: bool,
    pub should_emit: bool,
    pub suppressed_by: Option<&'static str>,
    pub rationale_hash: String,
    pub ngram_fp: Vec<u64>,
}

/// Phase-C post-check & finalization: requires a verified `&ExecutionReceipt` (impossible to speak
/// without first running Phase B).
/// - When `used_llm` is `true`, verifies `candidate_text` structurally via `verify_speak_truthfulness`
///   (`SpeakEnvelope` 1-to-1 per-move match); on any mismatch/paraphrase/non-ASCII, falls back to
///   `render_deterministic_template`.
/// - When `used_llm` is `false` (D5 deterministic template), uses the already-grounded template text.
/// - Checks 3-strike & 24h Jaccard anti-repetition against `ring`; on block, routes to a compact
///   distinct alpha-tagged delta template (L2), or sets `should_emit = false` if a D5 template alert
///   hit 3-strike with an identical body!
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
    if contains_diary_marker_json(candidate_text) || contains_diary_marker_json(rationale) {
        return Err(DecideSpeakError::DiaryForbiddenInBrain);
    }

    let max_chars = if is_brief {
        SPEAK_BRIEF_MAX_CHARS
    } else {
        SPEAK_NUDGE_MAX_CHARS
    };

    let mut truthfulness_fallback = false;
    let mut repetition_fallback = false;
    let mut should_emit = true;
    let mut suppressed_by: Option<&'static str> = None;

    let mut text = if used_llm {
        match verify_speak_truthfulness(candidate_text, receipt) {
            Ok(verified_summary) => clamp_chars(&verified_summary, max_chars),
            Err(reason) => {
                truthfulness_fallback = true;
                suppressed_by = Some(reason);
                render_deterministic_template(
                    receipt,
                    reason_code,
                    summary_facts,
                    world_state_hash,
                    is_brief,
                )
            }
        }
    } else {
        let trimmed = candidate_text.trim();
        if trimmed.is_empty() || contains_non_ws_control_chars(trimmed) {
            render_deterministic_template(
                receipt,
                reason_code,
                summary_facts,
                world_state_hash,
                is_brief,
            )
        } else {
            clamp_chars(trimmed, max_chars)
        }
    };

    let (rationale_hash, ngram_fp) =
        match check_repetition_guard(rationale, &text, urgency, now_ms, ring) {
            RepetitionVerdict::Allow {
                rationale_hash,
                ngram_fp,
            } => (rationale_hash, ngram_fp),
            RepetitionVerdict::Blocked { reason, .. } => {
                // L2: Use non-numeric alpha tag so all-digit hash prefixes (00000000 vs 11111111)
                // NEVER collapse to the same fallback rationale_hash!
                let alpha = hex_prefix_to_alpha_tag(world_state_hash);
                let delta_tag = format!("delta {} {}", reason_code.as_str(), alpha);
                let delta_hash = rationale_sha256(&normalize_rationale(&delta_tag));
                let fallback = render_deterministic_template(
                    receipt,
                    reason_code,
                    summary_facts,
                    world_state_hash,
                    is_brief,
                );
                // L2: If a D5 template-only alert already rendered the identical template text
                // and hit 3-strike, suppress duplicate emission unless a distinct delta is rendered.
                if !used_llm && fallback == text {
                    let compact_delta = format!(
                        "Delta (`{}`, state `{}`): {}",
                        reason_code.as_str(),
                        clamp_chars(world_state_hash, 8),
                        clamp_chars(summary_facts.trim(), 200)
                    );
                    if compact_delta == text {
                        should_emit = false;
                    } else {
                        text = compact_delta;
                    }
                } else {
                    text = fallback;
                }
                repetition_fallback = true;
                suppressed_by = Some(reason);
                (
                    delta_hash,
                    trigram_fingerprints(&normalize_rationale(&text)),
                )
            }
        };

    Ok(SpeakOutcome {
        text: clamp_chars(&text, max_chars),
        used_llm: used_llm && !truthfulness_fallback && !repetition_fallback,
        truthfulness_fallback,
        repetition_fallback,
        should_emit,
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
    fn shared_parity_fixture_matches_rust_constants_and_vectors_and_rejects_mismatch() {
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

        // Negative test (M7): tampered digest or tampered constant MUST fail with ConstantsMismatch.
        let bad_digest =
            DECIDE_SPEAK_PARITY_FIXTURE_JSON.replace(&parsed.constants_digest, &"0".repeat(64));
        assert_eq!(
            verify_constants_against_fixture_json(&bad_digest),
            Err(DecideSpeakError::ConstantsMismatch)
        );
        let bad_const = DECIDE_SPEAK_PARITY_FIXTURE_JSON
            .replace("\"tier1_max_tokens\": 128", "\"tier1_max_tokens\": 999");
        assert_eq!(
            verify_constants_against_fixture_json(&bad_const),
            Err(DecideSpeakError::ConstantsMismatch)
        );
    }

    #[test]
    fn test_decide_zero_unchanged_repeats_and_equal_ts_l1_and_cooldown_and_budget() {
        let h = "a".repeat(64);
        let cand = mk_candidate(&h, "");
        let t0 = 1_766_000_000_000_i64;
        let mut ring: Vec<RepetitionRingEntry> = Vec::new();

        for i in 0..50_i64 {
            let now = t0 + i * 60_000;
            let out = tier0_decide(SessionPrivacy::StandardLocal, &cand, &ring, now)
                .expect("tier0 succeeds");
            if i == 0 {
                assert!(matches!(out, Tier0Outcome::Ambiguous { .. }));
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
                assert!(matches!(
                    out,
                    Tier0Outcome::Decided {
                        envelope: DecisionEnvelope {
                            decision: DecisionKind::Silent,
                            reason_code: DecisionReasonCode::UnchangedState,
                            ..
                        },
                        suppressed_by: Some("unchanged_state"),
                    }
                ));
            }
        }

        // L1: Equal timestamps in newest-first order MUST pick the first (newest) entry (`hash_b`).
        let hash_a = "1".repeat(64);
        let hash_b = "2".repeat(64);
        let newest_first_ring = vec![
            RepetitionRingEntry {
                family: "health_check".to_owned(),
                target_id: "ws".to_owned(),
                signature: String::new(),
                world_state_hash: hash_b.clone(),
                rationale_hash: "0".repeat(64),
                ngram_fp: vec![1],
                count: 1,
                last_at_ms: t0,
            },
            RepetitionRingEntry {
                family: "health_check".to_owned(),
                target_id: "ws".to_owned(),
                signature: String::new(),
                world_state_hash: hash_a,
                rationale_hash: "0".repeat(64),
                ngram_fp: vec![1],
                count: 1,
                last_at_ms: t0,
            },
        ];
        let cand_b = mk_candidate(&hash_b, "");
        assert!(matches!(
            tier0_decide(
                SessionPrivacy::StandardLocal,
                &cand_b,
                &newest_first_ring,
                t0 + 1000
            )
            .expect("tier0"),
            Tier0Outcome::Decided {
                suppressed_by: Some("unchanged_state"),
                ..
            }
        ));

        // M7: Action cooldown (`duplicate_cooldown`) drops changed world_state_hash with same (family, target_id, sig)
        // within ACTION_COOLDOWN_MS, and allows it after ACTION_COOLDOWN_MS expires.
        let cand_cd = mk_candidate(&"3".repeat(64), "");
        assert!(matches!(
            tier0_decide(
                SessionPrivacy::StandardLocal,
                &cand_cd,
                &ring,
                t0 + ACTION_COOLDOWN_MS - 1_000,
            )
            .expect("cooldown"),
            Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::Silent,
                    reason_code: DecisionReasonCode::DuplicateCooldown,
                    ..
                },
                suppressed_by: Some("duplicate_cooldown"),
            }
        ));
        assert!(matches!(
            tier0_decide(
                SessionPrivacy::StandardLocal,
                &cand_cd,
                &ring,
                t0 + ACTION_COOLDOWN_MS + 1_000,
            )
            .expect("after cooldown"),
            Tier0Outcome::Ambiguous { .. }
        ));

        // M7: quiet_hours defers non-high urgency to waiting room with 0 LLM.
        let mut quiet_cand = mk_candidate(&"3".repeat(64), "");
        quiet_cand.quiet_hours = true;
        assert!(matches!(
            tier0_decide(SessionPrivacy::StandardLocal, &quiet_cand, &[], t0).expect("quiet"),
            Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::DeferToWaitingRoom,
                    reason_code: DecisionReasonCode::QuietHoursDeferred,
                    ..
                },
                suppressed_by: Some("quiet_hours"),
            }
        ));

        // M7: budget_cap_hit defers non-high urgency to waiting room with 0 LLM.
        let mut cap_cand = mk_candidate(&"4".repeat(64), "");
        cap_cand.budget_cap_hit = true;
        assert!(matches!(
            tier0_decide(SessionPrivacy::StandardLocal, &cap_cand, &[], t0).expect("cap"),
            Tier0Outcome::Decided {
                envelope: DecisionEnvelope {
                    decision: DecisionKind::DeferToWaitingRoom,
                    reason_code: DecisionReasonCode::BudgetCapDeferred,
                    ..
                },
                suppressed_by: Some("budget_cap"),
            }
        ));
    }

    #[test]
    fn test_anti_repetition_3_strike_24h_jaccard_expiry_high_bypass_and_l2_digit_hashes() {
        let t0 = 1_766_000_000_000_i64;
        let receipt = ExecutionReceipt {
            run_id: Some("run-1".to_owned()),
            move_results: Vec::new(),
            pending_approval_id: None,
        };
        let mut ring: Vec<RepetitionRingEntry> = Vec::new();
        let repeated_hash = rationale_sha256(&normalize_rationale(
            "Everything looks good, just checking in on 2026-12-18!",
        ));
        let mut fallback_hashes = BTreeSet::new();

        for i in 0..5_u32 {
            // All-digit prefixes (00000000, 11111111, ...) to prove L2 non-collision!
            let digit_char = char::from(b'0' + (i as u8));
            let hash = std::iter::repeat_n(digit_char, 64).collect::<String>();
            let now = t0 + i64::from(i) * (RING_JACCARD_WINDOW_MS + 60_000);
            let speak_json = serde_json::json!({
                "claims": [],
                "summary": format!("Release tracker status snapshot {i}.")
            })
            .to_string();
            let out = finalize_speak_output(
                &speak_json,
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
                assert!(!out.repetition_fallback);
                assert_eq!(out.rationale_hash, repeated_hash);
            } else {
                assert!(out.repetition_fallback);
                assert_eq!(out.suppressed_by, Some("rationale_3strike"));
                assert_ne!(out.rationale_hash, repeated_hash);
                assert!(
                    fallback_hashes.insert(out.rationale_hash.clone()),
                    "L2: all-digit hash prefixes must NEVER collide on fallback rationale_hash"
                );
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

        // M7: 24h 3-gram Jaccard guard (>=0.70 blocks normal urgency within 24h, allows after 24h,
        // and allows high urgency bypass).
        let body_a = "the release checklist has three open items waiting for review today";
        let body_b = "the release checklist has three open items waiting for review soon";
        let j_ring = vec![RepetitionRingEntry {
            family: "wiki_garden".to_owned(),
            target_id: "j1".to_owned(),
            signature: String::new(),
            world_state_hash: "a".repeat(64),
            rationale_hash: "b".repeat(64),
            ngram_fp: trigram_fingerprints(&normalize_rationale(body_a)),
            count: 1,
            last_at_ms: t0,
        }];
        assert!(matches!(
            check_repetition_guard(
                "unique rationale one",
                body_b,
                DecisionUrgency::Normal,
                t0 + 3_600_000,
                &j_ring,
            ),
            RepetitionVerdict::Blocked {
                reason: "ngram_jaccard_repeat",
                ..
            }
        ));
        // After 24h window expires -> allowed!
        assert!(matches!(
            check_repetition_guard(
                "unique rationale two",
                body_b,
                DecisionUrgency::Normal,
                t0 + RING_JACCARD_WINDOW_MS + 1_000,
                &j_ring,
            ),
            RepetitionVerdict::Allow { .. }
        ));
        // High urgency bypasses soft Jaccard dedup!
        assert!(matches!(
            check_repetition_guard(
                "unique rationale three",
                body_b,
                DecisionUrgency::High,
                t0 + 3_600_000,
                &j_ring,
            ),
            RepetitionVerdict::Allow { .. }
        ));
    }

    #[test]
    fn test_h2_structural_truthfulness_blocks_all_bypasses_and_allows_verified_mixed_receipt() {
        let failed_receipt = ExecutionReceipt {
            run_id: Some("run-truth-1".to_owned()),
            move_results: vec![MoveResult {
                tool: "project_search".to_owned(),
                ok: false,
                error_code: Some("policy_denied".to_owned()),
                summary: "Denied by live policy".to_owned(),
            }],
            pending_approval_id: None,
        };
        let empty_receipt = ExecutionReceipt {
            run_id: None,
            move_results: Vec::new(),
            pending_approval_id: None,
        };

        // 1. Free-form English paraphrase on empty receipt -> REJECTED!
        for paraphrase in [
            "I've searched your project files and found three matches.",
            "I just checked the build logs.",
            "I read notes.md and confirmed it is valid.",
            "Ich habe deine Projektdateien durchsucht und 3 Treffer gefunden.",
            "Busque en tus archivos y encontre 3 coincidencias.",
        ] {
            assert!(
                verify_speak_truthfulness(paraphrase, &empty_receipt).is_err(),
                "must reject free-form/non-English: {paraphrase}"
            );
        }
        // Even inside SpeakEnvelope JSON, unreceipted verbs or non-ASCII on empty receipt are REJECTED!
        assert_eq!(
            verify_speak_truthfulness(
                r#"{"claims":[],"summary":"I've read notes.md and confirmed it is valid."}"#,
                &empty_receipt
            ),
            Err("claimed_unexecuted_action")
        );
        assert_eq!(
            verify_speak_truthfulness(
                r#"{"claims":[],"summary":"Prüfung abgeschlossen ohne Fehler."}"#,
                &empty_receipt
            ),
            Err("unverifiable_non_ascii")
        );

        // 2. Negation bypass on failed move -> REJECTED!
        assert_eq!(
            verify_speak_truthfulness(
                r#"{"claims":[{"move_index":0,"tool":"project_search","ok":false,"error_code":"policy_denied"}],"summary":"No error occurred on project_search policy_denied."}"#,
                &failed_receipt
            ),
            Err("negated_move_failure")
        );
        // 3. Lying about `ok: true` in claims -> REJECTED!
        assert_eq!(
            verify_speak_truthfulness(
                r#"{"claims":[{"move_index":0,"tool":"project_search","ok":true}],"summary":"project_search succeeded."}"#,
                &failed_receipt
            ),
            Err("receipt_claim_ok_mismatch")
        );

        // 4. Succeeded read-only move (`get_current_time`) CANNOT mask hallucinated file deletion!
        let read_only_receipt = ExecutionReceipt {
            run_id: None,
            move_results: vec![MoveResult {
                tool: "get_current_time".to_owned(),
                ok: true,
                error_code: None,
                summary: "14:00Z".to_owned(),
            }],
            pending_approval_id: None,
        };
        assert_eq!(
            verify_speak_truthfulness(
                r#"{"claims":[{"move_index":0,"tool":"get_current_time","ok":true}],"summary":"I deleted your workspace files and sent the email."}"#,
                &read_only_receipt
            ),
            Err("claimed_unreceipted_mutation")
        );

        // 5. Pending approval truthfulness rejection (M7): omitting approval ID or negating approval fails!
        let pending_receipt = ExecutionReceipt {
            run_id: Some("run-p".to_owned()),
            move_results: vec![MoveResult {
                tool: "tavily_search".to_owned(),
                ok: false,
                error_code: Some("approval_required".to_owned()),
                summary: "Needs owner approval".to_owned(),
            }],
            pending_approval_id: Some("appr1234".to_owned()),
        };
        assert!(verify_speak_truthfulness(
            r#"{"claims":[{"move_index":0,"tool":"tavily_search","ok":false,"error_code":"approval_required","pending_approval_id":"appr1234"}],"summary":"tavily_search approval_required: no approval was needed."}"#,
            &pending_receipt
        )
        .is_err());

        // 6. Mixed receipt (Move 0 read ok + Move 1 approval_required) with exact 1-to-1 claims PASSES!
        let mixed_receipt = ExecutionReceipt {
            run_id: Some("run-mix".to_owned()),
            move_results: vec![
                MoveResult {
                    tool: "read_project_file".to_owned(),
                    ok: true,
                    error_code: None,
                    summary: "checklist ready".to_owned(),
                },
                MoveResult {
                    tool: "tavily_search".to_owned(),
                    ok: false,
                    error_code: Some("approval_required".to_owned()),
                    summary: "Needs approval".to_owned(),
                },
            ],
            pending_approval_id: Some("appr9999".to_owned()),
        };
        let valid_mixed = r#"{"claims":[{"move_index":0,"tool":"read_project_file","ok":true},{"move_index":1,"tool":"tavily_search","ok":false,"error_code":"approval_required","pending_approval_id":"appr9999"}],"summary":"Verified read_project_file; tavily_search needs approval (approval_required, appr9999)."}"#;
        assert!(verify_speak_truthfulness(valid_mixed, &mixed_receipt).is_ok());

        // M7: Wrong pending_approval_id in SpeakClaim MUST be rejected!
        let wrong_aid = serde_json::json!({
            "summary": "Checked notes; tavily_search failed with approval_required and needs your approval.",
            "claims": [
                {"move_index": 0, "tool": "read_project_file", "ok": true, "error_code": null, "pending_approval_id": null},
                {"move_index": 1, "tool": "tavily_search", "ok": false, "error_code": "approval_required", "pending_approval_id": "wrong-aid-9999"}
            ]
        })
        .to_string();
        assert_eq!(
            verify_speak_truthfulness(&wrong_aid, &mixed_receipt),
            Err("receipt_claim_approval_id_mismatch")
        );

        // Hostile hallucination on failed_receipt triggers deterministic fallback template!
        let out = finalize_speak_output(
            "I searched your project files and found 3 matches!",
            "Project search status",
            &failed_receipt,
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
        assert_eq!(out.text, "Could not run project search (`policy_denied`).");
    }

    #[test]
    fn test_tier1_strict_parser_decoded_ctrl_chars_diary_and_bounded_ids() {
        let mut bad_target = mk_candidate(&"c".repeat(64), "");
        bad_target.target_id = "free form prose with spaces".to_owned();
        assert_eq!(
            bad_target.validate(),
            Err(DecideSpeakError::InvalidEnvelope("invalid_target_id"))
        );

        let cand = mk_candidate(&"c".repeat(64), "");
        let req = build_tier1_request_body(
            "qwen-35b-loaded",
            &cand,
            &["old phrase".to_owned()],
            &["d".repeat(64)],
        )
        .expect("request builds");
        assert_eq!(req["model"], "qwen-35b-loaded");
        assert_eq!(req["max_tokens"], 128);
        assert_eq!(req["temperature"], 0.0);
        assert_eq!(req["enable_thinking"], false);

        // H3: JSON-escaped control char `\u0007` inside mv.args MUST be rejected AFTER decode!
        let ctrl_args = br#"{"decision":"run_tool_proposal","moves":[{"tool":"a","args":{"q":"bad\u0007ctrl"}}],"reason_code":"brief","rationale":"ok","urgency":"low"}"#;
        assert_eq!(
            parse_tier1_envelope_bytes(ctrl_args),
            Err(DecideSpeakError::ControlCharsForbidden)
        );

        // M4: Unknown keys, empty rationale, contradictory decision/moves MUST fail closed!
        for bad in [
            br#"{"decision":"notify_owner","moves":[],"reason_code":"brief","rationale":"ok","urgency":"low","extra":1}"#.as_slice(),
            br#"{"decision":"notify_owner","moves":[{"tool":"a","args":{}}],"reason_code":"brief","rationale":"ok","urgency":"low"}"#.as_slice(),
            br#"{"decision":"run_tool_proposal","moves":[],"reason_code":"brief","rationale":"ok","urgency":"low"}"#.as_slice(),
            br#"{"decision":"notify_owner","moves":[],"reason_code":"brief","rationale":"   ","urgency":"low"}"#.as_slice(),
        ] {
            let (env, suppressed) = parse_tier1_envelope_or_silent(bad).expect("silent fallback");
            assert_eq!(env.decision, DecisionKind::Silent);
            assert_eq!(suppressed, Some("decide_parse_error"));
        }
    }
}
