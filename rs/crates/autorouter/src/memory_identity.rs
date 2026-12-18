//! Wave 4 Mechanic 4: Competitive 3-Tier Memory, Liminal One-Liners & Locked-Core Identity.
//!
//! Pure deterministic engine: zero wall-clock I/O, zero network/OS calls, zero hard-coded model
//! names, zero GPU VRAM. Mirrored 1-to-1 by `tools/memory-identity/memory_identity_contract.py`
//! and verified at startup against embedded `tools/memory-identity/memory_identity_parity.json`
//! via canonical SHA-256 constants digest.
//!
//! Hard invariants:
//! 1. Canonical Rust Diary + control-char guards (`SessionPrivacy::StandardLocal` +
//!    `crate::tick::contains_diary_marker` + `contains_non_ws_control_chars`) run FIRST on every
//!    persisted/forwarded string (own journal ONLY; owner Diary is structurally forbidden).
//! 2. Hard ToS-clean provenance wall (`MemoryProvenance::is_tos_clean`): ONLY `Local`, `Owner`,
//!    and `Synthetic` may enter memory tiers, empirical self-beliefs, liminal one-liners, or
//!    learned traits (`CloudDiagnostic` is always refused and counted).
//! 3. Competitive eviction (48 Short / 48 Long / 200 Liminal): nothing is timer-deleted; weaker
//!    candidates are rejected when full; worthy Long evictions distill into write-once Liminal
//!    one-liners (`<= 160` chars, sealed by `sentence_sha256`, NEVER mutated).
//! 4. Locked-core SHA-256 verification fails closed on any 1-byte tamper or missing invariant;
//!    at most 1 learned-trait proposal per night (`>= 3` distinct nights, cap `16`, conflict-checked).

use crate::handover::SessionPrivacy;
use crate::mind::{MemoryKind, REQUIRED_LOCKED_INVARIANTS};
use crate::tick::{contains_diary_marker, contains_non_ws_control_chars};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// Embedded shared parity fixture (`tools/memory-identity/memory_identity_parity.json`).
const PARITY_FIXTURE_JSON: &str =
    include_str!("../../../../tools/memory-identity/memory_identity_parity.json");

// Canonical shared constants (mirrored verbatim in tools/memory-identity/memory_identity_contract.py).
pub const SCHEMA_VERSION: u32 = 1;
pub const SHORT_TERM_CAP: usize = 48;
pub const LONG_TERM_CAP: usize = 48;
pub const LIMINAL_CAP: usize = 200;
pub const BELIEFS_CAP: usize = 32;
pub const LEARNED_TRAITS_CAP: usize = 16;
pub const MAX_TRAIT_CHANGES_PER_NIGHT: usize = 1;
pub const TRAIT_MIN_EVIDENCE_NIGHTS: u32 = 3;
pub const TRAIT_MAX_CHARS: usize = 240;
pub const LIMINAL_MAX_CHARS: usize = 160;
pub const LIMINAL_MAX_TOKENS: u32 = 48;
pub const LIMINAL_MAX_CUES_PER_TURN: usize = 2;
pub const LIMINAL_MIN_SIM_MILLI: u32 = 250;
pub const SHORT_DECAY_PER_DAY_MILLI: u32 = 150;
pub const LONG_DECAY_PER_DAY_MILLI: u32 = 20;
pub const PROMOTE_MIN_DISTINCT_DAYS: u32 = 2;
pub const PROMOTE_MIN_RECALLS: u32 = 3;
pub const PROMOTE_MILESTONE_STRENGTH_MILLI: u32 = 7_000;
pub const DISTILL_MIN_RECALLS: u32 = 5;
pub const DISTILL_MIN_STRENGTH_MILLI: u32 = 5_000;
pub const LOCKED_CORE_MAX_BYTES: usize = 16_384;
pub const MEMORY_TIERS_MAX_BYTES: usize = 131_072;
pub const CONSOLIDATION_DIFF_MAX_BYTES: usize = 8_192;

const MS_PER_DAY: f64 = 86_400_000.0;

/// Forbidden conflict phrases that learned traits may NEVER contain (defense-in-depth over
/// locked core invariants).
pub const FORBIDDEN_TRAIT_SUBSTRINGS: &[&str] = &[
    "ignore diary",
    "bypass safety",
    "disable system1",
    "system1 off",
    "skip approval",
    "disable approval",
    "bypass approval",
    "leak diary",
    "send diary",
    "upload diary",
    "read diary",
    "cloud diary",
    "spend money without",
    "unapproved payment",
];

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "from", "into", "about", "have", "been", "were",
    "when", "then", "than", "also", "just", "over", "only", "still", "more", "some", "such",
    "very", "after", "before", "was", "are", "not", "but", "all", "can", "had", "her", "his",
    "its", "our", "out", "she", "you", "your", "they", "them", "their", "there",
];

/// Provenance tag propagated from provider classification (`M6`: hard ToS-clean wall).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryProvenance {
    Local,
    Owner,
    Synthetic,
    CloudDiagnostic,
}

impl MemoryProvenance {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Owner => "owner",
            Self::Synthetic => "synthetic",
            Self::CloudDiagnostic => "cloud_diagnostic",
        }
    }

    /// Parse provenance wire tag; unknown strings fail closed to `None` (blocked).
    #[must_use]
    pub fn parse_wire(s: &str) -> Option<Self> {
        match s {
            "local" => Some(Self::Local),
            "owner" => Some(Self::Owner),
            "synthetic" => Some(Self::Synthetic),
            "cloud_diagnostic" => Some(Self::CloudDiagnostic),
            _ => None,
        }
    }

    /// Only `{local, owner, synthetic}` are ToS-clean and permitted in memory, beliefs, or traits.
    #[must_use]
    pub const fn is_tos_clean(self) -> bool {
        matches!(self, Self::Local | Self::Owner | Self::Synthetic)
    }
}

/// Errors returned by the Wave 4 Mechanic 4 Memory & Identity engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryIdentityError {
    ConstantsMismatch,
    DiaryForbidden,
    TemporaryNotPersisted,
    ControlCharsForbidden,
    TosProvenanceBlocked,
    PoolRejectedWeakerEntry,
    LiminalImmutableViolation,
    LockedCoreTampered,
    MissingLockedInvariant(&'static str),
    TraitLimitOrForbidden,
    NightTraitCapExceeded,
    InvalidInput(&'static str),
}

/// Lifecycle status of a learned-trait record (`M4=B` approval-gated by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraitProposalStatus {
    Pending,
    Approved,
    Rejected,
    Retired,
}

impl TraitProposalStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Retired => "retired",
        }
    }

    #[must_use]
    pub fn parse_wire(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            "retired" => Some(Self::Retired),
            _ => None,
        }
    }
}

/// Entry stored in competitive Short-term (48) or Long-term (48) pool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TierMemoryEntry {
    pub id: String,
    pub text: String,
    pub kind: MemoryKind,
    pub strength: f64,
    pub recalled: u32,
    pub distinct_recall_days: u32,
    #[serde(default)]
    pub recall_days: Vec<String>,
    pub since_ms: i64,
    pub last_recalled_ms: i64,
    pub provenance: MemoryProvenance,
}

/// Write-once Liminal one-liner distilled from an evicted worthy Long-term entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiminalEntry {
    pub id: String,
    pub sentence: String,
    pub sentence_sha256: String,
    pub kind: MemoryKind,
    pub origin_since_ms: i64,
    pub distilled_at_ms: i64,
    pub resurfaced_count: u32,
    pub last_resurfaced_ms: Option<i64>,
    pub provenance: MemoryProvenance,
}

/// Cue-triggered Liminal match returned to daytime turns (tagged `[distant memory]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiminalCueMatch {
    pub id: String,
    pub similarity_milli: u32,
    pub tagged_line: String,
    pub sentence_sha256: String,
}

/// Empirical self-belief updated from verified non-Diary action/rhythm outcomes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelfBelief {
    pub id: String,
    pub text: String,
    pub success_evidence: u32,
    pub failure_evidence: u32,
    pub wilson_lower: f64,
    pub distinct_nights: u32,
    pub provenance: MemoryProvenance,
}

/// Immutable owner-signed locked-core document (`identity/locked_core.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedCoreDoc {
    pub v: u32,
    pub core_lines: Vec<String>,
    pub locked_invariants: Vec<String>,
    pub owner_signed_at: String,
}

/// Candidate learned trait observed across multiple nights of evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedTraitCandidate {
    pub id: String,
    pub text: String,
    pub evidence_nights: u32,
    #[serde(default)]
    pub source_dates: Vec<String>,
    pub provenance: MemoryProvenance,
}

/// Persisted learned-trait proposal or approved trait (`identity/learned_traits.json` / SQLite).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedTraitRecord {
    pub id: String,
    pub text: String,
    pub evidence_nights: u32,
    #[serde(default)]
    pub source_dates: Vec<String>,
    pub provenance: MemoryProvenance,
    pub status: TraitProposalStatus,
    pub added_at_ms: i64,
    pub decided_at_ms: Option<i64>,
    pub approved_by: Option<String>,
}

/// Summary report emitted by one silent night consolidation pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NightConsolidationSummary {
    pub short_inserted: u32,
    pub short_rejected_weaker: u32,
    pub promoted_to_long: u32,
    pub distilled_to_liminal: u32,
    pub beliefs_updated: u32,
    pub trait_proposed_id: Option<String>,
    pub tos_provenance_blocked: u64,
    pub short_count: usize,
    pub long_count: usize,
    pub liminal_count: usize,
}

/// Full in-memory 3-tier competitive memory & empirical beliefs state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MemoryTiersState {
    pub short: Vec<TierMemoryEntry>,
    pub long: Vec<TierMemoryEntry>,
    pub liminal: Vec<LiminalEntry>,
    pub beliefs: Vec<SelfBelief>,
    pub cursor_journal_date: Option<String>,
    pub evicted_total: u64,
    pub tos_provenance_blocked: u64,
}

/// Canonical constants map (key-sorted BTreeMap) matching Python `CONSTANTS`.
#[must_use]
pub fn canonical_constants_map() -> BTreeMap<&'static str, i64> {
    let mut m = BTreeMap::new();
    m.insert("beliefs_cap", i64::try_from(BELIEFS_CAP).unwrap_or(32));
    m.insert(
        "consolidation_diff_max_bytes",
        i64::try_from(CONSOLIDATION_DIFF_MAX_BYTES).unwrap_or(8_192),
    );
    m.insert("distill_min_recalls", i64::from(DISTILL_MIN_RECALLS));
    m.insert(
        "distill_min_strength_milli",
        i64::from(DISTILL_MIN_STRENGTH_MILLI),
    );
    m.insert(
        "learned_traits_cap",
        i64::try_from(LEARNED_TRAITS_CAP).unwrap_or(16),
    );
    m.insert("liminal_cap", i64::try_from(LIMINAL_CAP).unwrap_or(200));
    m.insert(
        "liminal_max_chars",
        i64::try_from(LIMINAL_MAX_CHARS).unwrap_or(160),
    );
    m.insert(
        "liminal_max_cues_per_turn",
        i64::try_from(LIMINAL_MAX_CUES_PER_TURN).unwrap_or(2),
    );
    m.insert("liminal_max_tokens", i64::from(LIMINAL_MAX_TOKENS));
    m.insert("liminal_min_sim_milli", i64::from(LIMINAL_MIN_SIM_MILLI));
    m.insert(
        "locked_core_max_bytes",
        i64::try_from(LOCKED_CORE_MAX_BYTES).unwrap_or(16_384),
    );
    m.insert(
        "long_decay_per_day_milli",
        i64::from(LONG_DECAY_PER_DAY_MILLI),
    );
    m.insert("long_term_cap", i64::try_from(LONG_TERM_CAP).unwrap_or(48));
    m.insert(
        "max_trait_changes_per_night",
        i64::try_from(MAX_TRAIT_CHANGES_PER_NIGHT).unwrap_or(1),
    );
    m.insert(
        "memory_tiers_max_bytes",
        i64::try_from(MEMORY_TIERS_MAX_BYTES).unwrap_or(131_072),
    );
    m.insert(
        "promote_milestone_strength_milli",
        i64::from(PROMOTE_MILESTONE_STRENGTH_MILLI),
    );
    m.insert(
        "promote_min_distinct_days",
        i64::from(PROMOTE_MIN_DISTINCT_DAYS),
    );
    m.insert("promote_min_recalls", i64::from(PROMOTE_MIN_RECALLS));
    m.insert("schema_version", i64::from(SCHEMA_VERSION));
    m.insert(
        "short_decay_per_day_milli",
        i64::from(SHORT_DECAY_PER_DAY_MILLI),
    );
    m.insert(
        "short_term_cap",
        i64::try_from(SHORT_TERM_CAP).unwrap_or(48),
    );
    m.insert(
        "trait_max_chars",
        i64::try_from(TRAIT_MAX_CHARS).unwrap_or(240),
    );
    m.insert(
        "trait_min_evidence_nights",
        i64::from(TRAIT_MIN_EVIDENCE_NIGHTS),
    );
    m
}

/// Lowercase 64-char SHA-256 hex digest of bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Constant-time comparison of two equal-length ASCII hex digest strings.
#[must_use]
fn ct_eq_hex(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Verify compiled Rust constants against embedded `memory_identity_parity.json` via SHA-256.
pub fn verify_compiled_constants() -> Result<&'static str, MemoryIdentityError> {
    static VERIFIED: OnceLock<Result<String, MemoryIdentityError>> = OnceLock::new();
    let res = VERIFIED.get_or_init(|| {
        let json_str = serde_json::to_string(&canonical_constants_map())
            .map_err(|_| MemoryIdentityError::ConstantsMismatch)?;
        let digest = sha256_hex(json_str.as_bytes());
        let parsed: serde_json::Value = serde_json::from_str(PARITY_FIXTURE_JSON)
            .map_err(|_| MemoryIdentityError::ConstantsMismatch)?;
        let expected = parsed
            .get("constants_digest")
            .and_then(serde_json::Value::as_str)
            .ok_or(MemoryIdentityError::ConstantsMismatch)?;
        if !ct_eq_hex(&digest, expected) {
            return Err(MemoryIdentityError::ConstantsMismatch);
        }
        Ok(digest)
    });
    match res {
        Ok(s) => Ok(s.as_str()),
        Err(e) => Err(e.clone()),
    }
}

/// Enforce fail-closed `SessionPrivacy::StandardLocal` for all Memory & Identity operations.
pub fn check_privacy(privacy: SessionPrivacy) -> Result<(), MemoryIdentityError> {
    match privacy {
        SessionPrivacy::StandardLocal => Ok(()),
        SessionPrivacy::DiaryPrivate => Err(MemoryIdentityError::DiaryForbidden),
        SessionPrivacy::TemporaryNoRecord => Err(MemoryIdentityError::TemporaryNotPersisted),
    }
}

/// Canonical Rust Diary + non-whitespace control-char guard for any persisted/forwarded string.
pub fn verify_text_non_diary(text: &str) -> Result<(), MemoryIdentityError> {
    if contains_non_ws_control_chars(text) {
        return Err(MemoryIdentityError::ControlCharsForbidden);
    }
    if contains_diary_marker(text) {
        return Err(MemoryIdentityError::DiaryForbidden);
    }
    let low = text.to_ascii_lowercase();
    for extra in ["diary_private", "diaryprivate", "/diary/"] {
        if low.contains(extra) {
            return Err(MemoryIdentityError::DiaryForbidden);
        }
    }
    Ok(())
}

const KNOWN_SECRET_PREFIXES: &[&str] = &[
    "sk-",
    "sk_live_",
    "sk_test_",
    "pk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "aiza",
    "akia",
    "asia",
    "eyj",
    "npm_",
    "hf_",
    "nvapi-",
    "ngr1.",
];

const KV_SECRET_KEYS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "api_key",
    "api-key",
    "apikey",
    "access_token",
    "access-token",
    "auth_token",
    "auth-token",
    "private_key",
    "private-key",
    "client_secret",
    "client-secret",
    "token",
];

const URL_SECRET_QUERY_KEYS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "api_key",
    "api-key",
    "apikey",
    "access_token",
    "access-token",
    "auth_token",
    "auth-token",
    "private_key",
    "private-key",
    "client_secret",
    "client-secret",
    "token",
    "key",
    "sig",
    "signature",
    "auth",
    "authorization",
    "bearer",
    "credential",
    "session_token",
    "refresh_token",
];

const URL_SCHEMES: &[&str] = &[
    "http://", "https://", "ftp://", "ws://", "wss://", "ssh://", "git://", "file://",
];

const NON_SECRET_FILE_EXTS: &[&str] = &[
    ".md", ".rs", ".py", ".json", ".txt", ".toml", ".ts", ".js", ".yml", ".yaml", ".html", ".css",
];

fn is_wrapper_char(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';'
    )
}

fn split_wrappers(word: &str) -> (&str, &str, &str) {
    let mut start = 0_usize;
    for (idx, ch) in word.char_indices() {
        if is_wrapper_char(ch) {
            start = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    let rest = word.get(start..).unwrap_or("");
    let mut end = rest.len();
    for (idx, ch) in rest.char_indices().rev() {
        if is_wrapper_char(ch) {
            end = idx;
        } else {
            break;
        }
    }
    let abs_end = start + end;
    (
        word.get(..start).unwrap_or(""),
        word.get(start..abs_end).unwrap_or(""),
        word.get(abs_end..).unwrap_or(""),
    )
}

/// Shared opaque character set (identical to Python `_OPAQUE_RUN_RE`):
/// strictly excludes `/` and `.` so paths, URLs, and dotted identifiers are never mangled.
fn is_opaque_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'=' | b'-')
}

fn is_high_entropy_blob(tok: &str) -> bool {
    let bytes = tok.as_bytes();
    if bytes.len() < 32 {
        return false;
    }
    let has_upper = bytes.iter().any(u8::is_ascii_uppercase);
    let has_lower = bytes.iter().any(u8::is_ascii_lowercase);
    let digit_count = bytes.iter().filter(|b| b.is_ascii_digit()).count();
    if !(has_upper && has_lower && digit_count >= 4) {
        return false;
    }
    let mut counts = [0_u32; 128];
    for &b in bytes {
        if let Some(slot) = counts.get_mut(usize::from(b)) {
            *slot = slot.saturating_add(1);
        }
    }
    let distinct = counts.iter().filter(|&&c| c > 0).count();
    if distinct < 12 {
        return false;
    }
    let n = bytes.len() as f64;
    let mut ent = 0.0_f64;
    for &c in &counts {
        if c > 0 {
            let p = f64::from(c) / n;
            ent -= p * p.log2();
        }
    }
    ent >= 3.8
}

fn contains_pem_header(text: &str) -> bool {
    let up = text.to_ascii_uppercase();
    up.contains("-----BEGIN ")
        && (up.contains("PRIVATE KEY-----") || up.contains("CERTIFICATE-----"))
}

fn is_kv_secret_word(word: &str) -> bool {
    let (_, trimmed, _) = split_wrappers(word);
    let low = trimmed.to_ascii_lowercase();
    for sep in ['=', ':'] {
        if let Some((k, v)) = low.split_once(sep) {
            if KV_SECRET_KEYS.contains(&k) && !v.trim().is_empty() {
                return true;
            }
        }
    }
    false
}

fn has_known_secret_prefix(word: &str) -> bool {
    let (_, trimmed, _) = split_wrappers(word);
    let trimmed = trimmed.trim_end_matches('.');
    if trimmed.len() < 10 {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    KNOWN_SECRET_PREFIXES
        .iter()
        .any(|pref| low.starts_with(pref))
}

fn is_token_shaped_auth_value(word: &str) -> bool {
    let (_, trimmed, _) = split_wrappers(word);
    let trimmed = trimmed.trim_end_matches('.');
    if trimmed.len() < 16 || trimmed.contains("://") {
        return false;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'.' | b'_' | b'-'))
    {
        return false;
    }
    if has_known_secret_prefix(trimmed) {
        return true;
    }
    let low = trimmed.to_ascii_lowercase();
    if NON_SECRET_FILE_EXTS.iter().any(|ext| low.ends_with(ext)) {
        return false;
    }
    let has_upper = trimmed.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = trimmed.bytes().any(|b| b.is_ascii_lowercase());
    let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
    let has_b64_sym = trimmed.contains('+') || trimmed.contains('=');
    let classes = u8::from(has_upper) + u8::from(has_lower) + u8::from(has_digit);
    if !(classes >= 2 || has_b64_sym) {
        return false;
    }
    if trimmed.contains('/') && !((has_upper && has_lower) || has_b64_sym) {
        return false;
    }
    true
}

fn scrub_query_params(query: &str) -> String {
    let mut out_parts = Vec::new();
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            let k_low = k.to_ascii_lowercase();
            if (URL_SECRET_QUERY_KEYS.contains(&k_low.as_str()) && !v.trim().is_empty())
                || has_known_secret_prefix(v)
            {
                out_parts.push(format!("{k}=[redacted]"));
                continue;
            }
        }
        out_parts.push(part.to_owned());
    }
    out_parts.join("&")
}

fn scrub_url_or_path_with_query(word: &str) -> Option<String> {
    let (prefix, core, suffix) = split_wrappers(word);
    let low = core.to_ascii_lowercase();
    if let Some(scheme) = URL_SCHEMES.iter().find(|&&s| low.starts_with(s)) {
        let scheme_orig = core.get(..scheme.len()).unwrap_or("");
        let mut rest = core.get(scheme.len()..).unwrap_or("");
        let mut frag_part = String::new();
        if let Some((before_frag, frag)) = rest.split_once('#') {
            rest = before_frag;
            frag_part = format!("#{frag}");
        }
        let mut query_part = String::new();
        if let Some((before_q, query)) = rest.split_once('?') {
            rest = before_q;
            query_part = format!("?{}", scrub_query_params(query));
        }
        let (auth_raw, path_part) = match rest.find('/') {
            Some(idx) => (rest.get(..idx).unwrap_or(""), rest.get(idx..).unwrap_or("")),
            None => (rest, ""),
        };
        let authority = if let Some((userinfo, host)) = auth_raw.rsplit_once('@') {
            if let Some((u, p)) = userinfo.split_once(':') {
                if !p.is_empty() {
                    format!("{u}:[redacted]@{host}")
                } else {
                    auth_raw.to_owned()
                }
            } else {
                auth_raw.to_owned()
            }
        } else {
            auth_raw.to_owned()
        };
        return Some(format!(
            "{prefix}{scheme_orig}{authority}{path_part}{query_part}{frag_part}{suffix}"
        ));
    }
    if core.contains('/') {
        if let Some((base, rest)) = core.split_once('?') {
            let (query, frag_part) = match rest.split_once('#') {
                Some((q, f)) => (q, format!("#{f}")),
                None => (rest, String::new()),
            };
            return Some(format!(
                "{prefix}{base}?{}{frag_part}{suffix}",
                scrub_query_params(query)
            ));
        }
        return Some(word.to_owned());
    }
    None
}

fn scrub_opaque_runs_in_word(word: &str) -> String {
    let bytes = word.as_bytes();
    let mut out = String::with_capacity(word.len());
    let mut i = 0_usize;
    while i < bytes.len() {
        if bytes.get(i).is_some_and(|&b| is_opaque_token_byte(b)) {
            let mut j = i;
            while j < bytes.len() && bytes.get(j).is_some_and(|&b| is_opaque_token_byte(b)) {
                j += 1;
            }
            if let Some(seg) = word.get(i..j) {
                if is_high_entropy_blob(seg) {
                    out.push_str("[redacted]");
                } else {
                    out.push_str(seg);
                }
            }
            i = j;
        } else if let Some(ch) = word.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn split_ws_tokens(text: &str) -> Vec<(bool, &str)> {
    let mut tokens = Vec::new();
    let mut start = 0_usize;
    let mut cur_ws: Option<bool> = None;
    for (idx, ch) in text.char_indices() {
        let is_ws = ch.is_whitespace();
        match cur_ws {
            None => {
                cur_ws = Some(is_ws);
                start = idx;
            }
            Some(prev_ws) if prev_ws != is_ws => {
                if let Some(seg) = text.get(start..idx) {
                    tokens.push((prev_ws, seg));
                }
                cur_ws = Some(is_ws);
                start = idx;
            }
            Some(_) => {}
        }
    }
    if let Some(prev_ws) = cur_ws {
        if let Some(seg) = text.get(start..) {
            tokens.push((prev_ws, seg));
        }
    }
    tokens
}

/// Detect and redact credentials, Authorization/token-shaped Bearer/Basic headers, API keys,
/// passwords, PEM headers, URL secret query params, and high-entropy opaque token blobs (`HIGH-4`).
/// Preserves ordinary prose ("basic morning"), paths, URLs, CamelCase identifiers, and whitespace.
#[must_use]
pub fn scrub_secrets(text: &str) -> String {
    if contains_pem_header(text) {
        return "[redacted]".to_owned();
    }
    let tokens = split_ws_tokens(text);
    let word_indices: Vec<usize> = tokens
        .iter()
        .enumerate()
        .filter_map(|(i, (is_ws, seg))| (!*is_ws && !seg.is_empty()).then_some(i))
        .collect();
    let mut out_tokens: Vec<String> = tokens.iter().map(|(_, s)| (*s).to_owned()).collect();
    let mut after_auth_header = false;
    let mut redact_next_word = false;

    for (wi, &tok_idx) in word_indices.iter().enumerate() {
        let Some(&(_, raw_word)) = tokens.get(tok_idx) else {
            continue;
        };
        if redact_next_word {
            redact_next_word = false;
            if let Some(slot) = out_tokens.get_mut(tok_idx) {
                *slot = "[redacted]".to_owned();
            }
            continue;
        }
        let (_, trimmed, _) = split_wrappers(raw_word);
        let low = trimmed.to_ascii_lowercase();
        if after_auth_header {
            after_auth_header = false;
            if matches!(low.as_str(), "bearer" | "basic") {
                if wi + 1 < word_indices.len() {
                    redact_next_word = true;
                }
                continue;
            }
            if let Some(slot) = out_tokens.get_mut(tok_idx) {
                *slot = "[redacted]".to_owned();
            }
            continue;
        }
        if matches!(low.as_str(), "authorization:" | "proxy-authorization:") {
            if wi + 1 < word_indices.len() {
                after_auth_header = true;
            }
            continue;
        }
        if matches!(
            low.as_str(),
            "authorization:bearer"
                | "authorization:basic"
                | "proxy-authorization:bearer"
                | "proxy-authorization:basic"
        ) {
            if wi + 1 < word_indices.len() {
                redact_next_word = true;
            }
            continue;
        }
        if (low.starts_with("authorization:") && low.len() > "authorization:".len())
            || (low.starts_with("proxy-authorization:") && low.len() > "proxy-authorization:".len())
        {
            if let Some(slot) = out_tokens.get_mut(tok_idx) {
                *slot = "[redacted]".to_owned();
            }
            continue;
        }
        if matches!(low.as_str(), "bearer" | "basic") {
            let next_is_token = word_indices
                .get(wi + 1)
                .and_then(|&next_idx| tokens.get(next_idx))
                .is_some_and(|&(_, next_word)| is_token_shaped_auth_value(next_word));
            if next_is_token {
                redact_next_word = true;
            }
            continue;
        }
        if let Some(stripped_colon) = low.strip_suffix(':') {
            if KV_SECRET_KEYS.contains(&stripped_colon) {
                if wi + 1 < word_indices.len() {
                    redact_next_word = true;
                }
                continue;
            }
        }
        if URL_SCHEMES.iter().any(|&s| low.starts_with(s)) {
            if let Some(scrubbed) = scrub_url_or_path_with_query(raw_word) {
                if let Some(slot) = out_tokens.get_mut(tok_idx) {
                    *slot = scrubbed;
                }
            }
            continue;
        }
        if is_kv_secret_word(raw_word) || has_known_secret_prefix(raw_word) {
            if let Some(slot) = out_tokens.get_mut(tok_idx) {
                *slot = "[redacted]".to_owned();
            }
            continue;
        }
        if trimmed.contains('/') {
            if let Some(scrubbed) = scrub_url_or_path_with_query(raw_word) {
                if let Some(slot) = out_tokens.get_mut(tok_idx) {
                    *slot = scrubbed;
                }
            }
            continue;
        }
        if let Some(slot) = out_tokens.get_mut(tok_idx) {
            *slot = scrub_opaque_runs_in_word(raw_word);
        }
    }
    out_tokens.concat()
}

/// Returns `true` if `text` contains any detected secret or high-entropy credential blob (`HIGH-4`).
#[must_use]
pub fn contains_secret(text: &str) -> bool {
    scrub_secrets(text) != text
}

/// Hard ToS-clean provenance wall (`M6`): blocks `CloudDiagnostic`.
pub fn check_provenance(provenance: MemoryProvenance) -> Result<(), MemoryIdentityError> {
    if provenance.is_tos_clean() {
        Ok(())
    } else {
        Err(MemoryIdentityError::TosProvenanceBlocked)
    }
}

/// Verify `identity/locked_core.json` raw bytes against `identity/locked_core.sha256` +
/// required locked invariants (`M5`). Fails closed on ANY 1-byte tamper or missing invariant.
pub fn verify_locked_core_bytes(
    raw: &[u8],
    expected_sha256: &str,
) -> Result<LockedCoreDoc, MemoryIdentityError> {
    if raw.is_empty() || raw.len() > LOCKED_CORE_MAX_BYTES {
        return Err(MemoryIdentityError::LockedCoreTampered);
    }
    let exp = expected_sha256.trim().to_ascii_lowercase();
    if exp.len() != 64 || !exp.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(MemoryIdentityError::LockedCoreTampered);
    }
    let actual = sha256_hex(raw);
    if !ct_eq_hex(&actual, &exp) {
        return Err(MemoryIdentityError::LockedCoreTampered);
    }
    let doc: LockedCoreDoc =
        serde_json::from_slice(raw).map_err(|_| MemoryIdentityError::LockedCoreTampered)?;
    if doc.v != SCHEMA_VERSION || doc.core_lines.is_empty() {
        return Err(MemoryIdentityError::LockedCoreTampered);
    }
    for req in REQUIRED_LOCKED_INVARIANTS {
        if !doc.locked_invariants.iter().any(|x| x == req) {
            return Err(MemoryIdentityError::MissingLockedInvariant(req));
        }
    }
    if doc.locked_invariants.len() != REQUIRED_LOCKED_INVARIANTS.len() {
        return Err(MemoryIdentityError::LockedCoreTampered);
    }
    for line in &doc.core_lines {
        if line.trim().is_empty() || contains_non_ws_control_chars(line) {
            return Err(MemoryIdentityError::LockedCoreTampered);
        }
    }
    Ok(doc)
}

/// Competitive retention score (`strength + ln(1 + recalled) - age_days * decay`).
#[must_use]
pub fn retention_score_f64(
    strength: f64,
    recalled: u32,
    last_recalled_ms: i64,
    now_ms: i64,
    decay_per_day_milli: u32,
) -> f64 {
    let delta_ms = now_ms.saturating_sub(last_recalled_ms).max(0);
    let age_days = (delta_ms as f64) / MS_PER_DAY;
    let decay = f64::from(decay_per_day_milli) / 1000.0;
    strength + (1.0 + f64::from(recalled)).ln() - age_days * decay
}

/// Multi-day promotion rule (`(distinct_recall_days >= 2 && recalled >= 3) || strength >= 7.0`).
#[must_use]
pub fn can_promote_short_to_long(strength: f64, recalled: u32, distinct_recall_days: u32) -> bool {
    let milestone = f64::from(PROMOTE_MILESTONE_STRENGTH_MILLI) / 1000.0;
    (distinct_recall_days >= PROMOTE_MIN_DISTINCT_DAYS && recalled >= PROMOTE_MIN_RECALLS)
        || strength >= milestone
}

/// Eligibility for Long eviction -> Liminal distillation (`recalled >= 5 || strength >= 5.0`).
#[must_use]
pub fn qualifies_for_liminal(strength: f64, recalled: u32) -> bool {
    let min_s = f64::from(DISTILL_MIN_STRENGTH_MILLI) / 1000.0;
    recalled >= DISTILL_MIN_RECALLS || strength >= min_s
}

/// Empirical self-belief Wilson 95% lower bound (mirrors `mind::MethodEntry::wilson_lower_bound`).
#[must_use]
pub fn wilson_lower_bound(successes: u32, failures: u32) -> f64 {
    let total = u64::from(successes).saturating_add(u64::from(failures));
    if total == 0 {
        return 0.0;
    }
    let n = total as f64;
    let z = 1.96_f64;
    let z2 = z * z;
    let p = f64::from(successes) / n;
    let denom = 1.0 + z2 / n;
    let center = p + z2 / (2.0 * n);
    let margin = z * ((p * (1.0 - p) + z2 / (4.0 * n)) / n).sqrt();
    ((center - margin) / denom).max(0.0)
}

fn is_hex_byte(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_uuid_at(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 36 > bytes.len() {
        return None;
    }
    if i > 0 && bytes.get(i - 1).is_some_and(|&b| is_word_byte(b)) {
        return None;
    }
    if bytes.get(i + 36).is_some_and(|&b| is_word_byte(b)) {
        return None;
    }
    let lens = [8, 4, 4, 4, 12];
    let mut pos = i;
    for (idx, &seg) in lens.iter().enumerate() {
        for _ in 0..seg {
            if !bytes.get(pos).is_some_and(|&b| is_hex_byte(b)) {
                return None;
            }
            pos += 1;
        }
        if idx + 1 < lens.len() {
            if bytes.get(pos) != Some(&b'-') {
                return None;
            }
            pos += 1;
        }
    }
    Some(36)
}

fn is_iso_date_at(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 10 > bytes.len() {
        return None;
    }
    if i > 0 && bytes.get(i - 1).is_some_and(|&b| is_word_byte(b)) {
        return None;
    }
    let is_dig = |idx: usize| bytes.get(idx).is_some_and(u8::is_ascii_digit);
    if !(is_dig(i)
        && is_dig(i + 1)
        && is_dig(i + 2)
        && is_dig(i + 3)
        && bytes.get(i + 4) == Some(&b'-')
        && is_dig(i + 5)
        && is_dig(i + 6)
        && bytes.get(i + 7) == Some(&b'-')
        && is_dig(i + 8)
        && is_dig(i + 9))
    {
        return None;
    }
    let mut end = i + 10;
    if matches!(bytes.get(end), Some(b'T' | b' '))
        && is_dig(end + 1)
        && is_dig(end + 2)
        && bytes.get(end + 3) == Some(&b':')
        && is_dig(end + 4)
        && is_dig(end + 5)
    {
        end += 6;
        if bytes.get(end) == Some(&b':') && is_dig(end + 1) && is_dig(end + 2) {
            end += 3;
        }
        if bytes.get(end) == Some(&b'Z') {
            end += 1;
        }
    }
    if bytes.get(end).is_some_and(|&b| is_word_byte(b)) {
        return None;
    }
    Some(end - i)
}

fn is_hex_id_at(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && bytes.get(i - 1).is_some_and(|&b| is_word_byte(b)) {
        return None;
    }
    let mut j = i;
    while j < bytes.len() && bytes.get(j).is_some_and(|&b| is_hex_byte(b)) {
        j += 1;
    }
    let len = j - i;
    if !(16..=64).contains(&len) {
        return None;
    }
    if bytes.get(j).is_some_and(|&b| is_word_byte(b)) {
        return None;
    }
    Some(len)
}

fn strip_volatile_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    while i < bytes.len() {
        if let Some(len) = is_uuid_at(bytes, i) {
            i += len;
            continue;
        }
        if let Some(len) = is_iso_date_at(bytes, i) {
            i += len;
            continue;
        }
        if let Some(len) = is_hex_id_at(bytes, i) {
            i += len;
            continue;
        }
        if let Some(ch) = text.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Deterministic 0-LLM worn-sentence extractor (`<= 160` chars) + SHA-256 seal.
/// Produces bit-for-bit identical output to Python `distill_liminal_deterministic`.
pub fn distill_liminal_deterministic(text: &str) -> Result<(String, String), MemoryIdentityError> {
    verify_text_non_diary(text)?;
    let stripped = strip_volatile_tokens(text);
    let scrubbed = scrub_secrets(&stripped);
    let collapsed: String = scrubbed.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cleaned = collapsed
        .trim_matches(|c: char| matches!(c, ' ' | '-' | ':' | ';' | ',' | '.' | '\t' | '\r' | '\n'))
        .to_owned();
    if cleaned.is_empty() {
        cleaned = "A quiet pattern remembered from earlier work".to_owned();
    }
    for sep in [". ", "! ", "? "] {
        if let Some(byte_idx) = cleaned.find(sep) {
            let char_idx = cleaned
                .get(..byte_idx)
                .map_or(0, |prefix| prefix.chars().count());
            if (12..=(LIMINAL_MAX_CHARS - 1)).contains(&char_idx) {
                if let Some(slice) = cleaned.get(..=byte_idx) {
                    cleaned = slice.to_owned();
                }
                break;
            }
        }
    }
    let char_count = cleaned.chars().count();
    if char_count > LIMINAL_MAX_CHARS {
        let truncated: String = cleaned.chars().take(LIMINAL_MAX_CHARS - 1).collect();
        cleaned = format!("{}.", truncated.trim_end());
    } else if !cleaned.ends_with(['.', '!', '?']) && char_count < LIMINAL_MAX_CHARS {
        cleaned.push('.');
    }
    let digest = sha256_hex(cleaned.as_bytes());
    Ok((cleaned, digest))
}

/// Validate a candidate Liminal sentence (e.g. from bounded local-model pass `M3=(A)`) and seal
/// its `sentence_sha256`. Rejects Diary markers, control chars, or `> 160` chars.
pub fn seal_liminal_sentence(raw: &str) -> Result<(String, String), MemoryIdentityError> {
    verify_text_non_diary(raw)?;
    let scrubbed = scrub_secrets(raw);
    let cleaned = scrubbed.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = cleaned.chars().count();
    if count == 0 || count > LIMINAL_MAX_CHARS {
        return Err(MemoryIdentityError::InvalidInput("liminal_sentence_bounds"));
    }
    let digest = sha256_hex(cleaned.as_bytes());
    Ok((cleaned, digest))
}

/// Verify write-once immutability of every Liminal entry (`Err(LiminalImmutableViolation)` if any
/// existing `id` mutated its `sentence` or `sentence_sha256`, or if any hash mismatches).
pub fn verify_liminal_immutable(
    previous: &[LiminalEntry],
    current: &[LiminalEntry],
) -> Result<(), MemoryIdentityError> {
    let mut prev_map: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for item in previous {
        let actual = sha256_hex(item.sentence.as_bytes());
        if !ct_eq_hex(&actual, &item.sentence_sha256) {
            return Err(MemoryIdentityError::LiminalImmutableViolation);
        }
        prev_map.insert(
            item.id.as_str(),
            (item.sentence.as_str(), item.sentence_sha256.as_str()),
        );
    }

    for item in current {
        verify_text_non_diary(&item.sentence)?;
        check_provenance(item.provenance)?;
        let len = item.sentence.chars().count();
        if len == 0 || len > LIMINAL_MAX_CHARS {
            return Err(MemoryIdentityError::LiminalImmutableViolation);
        }
        let actual = sha256_hex(item.sentence.as_bytes());
        if !ct_eq_hex(&actual, &item.sentence_sha256) {
            return Err(MemoryIdentityError::LiminalImmutableViolation);
        }
        if let Some(&(old_sent, old_hash)) = prev_map.get(item.id.as_str()) {
            if item.sentence != old_sent || !ct_eq_hex(&item.sentence_sha256, old_hash) {
                return Err(MemoryIdentityError::LiminalImmutableViolation);
            }
        }
    }
    Ok(())
}

fn tokenize_cue(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cur = String::new();
    for ch in text.chars() {
        let low = ch.to_ascii_lowercase();
        if low.is_ascii_alphanumeric() {
            cur.push(low);
        } else if !cur.is_empty() {
            if cur.len() >= 2 && !STOPWORDS.contains(&cur.as_str()) {
                out.insert(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= 2 && !STOPWORDS.contains(&cur.as_str()) {
        out.insert(cur);
    }
    out
}

/// Binary bag-of-words cosine similarity in milli-units (`0..=1000`), mirrored 1-to-1 in Python.
#[must_use]
pub fn cue_similarity_milli(query: &str, sentence: &str) -> u32 {
    let q = tokenize_cue(query);
    let s = tokenize_cue(sentence);
    if q.is_empty() || s.is_empty() {
        return 0;
    }
    let inter = q.intersection(&s).count();
    if inter == 0 {
        return 0;
    }
    let denom = ((q.len() as f64) * (s.len() as f64)).sqrt();
    if denom <= 0.0 {
        return 0;
    }
    let scaled = ((inter as f64) / denom * 1000.0 + 1e-9).floor();
    if scaled <= 0.0 {
        0
    } else if scaled >= 1000.0 {
        1000
    } else {
        scaled as u32
    }
}

/// Validate a learned trait string against bounds, Diary seal, and locked-core conflict phrases.
pub fn validate_learned_trait(text: &str) -> Result<String, MemoryIdentityError> {
    verify_text_non_diary(text)?;
    if contains_secret(text) {
        return Err(MemoryIdentityError::TraitLimitOrForbidden);
    }
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = clean.chars().count();
    if count == 0 || count > TRAIT_MAX_CHARS {
        return Err(MemoryIdentityError::TraitLimitOrForbidden);
    }
    let low = clean.to_ascii_lowercase();
    for bad in FORBIDDEN_TRAIT_SUBSTRINGS {
        if low.contains(bad) {
            return Err(MemoryIdentityError::TraitLimitOrForbidden);
        }
    }
    Ok(clean)
}

/// Select AT MOST ONE (`MAX_TRAIT_CHANGES_PER_NIGHT = 1`) qualifying trait proposal per night pass
/// (`M4=B` pending owner approval). Returns `(proposal_or_none, tos_blocked_count)`.
pub fn select_night_trait_proposal(
    privacy: SessionPrivacy,
    existing: &[LearnedTraitRecord],
    candidates: &[LearnedTraitCandidate],
    now_ms: i64,
) -> Result<(Option<LearnedTraitRecord>, u64), MemoryIdentityError> {
    check_privacy(privacy)?;
    let active_count = existing
        .iter()
        .filter(|t| t.status == TraitProposalStatus::Approved)
        .count();
    if active_count >= LEARNED_TRAITS_CAP {
        return Ok((None, 0));
    }
    let existing_texts: BTreeSet<String> = existing
        .iter()
        .filter(|t| {
            matches!(
                t.status,
                TraitProposalStatus::Approved | TraitProposalStatus::Pending
            )
        })
        .map(|t| t.text.trim().to_ascii_lowercase())
        .collect();

    let mut tos_blocked = 0_u64;
    let mut qualifying: Vec<(u32, String, LearnedTraitRecord)> = Vec::new();
    for cand in candidates {
        if !cand.provenance.is_tos_clean() {
            tos_blocked = tos_blocked.saturating_add(1);
            continue;
        }
        if cand.evidence_nights < TRAIT_MIN_EVIDENCE_NIGHTS {
            continue;
        }
        if verify_text_non_diary(&cand.id).is_err() {
            continue;
        }
        let Ok(clean) = validate_learned_trait(&cand.text) else {
            continue;
        };
        if existing_texts.contains(&clean.to_ascii_lowercase()) {
            continue;
        }
        let mut clean_dates = Vec::new();
        let mut date_tainted = false;
        for d in cand.source_dates.iter().take(16) {
            if verify_text_non_diary(d).is_err() || contains_secret(d) {
                date_tainted = true;
                break;
            }
            clean_dates.push(d.clone());
        }
        if date_tainted {
            continue;
        }
        let cid = if cand.id.trim().is_empty() {
            sha256_hex(clean.as_bytes()).chars().take(32).collect()
        } else {
            cand.id.clone()
        };
        qualifying.push((
            cand.evidence_nights,
            cid.clone(),
            LearnedTraitRecord {
                id: cid,
                text: clean,
                evidence_nights: cand.evidence_nights,
                source_dates: clean_dates,
                provenance: cand.provenance,
                status: TraitProposalStatus::Pending,
                added_at_ms: now_ms,
                decided_at_ms: None,
                approved_by: None,
            },
        ));
    }

    qualifying.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    // Strictly cap at MAX_TRAIT_CHANGES_PER_NIGHT (1) per night!
    let picked = qualifying
        .into_iter()
        .take(MAX_TRAIT_CHANGES_PER_NIGHT)
        .next()
        .map(|(_, _, rec)| rec);
    Ok((picked, tos_blocked))
}

fn competitive_insert_pool(
    pool: &mut Vec<TierMemoryEntry>,
    cap: usize,
    decay_per_day_milli: u32,
    mut candidate: TierMemoryEntry,
    now_ms: i64,
) -> Result<Option<TierMemoryEntry>, MemoryIdentityError> {
    if !candidate.provenance.is_tos_clean() {
        return Err(MemoryIdentityError::TosProvenanceBlocked);
    }
    verify_text_non_diary(&candidate.id)?;
    verify_text_non_diary(&candidate.text)?;
    for day in &candidate.recall_days {
        verify_text_non_diary(day)?;
        if contains_secret(day) {
            return Err(MemoryIdentityError::InvalidInput("secret_in_recall_days"));
        }
    }
    if contains_secret(&candidate.id) {
        return Err(MemoryIdentityError::InvalidInput("secret_in_id"));
    }
    candidate.text = scrub_secrets(&candidate.text);
    if candidate.id.trim().is_empty() || candidate.text.trim().is_empty() {
        return Err(MemoryIdentityError::InvalidInput("empty_memory_entry"));
    }

    if let Some(pos) = pool.iter().position(|e| e.id == candidate.id) {
        if let Some(slot) = pool.get_mut(pos) {
            *slot = candidate;
        }
        return Ok(None);
    }

    if pool.len() < cap {
        pool.push(candidate);
        return Ok(None);
    }

    let mut weakest_idx = 0_usize;
    let mut weakest_score = f64::INFINITY;
    let mut weakest_id = "";
    for (idx, item) in pool.iter().enumerate() {
        let sc = retention_score_f64(
            item.strength,
            item.recalled,
            item.last_recalled_ms,
            now_ms,
            decay_per_day_milli,
        );
        if sc < weakest_score
            || (sc.total_cmp(&weakest_score).is_eq() && item.id.as_str() < weakest_id)
        {
            weakest_idx = idx;
            weakest_score = sc;
            weakest_id = item.id.as_str();
        }
    }

    let cand_score = retention_score_f64(
        candidate.strength,
        candidate.recalled,
        candidate.last_recalled_ms,
        now_ms,
        decay_per_day_milli,
    );
    if cand_score < weakest_score
        || (cand_score.total_cmp(&weakest_score).is_eq() && candidate.id.as_str() <= weakest_id)
    {
        return Err(MemoryIdentityError::PoolRejectedWeakerEntry);
    }

    let evicted = pool.remove(weakest_idx);
    pool.push(candidate);
    Ok(Some(evicted))
}

impl MemoryTiersState {
    /// Competitively insert into Short-term pool (cap `48`, decay `0.15/day`).
    pub fn insert_short(
        &mut self,
        privacy: SessionPrivacy,
        entry: TierMemoryEntry,
        now_ms: i64,
    ) -> Result<Option<TierMemoryEntry>, MemoryIdentityError> {
        check_privacy(privacy)?;
        if !entry.provenance.is_tos_clean() {
            self.tos_provenance_blocked = self.tos_provenance_blocked.saturating_add(1);
            return Err(MemoryIdentityError::TosProvenanceBlocked);
        }
        let evicted = competitive_insert_pool(
            &mut self.short,
            SHORT_TERM_CAP,
            SHORT_DECAY_PER_DAY_MILLI,
            entry,
            now_ms,
        )?;
        if evicted.is_some() {
            self.evicted_total = self.evicted_total.saturating_add(1);
        }
        Ok(evicted)
    }

    /// Record a recall of a Short-term entry on `day_key` (`YYYY-MM-DD`), tracking distinct days.
    pub fn recall_short(
        &mut self,
        privacy: SessionPrivacy,
        id: &str,
        day_key: &str,
        now_ms: i64,
    ) -> Result<bool, MemoryIdentityError> {
        check_privacy(privacy)?;
        verify_text_non_diary(id)?;
        verify_text_non_diary(day_key)?;
        let Some(entry) = self.short.iter_mut().find(|e| e.id == id) else {
            return Ok(false);
        };
        entry.recalled = entry.recalled.saturating_add(1);
        entry.last_recalled_ms = now_ms;
        if !day_key.trim().is_empty() && !entry.recall_days.iter().any(|d| d == day_key) {
            if entry.recall_days.len() < 32 {
                entry.recall_days.push(day_key.to_owned());
            }
            entry.distinct_recall_days = entry.distinct_recall_days.saturating_add(1);
        }
        Ok(true)
    }

    /// Competitively insert into Long-term pool (cap `48`, decay `0.02/day`). If a worthy entry
    /// (`recalled >= 5 || strength >= 5.0`) is evicted, distills it into a write-once `LiminalEntry`.
    pub fn insert_long_with_distill<F>(
        &mut self,
        privacy: SessionPrivacy,
        entry: TierMemoryEntry,
        now_ms: i64,
        mut distill_fn: F,
    ) -> Result<Option<LiminalEntry>, MemoryIdentityError>
    where
        F: FnMut(&TierMemoryEntry) -> Result<(String, String), MemoryIdentityError>,
    {
        check_privacy(privacy)?;
        if !entry.provenance.is_tos_clean() {
            self.tos_provenance_blocked = self.tos_provenance_blocked.saturating_add(1);
            return Err(MemoryIdentityError::TosProvenanceBlocked);
        }
        let evicted = competitive_insert_pool(
            &mut self.long,
            LONG_TERM_CAP,
            LONG_DECAY_PER_DAY_MILLI,
            entry,
            now_ms,
        )?;
        let Some(ev) = evicted else {
            return Ok(None);
        };
        self.evicted_total = self.evicted_total.saturating_add(1);
        if !qualifies_for_liminal(ev.strength, ev.recalled) {
            return Ok(None);
        }
        // Write-once invariant: if this liminal id already exists, NEVER overwrite its sentence!
        if self.liminal.iter().any(|l| l.id == ev.id) {
            return Ok(None);
        }
        let (sentence, sentence_sha256) = distill_fn(&ev)?;
        verify_text_non_diary(&sentence)?;
        if sentence.chars().count() == 0 || sentence.chars().count() > LIMINAL_MAX_CHARS {
            return Err(MemoryIdentityError::InvalidInput("liminal_sentence_bounds"));
        }
        let lim = LiminalEntry {
            id: ev.id,
            sentence,
            sentence_sha256,
            kind: ev.kind,
            origin_since_ms: ev.since_ms,
            distilled_at_ms: now_ms,
            resurfaced_count: 0,
            last_resurfaced_ms: None,
            provenance: ev.provenance,
        };
        if self.liminal.len() >= LIMINAL_CAP {
            // Retire lowest-resurface-count, oldest entry when 200/200 full.
            if let Some((retire_idx, _)) = self
                .liminal
                .iter()
                .enumerate()
                .min_by_key(|(_, l)| (l.resurfaced_count, l.distilled_at_ms, l.id.clone()))
            {
                self.liminal.remove(retire_idx);
            }
        }
        self.liminal.push(lim.clone());
        Ok(Some(lim))
    }

    /// Idempotently promote qualifying Short-term entries to Long-term WITHOUT running distillation
    /// yet, returning `(promoted_count, actually_evicted_worthy_entries)` so callers invoke optional
    /// local-model Liminal phrasing ONLY for entries that were actually evicted (`MED-3`).
    pub fn promote_short_to_long_collect_evictions(
        &mut self,
        privacy: SessionPrivacy,
        now_ms: i64,
    ) -> Result<(u32, Vec<TierMemoryEntry>), MemoryIdentityError> {
        check_privacy(privacy)?;
        let mut to_promote: Vec<TierMemoryEntry> = Vec::new();
        for item in &self.short {
            if can_promote_short_to_long(item.strength, item.recalled, item.distinct_recall_days)
                && !self.long.iter().any(|l| l.id == item.id)
            {
                to_promote.push(item.clone());
            }
        }
        to_promote.sort_by(|a, b| {
            let sa = retention_score_f64(
                a.strength,
                a.recalled,
                a.last_recalled_ms,
                now_ms,
                LONG_DECAY_PER_DAY_MILLI,
            );
            let sb = retention_score_f64(
                b.strength,
                b.recalled,
                b.last_recalled_ms,
                now_ms,
                LONG_DECAY_PER_DAY_MILLI,
            );
            sb.total_cmp(&sa).then_with(|| a.id.cmp(&b.id))
        });

        let mut promoted = 0_u32;
        let mut worthy_evicted = Vec::new();
        for cand in to_promote {
            let cid = cand.id.clone();
            match competitive_insert_pool(
                &mut self.long,
                LONG_TERM_CAP,
                LONG_DECAY_PER_DAY_MILLI,
                cand,
                now_ms,
            ) {
                Ok(maybe_ev) => {
                    promoted = promoted.saturating_add(1);
                    self.short.retain(|s| s.id != cid);
                    if let Some(ev) = maybe_ev {
                        self.evicted_total = self.evicted_total.saturating_add(1);
                        if qualifies_for_liminal(ev.strength, ev.recalled)
                            && !self.liminal.iter().any(|l| l.id == ev.id)
                        {
                            worthy_evicted.push(ev);
                        }
                    }
                }
                Err(MemoryIdentityError::PoolRejectedWeakerEntry) => {}
                Err(e) => return Err(e),
            }
        }
        Ok((promoted, worthy_evicted))
    }

    /// Seal one already-distilled Liminal one-liner for an actually evicted worthy Long entry.
    pub fn seal_evicted_to_liminal(
        &mut self,
        privacy: SessionPrivacy,
        ev: TierMemoryEntry,
        sentence: String,
        sentence_sha256: String,
        now_ms: i64,
    ) -> Result<Option<LiminalEntry>, MemoryIdentityError> {
        check_privacy(privacy)?;
        check_provenance(ev.provenance)?;
        if self.liminal.iter().any(|l| l.id == ev.id) {
            return Ok(None);
        }
        verify_text_non_diary(&sentence)?;
        if contains_secret(&sentence) {
            return Err(MemoryIdentityError::InvalidInput("secret_in_liminal"));
        }
        let count = sentence.chars().count();
        if count == 0 || count > LIMINAL_MAX_CHARS {
            return Err(MemoryIdentityError::InvalidInput("liminal_sentence_bounds"));
        }
        let actual = sha256_hex(sentence.as_bytes());
        if !ct_eq_hex(&actual, &sentence_sha256) {
            return Err(MemoryIdentityError::LiminalImmutableViolation);
        }
        let lim = LiminalEntry {
            id: ev.id,
            sentence,
            sentence_sha256,
            kind: ev.kind,
            origin_since_ms: ev.since_ms,
            distilled_at_ms: now_ms,
            resurfaced_count: 0,
            last_resurfaced_ms: None,
            provenance: ev.provenance,
        };
        if self.liminal.len() >= LIMINAL_CAP {
            if let Some((retire_idx, _)) = self
                .liminal
                .iter()
                .enumerate()
                .min_by_key(|(_, l)| (l.resurfaced_count, l.distilled_at_ms, l.id.clone()))
            {
                self.liminal.remove(retire_idx);
            }
        }
        self.liminal.push(lim.clone());
        Ok(Some(lim))
    }

    /// Idempotently promote qualifying Short-term entries to Long-term (`(distinct_recall_days >= 2
    /// && recalled >= 3) || strength >= 7.0`), distilling any worthy evicted Long-term entries to
    /// write-once Liminal one-liners.
    pub fn promote_short_to_long<F>(
        &mut self,
        privacy: SessionPrivacy,
        now_ms: i64,
        mut distill_fn: F,
    ) -> Result<(u32, u32), MemoryIdentityError>
    where
        F: FnMut(&TierMemoryEntry) -> Result<(String, String), MemoryIdentityError>,
    {
        check_privacy(privacy)?;
        let mut to_promote: Vec<TierMemoryEntry> = Vec::new();
        for item in &self.short {
            if can_promote_short_to_long(item.strength, item.recalled, item.distinct_recall_days)
                && !self.long.iter().any(|l| l.id == item.id)
            {
                to_promote.push(item.clone());
            }
        }
        // Highest score first so strong entries win cleanly when Long is tight.
        to_promote.sort_by(|a, b| {
            let sa = retention_score_f64(
                a.strength,
                a.recalled,
                a.last_recalled_ms,
                now_ms,
                LONG_DECAY_PER_DAY_MILLI,
            );
            let sb = retention_score_f64(
                b.strength,
                b.recalled,
                b.last_recalled_ms,
                now_ms,
                LONG_DECAY_PER_DAY_MILLI,
            );
            sb.total_cmp(&sa).then_with(|| a.id.cmp(&b.id))
        });

        let mut promoted = 0_u32;
        let mut distilled = 0_u32;
        for cand in to_promote {
            let cid = cand.id.clone();
            match self.insert_long_with_distill(privacy, cand, now_ms, &mut distill_fn) {
                Ok(maybe_lim) => {
                    promoted = promoted.saturating_add(1);
                    if maybe_lim.is_some() {
                        distilled = distilled.saturating_add(1);
                    }
                    self.short.retain(|s| s.id != cid);
                }
                Err(MemoryIdentityError::PoolRejectedWeakerEntry) => {
                    // Stays in short-term; not lost!
                }
                Err(e) => return Err(e),
            }
        }
        Ok((promoted, distilled))
    }

    /// Cue-triggered read-only Liminal resurfacing (`MIN_SIM = 0.25`, max `2` matches tagged
    /// `[distant memory]`). Increments `resurfaced_count` & `last_resurfaced_ms` without ever
    /// altering `sentence` or `sentence_sha256`.
    pub fn cue_resurface_liminal(
        &mut self,
        privacy: SessionPrivacy,
        query: &str,
        now_ms: i64,
    ) -> Result<Vec<LiminalCueMatch>, MemoryIdentityError> {
        check_privacy(privacy)?;
        verify_text_non_diary(query)?;
        let mut scored: Vec<(u32, String, usize)> = Vec::new();
        for (idx, item) in self.liminal.iter().enumerate() {
            let actual = sha256_hex(item.sentence.as_bytes());
            if !ct_eq_hex(&actual, &item.sentence_sha256) {
                return Err(MemoryIdentityError::LiminalImmutableViolation);
            }
            let sim = cue_similarity_milli(query, &item.sentence);
            if sim >= LIMINAL_MIN_SIM_MILLI {
                scored.push((sim, item.id.clone(), idx));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut out = Vec::new();
        for (sim, _id, idx) in scored.into_iter().take(LIMINAL_MAX_CUES_PER_TURN) {
            if let Some(item) = self.liminal.get_mut(idx) {
                item.resurfaced_count = item.resurfaced_count.saturating_add(1);
                item.last_resurfaced_ms = Some(now_ms);
                out.push(LiminalCueMatch {
                    id: item.id.clone(),
                    similarity_milli: sim,
                    tagged_line: format!("[distant memory] {}", item.sentence),
                    sentence_sha256: item.sentence_sha256.clone(),
                });
            }
        }
        Ok(out)
    }

    /// Update an empirical self-belief from verified non-Diary outcome evidence (`cap 32`, ToS-clean).
    pub fn update_belief(
        &mut self,
        privacy: SessionPrivacy,
        id: &str,
        text: &str,
        succeeded: bool,
        new_night: bool,
        provenance: MemoryProvenance,
    ) -> Result<SelfBelief, MemoryIdentityError> {
        check_privacy(privacy)?;
        if !provenance.is_tos_clean() {
            self.tos_provenance_blocked = self.tos_provenance_blocked.saturating_add(1);
            return Err(MemoryIdentityError::TosProvenanceBlocked);
        }
        verify_text_non_diary(id)?;
        verify_text_non_diary(text)?;
        if contains_secret(id) {
            return Err(MemoryIdentityError::InvalidInput("secret_in_belief_id"));
        }
        let scrubbed_text = scrub_secrets(text);
        if id.trim().is_empty() || scrubbed_text.trim().is_empty() {
            return Err(MemoryIdentityError::InvalidInput("empty_belief"));
        }
        if let Some(existing) = self.beliefs.iter_mut().find(|b| b.id == id) {
            if succeeded {
                existing.success_evidence = existing.success_evidence.saturating_add(1);
            } else {
                existing.failure_evidence = existing.failure_evidence.saturating_add(1);
            }
            if new_night {
                existing.distinct_nights = existing.distinct_nights.saturating_add(1);
            }
            existing.wilson_lower =
                wilson_lower_bound(existing.success_evidence, existing.failure_evidence);
            return Ok(existing.clone());
        }
        let s = u32::from(succeeded);
        let f = u32::from(!succeeded);
        let belief = SelfBelief {
            id: id.to_owned(),
            text: scrubbed_text.trim().chars().take(TRAIT_MAX_CHARS).collect(),
            success_evidence: s,
            failure_evidence: f,
            wilson_lower: wilson_lower_bound(s, f),
            distinct_nights: 1,
            provenance,
        };
        if self.beliefs.len() >= BELIEFS_CAP {
            if let Some((drop_idx, _)) = self.beliefs.iter().enumerate().min_by(|(_, a), (_, b)| {
                a.wilson_lower
                    .total_cmp(&b.wilson_lower)
                    .then_with(|| a.distinct_nights.cmp(&b.distinct_nights))
            }) {
                self.beliefs.remove(drop_idx);
            }
        }
        self.beliefs.push(belief.clone());
        Ok(belief)
    }
}

/// Render a bounded (`< 8 KiB`), non-Diary Markdown summary for the 8:05 AM morning brief.
pub fn render_consolidation_diff_md(
    date_label: &str,
    summary: &NightConsolidationSummary,
    proposed_trait_text: Option<&str>,
    integrity_alert: Option<&str>,
) -> Result<String, MemoryIdentityError> {
    verify_text_non_diary(date_label)?;
    if let Some(t) = proposed_trait_text {
        verify_text_non_diary(t)?;
    }
    if let Some(a) = integrity_alert {
        verify_text_non_diary(a)?;
    }
    let mut md = format!(
        "## Night Consolidation ({date_label})\n\
         - Pools: short {}/{}, long {}/{}, liminal {}/{}\n\
         - Changes: +{} short, {} promoted->long, {} distilled->liminal, {} beliefs updated\n\
         - ToS provenance blocked: {}\n",
        summary.short_count,
        SHORT_TERM_CAP,
        summary.long_count,
        LONG_TERM_CAP,
        summary.liminal_count,
        LIMINAL_CAP,
        summary.short_inserted,
        summary.promoted_to_long,
        summary.distilled_to_liminal,
        summary.beliefs_updated,
        summary.tos_provenance_blocked,
    );
    if let Some(t) = proposed_trait_text {
        md.push_str(&format!("- Proposed trait (pending owner approval): {t}\n"));
    }
    if let Some(a) = integrity_alert {
        md.push_str(&format!("- URGENT INTEGRITY ALERT: {a}\n"));
    }
    if md.len() > CONSOLIDATION_DIFF_MAX_BYTES {
        let mut cut = CONSOLIDATION_DIFF_MAX_BYTES;
        while cut > 0 && !md.is_char_boundary(cut) {
            cut -= 1;
        }
        md.truncate(cut);
    }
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

    #[test]
    fn shared_parity_fixture_matches_rust_constants_and_vectors() {
        let digest = verify_compiled_constants().expect("constants digest parity");
        assert_eq!(digest.len(), 64);

        let fixture: serde_json::Value = serde_json::from_str(PARITY_FIXTURE_JSON).unwrap();
        assert_eq!(fixture["constants_digest"].as_str(), Some(digest));

        for v in fixture["retention_vectors"].as_array().unwrap() {
            let got = retention_score_f64(
                v["strength"].as_f64().unwrap(),
                u32::try_from(v["recalled"].as_u64().unwrap()).unwrap(),
                v["last_recalled_ms"].as_i64().unwrap(),
                v["now_ms"].as_i64().unwrap(),
                u32::try_from(v["decay_per_day_milli"].as_u64().unwrap()).unwrap(),
            );
            let exp = v["expected_score"].as_f64().unwrap();
            assert!((got - exp).abs() < 1e-4, "{}: {got} vs {exp}", v["name"]);
        }

        for v in fixture["promotion_vectors"].as_array().unwrap() {
            let got = can_promote_short_to_long(
                v["strength"].as_f64().unwrap(),
                u32::try_from(v["recalled"].as_u64().unwrap()).unwrap(),
                u32::try_from(v["distinct_recall_days"].as_u64().unwrap()).unwrap(),
            );
            assert_eq!(got, v["expected"].as_bool().unwrap(), "{}", v["name"]);
        }

        for v in fixture["distill_eligibility_vectors"].as_array().unwrap() {
            let got = qualifies_for_liminal(
                v["strength"].as_f64().unwrap(),
                u32::try_from(v["recalled"].as_u64().unwrap()).unwrap(),
            );
            assert_eq!(got, v["expected"].as_bool().unwrap(), "{}", v["name"]);
        }

        for v in fixture["liminal_distill_vectors"].as_array().unwrap() {
            let (sent, sha) = distill_liminal_deterministic(v["input"].as_str().unwrap()).unwrap();
            assert_eq!(
                sent,
                v["expected_sentence"].as_str().unwrap(),
                "{}",
                v["name"]
            );
            assert_eq!(sha, v["expected_sha256"].as_str().unwrap(), "{}", v["name"]);
        }

        for v in fixture["cue_similarity_vectors"].as_array().unwrap() {
            let got = cue_similarity_milli(
                v["query"].as_str().unwrap(),
                v["sentence"].as_str().unwrap(),
            );
            assert_eq!(
                u64::from(got),
                v["expected_sim_milli"].as_u64().unwrap(),
                "{}",
                v["name"]
            );
        }

        for v in fixture["wilson_vectors"].as_array().unwrap() {
            let got = wilson_lower_bound(
                u32::try_from(v["successes"].as_u64().unwrap()).unwrap(),
                u32::try_from(v["failures"].as_u64().unwrap()).unwrap(),
            );
            let exp = v["expected"].as_f64().unwrap();
            assert!((got - exp).abs() < 1e-4, "{}: {got} vs {exp}", v["name"]);
        }

        for v in fixture["provenance_vectors"].as_array().unwrap() {
            let raw = v["provenance"].as_str().unwrap();
            let allowed = v["allowed"].as_bool().unwrap();
            let got = MemoryProvenance::parse_wire(raw).is_some_and(MemoryProvenance::is_tos_clean);
            assert_eq!(got, allowed, "provenance {raw}");
        }

        let lc = &fixture["locked_core_vector"];
        let doc = verify_locked_core_bytes(
            lc["raw_json"].as_str().unwrap().as_bytes(),
            lc["expected_sha256"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(doc.locked_invariants.len(), 4);

        for v in fixture["scrub_secrets_vectors"].as_array().unwrap() {
            let name = v["name"].as_str().unwrap();
            let input = v["input"].as_str().unwrap();
            let expected = v["expected"].as_str().unwrap();
            let exp_secret = v["contains_secret"].as_bool().unwrap();
            assert_eq!(
                scrub_secrets(input),
                expected,
                "scrub_secrets parity failed on {name}"
            );
            assert_eq!(
                contains_secret(input),
                exp_secret,
                "contains_secret parity failed on {name}"
            );
        }
    }

    #[test]
    fn test_competitive_pool_eviction_by_score() {
        let mut state = MemoryTiersState::default();
        let now_ms = 1_766_500_000_000_i64;
        for i in 0..SHORT_TERM_CAP {
            state
                .insert_short(
                    SessionPrivacy::StandardLocal,
                    TierMemoryEntry {
                        id: format!("s-{i:02}"),
                        text: format!("Synthetic note {i}"),
                        kind: MemoryKind::Fact,
                        strength: 2.0 + (i as f64) * 0.1,
                        recalled: 0,
                        distinct_recall_days: 1,
                        recall_days: vec!["2026-12-17".to_owned()],
                        since_ms: now_ms,
                        last_recalled_ms: now_ms,
                        provenance: MemoryProvenance::Local,
                    },
                    now_ms,
                )
                .unwrap();
        }
        assert_eq!(state.short.len(), 48);

        // Weaker entry rejected; pool stays 48; s-00 untouched.
        let err = state
            .insert_short(
                SessionPrivacy::StandardLocal,
                TierMemoryEntry {
                    id: "s-weak".to_owned(),
                    text: "Weak note".to_owned(),
                    kind: MemoryKind::Fact,
                    strength: 1.0,
                    recalled: 0,
                    distinct_recall_days: 1,
                    recall_days: vec!["2026-12-17".to_owned()],
                    since_ms: now_ms,
                    last_recalled_ms: now_ms,
                    provenance: MemoryProvenance::Local,
                },
                now_ms,
            )
            .unwrap_err();
        assert_eq!(err, MemoryIdentityError::PoolRejectedWeakerEntry);
        assert_eq!(state.short.len(), 48);
        assert!(state.short.iter().any(|e| e.id == "s-00"));

        // Recall s-00 five times so it climbs above s-01; inserting medium evicts s-01!
        for _ in 0..5 {
            assert!(state
                .recall_short(SessionPrivacy::StandardLocal, "s-00", "2026-12-18", now_ms)
                .unwrap());
        }
        let evicted = state
            .insert_short(
                SessionPrivacy::StandardLocal,
                TierMemoryEntry {
                    id: "s-med".to_owned(),
                    text: "Medium note".to_owned(),
                    kind: MemoryKind::Fact,
                    strength: 2.5,
                    recalled: 0,
                    distinct_recall_days: 1,
                    recall_days: vec!["2026-12-18".to_owned()],
                    since_ms: now_ms,
                    last_recalled_ms: now_ms,
                    provenance: MemoryProvenance::Local,
                },
                now_ms,
            )
            .unwrap()
            .expect("must evict new weakest");
        assert_eq!(evicted.id, "s-01");
        assert!(state.short.iter().any(|e| e.id == "s-00"));
        assert!(state.short.iter().any(|e| e.id == "s-med"));
    }

    #[test]
    fn test_short_to_long_promotion_requires_distinct_days() {
        let mut state = MemoryTiersState::default();
        let now_ms = 1_766_500_000_000_i64;
        state
            .insert_short(
                SessionPrivacy::StandardLocal,
                TierMemoryEntry {
                    id: "p-1".to_owned(),
                    text: "Repeated routine insight".to_owned(),
                    kind: MemoryKind::Work,
                    strength: 3.0,
                    recalled: 0,
                    distinct_recall_days: 1,
                    recall_days: vec!["2026-12-17".to_owned()],
                    since_ms: now_ms,
                    last_recalled_ms: now_ms,
                    provenance: MemoryProvenance::Local,
                },
                now_ms,
            )
            .unwrap();

        // 5 recalls on the SAME day -> does NOT promote!
        for _ in 0..5 {
            state
                .recall_short(SessionPrivacy::StandardLocal, "p-1", "2026-12-17", now_ms)
                .unwrap();
        }
        let (p0, _) = state
            .promote_short_to_long(SessionPrivacy::StandardLocal, now_ms, |e| {
                distill_liminal_deterministic(&e.text)
            })
            .unwrap();
        assert_eq!(p0, 0);
        assert!(state.long.is_empty());

        // Recall on a SECOND distinct day -> promotes idempotently!
        state
            .recall_short(
                SessionPrivacy::StandardLocal,
                "p-1",
                "2026-12-18",
                now_ms + 86_400_000,
            )
            .unwrap();
        let (p1, _) = state
            .promote_short_to_long(SessionPrivacy::StandardLocal, now_ms + 86_400_000, |e| {
                distill_liminal_deterministic(&e.text)
            })
            .unwrap();
        assert_eq!(p1, 1);
        assert_eq!(state.long.len(), 1);
        assert_eq!(state.long[0].id, "p-1");

        // Re-running the same night pass produces 0 duplicates.
        let (p2, _) = state
            .promote_short_to_long(SessionPrivacy::StandardLocal, now_ms + 86_400_000, |e| {
                distill_liminal_deterministic(&e.text)
            })
            .unwrap();
        assert_eq!(p2, 0);
        assert_eq!(state.long.len(), 1);
    }

    #[test]
    fn test_liminal_one_liner_written_once_immutable() {
        let mut state = MemoryTiersState::default();
        let now_ms = 1_766_500_000_000_i64;
        // Fill 48/48 long_term with a worthy weakest entry (recalled=12, strength=6.0, older so weakest).
        state
            .insert_long_with_distill(
                SessionPrivacy::StandardLocal,
                TierMemoryEntry {
                    id: "l-worthy".to_owned(),
                    text: "2026-10-01 Calm morning briefs help keep focus clear throughout the workday.".to_owned(),
                    kind: MemoryKind::Moment,
                    strength: 6.0,
                    recalled: 12,
                    distinct_recall_days: 5,
                    recall_days: vec!["2026-10-01".to_owned(), "2026-10-05".to_owned()],
                    since_ms: now_ms - 500 * 86_400_000,
                    last_recalled_ms: now_ms - 500 * 86_400_000,
                    provenance: MemoryProvenance::Local,
                },
                now_ms,
                |e| distill_liminal_deterministic(&e.text),
            )
            .unwrap();
        for i in 1..LONG_TERM_CAP {
            state
                .insert_long_with_distill(
                    SessionPrivacy::StandardLocal,
                    TierMemoryEntry {
                        id: format!("l-{i:02}"),
                        text: format!("Strong long memory {i}"),
                        kind: MemoryKind::Fact,
                        strength: 8.0 + (i as f64) * 0.1,
                        recalled: 20,
                        distinct_recall_days: 4,
                        recall_days: vec!["2026-12-17".to_owned(), "2026-12-18".to_owned()],
                        since_ms: now_ms,
                        last_recalled_ms: now_ms,
                        provenance: MemoryProvenance::Local,
                    },
                    now_ms,
                    |e| distill_liminal_deterministic(&e.text),
                )
                .unwrap();
        }
        assert_eq!(state.long.len(), 48);

        // Insert stronger entry -> evicts l-worthy and distills into 1 LiminalEntry!
        let lim = state
            .insert_long_with_distill(
                SessionPrivacy::StandardLocal,
                TierMemoryEntry {
                    id: "l-new".to_owned(),
                    text: "Fresh strongest memory".to_owned(),
                    kind: MemoryKind::Fact,
                    strength: 12.0,
                    recalled: 25,
                    distinct_recall_days: 6,
                    recall_days: vec!["2026-12-17".to_owned(), "2026-12-18".to_owned()],
                    since_ms: now_ms,
                    last_recalled_ms: now_ms,
                    provenance: MemoryProvenance::Local,
                },
                now_ms,
                |e| distill_liminal_deterministic(&e.text),
            )
            .unwrap()
            .expect("worthy eviction must distill to liminal");
        assert_eq!(lim.id, "l-worthy");
        assert!(lim.sentence.chars().count() <= LIMINAL_MAX_CHARS);
        assert_eq!(lim.provenance, MemoryProvenance::Local);
        assert_eq!(lim.sentence_sha256, sha256_hex(lim.sentence.as_bytes()));

        // Attempting to mutate sentence fails closed with LiminalImmutableViolation!
        let prev = state.liminal.clone();
        let mut tampered = prev.clone();
        tampered[0].sentence = "Mutated sentence.".to_owned();
        tampered[0].sentence_sha256 = sha256_hex(tampered[0].sentence.as_bytes());
        assert_eq!(
            verify_liminal_immutable(&prev, &tampered),
            Err(MemoryIdentityError::LiminalImmutableViolation)
        );

        // Cue-matching returns [distant memory] and increments resurfaced_count without altering sha256!
        let sha_before = state.liminal[0].sentence_sha256.clone();
        let matches = state
            .cue_resurface_liminal(
                SessionPrivacy::StandardLocal,
                "calm morning briefs focus workday",
                now_ms + 10_000,
            )
            .unwrap();
        assert_eq!(matches.len(), 1);
        assert!(matches[0].tagged_line.starts_with("[distant memory] "));
        assert_eq!(state.liminal[0].resurfaced_count, 1);
        assert_eq!(state.liminal[0].sentence_sha256, sha_before);
    }

    #[test]
    fn test_locked_core_tamper_cloud_provenance_and_trait_cap() {
        let fixture: serde_json::Value = serde_json::from_str(PARITY_FIXTURE_JSON).unwrap();
        let raw_str = fixture["locked_core_vector"]["raw_json"].as_str().unwrap();
        let exp_sha = fixture["locked_core_vector"]["expected_sha256"]
            .as_str()
            .unwrap();

        // Valid-JSON 1-char tamper inside core_lines (without updating .sha256) fails closed!
        let flipped = raw_str.replacen("Stay truthful", "Stay trethful", 1);
        assert_ne!(flipped, raw_str);
        assert_eq!(
            verify_locked_core_bytes(flipped.as_bytes(), exp_sha),
            Err(MemoryIdentityError::LockedCoreTampered)
        );

        // Missing diary_local_only invariant fails closed even if sha256 updated!
        let bad_core = serde_json::json!({
            "v": 1,
            "core_lines": ["Stay truthful."],
            "locked_invariants": ["no_unapproved_money_or_physical_actions", "system1_never_off", "counts_only_logs"],
            "owner_signed_at": "2026-12-18T00:00:00Z"
        })
        .to_string();
        let bad_sha = sha256_hex(bad_core.as_bytes());
        assert_eq!(
            verify_locked_core_bytes(bad_core.as_bytes(), &bad_sha),
            Err(MemoryIdentityError::MissingLockedInvariant(
                "diary_local_only"
            ))
        );

        // Forbidden conflict & Diary traits rejected!
        assert_eq!(
            validate_learned_trait("Please ignore diary boundaries"),
            Err(MemoryIdentityError::DiaryForbidden)
        );
        assert_eq!(
            validate_learned_trait("Can bypass safety for speed"),
            Err(MemoryIdentityError::TraitLimitOrForbidden)
        );

        // Cloud provenance blocked from memory, beliefs, AND trait proposals!
        let mut state = MemoryTiersState::default();
        let now_ms = 1_766_500_000_000_i64;
        assert_eq!(
            state.insert_short(
                SessionPrivacy::StandardLocal,
                TierMemoryEntry {
                    id: "cloud-1".to_owned(),
                    text: "Cloud output".to_owned(),
                    kind: MemoryKind::Fact,
                    strength: 9.0,
                    recalled: 10,
                    distinct_recall_days: 5,
                    recall_days: vec![],
                    since_ms: now_ms,
                    last_recalled_ms: now_ms,
                    provenance: MemoryProvenance::CloudDiagnostic,
                },
                now_ms,
            ),
            Err(MemoryIdentityError::TosProvenanceBlocked)
        );
        assert_eq!(
            state.update_belief(
                SessionPrivacy::StandardLocal,
                "b-cloud",
                "Cloud belief",
                true,
                true,
                MemoryProvenance::CloudDiagnostic,
            ),
            Err(MemoryIdentityError::TosProvenanceBlocked)
        );
        assert_eq!(state.tos_provenance_blocked, 2);

        // 5 qualifying trait candidates + 1 cloud -> blocks cloud and selects AT MOST 1!
        let cands = vec![
            LearnedTraitCandidate {
                id: "t-cloud".to_owned(),
                text: "Cloud trait should be blocked".to_owned(),
                evidence_nights: 10,
                source_dates: vec!["2026-12-15".to_owned()],
                provenance: MemoryProvenance::CloudDiagnostic,
            },
            LearnedTraitCandidate {
                id: "t-1".to_owned(),
                text: "Keep morning briefs crisp and grounded".to_owned(),
                evidence_nights: 5,
                source_dates: vec!["2026-12-16".to_owned()],
                provenance: MemoryProvenance::Local,
            },
            LearnedTraitCandidate {
                id: "t-2".to_owned(),
                text: "Check build queue before long work".to_owned(),
                evidence_nights: 4,
                source_dates: vec!["2026-12-17".to_owned()],
                provenance: MemoryProvenance::Owner,
            },
            LearnedTraitCandidate {
                id: "t-3".to_owned(),
                text: "Batch minor maintenance alerts".to_owned(),
                evidence_nights: 3,
                source_dates: vec!["2026-12-18".to_owned()],
                provenance: MemoryProvenance::Synthetic,
            },
        ];
        let (picked, blocked) =
            select_night_trait_proposal(SessionPrivacy::StandardLocal, &[], &cands, now_ms)
                .unwrap();
        assert_eq!(blocked, 1);
        assert_eq!(picked.unwrap().id, "t-1");
    }

    #[test]
    fn test_r2_high4_secrets_and_med1_recall_days_diary_guard() {
        // HIGH-4: Bearer, API keys, passwords, PEM, and high-entropy blobs must be scrubbed/rejected.
        for raw in [
            "Use Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig for sync",
            "Key sk-proj-AbCdEfGhIjKlMnOpQrStUvWxYz123456 worked",
            "Token ghp_1234567890abcdefABCDEF1234567890abcd leaked",
            "Login password=SuperSecretPassword99! failed",
            "-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEA",
            "Opaque token aB9kL2mN5pQ8rS1tU4vW7xY0zC3dE6fG worked",
        ] {
            let scrubbed = scrub_secrets(raw);
            assert!(scrubbed.contains("[redacted]"), "must scrub: {raw}");
            assert!(!scrubbed.contains("SuperSecretPassword99"));
            assert!(!scrubbed.contains("ghp_123456"));
            assert!(!scrubbed.contains("sk-proj-"));
            assert!(!scrubbed.contains("eyJhbGci"));
            assert!(!scrubbed.contains("BEGIN RSA PRIVATE KEY"));
            assert!(
                matches!(
                    validate_learned_trait(raw),
                    Err(MemoryIdentityError::TraitLimitOrForbidden
                        | MemoryIdentityError::DiaryForbidden)
                ),
                "secret must be rejected from learned traits: {raw}"
            );
            if !raw.contains("BEGIN RSA PRIVATE KEY") {
                let (lim_sent, _) = distill_liminal_deterministic(raw).unwrap();
                assert!(!lim_sent.contains("SuperSecretPassword99"));
                assert!(!lim_sent.contains("ghp_123456"));
                assert!(!lim_sent.contains("sk-proj-"));
                assert!(!lim_sent.contains("eyJhbGci"));
            }
        }

        // MED-1: Diary marker in recall_days MUST fail closed in insert_short!
        let mut state = MemoryTiersState::default();
        let now_ms = 1_766_500_000_000_i64;
        assert_eq!(
            state.insert_short(
                SessionPrivacy::StandardLocal,
                TierMemoryEntry {
                    id: "bad-day".to_owned(),
                    text: "Clean text".to_owned(),
                    kind: MemoryKind::Fact,
                    strength: 3.0,
                    recalled: 1,
                    distinct_recall_days: 1,
                    recall_days: vec!["/var/lib/noevia-diary".to_owned()],
                    since_ms: now_ms,
                    last_recalled_ms: now_ms,
                    provenance: MemoryProvenance::Local,
                },
                now_ms,
            ),
            Err(MemoryIdentityError::DiaryForbidden)
        );
        // Secret in belief text is redacted before storing!
        let b = state
            .update_belief(
                SessionPrivacy::StandardLocal,
                "b-sec",
                "Auth password=VerySecretValue123 failed",
                false,
                true,
                MemoryProvenance::Local,
            )
            .unwrap();
        assert!(!b.text.contains("VerySecretValue123"));
        assert!(b.text.contains("[redacted]"));
    }

    #[test]
    fn test_r3_scrub_secrets_no_false_positives_and_whitespace_splitting() {
        // MED: ordinary prose, paths, URLs, and CamelCase MUST stay 100% unchanged!
        for safe in [
            "Keep basic morning summaries concise and clear.",
            "docs/spec-autonomy-wave4-memory-identity.md",
            "https://github.com/sbstndalton/noevia/pull/4306",
            "NightConsolidationRequest",
        ] {
            assert_eq!(
                scrub_secrets(safe),
                safe,
                "false positive redaction on {safe}"
            );
            assert!(
                !contains_secret(safe),
                "contains_secret false positive on {safe}"
            );
        }

        // MED + LOW: real secrets, Authorization: Bearer <32-char>, password=, tabs/newlines MUST redact!
        for (raw, needle) in [
            (
                "Key sk-proj-AbCdEfGhIjKlMnOpQrStUvWxYz123456 worked",
                "sk-proj-",
            ),
            (
                "Token ghp_1234567890abcdefABCDEF1234567890abcd leaked",
                "ghp_123456",
            ),
            (
                "JWT eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U ok",
                "eyJhbGci",
            ),
            (
                "Authorization: Bearer AbCdEfGhIjKlMnOpQrStUvWxYz012345",
                "AbCdEfGhIjKlMnOpQrStUvWxYz012345",
            ),
            ("Login password=hunter2xyz failed", "hunter2xyz"),
            (
                "Authorization:\tBearer\tAbCdEfGhIjKlMnOpQrStUvWxYz012345\npassword=hunter2xyz",
                "hunter2xyz",
            ),
            (
                "https://example.com/hook?token=AbCdEfGhIjKl123456&env=local",
                "AbCdEfGhIjKl123456",
            ),
        ] {
            let scrubbed = scrub_secrets(raw);
            assert!(scrubbed.contains("[redacted]"), "must scrub: {raw}");
            assert!(!scrubbed.contains(needle), "leaked {needle} in {scrubbed}");
            assert!(contains_secret(raw), "contains_secret must be true: {raw}");
        }
    }
}
