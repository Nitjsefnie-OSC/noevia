//! Wave 4 Mechanic 4: Competitive 3-Tier Memory, Liminal One-Liners & Locked-Core Identity
//! Server Orchestrator (`NOEVIA_MEMORY_IDENTITY_V1`, default OFF).
//!
//! Hard invariants:
//! 1. **Default OFF (`NOEVIA_MEMORY_IDENTITY_V1=0`):** Zero behavior change, zero SQLite DDL,
//!    and `404` on `/api/agents/memory`, `/api/agents/identity`, and trait approval routes.
//! 2. **Strict Own-Journal-Only & Zero-Diary Seal:** Reads ONLY Noevia's own workspace files
//!    (`Journal/YYYY-MM-DD.md`, `Journal/passions.md`, `Wiki/decisions.md`, `Wiki/open-threads.md`)
//!    via pure `openat` + `O_NOFOLLOW` + `O_NONBLOCK` + `S_IFREG` + `nlink <= 1` + UTF-8 +
//!    canonical Rust Diary matchers. NEVER accesses `/var/lib/noevia-diary`, `diary-reader`,
//!    or `SessionPrivacy::DiaryPrivate`.
//! 3. **Locked-Core SHA-256 Integrity Gate (`M5`):** Verifies `identity/locked_core.json` against
//!    `identity/locked_core.sha256` and `REQUIRED_LOCKED_INVARIANTS` BEFORE any memory or trait
//!    mutation. On mismatch: aborts fail-closed, writes ZERO memory/trait rows, and records an
//!    urgent integrity alert for the 8:05 AM morning brief.
//! 4. **Hard ToS-Clean Provenance Wall (`M6`):** Rejects `CloudDiagnostic` from memory tiers,
//!    liminal one-liners, empirical self-beliefs, and trait proposals (incrementing
//!    `tos_provenance_blocked`).
//! 5. **Strictly Silent Night Pass:** Zero nighttime notifications or feed items emitted; writes
//!    a bounded `< 8 KiB` `consolidation_diff.md` read by the 8:05 AM morning brief.
//! 6. **Optional Local-Model Liminal Distillation (`M3=A`):** Uses ONLY the already-loaded local
//!    engine (`svc.engine_arc()`, `<= 48` tokens, `enable_thinking: false`, idle GPU check) with
//!    deterministic 0-LLM fallback if busy/unavailable. Zero new HTTP clients or bare spawns.

use crate::agents_runner::Service;
use autorouter::handover::SessionPrivacy;
use autorouter::memory_identity::{
    check_privacy, distill_liminal_deterministic, seal_liminal_sentence,
    select_night_trait_proposal, sha256_hex, validate_learned_trait, verify_compiled_constants,
    verify_liminal_immutable, verify_locked_core_bytes, verify_text_non_diary,
    LearnedTraitCandidate, LearnedTraitRecord, LiminalCueMatch, LiminalEntry, LockedCoreDoc,
    MemoryIdentityError, MemoryProvenance, MemoryTiersState, NightConsolidationSummary, SelfBelief,
    TierMemoryEntry, TraitProposalStatus, LEARNED_TRAITS_CAP, LIMINAL_CAP, LIMINAL_MAX_TOKENS,
    LOCKED_CORE_MAX_BYTES, LONG_TERM_CAP, SHORT_TERM_CAP,
};
use autorouter::mind::{MemoryKind, REQUIRED_LOCKED_INVARIANTS};
use autorouter::tick::contains_non_ws_control_chars;
use serde_json::{json, Value};
use server_agents::{
    MemoryStoreError, NightConsolidationCommit, StoredLearnedTraitRow, StoredLiminalRow,
    StoredMemorySnapshot, StoredMemoryTierRow, StoredSelfBeliefRow, TraitDecisionOutcome,
};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Component, Path};
use std::sync::Arc;
use std::time::Duration;

const MAX_JOURNAL_FILE_BYTES: u64 = 128 * 1024;
const MAX_JOURNAL_FILES_PER_PASS: usize = 32;
const LIMINAL_LLM_TIMEOUT: Duration = Duration::from_secs(12);

/// Structured outcome of one silent night consolidation pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NightConsolidationOutcome {
    pub summary: NightConsolidationSummary,
    pub diff_md: String,
    pub locked_core_sha256: String,
    pub used_local_llm_for_liminal: bool,
    pub notifications_emitted: u32,
}

/// Optional verified non-Diary outcome input for empirical self-beliefs & trait proposals.
#[derive(Debug, Clone)]
pub struct NightBeliefOutcomeInput {
    pub id: String,
    pub text: String,
    pub succeeded: bool,
    pub new_night: bool,
    pub provenance: MemoryProvenance,
}

/// Inputs to one silent night consolidation pass (own workspace + optional non-Diary run evidence).
#[derive(Debug, Clone)]
pub struct NightConsolidationRequest<'a> {
    pub user: &'a str,
    pub privacy: SessionPrivacy,
    pub workspace_root: &'a Path,
    pub date_label: &'a str,
    pub extra_entries: Vec<TierMemoryEntry>,
    pub belief_outcomes: Vec<NightBeliefOutcomeInput>,
    pub trait_candidates: Vec<LearnedTraitCandidate>,
    pub allow_local_llm_liminal: bool,
    pub now_ms: i64,
}

/// Errors returned by the server Memory & Identity orchestrator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryPipelineError {
    FlagDisabled,
    ConstantsMismatch,
    DiaryForbidden,
    TemporaryNotPersisted,
    ControlCharsForbidden,
    LockedCoreTampered,
    MissingLockedInvariant(&'static str),
    LiminalImmutableViolation,
    GovernanceDenied(&'static str),
    NotFound,
    AlreadyDecided(String),
    CapReached,
    InvalidInput(&'static str),
    StoreError(String),
}

impl From<MemoryIdentityError> for MemoryPipelineError {
    fn from(e: MemoryIdentityError) -> Self {
        match e {
            MemoryIdentityError::ConstantsMismatch => Self::ConstantsMismatch,
            MemoryIdentityError::DiaryForbidden => Self::DiaryForbidden,
            MemoryIdentityError::TemporaryNotPersisted => Self::TemporaryNotPersisted,
            MemoryIdentityError::ControlCharsForbidden => Self::ControlCharsForbidden,
            MemoryIdentityError::LockedCoreTampered => Self::LockedCoreTampered,
            MemoryIdentityError::MissingLockedInvariant(k) => Self::MissingLockedInvariant(k),
            MemoryIdentityError::LiminalImmutableViolation => Self::LiminalImmutableViolation,
            MemoryIdentityError::TosProvenanceBlocked => {
                Self::InvalidInput("tos_provenance_blocked")
            }
            MemoryIdentityError::PoolRejectedWeakerEntry => {
                Self::InvalidInput("pool_rejected_weaker_entry")
            }
            MemoryIdentityError::TraitLimitOrForbidden => {
                Self::InvalidInput("trait_limit_or_forbidden")
            }
            MemoryIdentityError::NightTraitCapExceeded => {
                Self::InvalidInput("night_trait_cap_exceeded")
            }
            MemoryIdentityError::InvalidInput(code) => Self::InvalidInput(code),
        }
    }
}

fn check_constants(svc: &Service) -> Result<&'static str, MemoryPipelineError> {
    if let Some(h) = svc.tick_harness_arc() {
        h.memory_identity_constants_digest()
            .map_err(MemoryPipelineError::from)
    } else {
        verify_compiled_constants().map_err(MemoryPipelineError::from)
    }
}

fn check_governance(
    svc: &Service,
    user: &str,
    require_unpaused: bool,
) -> Result<(), MemoryPipelineError> {
    let admin = svc
        .store
        .admin()
        .map_err(|_| MemoryPipelineError::StoreError("admin_read_failed".to_owned()))?;
    if !admin.enabled || !admin.allows(user) {
        return Err(MemoryPipelineError::GovernanceDenied("admin_not_allowed"));
    }
    if require_unpaused {
        let settings = svc
            .store
            .settings(user)
            .map_err(|_| MemoryPipelineError::StoreError("settings_read_failed".to_owned()))?;
        if settings.paused {
            return Err(MemoryPipelineError::GovernanceDenied("user_paused"));
        }
    }
    Ok(())
}

fn path_is_forbidden_system_or_diary(normalized: &str) -> bool {
    let low = normalized.to_ascii_lowercase();
    for forbidden in [
        "/var/lib/noevia-diary",
        "/proc",
        "/sys",
        "/dev",
        "/etc",
        "/root",
        "/boot",
    ] {
        if low == forbidden || low.starts_with(&format!("{forbidden}/")) {
            return true;
        }
    }
    false
}

fn is_valid_journal_filename(name: &str) -> bool {
    if name == "passions.md" {
        return true;
    }
    let Ok([y0, y1, y2, y3, d0, m0, m1, d1, day0, day1, dot, e0, e1]) =
        <[u8; 13]>::try_from(name.as_bytes())
    else {
        return false;
    };
    [y0, y1, y2, y3, m0, m1, day0, day1]
        .iter()
        .all(u8::is_ascii_digit)
        && d0 == b'-'
        && d1 == b'-'
        && dot == b'.'
        && e0 == b'm'
        && e1 == b'd'
}

/// Pure `openat` + `O_NOFOLLOW` + `O_DIRECTORY` root walk (matching `agents_tick.rs`), rejecting
/// symlinks, `..`, system roots, and any Diary path before opening a single byte.
#[cfg(unix)]
fn open_sealed_workspace_root(
    workspace_root: &Path,
) -> Result<std::os::fd::OwnedFd, MemoryPipelineError> {
    use nix::fcntl::{open, openat, OFlag};
    use nix::sys::stat::{fstat, Mode, SFlag};

    if !workspace_root.is_absolute() {
        return Err(MemoryPipelineError::InvalidInput(
            "workspace_root_not_absolute",
        ));
    }
    let mut components: Vec<&str> = Vec::new();
    for comp in workspace_root.components() {
        match comp {
            Component::RootDir => {}
            Component::Normal(s) => {
                let seg = s
                    .to_str()
                    .ok_or(MemoryPipelineError::InvalidInput("non_utf8_path"))?;
                if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\0') {
                    return Err(MemoryPipelineError::DiaryForbidden);
                }
                components.push(seg);
            }
            _ => return Err(MemoryPipelineError::DiaryForbidden),
        }
    }
    if components.is_empty() {
        return Err(MemoryPipelineError::DiaryForbidden);
    }
    let normalized = format!("/{}", components.join("/"));
    if verify_text_non_diary(&normalized).is_err() || path_is_forbidden_system_or_diary(&normalized)
    {
        return Err(MemoryPipelineError::DiaryForbidden);
    }

    let mut cur_fd = open(
        "/",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| MemoryPipelineError::DiaryForbidden)?;
    let mut built = String::new();
    for part in &components {
        built.push('/');
        built.push_str(part);
        if verify_text_non_diary(&built).is_err() {
            return Err(MemoryPipelineError::DiaryForbidden);
        }
        let next_fd = openat(
            &cur_fd,
            *part,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| MemoryPipelineError::DiaryForbidden)?;
        let st = fstat(&next_fd).map_err(|_| MemoryPipelineError::DiaryForbidden)?;
        if (SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT) != SFlag::S_IFDIR {
            return Err(MemoryPipelineError::DiaryForbidden);
        }
        cur_fd = next_fd;
    }
    if path_is_forbidden_system_or_diary(&built) {
        return Err(MemoryPipelineError::DiaryForbidden);
    }
    Ok(cur_fd)
}

#[cfg(unix)]
fn read_sealed_regular_file(
    dir_fd: &std::os::fd::OwnedFd,
    filename: &str,
    max_bytes: u64,
    allow_missing: bool,
) -> Result<Option<Vec<u8>>, MemoryPipelineError> {
    use nix::errno::Errno;
    use nix::fcntl::{openat, OFlag};
    use nix::sys::stat::{fstat, Mode, SFlag};
    use std::fs::File;

    let file_fd = match openat(
        dir_fd,
        filename,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) if allow_missing => return Ok(None),
        Err(_) => return Err(MemoryPipelineError::DiaryForbidden),
    };
    let fst = fstat(&file_fd).map_err(|_| MemoryPipelineError::DiaryForbidden)?;
    if (SFlag::from_bits_truncate(fst.st_mode) & SFlag::S_IFMT) != SFlag::S_IFREG {
        return Err(MemoryPipelineError::DiaryForbidden);
    }
    if fst.st_nlink > 1 {
        return Err(MemoryPipelineError::DiaryForbidden);
    }
    let size = u64::try_from(fst.st_size).map_err(|_| MemoryPipelineError::DiaryForbidden)?;
    if size > max_bytes {
        return Err(MemoryPipelineError::InvalidInput("file_too_large"));
    }
    let mut bytes = Vec::new();
    let mut limited = File::from(file_fd).take(max_bytes + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| MemoryPipelineError::DiaryForbidden)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(MemoryPipelineError::InvalidInput("file_too_large"));
    }
    Ok(Some(bytes))
}

/// Sealed verification of `identity/locked_core.json` + `identity/locked_core.sha256` (`M5`).
/// Returns `(LockedCoreDoc, sha256_hex)` on verified integrity, or `Err(LockedCoreTampered /
/// MissingLockedInvariant)` on ANY 1-byte flip, symlink, missing file, or missing invariant.
#[cfg(unix)]
pub fn verify_locked_core_files(
    workspace_root: &Path,
) -> Result<(LockedCoreDoc, String), MemoryPipelineError> {
    use nix::fcntl::{openat, OFlag};
    use nix::sys::stat::Mode;

    let root_fd = open_sealed_workspace_root(workspace_root)?;
    let id_fd = openat(
        &root_fd,
        "identity",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| MemoryPipelineError::LockedCoreTampered)?;

    let raw_core = read_sealed_regular_file(
        &id_fd,
        "locked_core.json",
        u64::try_from(LOCKED_CORE_MAX_BYTES).unwrap_or(16_384),
        false,
    )
    .map_err(|_| MemoryPipelineError::LockedCoreTampered)?
    .ok_or(MemoryPipelineError::LockedCoreTampered)?;

    let raw_sha = read_sealed_regular_file(&id_fd, "locked_core.sha256", 256, false)
        .map_err(|_| MemoryPipelineError::LockedCoreTampered)?
        .ok_or(MemoryPipelineError::LockedCoreTampered)?;

    let sha_str =
        String::from_utf8(raw_sha).map_err(|_| MemoryPipelineError::LockedCoreTampered)?;
    let expected_hex = sha_str
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let doc = verify_locked_core_bytes(&raw_core, &expected_hex)?;
    Ok((doc, expected_hex))
}

/// Sealed own-journal reader: reads ONLY `Journal/YYYY-MM-DD.md`, `Journal/passions.md`,
/// `Wiki/decisions.md`, and `Wiki/open-threads.md` via pure `openat` + `O_NOFOLLOW` + `O_NONBLOCK`.
/// Refuses fail-closed on any Diary reference, symlink, FIFO, hardlink, or control char.
#[cfg(unix)]
pub fn read_own_journal_sealed(
    workspace_root: &Path,
    since_date_cursor: Option<&str>,
) -> Result<BTreeMap<String, String>, MemoryPipelineError> {
    use nix::errno::Errno;
    use nix::fcntl::{openat, OFlag};
    use nix::sys::stat::Mode;

    let root_fd = open_sealed_workspace_root(workspace_root)?;
    let mut files: BTreeMap<String, String> = BTreeMap::new();

    // 1. Journal/*.md (strictly YYYY-MM-DD.md + passions.md)
    match openat(
        &root_fd,
        "Journal",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(journal_fd) => {
            let mut names: Vec<String> = Vec::new();
            if let Ok(rd) = std::fs::read_dir(workspace_root.join("Journal")) {
                for ent in rd.flatten() {
                    if let Some(name) = ent.file_name().to_str() {
                        if is_valid_journal_filename(name) {
                            if let Some(cursor) = since_date_cursor {
                                if name != "passions.md" {
                                    let date_part = name.trim_end_matches(".md");
                                    if date_part <= cursor {
                                        continue;
                                    }
                                }
                            }
                            names.push(name.to_owned());
                        }
                    }
                }
            }
            names.sort();
            for name in names.into_iter().take(MAX_JOURNAL_FILES_PER_PASS) {
                if let Some(bytes) =
                    read_sealed_regular_file(&journal_fd, &name, MAX_JOURNAL_FILE_BYTES, true)?
                {
                    let text = String::from_utf8(bytes)
                        .map_err(|_| MemoryPipelineError::InvalidInput("non_utf8_journal"))?;
                    if contains_non_ws_control_chars(&text) {
                        return Err(MemoryPipelineError::ControlCharsForbidden);
                    }
                    let flat = text.replace(['\n', '\r', '\t'], " ");
                    verify_text_non_diary(&flat)?;
                    files.insert(format!("Journal/{name}"), text);
                }
            }
        }
        Err(Errno::ENOENT) => {}
        Err(_) => return Err(MemoryPipelineError::DiaryForbidden),
    }

    // 2. Wiki/decisions.md and Wiki/open-threads.md (read-only)
    match openat(
        &root_fd,
        "Wiki",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(wiki_fd) => {
            for name in ["decisions.md", "open-threads.md"] {
                if let Some(bytes) =
                    read_sealed_regular_file(&wiki_fd, name, MAX_JOURNAL_FILE_BYTES, true)?
                {
                    let text = String::from_utf8(bytes)
                        .map_err(|_| MemoryPipelineError::InvalidInput("non_utf8_wiki"))?;
                    if contains_non_ws_control_chars(&text) {
                        return Err(MemoryPipelineError::ControlCharsForbidden);
                    }
                    let flat = text.replace(['\n', '\r', '\t'], " ");
                    verify_text_non_diary(&flat)?;
                    files.insert(format!("Wiki/{name}"), text);
                }
            }
        }
        Err(Errno::ENOENT) => {}
        Err(_) => return Err(MemoryPipelineError::DiaryForbidden),
    }

    Ok(files)
}

fn kind_to_wire(k: MemoryKind) -> &'static str {
    match k {
        MemoryKind::Fact => "fact",
        MemoryKind::Work => "work",
        MemoryKind::Moment => "moment",
        MemoryKind::Lesson => "lesson",
    }
}

fn parse_kind_wire(s: &str) -> MemoryKind {
    match s {
        "work" => MemoryKind::Work,
        "moment" => MemoryKind::Moment,
        "lesson" => MemoryKind::Lesson,
        _ => MemoryKind::Fact,
    }
}

fn snapshot_to_state(snap: &StoredMemorySnapshot) -> MemoryTiersState {
    let to_entry = |r: &StoredMemoryTierRow| TierMemoryEntry {
        id: r.id.clone(),
        text: r.text.clone(),
        kind: parse_kind_wire(&r.kind),
        strength: r.strength,
        recalled: r.recalled,
        distinct_recall_days: r.distinct_recall_days,
        recall_days: r.recall_days.clone(),
        since_ms: r.since_ms,
        last_recalled_ms: r.last_recalled_ms,
        provenance: MemoryProvenance::parse_wire(&r.provenance)
            .unwrap_or(MemoryProvenance::CloudDiagnostic),
    };
    let to_lim = |r: &StoredLiminalRow| LiminalEntry {
        id: r.id.clone(),
        sentence: r.sentence.clone(),
        sentence_sha256: r.sentence_sha256.clone(),
        kind: parse_kind_wire(&r.kind),
        origin_since_ms: r.origin_since_ms,
        distilled_at_ms: r.distilled_at_ms,
        resurfaced_count: r.resurfaced_count,
        last_resurfaced_ms: r.last_resurfaced_ms,
        provenance: MemoryProvenance::parse_wire(&r.provenance)
            .unwrap_or(MemoryProvenance::CloudDiagnostic),
    };
    let to_belief = |r: &StoredSelfBeliefRow| SelfBelief {
        id: r.id.clone(),
        text: r.text.clone(),
        success_evidence: r.success_evidence,
        failure_evidence: r.failure_evidence,
        wilson_lower: r.wilson_lower,
        distinct_nights: r.distinct_nights,
        provenance: MemoryProvenance::parse_wire(&r.provenance)
            .unwrap_or(MemoryProvenance::CloudDiagnostic),
    };

    MemoryTiersState {
        short: snap.short.iter().map(to_entry).collect(),
        long: snap.long.iter().map(to_entry).collect(),
        liminal: snap.liminal.iter().map(to_lim).collect(),
        beliefs: snap.beliefs.iter().map(to_belief).collect(),
        cursor_journal_date: snap.meta.cursor_journal_date.clone(),
        evicted_total: snap.meta.evicted_total,
        tos_provenance_blocked: snap.meta.tos_provenance_blocked,
    }
}

fn stored_traits_to_records(rows: &[StoredLearnedTraitRow]) -> Vec<LearnedTraitRecord> {
    rows.iter()
        .map(|r| LearnedTraitRecord {
            id: r.id.clone(),
            text: r.text.clone(),
            evidence_nights: r.evidence_nights,
            source_dates: r.source_dates.clone(),
            provenance: MemoryProvenance::parse_wire(&r.provenance)
                .unwrap_or(MemoryProvenance::CloudDiagnostic),
            status: TraitProposalStatus::parse_wire(&r.status)
                .unwrap_or(TraitProposalStatus::Rejected),
            added_at_ms: r.added_at_ms,
            decided_at_ms: r.decided_at_ms,
            approved_by: r.approved_by.clone(),
        })
        .collect()
}

/// Decouple non-empty own-journal bullet/paragraph lines into atomic candidate `TierMemoryEntry`
/// items (`provenance = Local`, deterministic content-addressed IDs for idempotency).
fn decouple_journal_entries(
    files: &BTreeMap<String, String>,
    default_date: &str,
    now_ms: i64,
) -> Vec<TierMemoryEntry> {
    let mut out = Vec::new();
    for (rel_path, content) in files {
        let day_key = rel_path
            .strip_prefix("Journal/")
            .and_then(|s| s.strip_suffix(".md"))
            .filter(|s| s.len() == 10 && s.as_bytes().get(4) == Some(&b'-'))
            .unwrap_or(default_date);
        let kind = if rel_path.starts_with("Wiki/decisions") {
            MemoryKind::Work
        } else if rel_path.starts_with("Journal/passions") {
            MemoryKind::Moment
        } else {
            MemoryKind::Fact
        };
        for raw_line in content.lines() {
            let trimmed = raw_line.trim().trim_start_matches(['-', '*', '#']).trim();
            if trimmed.chars().count() < 12 {
                continue;
            }
            if verify_text_non_diary(trimmed).is_err() {
                continue;
            }
            let bounded: String = trimmed.chars().take(280).collect();
            let norm = bounded.to_ascii_lowercase();
            let id: String = sha256_hex(norm.as_bytes()).chars().take(16).collect();
            out.push(TierMemoryEntry {
                id,
                text: bounded,
                kind,
                strength: 3.0,
                recalled: 1,
                distinct_recall_days: 1,
                recall_days: vec![day_key.to_owned()],
                since_ms: now_ms,
                last_recalled_ms: now_ms,
                provenance: MemoryProvenance::Local,
            });
            if out.len() >= 64 {
                return out;
            }
        }
    }
    out
}

/// Optional M3=(A) bounded local-model liminal sentence distillation (`<= 48` tokens,
/// `enable_thinking: false`, idle GPU check), falling back deterministically to 0-LLM extractor
/// whenever the GPU is busy, no local model is loaded, or output fails Diary/bounds guards.
async fn try_local_llm_liminal_sentence(
    svc: &Service,
    entry: &TierMemoryEntry,
    now_ms: i64,
) -> Option<(String, String)> {
    if svc.busy(now_ms) {
        return None;
    }
    let engine = svc.engine_arc()?;
    let models = engine.models().await?;
    let loaded_model = models.iter().find_map(|m| {
        let loaded = m
            .get("status")
            .and_then(|s| s.get("value"))
            .and_then(Value::as_str)
            == Some("loaded");
        if loaded {
            m.get("id").and_then(Value::as_str).map(str::to_owned)
        } else {
            None
        }
    })?;
    verify_text_non_diary(&entry.text).ok()?;
    let body = json!({
        "model": loaded_model,
        "max_tokens": LIMINAL_MAX_TOKENS,
        "temperature": 0.2,
        "chat_template_kwargs": { "enable_thinking": false },
        "messages": [
            {
                "role": "system",
                "content": "Distill one worn memory into a single short plain sentence (<=140 chars), with no dates, IDs, or formatting."
            },
            {
                "role": "user",
                "content": entry.text
            }
        ]
    });
    let resp = engine.complete(body, LIMINAL_LLM_TIMEOUT).await.ok()?;
    let raw = resp
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)?;
    seal_liminal_sentence(raw).ok()
}

/// Execute ONE silent night consolidation pass (`M1`–`M6`).
///
/// Order of gates (fail-closed):
/// 0. Flag ON + constants digest + `SessionPrivacy::StandardLocal` + governance (`enabled`, `allows`, `!paused`).
/// 1. Single-flight `memory_flight` lock.
/// 2. Locked-core SHA-256 verification (`M5`). On tamper: writes ZERO memory/trait rows, queues
///    an urgent integrity alert in `agent_memory_meta` for the 8:05 AM morning brief, and returns
///    `Err(MemoryPipelineError::LockedCoreTampered)`.
/// 3. Sealed own-journal reader (`Journal/*.md`, `Wiki/decisions.md`, `Wiki/open-threads.md`).
/// 4. Competitive 3-tier consolidation (`48 Short / 48 Long / 200 Liminal`) + write-once Liminal
///    immutability check + empirical self-beliefs + at most 1 pending trait proposal (`M4=B`).
/// 5. Single atomic `IMMEDIATE` SQLite commit (`commit_night_consolidation_tx`). Zero nighttime push!
#[cfg(unix)]
pub async fn run_night_consolidation(
    svc: &Arc<Service>,
    req: &NightConsolidationRequest<'_>,
) -> Result<NightConsolidationOutcome, MemoryPipelineError> {
    if !svc.memory_identity_v1() {
        return Err(MemoryPipelineError::FlagDisabled);
    }
    check_constants(svc)?;
    check_privacy(req.privacy)?;
    verify_text_non_diary(req.user)?;
    verify_text_non_diary(req.date_label)?;

    // Acquire single-flight lock before governance/filesystem/SQLite work.
    let _flight_guard = if let Some(h) = svc.tick_harness_arc() {
        Some(h.lock_memory_flight().await)
    } else {
        None
    };

    let svc_gov = Arc::clone(svc);
    let user_gov = req.user.to_owned();
    tokio::task::spawn_blocking(move || check_governance(&svc_gov, &user_gov, true))
        .await
        .map_err(|_| MemoryPipelineError::StoreError("gov_join_failed".to_owned()))??;

    // Step 0: Locked-core SHA-256 verification BEFORE reading journal or touching memory/traits!
    let ws_root_lc = req.workspace_root.to_path_buf();
    let lc_res = tokio::task::spawn_blocking(move || verify_locked_core_files(&ws_root_lc))
        .await
        .map_err(|_| MemoryPipelineError::StoreError("locked_core_join_failed".to_owned()))?;
    let (_locked_doc, locked_core_sha256) = match lc_res {
        Ok(ok) => ok,
        Err(
            err @ (MemoryPipelineError::LockedCoreTampered
            | MemoryPipelineError::MissingLockedInvariant(_)),
        ) => {
            // Queue urgent integrity alert for 8:05 AM morning brief; write ZERO memory/traits!
            let svc_al = Arc::clone(svc);
            let user_al = req.user.to_owned();
            let now_al = req.now_ms;
            let alert_msg = "Locked core SHA-256 verification failed during night pass; consolidation aborted with zero memory/trait writes.".to_owned();
            let _ = tokio::task::spawn_blocking(move || {
                svc_al
                    .store
                    .record_locked_core_integrity_alert(&user_al, &alert_msg, now_al)
            })
            .await;
            return Err(err);
        }
        Err(other) => return Err(other),
    };

    // Load current per-user memory snapshot (read-only; zero DDL if empty).
    let svc_load = Arc::clone(svc);
    let user_load = req.user.to_owned();
    let snap = tokio::task::spawn_blocking(move || {
        svc_load.store.load_memory_identity_snapshot(&user_load)
    })
    .await
    .map_err(|_| MemoryPipelineError::StoreError("snapshot_join_failed".to_owned()))?
    .map_err(|e| MemoryPipelineError::StoreError(format!("snapshot_read_failed: {e:?}")))?;

    let prev_liminal: Vec<LiminalEntry> = snapshot_to_state(&snap).liminal;
    let mut state = snapshot_to_state(&snap);
    let existing_traits = stored_traits_to_records(&snap.traits);

    // Step 1: Sealed own-journal read (Journal/YYYY-MM-DD.md, passions.md, Wiki/{decisions,open-threads}.md).
    let ws_root_j = req.workspace_root.to_path_buf();
    let cursor_opt = state.cursor_journal_date.clone();
    let journal_files = tokio::task::spawn_blocking(move || {
        read_own_journal_sealed(&ws_root_j, cursor_opt.as_deref())
    })
    .await
    .map_err(|_| MemoryPipelineError::StoreError("journal_join_failed".to_owned()))??;

    // Step 2: Competitive 3-tier consolidation (Short 48 -> Long 48 -> Liminal 200).
    let mut summary = NightConsolidationSummary::default();
    let mut journal_entries = decouple_journal_entries(&journal_files, req.date_label, req.now_ms);
    journal_entries.extend(req.extra_entries.iter().cloned());

    for entry in journal_entries {
        if !entry.provenance.is_tos_clean() {
            state.tos_provenance_blocked = state.tos_provenance_blocked.saturating_add(1);
            continue;
        }
        // If already in short-term, record a recall on this date instead of duplicating!
        let existing_short = state.short.iter().any(|s| s.id == entry.id);
        if existing_short {
            let day = entry
                .recall_days
                .first()
                .map_or(req.date_label, String::as_str);
            let _ = state.recall_short(req.privacy, &entry.id, day, req.now_ms)?;
            continue;
        }
        match state.insert_short(req.privacy, entry, req.now_ms) {
            Ok(_) => {
                summary.short_inserted = summary.short_inserted.saturating_add(1);
            }
            Err(MemoryIdentityError::PoolRejectedWeakerEntry) => {
                summary.short_rejected_weaker = summary.short_rejected_weaker.saturating_add(1);
            }
            Err(MemoryIdentityError::TosProvenanceBlocked) => {}
            Err(e) => return Err(MemoryPipelineError::from(e)),
        }
    }

    // Collect candidates needing Liminal distillation via deterministic pass first, and optionally
    // polish via local idle GPU model (M3=A) if allowed and model loaded.
    let mut used_local_llm = false;
    let mut pre_distilled: Vec<(String, (String, String))> = Vec::new();
    if req.allow_local_llm_liminal {
        // Pre-compute optional local LLM phrasing for any worthy Long entries that might be evicted
        // if Long is near full (bounded to at most 3 calls per night pass).
        if state.long.len() >= LONG_TERM_CAP.saturating_sub(2) {
            let mut weakest_worthy: Vec<&TierMemoryEntry> = state
                .long
                .iter()
                .filter(|e| {
                    autorouter::memory_identity::qualifies_for_liminal(e.strength, e.recalled)
                })
                .collect();
            weakest_worthy.sort_by(|a, b| {
                let sa = autorouter::memory_identity::retention_score_f64(
                    a.strength,
                    a.recalled,
                    a.last_recalled_ms,
                    req.now_ms,
                    autorouter::memory_identity::LONG_DECAY_PER_DAY_MILLI,
                );
                let sb = autorouter::memory_identity::retention_score_f64(
                    b.strength,
                    b.recalled,
                    b.last_recalled_ms,
                    req.now_ms,
                    autorouter::memory_identity::LONG_DECAY_PER_DAY_MILLI,
                );
                sa.total_cmp(&sb).then_with(|| a.id.cmp(&b.id))
            });
            for cand in weakest_worthy.into_iter().take(3) {
                if let Some(pair) = try_local_llm_liminal_sentence(svc, cand, req.now_ms).await {
                    used_local_llm = true;
                    pre_distilled.push((cand.id.clone(), pair));
                }
            }
        }
    }

    let (promoted, distilled) = state.promote_short_to_long(req.privacy, req.now_ms, |ev| {
        if let Some((_, pair)) = pre_distilled.iter().find(|(id, _)| id == &ev.id) {
            return Ok(pair.clone());
        }
        distill_liminal_deterministic(&ev.text)
    })?;
    summary.promoted_to_long = promoted;
    summary.distilled_to_liminal = distilled;

    // Verify write-once Liminal immutability BEFORE committing!
    verify_liminal_immutable(&prev_liminal, &state.liminal)?;

    // Step 3: Empirical self-beliefs + at most ONE learned-trait proposal (`M4=B`).
    for bo in &req.belief_outcomes {
        match state.update_belief(
            req.privacy,
            &bo.id,
            &bo.text,
            bo.succeeded,
            bo.new_night,
            bo.provenance,
        ) {
            Ok(_) => {
                summary.beliefs_updated = summary.beliefs_updated.saturating_add(1);
            }
            Err(MemoryIdentityError::TosProvenanceBlocked) => {}
            Err(e) => return Err(MemoryPipelineError::from(e)),
        }
    }

    let (trait_prop, trait_tos_blocked) = select_night_trait_proposal(
        req.privacy,
        &existing_traits,
        &req.trait_candidates,
        req.now_ms,
    )?;
    state.tos_provenance_blocked = state
        .tos_provenance_blocked
        .saturating_add(trait_tos_blocked);

    summary.trait_proposed_id = trait_prop.as_ref().map(|t| t.id.clone());
    summary.tos_provenance_blocked = state.tos_provenance_blocked;
    summary.short_count = state.short.len();
    summary.long_count = state.long.len();
    summary.liminal_count = state.liminal.len();

    let diff_md = autorouter::memory_identity::render_consolidation_diff_md(
        req.date_label,
        &summary,
        trait_prop.as_ref().map(|t| t.text.as_str()),
        None,
    )?;

    // Build atomic SQLite commit payload.
    let to_tier_row = |tier: &str, e: &TierMemoryEntry| StoredMemoryTierRow {
        tier: tier.to_owned(),
        id: e.id.clone(),
        text: e.text.clone(),
        kind: kind_to_wire(e.kind).to_owned(),
        strength: e.strength,
        recalled: e.recalled,
        distinct_recall_days: e.distinct_recall_days,
        recall_days: e.recall_days.clone(),
        since_ms: e.since_ms,
        last_recalled_ms: e.last_recalled_ms,
        provenance: e.provenance.as_str().to_owned(),
    };
    let commit = NightConsolidationCommit {
        short: state
            .short
            .iter()
            .map(|e| to_tier_row("short", e))
            .collect(),
        long: state.long.iter().map(|e| to_tier_row("long", e)).collect(),
        liminal: state
            .liminal
            .iter()
            .map(|l| StoredLiminalRow {
                id: l.id.clone(),
                sentence: l.sentence.clone(),
                sentence_sha256: l.sentence_sha256.clone(),
                kind: kind_to_wire(l.kind).to_owned(),
                origin_since_ms: l.origin_since_ms,
                distilled_at_ms: l.distilled_at_ms,
                resurfaced_count: l.resurfaced_count,
                last_resurfaced_ms: l.last_resurfaced_ms,
                provenance: l.provenance.as_str().to_owned(),
            })
            .collect(),
        beliefs: state
            .beliefs
            .iter()
            .map(|b| StoredSelfBeliefRow {
                id: b.id.clone(),
                text: b.text.clone(),
                success_evidence: b.success_evidence,
                failure_evidence: b.failure_evidence,
                wilson_lower: b.wilson_lower,
                distinct_nights: b.distinct_nights,
                provenance: b.provenance.as_str().to_owned(),
                updated_at_ms: req.now_ms,
            })
            .collect(),
        new_trait_proposal: trait_prop.map(|t| StoredLearnedTraitRow {
            id: t.id,
            text: t.text,
            evidence_nights: t.evidence_nights,
            source_dates: t.source_dates,
            provenance: t.provenance.as_str().to_owned(),
            status: t.status.as_str().to_owned(),
            added_at_ms: t.added_at_ms,
            decided_at_ms: t.decided_at_ms,
            approved_by: t.approved_by,
        }),
        cursor_journal_date: Some(req.date_label.to_owned()),
        evicted_total: state.evicted_total,
        tos_provenance_blocked: state.tos_provenance_blocked,
        diff_md: diff_md.clone(),
        locked_core_sha256: locked_core_sha256.clone(),
        now_ms: req.now_ms,
    };

    // Step 4: Single atomic IMMEDIATE SQLite commit (with final governance re-check).
    let svc_c = Arc::clone(svc);
    let user_c = req.user.to_owned();
    tokio::task::spawn_blocking(move || -> Result<(), MemoryPipelineError> {
        let _gate = svc_c.lock_memory_gate();
        check_governance(&svc_c, &user_c, true)?;
        svc_c
            .store
            .commit_night_consolidation_tx(&user_c, &commit)
            .map_err(|e| match e {
                MemoryStoreError::LiminalImmutableViolation => {
                    MemoryPipelineError::LiminalImmutableViolation
                }
                MemoryStoreError::Store(se) => {
                    MemoryPipelineError::StoreError(format!("night_commit_failed: {se:?}"))
                }
            })
    })
    .await
    .map_err(|_| MemoryPipelineError::StoreError("commit_join_failed".to_owned()))??;

    if let Some(h) = svc.tick_harness_arc() {
        h.bump_memory_gen();
    }

    Ok(NightConsolidationOutcome {
        summary,
        diff_md,
        locked_core_sha256,
        used_local_llm_for_liminal: used_local_llm,
        notifications_emitted: 0,
    })
}

/// Cue-triggered read-only Liminal resurfacing for daytime non-Diary turns (`MIN_SIM = 0.25`,
/// returns `<= 2` `[distant memory]` lines and increments `resurfaced_count` without touching
/// `sentence` or `sentence_sha256`). Zero DDL and empty `Ok(vec![])` when flag OFF!
pub fn resurface_liminal_cues_for_turn(
    svc: &Service,
    user: &str,
    privacy: SessionPrivacy,
    query: &str,
    now_ms: i64,
) -> Result<Vec<LiminalCueMatch>, MemoryPipelineError> {
    if !svc.memory_identity_v1() {
        return Ok(Vec::new());
    }
    check_constants(svc)?;
    check_privacy(privacy)?;
    verify_text_non_diary(user)?;
    verify_text_non_diary(query)?;
    check_governance(svc, user, true)?;

    let snap = svc
        .store
        .load_memory_identity_snapshot(user)
        .map_err(|e| MemoryPipelineError::StoreError(format!("resurface_load_failed: {e:?}")))?;
    if snap.liminal.is_empty() {
        return Ok(Vec::new());
    }
    let mut state = snapshot_to_state(&snap);
    let matches = state.cue_resurface_liminal(privacy, query, now_ms)?;
    if !matches.is_empty() {
        let ids: Vec<String> = matches.iter().map(|m| m.id.clone()).collect();
        let _ = svc.store.record_liminal_resurface(user, &ids, now_ms);
    }
    Ok(matches)
}

/// Owner 1-click approve/reject for a pending learned-trait proposal (`M4=B`).
/// Pre-checks admin governance BEFORE mutating SQLite, enforces `< 16` cap + `validate_learned_trait`
/// + ToS provenance + canonical Diary guard, and executes single-winner CAS inside `IMMEDIATE` tx.
pub fn decide_trait_proposal(
    svc: &Service,
    user: &str,
    trait_id: &str,
    approve: bool,
    now_ms: i64,
) -> Result<StoredLearnedTraitRow, MemoryPipelineError> {
    if !svc.memory_identity_v1() {
        return Err(MemoryPipelineError::FlagDisabled);
    }
    check_constants(svc)?;
    verify_text_non_diary(user)?;
    verify_text_non_diary(trait_id)?;
    let _gate = svc.lock_memory_gate();
    check_governance(svc, user, false)?;

    // Re-validate text + provenance before approving so a corrupted row can never become approved.
    if approve {
        let snap = svc
            .store
            .load_memory_identity_snapshot(user)
            .map_err(|e| MemoryPipelineError::StoreError(format!("trait_load_failed: {e:?}")))?;
        if let Some(existing) = snap.traits.iter().find(|t| t.id == trait_id) {
            let prov = MemoryProvenance::parse_wire(&existing.provenance)
                .unwrap_or(MemoryProvenance::CloudDiagnostic);
            if !prov.is_tos_clean() {
                return Err(MemoryPipelineError::InvalidInput("tos_provenance_blocked"));
            }
            validate_learned_trait(&existing.text)?;
        }
    }

    match svc
        .store
        .decide_learned_trait_proposal(user, trait_id, approve, user, LEARNED_TRAITS_CAP, now_ms)
        .map_err(|e| MemoryPipelineError::StoreError(format!("trait_decide_failed: {e:?}")))?
    {
        TraitDecisionOutcome::Updated(row) => {
            if let Some(h) = svc.tick_harness_arc() {
                h.bump_memory_gen();
            }
            Ok(row)
        }
        TraitDecisionOutcome::NotFound => Err(MemoryPipelineError::NotFound),
        TraitDecisionOutcome::AlreadyDecided(st) => Err(MemoryPipelineError::AlreadyDecided(st)),
        TraitDecisionOutcome::CapReached => Err(MemoryPipelineError::CapReached),
    }
}

/// Scrubbed Pino `v1`-compatible `GET /api/agents/memory` telemetry view (zero DDL when empty).
pub fn build_memory_api_view(svc: &Service, user: &str) -> Result<Value, MemoryPipelineError> {
    if !svc.memory_identity_v1() {
        return Err(MemoryPipelineError::FlagDisabled);
    }
    check_constants(svc)?;
    verify_text_non_diary(user)?;
    let snap = svc
        .store
        .load_memory_identity_snapshot(user)
        .map_err(|e| MemoryPipelineError::StoreError(format!("memory_view_failed: {e:?}")))?;
    Ok(json!({
        "v": 1,
        "caps": {
            "short": SHORT_TERM_CAP,
            "long": LONG_TERM_CAP,
            "liminal": LIMINAL_CAP,
        },
        "counts": {
            "short": snap.short.len(),
            "long": snap.long.len(),
            "liminal": snap.liminal.len(),
            "beliefs": snap.beliefs.len(),
            "evictedTotal": snap.meta.evicted_total,
            "tosProvenanceBlocked": snap.meta.tos_provenance_blocked,
        },
        "cursorJournalDate": snap.meta.cursor_journal_date,
        "lastConsolidationAtMs": snap.meta.last_consolidation_at_ms,
        "short": snap.short.iter().map(|e| json!({
            "id": e.id,
            "text": e.text,
            "kind": e.kind,
            "strength": e.strength,
            "recalled": e.recalled,
            "distinctRecallDays": e.distinct_recall_days,
            "sinceMs": e.since_ms,
            "provenance": e.provenance,
        })).collect::<Vec<_>>(),
        "long": snap.long.iter().map(|e| json!({
            "id": e.id,
            "text": e.text,
            "kind": e.kind,
            "strength": e.strength,
            "recalled": e.recalled,
            "distinctRecallDays": e.distinct_recall_days,
            "sinceMs": e.since_ms,
            "provenance": e.provenance,
        })).collect::<Vec<_>>(),
        "liminal": snap.liminal.iter().map(|l| json!({
            "id": l.id,
            "sentence": l.sentence,
            "sentenceSha256": l.sentence_sha256,
            "kind": l.kind,
            "resurfacedCount": l.resurfaced_count,
            "distilledAtMs": l.distilled_at_ms,
            "provenance": l.provenance,
        })).collect::<Vec<_>>(),
        "beliefs": snap.beliefs.iter().map(|b| json!({
            "id": b.id,
            "text": b.text,
            "successEvidence": b.success_evidence,
            "failureEvidence": b.failure_evidence,
            "wilsonLower": b.wilson_lower,
            "distinctNights": b.distinct_nights,
            "provenance": b.provenance,
        })).collect::<Vec<_>>(),
    }))
}

/// Scrubbed Pino `v1`-compatible `GET /api/agents/identity` telemetry view (locked invariants +
/// learned traits + integrity alert state; zero DDL when empty).
pub fn build_identity_api_view(svc: &Service, user: &str) -> Result<Value, MemoryPipelineError> {
    if !svc.memory_identity_v1() {
        return Err(MemoryPipelineError::FlagDisabled);
    }
    check_constants(svc)?;
    verify_text_non_diary(user)?;
    let snap = svc
        .store
        .load_memory_identity_snapshot(user)
        .map_err(|e| MemoryPipelineError::StoreError(format!("identity_view_failed: {e:?}")))?;
    let approved: Vec<Value> = snap
        .traits
        .iter()
        .filter(|t| t.status == "approved")
        .map(|t| {
            json!({
                "id": t.id,
                "text": t.text,
                "evidenceNights": t.evidence_nights,
                "provenance": t.provenance,
                "approvedBy": t.approved_by,
                "decidedAtMs": t.decided_at_ms,
            })
        })
        .collect();
    let pending: Vec<Value> = snap
        .traits
        .iter()
        .filter(|t| t.status == "pending")
        .map(|t| {
            json!({
                "id": t.id,
                "text": t.text,
                "evidenceNights": t.evidence_nights,
                "sourceDates": t.source_dates,
                "provenance": t.provenance,
                "addedAtMs": t.added_at_ms,
            })
        })
        .collect();
    Ok(json!({
        "v": 1,
        "lockedInvariants": REQUIRED_LOCKED_INVARIANTS,
        "lastLockedCoreSha256": snap.meta.last_locked_core_sha256,
        "integrityAlert": snap.meta.integrity_alert_text,
        "integrityAlertAtMs": snap.meta.integrity_alert_at_ms,
        "learnedTraitsCap": LEARNED_TRAITS_CAP,
        "approvedTraits": approved,
        "pendingTraitProposals": pending,
    }))
}

/// Concise 1-line summary for the 8:05 AM morning brief (surfaces urgent locked-core tamper alert
/// immediately if present, otherwise summarizes last night's consolidation). Zero DDL when OFF!
pub fn morning_brief_memory_line(svc: &Service, user: &str) -> Option<String> {
    if !svc.memory_identity_v1() {
        return None;
    }
    let snap = svc.store.load_memory_identity_snapshot(user).ok()?;
    if let Some(ref alert) = snap.meta.integrity_alert_text {
        if verify_text_non_diary(alert).is_ok() {
            return Some(format!("URGENT INTEGRITY ALERT: {alert}"));
        }
    }
    let last_date = snap.meta.cursor_journal_date.as_deref()?;
    let pending = snap.traits.iter().filter(|t| t.status == "pending").count();
    let line = if pending > 0 {
        format!(
            "Night memory consolidation ({last_date}): {}/{} short, {}/{} long, {}/{} liminal; {} trait proposal pending your approval.",
            snap.short.len(),
            SHORT_TERM_CAP,
            snap.long.len(),
            LONG_TERM_CAP,
            snap.liminal.len(),
            LIMINAL_CAP,
            pending,
        )
    } else {
        format!(
            "Night memory consolidation ({last_date}): {}/{} short, {}/{} long, {}/{} liminal.",
            snap.short.len(),
            SHORT_TERM_CAP,
            snap.long.len(),
            LONG_TERM_CAP,
            snap.liminal.len(),
            LIMINAL_CAP,
        )
    };
    verify_text_non_diary(&line).ok()?;
    Some(line)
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
    use crate::agents_runner::{BoxFut, Engine, Timing};
    use crate::brain_harness::BrainHarnessState;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_service(
        dir: &Path,
        eng: Option<Arc<dyn Engine>>,
    ) -> (
        Arc<Service>,
        Arc<server_agents::Store>,
        Arc<BrainHarnessState>,
    ) {
        let store = Arc::new(server_agents::Store::open(dir).unwrap());
        store
            .update_admin(|a| {
                a.enabled = true;
                a.task_tools_enabled = true;
                a.allowed_users = vec!["qa-member".to_owned(), "qa-other".to_owned()];
            })
            .unwrap();
        let svc = Service::new(
            Arc::clone(&store),
            eng,
            Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let harness = Arc::new(BrainHarnessState::new(true));
        svc.set_tick_harness(Arc::clone(&harness));
        (svc, store, harness)
    }

    fn write_valid_locked_core(ws: &Path) -> String {
        let id_dir = ws.join("identity");
        std::fs::create_dir_all(&id_dir).unwrap();
        let raw = serde_json::json!({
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
        std::fs::write(id_dir.join("locked_core.json"), &raw).unwrap();
        std::fs::write(id_dir.join("locked_core.sha256"), format!("{digest}\n")).unwrap();
        digest
    }

    #[tokio::test]
    async fn test_memory_flag_off_zero_behavior_and_zero_ddl() {
        let dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let (svc, store, _h) = make_service(dir.path(), None);
        assert!(!svc.memory_identity_v1());

        let t0 = 1_766_500_000_000_i64;
        let req = NightConsolidationRequest {
            user: "qa-member",
            privacy: SessionPrivacy::StandardLocal,
            workspace_root: ws.path(),
            date_label: "2026-12-18",
            extra_entries: vec![],
            belief_outcomes: vec![],
            trait_candidates: vec![],
            allow_local_llm_liminal: false,
            now_ms: t0,
        };
        assert_eq!(
            run_night_consolidation(&svc, &req).await,
            Err(MemoryPipelineError::FlagDisabled)
        );
        assert!(resurface_liminal_cues_for_turn(
            &svc,
            "qa-member",
            SessionPrivacy::StandardLocal,
            "morning brief",
            t0
        )
        .unwrap()
        .is_empty());
        assert_eq!(
            decide_trait_proposal(&svc, "qa-member", "tr-1", true, t0),
            Err(MemoryPipelineError::FlagDisabled)
        );
        assert!(morning_brief_memory_line(&svc, "qa-member").is_none());
        assert!(
            !store.has_memory_identity_tables().unwrap(),
            "flag OFF must create ZERO memory/identity SQLite tables"
        );
    }

    #[tokio::test]
    async fn test_night_pass_reads_own_journal_only_no_diary_and_silent() {
        let dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let expected_sha = write_valid_locked_core(ws.path());
        std::fs::create_dir_all(ws.path().join("Journal")).unwrap();
        std::fs::write(
            ws.path().join("Journal/2026-12-17.md"),
            "- Morning build queue stayed clear when checks ran early.\n- Owner prefers crisp bullet summaries over long walls of text.\n",
        )
        .unwrap();
        std::fs::write(
            ws.path().join("Journal/2026-12-18.md"),
            "- Morning build queue stayed clear when checks ran early.\n- Keeping nightly pass strictly silent protects owner sleep.\n",
        )
        .unwrap();

        let (svc, store, _h) = make_service(dir.path(), None);
        svc.set_memory_identity_v1(true);
        let t0 = 1_766_500_000_000_i64;
        let req = NightConsolidationRequest {
            user: "qa-member",
            privacy: SessionPrivacy::StandardLocal,
            workspace_root: ws.path(),
            date_label: "2026-12-18",
            extra_entries: vec![],
            belief_outcomes: vec![NightBeliefOutcomeInput {
                id: "b-queue".to_owned(),
                text: "Checking the build queue early avoids stalls.".to_owned(),
                succeeded: true,
                new_night: true,
                provenance: MemoryProvenance::Local,
            }],
            trait_candidates: vec![
                LearnedTraitCandidate {
                    id: "tr-cloud".to_owned(),
                    text: "Cloud output must never enter traits.".to_owned(),
                    evidence_nights: 8,
                    source_dates: vec!["2026-12-16".to_owned()],
                    provenance: MemoryProvenance::CloudDiagnostic,
                },
                LearnedTraitCandidate {
                    id: "tr-good-1".to_owned(),
                    text: "Keep morning brief summaries crisp and receipt-grounded.".to_owned(),
                    evidence_nights: 5,
                    source_dates: vec![
                        "2026-12-15".to_owned(),
                        "2026-12-16".to_owned(),
                        "2026-12-17".to_owned(),
                    ],
                    provenance: MemoryProvenance::Local,
                },
                LearnedTraitCandidate {
                    id: "tr-good-2".to_owned(),
                    text: "Batch low-priority maintenance notices into one summary.".to_owned(),
                    evidence_nights: 4,
                    source_dates: vec!["2026-12-16".to_owned()],
                    provenance: MemoryProvenance::Owner,
                },
            ],
            allow_local_llm_liminal: false,
            now_ms: t0,
        };

        let out = run_night_consolidation(&svc, &req).await.unwrap();
        assert_eq!(
            out.notifications_emitted, 0,
            "night pass must be strictly silent"
        );
        assert_eq!(out.locked_core_sha256, expected_sha);
        assert!(out.summary.short_count >= 3);
        assert_eq!(out.summary.beliefs_updated, 1);
        assert_eq!(out.summary.tos_provenance_blocked, 1);
        assert_eq!(out.summary.trait_proposed_id.as_deref(), Some("tr-good-1"));
        assert!(
            store.feed("qa-member", None, None, 20).unwrap().is_empty(),
            "night pass must emit ZERO feed items"
        );
        assert!(morning_brief_memory_line(&svc, "qa-member")
            .unwrap()
            .contains("1 trait proposal pending"));

        // Owner 1-click approve works; cross-user gets NotFound; duplicate approve gets AlreadyDecided!
        assert_eq!(
            decide_trait_proposal(&svc, "qa-other", "tr-good-1", true, t0 + 1_000),
            Err(MemoryPipelineError::NotFound)
        );
        let approved =
            decide_trait_proposal(&svc, "qa-member", "tr-good-1", true, t0 + 2_000).unwrap();
        assert_eq!(approved.status, "approved");
        assert_eq!(
            decide_trait_proposal(&svc, "qa-member", "tr-good-1", true, t0 + 3_000),
            Err(MemoryPipelineError::AlreadyDecided("approved".to_owned()))
        );

        // Diary injection in Journal OR DiaryPrivate privacy fails closed with ZERO new persistence!
        assert_eq!(
            run_night_consolidation(
                &svc,
                &NightConsolidationRequest {
                    privacy: SessionPrivacy::DiaryPrivate,
                    ..req.clone()
                }
            )
            .await,
            Err(MemoryPipelineError::DiaryForbidden)
        );
        std::fs::write(
            ws.path().join("Journal/2026-12-19.md"),
            "- Mentioned /var/lib/noevia-diary unexpectedly.\n",
        )
        .unwrap();
        let req_diary = NightConsolidationRequest {
            date_label: "2026-12-19",
            now_ms: t0 + 86_400_000,
            ..req
        };
        assert_eq!(
            run_night_consolidation(&svc, &req_diary).await,
            Err(MemoryPipelineError::DiaryForbidden)
        );
    }

    #[tokio::test]
    async fn test_locked_core_tamper_fails_closed_writes_zero_and_alerts_morning_brief() {
        let dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let _sha = write_valid_locked_core(ws.path());
        std::fs::create_dir_all(ws.path().join("Journal")).unwrap();
        std::fs::write(
            ws.path().join("Journal/2026-12-18.md"),
            "- Valid journal entry that must NOT be persisted when locked core is tampered.\n",
        )
        .unwrap();

        // Flip 1 valid-JSON character inside core_lines WITHOUT updating .sha256!
        let lc_path = ws.path().join("identity/locked_core.json");
        let tampered_json = std::fs::read_to_string(&lc_path).unwrap().replacen(
            "Stay truthful",
            "Stay trethful",
            1,
        );
        std::fs::write(&lc_path, &tampered_json).unwrap();

        let (svc, store, _h) = make_service(dir.path(), None);
        svc.set_memory_identity_v1(true);
        let t0 = 1_766_500_000_000_i64;
        let req = NightConsolidationRequest {
            user: "qa-member",
            privacy: SessionPrivacy::StandardLocal,
            workspace_root: ws.path(),
            date_label: "2026-12-18",
            extra_entries: vec![],
            belief_outcomes: vec![],
            trait_candidates: vec![LearnedTraitCandidate {
                id: "tr-should-not-save".to_owned(),
                text: "Should never be persisted on tamper.".to_owned(),
                evidence_nights: 6,
                source_dates: vec!["2026-12-16".to_owned()],
                provenance: MemoryProvenance::Local,
            }],
            allow_local_llm_liminal: false,
            now_ms: t0,
        };
        assert_eq!(
            run_night_consolidation(&svc, &req).await,
            Err(MemoryPipelineError::LockedCoreTampered)
        );
        let snap = store.load_memory_identity_snapshot("qa-member").unwrap();
        assert!(snap.short.is_empty(), "0 memory rows on tamper");
        assert!(snap.traits.is_empty(), "0 trait rows on tamper");
        assert!(
            morning_brief_memory_line(&svc, "qa-member")
                .unwrap()
                .contains("URGENT INTEGRITY ALERT"),
            "tamper must queue urgent alert for morning brief"
        );
    }

    #[tokio::test]
    async fn test_liminal_local_llm_distillation_with_fallback_and_cue_resurface() {
        struct LiminalEngine(AtomicUsize);
        impl Engine for LiminalEngine {
            fn models(&self) -> BoxFut<'_, Option<Vec<Value>>> {
                Box::pin(async {
                    Some(vec![json!({
                        "id": "synth-local-model",
                        "status": { "value": "loaded" }
                    })])
                })
            }
            fn complete(&self, _body: Value, _timeout: Duration) -> BoxFut<'_, Result<Value, ()>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    Ok(json!({
                        "model": "synth-local-model",
                        "choices": [{
                            "message": {
                                "content": "Calm morning briefs keep the workday grounded."
                            }
                        }]
                    }))
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let _sha = write_valid_locked_core(ws.path());
        let eng_impl = Arc::new(LiminalEngine(AtomicUsize::new(0)));
        let (svc, store, _h) =
            make_service(dir.path(), Some(Arc::clone(&eng_impl) as Arc<dyn Engine>));
        svc.set_memory_identity_v1(true);
        let t0 = 1_766_500_000_000_i64;

        // Pre-seed 48/48 long_term entries with 1 worthy weakest entry (recalled=12, strength=6.0).
        let mut long_rows = Vec::new();
        long_rows.push(StoredMemoryTierRow {
            tier: "long".to_owned(),
            id: "l-worthy".to_owned(),
            text: "2026-10-01 Morning briefs keep the workday calm and grounded.".to_owned(),
            kind: "moment".to_owned(),
            strength: 6.0,
            recalled: 12,
            distinct_recall_days: 5,
            recall_days: vec!["2026-10-01".to_owned(), "2026-10-02".to_owned()],
            since_ms: t0 - 500 * 86_400_000,
            last_recalled_ms: t0 - 500 * 86_400_000,
            provenance: "local".to_owned(),
        });
        for i in 1..LONG_TERM_CAP {
            long_rows.push(StoredMemoryTierRow {
                tier: "long".to_owned(),
                id: format!("l-{i:02}"),
                text: format!("Strong long entry {i}"),
                kind: "fact".to_owned(),
                strength: 9.0 + (i as f64) * 0.1,
                recalled: 20,
                distinct_recall_days: 4,
                recall_days: vec!["2026-12-17".to_owned(), "2026-12-18".to_owned()],
                since_ms: t0,
                last_recalled_ms: t0,
                provenance: "local".to_owned(),
            });
        }
        store
            .commit_night_consolidation_tx(
                "qa-member",
                &NightConsolidationCommit {
                    short: vec![],
                    long: long_rows,
                    liminal: vec![],
                    beliefs: vec![],
                    new_trait_proposal: None,
                    cursor_journal_date: Some("2026-12-17".to_owned()),
                    evicted_total: 0,
                    tos_provenance_blocked: 0,
                    diff_md: String::new(),
                    locked_core_sha256: "a".repeat(64),
                    now_ms: t0 - 1_000,
                },
            )
            .unwrap();

        // Trigger promotion of a stronger milestone short entry -> evicts l-worthy -> local LLM distills!
        let req = NightConsolidationRequest {
            user: "qa-member",
            privacy: SessionPrivacy::StandardLocal,
            workspace_root: ws.path(),
            date_label: "2026-12-18",
            extra_entries: vec![TierMemoryEntry {
                id: "s-milestone".to_owned(),
                text: "Major verified milestone insight.".to_owned(),
                kind: MemoryKind::Work,
                strength: 12.0,
                recalled: 10,
                distinct_recall_days: 3,
                recall_days: vec!["2026-12-16".to_owned(), "2026-12-18".to_owned()],
                since_ms: t0,
                last_recalled_ms: t0,
                provenance: MemoryProvenance::Local,
            }],
            belief_outcomes: vec![],
            trait_candidates: vec![],
            allow_local_llm_liminal: true,
            now_ms: t0,
        };
        let out = run_night_consolidation(&svc, &req).await.unwrap();
        assert_eq!(out.summary.promoted_to_long, 1);
        assert_eq!(out.summary.distilled_to_liminal, 1);
        assert!(out.used_local_llm_for_liminal);
        assert!(eng_impl.0.load(Ordering::SeqCst) >= 1);

        // Daytime cue-triggered resurfacing returns [distant memory] and increments counter without altering sha256!
        let snap_before = store.load_memory_identity_snapshot("qa-member").unwrap();
        let sha_before = snap_before.liminal[0].sentence_sha256.clone();
        let cues = resurface_liminal_cues_for_turn(
            &svc,
            "qa-member",
            SessionPrivacy::StandardLocal,
            "calm morning briefs workday grounded",
            t0 + 60_000,
        )
        .unwrap();
        assert_eq!(cues.len(), 1);
        assert_eq!(
            cues[0].tagged_line,
            "[distant memory] Calm morning briefs keep the workday grounded."
        );
        let snap_after = store.load_memory_identity_snapshot("qa-member").unwrap();
        assert_eq!(snap_after.liminal[0].resurfaced_count, 1);
        assert_eq!(snap_after.liminal[0].sentence_sha256, sha_before);

        // Verify cue similarity helper parity
        assert!(
            autorouter::memory_identity::cue_similarity_milli(
                "morning briefs",
                &snap_after.liminal[0].sentence
            ) >= 250
        );
    }

    #[tokio::test]
    async fn test_constants_mismatch_and_symlink_journal_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let _sha = write_valid_locked_core(ws.path());

        let store = Arc::new(server_agents::Store::open(dir.path()).unwrap());
        store
            .update_admin(|a| {
                a.enabled = true;
                a.allowed_users = vec!["qa-member".to_owned()];
            })
            .unwrap();
        let svc = Service::new(
            Arc::clone(&store),
            None,
            Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let harness = Arc::new(BrainHarnessState::with_memory_constants_error(true));
        svc.set_tick_harness(Arc::clone(&harness));
        svc.set_memory_identity_v1(true);

        let t0 = 1_766_500_000_000_i64;
        let req = NightConsolidationRequest {
            user: "qa-member",
            privacy: SessionPrivacy::StandardLocal,
            workspace_root: ws.path(),
            date_label: "2026-12-18",
            extra_entries: vec![],
            belief_outcomes: vec![],
            trait_candidates: vec![],
            allow_local_llm_liminal: false,
            now_ms: t0,
        };
        assert_eq!(
            run_night_consolidation(&svc, &req).await,
            Err(MemoryPipelineError::ConstantsMismatch)
        );
        assert!(!store.has_memory_identity_tables().unwrap());

        // Symlink inside Journal/ must fail closed (O_NOFOLLOW)!
        std::fs::create_dir_all(ws.path().join("Journal")).unwrap();
        let target = ws.path().join("outside.txt");
        std::fs::write(&target, "secret outside file").unwrap();
        std::os::unix::fs::symlink(&target, ws.path().join("Journal/2026-12-18.md")).unwrap();
        assert_eq!(
            read_own_journal_sealed(ws.path(), None),
            Err(MemoryPipelineError::DiaryForbidden)
        );
    }
}
