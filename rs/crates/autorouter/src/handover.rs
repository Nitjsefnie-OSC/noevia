//! Graceful Brain-Handover Protocol (`Context`, `Goals`, `Methods` outside KV cache).
//!
//! Applies to every model/mode switchover event (`Mode 1 <-> Mode 2`, `main <-> specialist`,
//! `specialist <-> specialist`, engine reload).
//!
//! Hard invariants:
//! 1. Persisted handover artifacts are Brain data: strictly `local_only = true` (enforced on
//!    construction, canonical SHA-256 digest, and custom deserialization).
//! 2. `DiaryPrivate` and `TemporaryNoRecord` (`record: false`) sessions are rejected at the API
//!    boundary and never persisted.
//! 3. `HandoverAudit` and telemetry carry strictly counts and enum codes — never prompt/goal/context text.
//! 4. Hydration rendering is UTF-8 char-safe and strictly bounded to `max_chars` (prevents 413 overflows).

use crate::types::ProjectContext;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Schema version for serialized `HandoverCheckpoint` envelopes.
pub const HANDOVER_SCHEMA_VERSION: u32 = 1;

/// Default maximum character budget for rendered hydration frames (~1,500 tokens).
pub const DEFAULT_HYDRATION_MAX_CHARS: usize = 6_000;

/// Maximum item counts and per-string character caps enforced on both `commit` and `load`.
pub const MAX_FACTS: usize = 24;
pub const MAX_FILE_REFS: usize = 24;
pub const MAX_DECISIONS: usize = 16;
pub const MAX_CONSTRAINTS: usize = 16;
pub const MAX_COMPLETED_GOALS: usize = 24;
pub const MAX_REMAINING_GOALS: usize = 24;
pub const MAX_CONVENTIONS: usize = 16;
pub const MAX_METHOD_IDS: usize = 16;
pub const MAX_FACT_CHARS: usize = 280;
pub const MAX_ITEM_CHARS: usize = 320;
pub const MAX_SUMMARY_CHARS: usize = 600;

/// Canonical privacy classification for Brain handover & mind persistence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionPrivacy {
    /// Normal local session eligible for local-only Brain handover & bounded mind persistence.
    StandardLocal,
    /// Diary/journal session: strictly local-only and FORBIDDEN from shared Brain persistence.
    DiaryPrivate,
    /// Temporary (`record: false`) session: zero persistence allowed.
    TemporaryNoRecord,
}

impl SessionPrivacy {
    /// Canonical fail-closed classifier matching Noevia production Diary and temporary markers.
    #[must_use]
    pub fn from_markers(
        project: &ProjectContext,
        has_diary_mention: bool,
        space_name: Option<&str>,
        project_id: Option<&str>,
        diary_journal: bool,
        record: bool,
    ) -> Self {
        let space_is_diary = space_name.is_some_and(is_diary_or_journal_marker);
        let project_is_diary = project_id.is_some_and(is_diary_or_journal_marker);
        if project.is_diary
            || project.is_diary_tainted
            || has_diary_mention
            || diary_journal
            || space_is_diary
            || project_is_diary
        {
            return Self::DiaryPrivate;
        }
        if !record {
            return Self::TemporaryNoRecord;
        }
        Self::StandardLocal
    }
}

fn is_diary_or_journal_marker(raw: &str) -> bool {
    policy_leaves::diary_scope::is_diary_or_journal_marker(raw)
}

/// Reason a brain-handover occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoverReason {
    Mode1ToMode2,
    Mode2ToMode1,
    MainToSpecialist,
    SpecialistToMain,
    SpecialistToSpecialist,
    EngineReload,
}

/// Counts-only error code for audit logs (never carries text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoverErrorCode {
    DiaryForbiddenInBrain,
    TemporaryNotPersisted,
    LocalOnlyViolation,
    BoundsExceeded,
    DigestMismatch,
    CorruptPayload,
    SchemaUnsupported,
    NotFound,
    StoreFailure,
}

/// Typed handover errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoverError {
    DiaryForbiddenInBrain,
    TemporaryNotPersisted,
    LocalOnlyViolation,
    BoundsExceeded(&'static str),
    DigestMismatch,
    CorruptPayload,
    SchemaUnsupported(u32),
    NotFound,
    StoreFailure(String),
}

impl HandoverError {
    #[must_use]
    pub const fn code(&self) -> HandoverErrorCode {
        match self {
            Self::DiaryForbiddenInBrain => HandoverErrorCode::DiaryForbiddenInBrain,
            Self::TemporaryNotPersisted => HandoverErrorCode::TemporaryNotPersisted,
            Self::LocalOnlyViolation => HandoverErrorCode::LocalOnlyViolation,
            Self::BoundsExceeded(_) => HandoverErrorCode::BoundsExceeded,
            Self::DigestMismatch => HandoverErrorCode::DigestMismatch,
            Self::CorruptPayload => HandoverErrorCode::CorruptPayload,
            Self::SchemaUnsupported(_) => HandoverErrorCode::SchemaUnsupported,
            Self::NotFound => HandoverErrorCode::NotFound,
            Self::StoreFailure(_) => HandoverErrorCode::StoreFailure,
        }
    }
}

impl std::fmt::Display for HandoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DiaryForbiddenInBrain => write!(f, "diary session forbidden in shared brain"),
            Self::TemporaryNotPersisted => write!(f, "temporary session cannot be persisted"),
            Self::LocalOnlyViolation => write!(f, "handover checkpoint must be local_only=true"),
            Self::BoundsExceeded(field) => write!(f, "handover bounds exceeded: {field}"),
            Self::DigestMismatch => write!(f, "handover checkpoint sha256 digest mismatch"),
            Self::CorruptPayload => write!(f, "handover checkpoint payload is malformed"),
            Self::SchemaUnsupported(v) => write!(f, "unsupported handover schema version: {v}"),
            Self::NotFound => write!(f, "handover checkpoint not found"),
            Self::StoreFailure(msg) => write!(f, "handover store failure: {msg}"),
        }
    }
}

impl std::error::Error for HandoverError {}

/// Single bounded context fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundedFact {
    pub key: String,
    pub value: String,
}

/// Separate Artifact 1: Important Context persisted outside KV cache.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ContextArtifact {
    pub facts: Vec<BoundedFact>,
    pub file_refs: Vec<String>,
    pub decisions: Vec<String>,
    pub constraints: Vec<String>,
}

/// Separate Artifact 2: Goals & remaining deliverables persisted outside KV cache.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GoalsArtifact {
    pub objective: String,
    pub completed: Vec<String>,
    pub remaining: Vec<String>,
    pub next_concrete_step: String,
}

/// Separate Artifact 3: Active Methods & conventions persisted outside KV cache.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MethodsArtifact {
    pub approach: String,
    pub conventions: Vec<String>,
    pub method_ids: Vec<String>,
}

/// Input payload for creating a handover checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoverInput {
    pub handover_id: String,
    pub session_id: String,
    pub reason: HandoverReason,
    pub created_utc_ms: u64,
    pub context: ContextArtifact,
    pub goals: GoalsArtifact,
    pub methods: MethodsArtifact,
}

fn deserialize_local_only_true<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let val = bool::deserialize(deserializer)?;
    if !val {
        return Err(serde::de::Error::custom(
            "handover checkpoint local_only must be true",
        ));
    }
    Ok(true)
}

/// Canonical subset hashed for SHA-256 integrity verification.
#[derive(Serialize)]
struct DigestPayload<'a> {
    schema_version: u32,
    local_only: bool,
    handover_id: &'a str,
    session_id: &'a str,
    reason: HandoverReason,
    created_utc_ms: u64,
    context: &'a ContextArtifact,
    goals: &'a GoalsArtifact,
    methods: &'a MethodsArtifact,
}

/// Versioned, integrity-protected handover checkpoint persisted outside KV cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverCheckpoint {
    pub schema_version: u32,
    #[serde(deserialize_with = "deserialize_local_only_true")]
    local_only: bool,
    pub handover_id: String,
    pub session_id: String,
    pub reason: HandoverReason,
    pub created_utc_ms: u64,
    pub context: ContextArtifact,
    pub goals: GoalsArtifact,
    pub methods: MethodsArtifact,
    pub sha256_hex: String,
}

impl HandoverCheckpoint {
    /// Returns true always for valid checkpoints (local-only invariant).
    #[must_use]
    pub const fn is_local_only(&self) -> bool {
        self.local_only
    }

    /// Build, validate bounds, and seal a new checkpoint with SHA-256 digest.
    pub fn seal(input: HandoverInput) -> Result<Self, HandoverError> {
        let mut ckpt = Self {
            schema_version: HANDOVER_SCHEMA_VERSION,
            local_only: true,
            handover_id: input.handover_id,
            session_id: input.session_id,
            reason: input.reason,
            created_utc_ms: input.created_utc_ms,
            context: input.context,
            goals: input.goals,
            methods: input.methods,
            sha256_hex: String::new(),
        };
        ckpt.validate_bounds()?;
        ckpt.sha256_hex = ckpt.compute_digest()?;
        Ok(ckpt)
    }

    /// Re-verify schema version, `local_only`, bounds, and SHA-256 digest (fail-closed).
    pub fn verify(&self) -> Result<(), HandoverError> {
        if self.schema_version != HANDOVER_SCHEMA_VERSION {
            return Err(HandoverError::SchemaUnsupported(self.schema_version));
        }
        if !self.local_only {
            return Err(HandoverError::LocalOnlyViolation);
        }
        self.validate_bounds()?;
        let expected = self.compute_digest()?;
        if self.sha256_hex != expected {
            return Err(HandoverError::DigestMismatch);
        }
        Ok(())
    }

    fn validate_bounds(&self) -> Result<(), HandoverError> {
        if self.handover_id.trim().is_empty() || self.handover_id.chars().count() > 128 {
            return Err(HandoverError::BoundsExceeded("handover_id"));
        }
        if self.session_id.trim().is_empty() || self.session_id.chars().count() > 128 {
            return Err(HandoverError::BoundsExceeded("session_id"));
        }
        if self.context.facts.len() > MAX_FACTS {
            return Err(HandoverError::BoundsExceeded("context.facts"));
        }
        for fact in &self.context.facts {
            if fact.key.chars().count() > 64 || fact.value.chars().count() > MAX_FACT_CHARS {
                return Err(HandoverError::BoundsExceeded("context.facts.entry"));
            }
        }
        check_vec_bounds(
            &self.context.file_refs,
            MAX_FILE_REFS,
            MAX_ITEM_CHARS,
            "context.file_refs",
        )?;
        check_vec_bounds(
            &self.context.decisions,
            MAX_DECISIONS,
            MAX_ITEM_CHARS,
            "context.decisions",
        )?;
        check_vec_bounds(
            &self.context.constraints,
            MAX_CONSTRAINTS,
            MAX_ITEM_CHARS,
            "context.constraints",
        )?;
        if self.goals.objective.chars().count() > MAX_SUMMARY_CHARS {
            return Err(HandoverError::BoundsExceeded("goals.objective"));
        }
        if self.goals.next_concrete_step.chars().count() > MAX_SUMMARY_CHARS {
            return Err(HandoverError::BoundsExceeded("goals.next_concrete_step"));
        }
        check_vec_bounds(
            &self.goals.completed,
            MAX_COMPLETED_GOALS,
            MAX_ITEM_CHARS,
            "goals.completed",
        )?;
        check_vec_bounds(
            &self.goals.remaining,
            MAX_REMAINING_GOALS,
            MAX_ITEM_CHARS,
            "goals.remaining",
        )?;
        if self.methods.approach.chars().count() > MAX_SUMMARY_CHARS {
            return Err(HandoverError::BoundsExceeded("methods.approach"));
        }
        check_vec_bounds(
            &self.methods.conventions,
            MAX_CONVENTIONS,
            MAX_ITEM_CHARS,
            "methods.conventions",
        )?;
        check_vec_bounds(
            &self.methods.method_ids,
            MAX_METHOD_IDS,
            128,
            "methods.method_ids",
        )?;
        Ok(())
    }

    fn compute_digest(&self) -> Result<String, HandoverError> {
        let payload = DigestPayload {
            schema_version: self.schema_version,
            local_only: self.local_only,
            handover_id: &self.handover_id,
            session_id: &self.session_id,
            reason: self.reason,
            created_utc_ms: self.created_utc_ms,
            context: &self.context,
            goals: &self.goals,
            methods: &self.methods,
        };
        let bytes =
            serde_json::to_vec(&payload).map_err(|e| HandoverError::StoreFailure(e.to_string()))?;
        let hash = Sha256::digest(&bytes);
        Ok(encode_hex_lower(&hash))
    }
}

fn check_vec_bounds(
    items: &[String],
    max_items: usize,
    max_chars: usize,
    field: &'static str,
) -> Result<(), HandoverError> {
    if items.len() > max_items {
        return Err(HandoverError::BoundsExceeded(field));
    }
    for s in items {
        if s.chars().count() > max_chars {
            return Err(HandoverError::BoundsExceeded(field));
        }
    }
    Ok(())
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: [char; 16] = [
        '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f',
    ];
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        let hi = usize::from(b >> 4);
        let lo = usize::from(b & 0x0f);
        if let Some(&c) = HEX.get(hi) {
            out.push(c);
        }
        if let Some(&c) = HEX.get(lo) {
            out.push(c);
        }
    }
    out
}

/// Strictly counts-only audit record for every handover commit/load (zero prompt/goal/context text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverAudit {
    pub handover_id: String,
    pub reason: HandoverReason,
    pub ok: bool,
    pub error_code: Option<HandoverErrorCode>,
    pub facts_count: usize,
    pub remaining_goals_count: usize,
    pub methods_count: usize,
    pub payload_bytes: usize,
    pub hydrated_chars: usize,
    pub at_utc_ms: u64,
}

/// Counts-only telemetry counters for `HandoverCoordinator`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverTelemetry {
    pub commits_ok: u64,
    pub commits_failed: u64,
    pub loads_ok: u64,
    pub loads_corrupt: u64,
    pub rejected_diary_total: u64,
    pub rejected_temporary_total: u64,
}

/// Injectable local persistence backend (crate has zero OS/FS/network calls).
pub trait HandoverStore {
    fn save_json(&mut self, handover_id: &str, json: &str) -> Result<(), String>;
    fn load_json(&self, handover_id: &str) -> Result<Option<String>, String>;
}

/// Deterministic in-memory store for unit tests and dry runs.
#[derive(Debug, Default, Clone)]
pub struct InMemoryHandoverStore {
    entries: BTreeMap<String, String>,
    pub fail_next_save: bool,
}

impl InMemoryHandoverStore {
    /// Test helper: tamper raw JSON to exercise fail-closed digest/deserialization checks.
    pub fn insert_raw_for_test(&mut self, handover_id: &str, raw_json: String) {
        self.entries.insert(handover_id.to_owned(), raw_json);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl HandoverStore for InMemoryHandoverStore {
    fn save_json(&mut self, handover_id: &str, json: &str) -> Result<(), String> {
        if self.fail_next_save {
            self.fail_next_save = false;
            return Err("simulated store write failure".to_owned());
        }
        self.entries.insert(handover_id.to_owned(), json.to_owned());
        Ok(())
    }

    fn load_json(&self, handover_id: &str) -> Result<Option<String>, String> {
        Ok(self.entries.get(handover_id).cloned())
    }
}

/// Coordinates privacy-checked, integrity-verified handover commits and hydrations.
#[derive(Debug, Default, Clone)]
pub struct HandoverCoordinator {
    pub telemetry: HandoverTelemetry,
}

impl HandoverCoordinator {
    /// Commit a handover checkpoint before unloading the outgoing model.
    pub fn commit<S: HandoverStore>(
        &mut self,
        store: &mut S,
        privacy: SessionPrivacy,
        input: HandoverInput,
    ) -> Result<(HandoverCheckpoint, HandoverAudit), HandoverError> {
        let handover_id = input.handover_id.clone();
        let reason = input.reason;
        let at_utc_ms = input.created_utc_ms;

        match privacy {
            SessionPrivacy::DiaryPrivate => {
                self.telemetry.rejected_diary_total =
                    self.telemetry.rejected_diary_total.saturating_add(1);
                return Err(HandoverError::DiaryForbiddenInBrain);
            }
            SessionPrivacy::TemporaryNoRecord => {
                self.telemetry.rejected_temporary_total =
                    self.telemetry.rejected_temporary_total.saturating_add(1);
                return Err(HandoverError::TemporaryNotPersisted);
            }
            SessionPrivacy::StandardLocal => {}
        }

        let ckpt = match HandoverCheckpoint::seal(input) {
            Ok(c) => c,
            Err(e) => {
                self.telemetry.commits_failed = self.telemetry.commits_failed.saturating_add(1);
                return Err(e);
            }
        };

        let json =
            serde_json::to_string(&ckpt).map_err(|e| HandoverError::StoreFailure(e.to_string()))?;
        let payload_bytes = json.len();

        if let Err(msg) = store.save_json(&handover_id, &json) {
            self.telemetry.commits_failed = self.telemetry.commits_failed.saturating_add(1);
            return Err(HandoverError::StoreFailure(msg));
        }

        self.telemetry.commits_ok = self.telemetry.commits_ok.saturating_add(1);
        let audit = HandoverAudit {
            handover_id,
            reason,
            ok: true,
            error_code: None,
            facts_count: ckpt.context.facts.len(),
            remaining_goals_count: ckpt.goals.remaining.len(),
            methods_count: ckpt.methods.method_ids.len(),
            payload_bytes,
            hydrated_chars: 0,
            at_utc_ms,
        };
        Ok((ckpt, audit))
    }

    /// Load, verify, and render a bounded hydration prefix for the incoming model.
    pub fn load_and_hydrate<S: HandoverStore>(
        &mut self,
        store: &S,
        privacy: SessionPrivacy,
        handover_id: &str,
        max_chars: usize,
        now_utc_ms: u64,
    ) -> Result<(HandoverCheckpoint, String, HandoverAudit), HandoverError> {
        match privacy {
            SessionPrivacy::DiaryPrivate => {
                self.telemetry.rejected_diary_total =
                    self.telemetry.rejected_diary_total.saturating_add(1);
                return Err(HandoverError::DiaryForbiddenInBrain);
            }
            SessionPrivacy::TemporaryNoRecord => {
                self.telemetry.rejected_temporary_total =
                    self.telemetry.rejected_temporary_total.saturating_add(1);
                return Err(HandoverError::TemporaryNotPersisted);
            }
            SessionPrivacy::StandardLocal => {}
        }

        let raw = store
            .load_json(handover_id)
            .map_err(HandoverError::StoreFailure)?
            .ok_or(HandoverError::NotFound)?;

        let payload_bytes = raw.len();
        let ckpt: HandoverCheckpoint = match serde_json::from_str(&raw) {
            Ok(c) => c,
            Err(err) => {
                self.telemetry.loads_corrupt = self.telemetry.loads_corrupt.saturating_add(1);
                if err.to_string().contains("local_only") {
                    return Err(HandoverError::LocalOnlyViolation);
                }
                return Err(HandoverError::CorruptPayload);
            }
        };

        if let Err(err) = ckpt.verify() {
            self.telemetry.loads_corrupt = self.telemetry.loads_corrupt.saturating_add(1);
            return Err(err);
        }

        let frame = render_hydration_frame(&ckpt, max_chars);
        let hydrated_chars = frame.chars().count();
        self.telemetry.loads_ok = self.telemetry.loads_ok.saturating_add(1);

        let audit = HandoverAudit {
            handover_id: ckpt.handover_id.clone(),
            reason: ckpt.reason,
            ok: true,
            error_code: None,
            facts_count: ckpt.context.facts.len(),
            remaining_goals_count: ckpt.goals.remaining.len(),
            methods_count: ckpt.methods.method_ids.len(),
            payload_bytes,
            hydrated_chars,
            at_utc_ms: now_utc_ms,
        };
        Ok((ckpt, frame, audit))
    }
}

/// Deterministically render a compact continuation frame strictly capped to `max_chars`
/// Unicode scalar values (UTF-8 safe, never panics or slices bytes, honors tiny/zero budgets).
#[must_use]
pub fn render_hydration_frame(ckpt: &HandoverCheckpoint, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    parts.push("[HANDOVER CONTEXT]".to_owned());
    if !ckpt.goals.objective.is_empty() {
        parts.push(format!("Objective: {}", ckpt.goals.objective));
    }
    if !ckpt.goals.next_concrete_step.is_empty() {
        parts.push(format!("Next step: {}", ckpt.goals.next_concrete_step));
    }
    if !ckpt.context.constraints.is_empty() {
        parts.push(format!(
            "Constraints: {}",
            ckpt.context.constraints.join("; ")
        ));
    }
    if !ckpt.goals.remaining.is_empty() {
        parts.push(format!("Remaining: {}", ckpt.goals.remaining.join("; ")));
    }
    if !ckpt.context.decisions.is_empty() {
        parts.push(format!("Decisions: {}", ckpt.context.decisions.join("; ")));
    }
    if !ckpt.context.facts.is_empty() {
        let joined: Vec<String> = ckpt
            .context
            .facts
            .iter()
            .map(|f| format!("{}={}", f.key, f.value))
            .collect();
        parts.push(format!("Facts: {}", joined.join("; ")));
    }
    if !ckpt.methods.approach.is_empty() {
        parts.push(format!("Approach: {}", ckpt.methods.approach));
    }
    if !ckpt.methods.conventions.is_empty() {
        parts.push(format!(
            "Conventions: {}",
            ckpt.methods.conventions.join("; ")
        ));
    }
    if !ckpt.methods.method_ids.is_empty() {
        parts.push(format!("Methods: {}", ckpt.methods.method_ids.join(", ")));
    }
    if !ckpt.context.file_refs.is_empty() {
        parts.push(format!("Files: {}", ckpt.context.file_refs.join(", ")));
    }

    let full = parts.join("\n");
    truncate_chars(&full, max_chars)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    if max_chars <= 3 {
        return s.chars().take(max_chars).collect();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_privacy_catches_normalised_diary_and_journal_lookalikes() {
        let proj = ProjectContext::default();
        for marker in [
            "diary",
            "Diary-notes",
            "\u{0085}Diary-notes",
            "\u{200B}Diary",
            "D\u{200B}iary",
            "\u{FF24}\u{FF29}\u{FF21}\u{FF32}\u{FF39}",
            "\u{FF44}iary",
            "D\u{0130}ARY",
            "\u{0085}Journal",
            "\u{200B}cowork-diary-extras",
        ] {
            assert_eq!(
                SessionPrivacy::from_markers(&proj, false, Some(marker), None, false, true),
                SessionPrivacy::DiaryPrivate,
                "space {marker:?}"
            );
            assert_eq!(
                SessionPrivacy::from_markers(&proj, false, None, Some(marker), false, true),
                SessionPrivacy::DiaryPrivate,
                "project {marker:?}"
            );
        }
        assert_eq!(
            SessionPrivacy::from_markers(&proj, false, Some("work-notes"), None, false, true),
            SessionPrivacy::StandardLocal
        );
    }
}
