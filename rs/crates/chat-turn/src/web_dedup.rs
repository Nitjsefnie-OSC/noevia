//! Turn-local 3-stage near-duplicate guard for web search and web fetch results.
//!
//! Port of `Arm3b_Cascade_EntityGuard` (`dedup_guard_bench_v2.c`):
//! - **Stage 1:** Exact normalized token hash (Unicode-aware, CJK bigram support, 0-token safe,
//!   streaming O(1) across the full bounded `DOC_MAX_BYTES` slice so trailing differences past
//!   `DOC_MAX_TOKENS` never collide).
//! - **Stage 2:** Adaptive MinHash-64 (`splitmix64` seed `0x243f6a8885a308d3`) + 16×4 LSH:
//!   - Short documents (`< 40` tokens): 2-shingles, threshold `42/64` + inline `short_ent_fp[4]`
//!     `>= 50%` overlap check when both documents carry entities.
//!   - Long documents (`>= 40` tokens): 5-shingles (bounded to `DOC_MAX_TOKENS = 5000`), threshold
//!     `32/64`, plus a compact bounded 16-perm tail MinHash check when documents extend past
//!     `DOC_MAX_TOKENS` so shared-prefix/divergent-tail documents never false-flag.
//! - **Stage 3:** Rule-based per-turn entity-novelty inverted posting index for paraphrased
//!   rewrites (bounded per-doc entity cap `24`, per-turn doc cap `256`).
//! - **Stage 4:** Numeric-delta + polarity/negation guard across the full bounded `DOC_MAX_BYTES`
//!   slice (including English negative contractions with ASCII `'` and Unicode curly `’` U+2019,
//!   whole-token boundary semantics, and hyphenated compound immunity).
//!
//! # Non-Negotiable Safety Properties
//! - **Strictly OFF by default:** gated behind `NOEVIA_WEB_DEDUP_GUARD` matching strictly `"1"`.
//! - **Flags ONLY — never drops or alters text:** 100% of the original tool result text is
//!   preserved verbatim; server-generated `[Note: ...]` flags are appended strictly **after**
//!   `</untrusted>` (unforgeable by untrusted web payloads) and bounded to
//!   [`MAX_APPENDED_NOTE_BYTES`].
//! - **Strictly turn-local & web-tools-only:** instantiated fresh per turn, dropped when the turn
//!   ends (zero cross-turn / cross-chat / cross-account state), disabled on EVERY Diary signal
//!   (Diary space, Diary project, Diary chat id, Diary journal, prior-Diary chat, or mid-turn
//!   Diary tool), and strictly allowlisted to web search / web fetch tools.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::prepared::Prepared;

/// Environment switch enabling the turn-local web results near-duplicate guard.
/// Strictly `"1"` enables it; unset, `""`, `"0"`, `"false"`, `"true"`, etc. are all OFF.
pub const WEB_DEDUP_GUARD_ENV: &str = "NOEVIA_WEB_DEDUP_GUARD";

/// Number of MinHash permutations (16 bands × 4 rows).
pub const MH_PERMS: usize = 64;
/// Number of LSH bands.
pub const LSH_BANDS: usize = 16;
/// Number of MinHash rows per LSH band.
pub const LSH_ROWS: usize = 4;
/// Seed for `splitmix64` generating the 64 MinHash permutation pairs `(a, b)`.
const MINHASH_SEED: u64 = 0x243f_6a88_85a3_08d3;

/// Token count boundary separating short docs (`< 40` tokens) from long docs (`>= 40` tokens).
pub const SHORT_DOC_TOK: usize = 40;
/// Stage 2 MinHash match threshold for short docs (`42/64 = 0.65625`).
pub const SHORT_MH_THRESH: usize = 42;
/// Stage 2 MinHash match threshold for long docs (`32/64 = 0.50`).
pub const LONG_MH_THRESH: usize = 32;
/// Inline entity fingerprint count stored for short-doc Stage 2 verification.
pub const SHORT_ENT_FP_K: usize = 4;

/// Compact tail MinHash permutation count used ONLY when a document extends past `DOC_MAX_TOKENS`.
const TAIL_MH_PERMS: usize = 16;
/// Minimum tail MinHash matches (`8/16 = 0.50`) required when both documents have substantial tails.
const TAIL_MH_THRESH: usize = 8;
/// Maximum tail tokens shingled past `DOC_MAX_TOKENS` (bounds tail work strictly O(5,000)).
const TAIL_MAX_TOKENS: usize = 5_000;
/// Tail length (in tokens past `DOC_MAX_TOKENS`) considered substantial for one-sided tail checks.
const SUBSTANTIAL_TAIL_TOKENS: usize = 500;

/// Maximum unique entities indexed per document (Stage 3).
pub const ENT_MAX_PER_DOC: usize = 24;
/// Maximum stored numeric/polarity signature tokens before overflow accumulators take over.
const MAX_SIG_TOKENS: usize = 64;
/// Hard token cap per document for Stage 2 MinHash shingling (`DOC_MAX_TOKENS = 5000`).
pub const DOC_MAX_TOKENS: usize = 5_000;
/// Hard input byte cap per document (256 KiB, truncated safely on a UTF-8 char boundary).
pub const DOC_MAX_BYTES: usize = 256 * 1024;
/// Hard document cap indexed within one turn so memory stays tiny even on pathological turns.
pub const TURN_MAX_DOCS: usize = 256;
/// Maximum document frequency for an entity posting bucket in Stage 3.
const ENT_MAX_DF: usize = 800;

/// Maximum raw payload bytes inspected when extracting multi-item JSON or numbered results.
pub const MAX_EXTRACT_BYTES: usize = 256 * 1024;
/// Hard cap on items extracted and checked from any single tool call.
pub const MAX_ITEMS_PER_CALL: usize = 32;
/// Hard cap on individual `[Note: ...]` lines emitted for any single tool call.
pub const MAX_NOTES_PER_CALL: usize = 16;
/// Hard byte cap on the entire appended note block per tool call (including leading newlines and
/// any `(+N more near-copies)` summary line) so untrusted payloads can never blow past
/// `tool_result_cap`.
pub const MAX_APPENDED_NOTE_BYTES: usize = 1_024;

/// Explicit allowlist of web search and web fetch tool names eligible for turn-local dedup
/// flagging. Any tool not in this list (including `diary_*`, `project_search`, `drive_*`,
/// `nc_*`, `storage_*`, memory tools, code tools, etc.) is NEVER inspected or annotated.
pub const WEB_DEDUP_TOOLS: &[&str] = &[
    "tavily_search",
    "tavily_extract",
    "tavily_research",
    "tavily_crawl",
    "tavily_map",
    "web_search",
    "web_fetch",
    "fetch_url",
    "wikipedia_search",
    "wikipedia_read",
    "browse",
    "browse_url",
    "web_extract",
    "web_crawl",
];

/// Subset of [`WEB_DEDUP_TOOLS`] that return multi-item search result lists (where numbered
/// plain-text splitting is safe when the payload is not JSON).
const MULTI_ITEM_SEARCH_TOOLS: &[&str] = &[
    "tavily_search",
    "web_search",
    "wikipedia_search",
    "tavily_research",
];

/// Strict flag parser: only exact `"1"` enables the guard (same convention as `prompt_prefix`).
#[must_use]
pub fn flag_is_one(raw: Option<&str>) -> bool {
    crate::prompt_prefix::flag_is_one(raw)
}

/// Whether `NOEVIA_WEB_DEDUP_GUARD` is strictly `"1"` in the process environment.
#[must_use]
pub fn web_dedup_guard_enabled() -> bool {
    flag_is_one(std::env::var(WEB_DEDUP_GUARD_ENV).ok().as_deref())
}

/// True ONLY when `name` is an explicitly allowlisted web search or web fetch tool.
#[must_use]
pub fn is_web_dedup_tool(name: &str) -> bool {
    WEB_DEDUP_TOOLS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(name))
}

fn is_multi_item_search_tool(name: &str) -> bool {
    MULTI_ITEM_SEARCH_TOOLS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(name))
}

/* ============================================================================
 * Fail-Closed Diary Scope Detection (mirrors policy-leaves::diary_scope)
 * ============================================================================ */

fn is_diary_ws(c: char) -> bool {
    matches!(
        c as u32,
        0x0009..=0x000D
            | 0x0020
            | 0x0085
            | 0x00A0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
    )
}

fn is_diary_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFF8
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

fn normalise_diary_id(s: &str) -> String {
    let cleaned: String = s.chars().filter(|&c| !is_diary_invisible(c)).collect();
    let trimmed = cleaned.trim_matches(is_diary_ws);
    let mut out = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        let folded = match c as u32 {
            u @ 0xFF01..=0xFF5E => char::from_u32(u - 0xFEE0).unwrap_or(c),
            _ => c,
        };
        if folded == '\u{0130}' {
            out.push('i');
        } else {
            for lc in folded.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

/// Fail-closed check for a Diary space identifier (`diary`, `diary-extras`, fullwidth/invisible
/// look-alikes, etc.).
#[must_use]
pub fn is_diary_space(s: &str) -> bool {
    normalise_diary_id(s).starts_with("diary")
}

/// Fail-closed check for a Diary chat identifier (`diary-...` or `diary_...`).
#[must_use]
pub fn is_diary_chat_id(s: &str) -> bool {
    let n = normalise_diary_id(s);
    n.starts_with("diary-") || n.starts_with("diary_")
}

/// Fail-closed check for a Diary project or journal marker (`cowork-diary-extras`,
/// `cowork-chat-context-diary-*`, `cowork-chat-context-diary_*`, `diary*`, `journal*`).
/// Matches `chat_prepare::retrieval::diary_project` and `policy_leaves::diary_scope`.
#[must_use]
pub fn is_diary_project(s: &str) -> bool {
    let n = normalise_diary_id(s);
    n.starts_with("diary")
        || n.starts_with("journal")
        || n == "cowork-diary-extras"
        || n.starts_with("cowork-chat-context-diary-")
        || n.starts_with("cowork-chat-context-diary_")
}

/// Fail-closed scan of prior conversation messages for any Diary tool call (`tool`/`function`
/// message `name` or assistant `tool_calls`/`toolCalls` entry matching [`is_diary_tool`]).
fn messages_have_diary_tool(messages: &[js_json::JValue]) -> bool {
    for msg in messages {
        if matches!(msg.get("role").as_str(), Some("tool" | "function"))
            && msg.get("name").as_str().is_some_and(is_diary_tool)
        {
            return true;
        }
        for key in ["tool_calls", "toolCalls"] {
            if let js_json::JValue::Arr(calls) = msg.get(key) {
                for call in calls {
                    let name = call
                        .get("name")
                        .as_str()
                        .or_else(|| call.get("function").get("name").as_str());
                    if name.is_some_and(is_diary_tool) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Fail-closed check for a Diary tool name (`diary`, `diary_*`, `diary-*`, `noevia_diary*`,
/// `noevia-diary*` in any `__`, `.`, `/`, or `:` segment).
#[must_use]
pub fn is_diary_tool(name: &str) -> bool {
    let norm = normalise_diary_id(name);
    norm.split("__")
        .flat_map(|part| part.split(['.', '/', ':']))
        .any(|seg| {
            let seg = seg.trim_matches(is_diary_ws);
            seg == "diary"
                || seg.starts_with("diary_")
                || seg.starts_with("diary-")
                || seg.starts_with("noevia_diary")
                || seg.starts_with("noevia-diary")
        })
}

/// True whenever `Prepared` carries ANY static Diary signal (recovery journal, Diary space,
/// Diary project including `cowork-chat-context-diary-*`/`_*`, Diary chat id/key, Diary title
/// chat/list id, or any prior Diary tool call in `p.messages`).
#[must_use]
pub fn is_diary_prepared(p: &Prepared) -> bool {
    p.diary_journal.is_some()
        || p.space_id.as_deref().is_some_and(is_diary_space)
        || p.project_id.as_deref().is_some_and(is_diary_project)
        || p.chat_id.as_deref().is_some_and(is_diary_chat_id)
        || p.chat_key.as_deref().is_some_and(is_diary_space)
        || is_diary_chat_id(&p.title.chat_id)
        || p.title.list_id.as_deref().is_some_and(is_diary_project)
        || messages_have_diary_tool(&p.messages)
}

/// Which cascade stage detected a near-duplicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchStage {
    /// Stage 1: exact normalized token hash match.
    ExactHash,
    /// Stage 2: adaptive MinHash-64 + 16×4 LSH match (with short-doc entity-fp check).
    MinHashLsh,
    /// Stage 3: rule-based entity-novelty overlap match.
    EntityNovelty,
}

/// Result of checking one web item against earlier items in the same turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DuplicateMatch {
    /// 1-based turn-local index of the earliest matching source (`#N`).
    pub source_index: usize,
    /// Which stage matched.
    pub stage: MatchStage,
}

/* ============================================================================
 * Deterministic Hashing & MinHash Permutations (identical to dedup_guard_bench_v2.c)
 * ============================================================================ */

#[inline]
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[inline]
fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[inline]
fn mix32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

#[inline]
fn fnv1a_step(h: u64, b: u8) -> u64 {
    (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
}

#[inline]
fn fnv1a32_step(h: u32, b: u8) -> u32 {
    (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
}

fn fnv1a32_lower_str(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for ch in s.chars() {
        for lc in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            for &b in lc.encode_utf8(&mut buf).as_bytes() {
                h = fnv1a32_step(h, b);
            }
        }
    }
    h
}

struct MinHashPerms {
    a: [u64; MH_PERMS],
    b: [u64; MH_PERMS],
}

fn minhash_perms() -> &'static MinHashPerms {
    static PERMS: OnceLock<MinHashPerms> = OnceLock::new();
    PERMS.get_or_init(|| {
        let mut st = MINHASH_SEED;
        let mut a = [0u64; MH_PERMS];
        let mut b = [0u64; MH_PERMS];
        for (ka, kb) in a.iter_mut().zip(b.iter_mut()) {
            *ka = splitmix64(&mut st) | 1;
            *kb = splitmix64(&mut st) | 1;
        }
        MinHashPerms { a, b }
    })
}

/* ============================================================================
 * Polarity Lexicon + Negative Contractions + Entity Stops
 * ============================================================================ */

/// Polarity ID shared by `"not"` and English negative contractions so positive-vs-negative
/// pairs always differ in `n_pol` while `"does not"` <-> `"doesn't"` share polarity.
const POL_NOT: u8 = 1;

/// Exact Stage 4 polarity lexicon from `dedup_guard_bench_v2.c` plus English negative contractions
/// (matching both ASCII `'` and Unicode curly `’` U+2019 after normalization).
fn lookup_polarity_word(raw: &str) -> u8 {
    if raw.len() < 2 || raw.len() > 24 {
        return 0;
    }
    let mut norm = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '\'' || ch == '\u{2019}' {
            norm.push('\'');
        } else if ch.is_ascii_alphabetic() {
            norm.push(ch.to_ascii_lowercase());
        } else {
            return 0;
        }
    }
    match norm.as_str() {
        // Negative polarity (dedup_guard_bench_v2.c ids 1..=15)
        "not" => POL_NOT,
        "never" => 2,
        "no" => 3,
        "none" => 4,
        "without" => 5,
        "failed" => 6,
        "denied" => 7,
        "disabled" => 8,
        "blocked" => 9,
        "rejected" => 10,
        "removed" => 11,
        "false" => 12,
        "off" => 13,
        "down" => 14,
        "error" => 15,
        // English negative contractions (both ASCII ' and curly ’ normalized to ')
        "don't" | "can't" | "won't" | "isn't" | "aren't" | "wasn't" | "weren't" | "doesn't"
        | "didn't" | "haven't" | "hasn't" | "hadn't" | "couldn't" | "wouldn't" | "shouldn't"
        | "mustn't" | "needn't" | "cannot" | "ain't" | "shan't" | "mightn't" | "daren't" => POL_NOT,
        // Positive polarity (dedup_guard_bench_v2.c ids 16..=25)
        "confirmed" => 16,
        "enabled" => 17,
        "allowed" => 18,
        "passed" => 19,
        "approved" => 20,
        "added" => 21,
        "true" => 22,
        "on" => 23,
        "up" => 24,
        "ok" => 25,
        _ => 0,
    }
}

fn is_common_ent_stop(tok: &str) -> bool {
    let char_count = tok.chars().count();
    if char_count < 2 {
        return true;
    }
    if char_count > 4 || !tok.is_ascii() {
        return false;
    }
    let lower = tok.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "into"
            | "that"
            | "this"
            | "are"
            | "was"
            | "were"
            | "has"
            | "have"
            | "had"
            | "but"
            | "all"
            | "its"
    )
}

/* ============================================================================
 * Unicode-Safe Slicing, CJK/No-Space Tokenization, and Feature Extraction
 * ============================================================================ */

/// Truncate `text` to at most `max_bytes` bytes on a valid UTF-8 character boundary.
fn cap_utf8_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("")
}

/// Scripts written without inter-word spaces (Chinese, Japanese, Thai, Lao, Khmer, Myanmar).
#[inline]
fn is_unspaced_script(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{309F}'   // Hiragana
            | '\u{30A0}'..='\u{30FF}' // Katakana
            | '\u{31F0}'..='\u{31FF}' // Katakana Phonetic Extensions
            | '\u{3400}'..='\u{4DBF}' // CJK Unified Ideographs Extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK Unified Ideographs
            | '\u{F900}'..='\u{FAFF}' // CJK Compatibility Ideographs
            | '\u{20000}'..='\u{2FA1F}' // CJK Extensions B..F & Compat Supplement
            | '\u{0E00}'..='\u{0E7F}' // Thai
            | '\u{0E80}'..='\u{0EFF}' // Lao
            | '\u{1000}'..='\u{109F}' // Myanmar
            | '\u{1780}'..='\u{17FF}' // Khmer
    )
}

/// Combining diacritics / Arabic tashkeel that should not split an alphanumeric word in half.
#[inline]
fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}' // Combining Diacritical Marks
            | '\u{064B}'..='\u{065F}' // Arabic Harakat / Tashkeel
            | '\u{0670}' // Arabic Superscript Alef
    )
}

/// Compact O(1)-RAM tail MinHash sketch updated incrementally for tokens past `DOC_MAX_TOKENS`.
struct TailSketch {
    sig: [u32; TAIL_MH_PERMS],
    ring: [u32; 5],
    count: usize,
}

impl TailSketch {
    fn new() -> Self {
        Self {
            sig: [u32::MAX; TAIL_MH_PERMS],
            ring: [0u32; 5],
            count: 0,
        }
    }

    fn push(&mut self, tok_hash: u32) {
        if self.count >= TAIL_MAX_TOKENS {
            return;
        }
        let pos = self.count % 5;
        if let Some(slot) = self.ring.get_mut(pos) {
            *slot = tok_hash;
        }
        self.count += 1;
        if self.count >= 5 {
            let start = self.count % 5;
            let mut sh: u64 = 0xcbf2_9ce4_8422_2325;
            for offset in 0..5 {
                let t = self.ring.get((start + offset) % 5).copied().unwrap_or(0);
                sh ^= u64::from(t);
                sh = sh.wrapping_mul(0x0000_0100_0000_01b3);
            }
            let perms = minhash_perms();
            for (slot, (&a, &b)) in self
                .sig
                .iter_mut()
                .zip(perms.a.iter().zip(perms.b.iter()).take(TAIL_MH_PERMS))
            {
                let hv = (a.wrapping_mul(sh).wrapping_add(b) >> 32) as u32;
                if hv < *slot {
                    *slot = hv;
                }
            }
        }
    }

    fn finish(&self) -> Option<[u32; TAIL_MH_PERMS]> {
        (self.count >= 5).then_some(self.sig)
    }
}

struct NormTokens {
    exact_hash: u64,
    tok_hashes: Vec<u32>,
    total_tokens: usize,
    truncated_by_bytes: bool,
    tail_mh: Option<[u32; TAIL_MH_PERMS]>,
}

struct TokenAcc {
    eh: u64,
    tok_hashes: Vec<u32>,
    total_tokens: usize,
    first: bool,
    tail: Option<TailSketch>,
}

impl TokenAcc {
    fn new() -> Self {
        Self {
            eh: 0xcbf2_9ce4_8422_2325,
            tok_hashes: Vec::with_capacity(64),
            total_tokens: 0,
            first: true,
            tail: None,
        }
    }

    fn push_token(&mut self, chars: &[char]) {
        if chars.is_empty() {
            return;
        }
        if !self.first {
            self.eh = fnv1a_step(self.eh, b' ');
        }
        self.first = false;
        let mut th: u32 = 0x811c_9dc5;
        let mut buf = [0u8; 4];
        for &c in chars {
            for lc in c.to_lowercase() {
                for &b in lc.encode_utf8(&mut buf).as_bytes() {
                    self.eh = fnv1a_step(self.eh, b);
                    th = fnv1a32_step(th, b);
                }
            }
        }
        self.total_tokens = self.total_tokens.saturating_add(1);
        if self.tok_hashes.len() < DOC_MAX_TOKENS {
            self.tok_hashes.push(th);
        } else {
            self.tail.get_or_insert_with(TailSketch::new).push(th);
        }
    }

    fn flush_word(&mut self, word_buf: &mut Vec<char>) {
        if !word_buf.is_empty() {
            self.push_token(word_buf);
            word_buf.clear();
        }
    }

    fn flush_cjk(&mut self, cjk_buf: &mut Vec<char>) {
        if cjk_buf.is_empty() {
            return;
        }
        if cjk_buf.len() == 1 {
            self.push_token(cjk_buf);
        } else {
            for pair in cjk_buf.windows(2) {
                self.push_token(pair);
            }
        }
        cjk_buf.clear();
    }
}

/// Extract normalized Unicode tokens across the full `DOC_MAX_BYTES`-bounded slice:
/// - `tok_hashes` (for Stage 2 MinHash-64) is strictly capped at `DOC_MAX_TOKENS` (`5,000`).
/// - `exact_hash` and `total_tokens` continue streaming in O(1) RAM across the entire bounded
///   slice (matching `dedup_guard_bench_v2.c`) so trailing differences past token 5,000 never
///   collide on Stage 1.
/// - `tail_mh` summarizes tail 5-shingles past token `5,000` (bounded to `TAIL_MAX_TOKENS`) in
///   O(1) RAM so shared-prefix/divergent-tail long docs do not false-flag on Stage 2.
fn extract_norm_tokens(text: &str) -> NormTokens {
    let truncated_by_bytes = text.len() > DOC_MAX_BYTES;
    let bounded = cap_utf8_bytes(text, DOC_MAX_BYTES);
    let mut acc = TokenAcc::new();
    let mut word_buf: Vec<char> = Vec::with_capacity(32);
    let mut cjk_buf: Vec<char> = Vec::with_capacity(32);

    for ch in bounded.chars() {
        if is_unspaced_script(ch) {
            acc.flush_word(&mut word_buf);
            cjk_buf.push(ch);
            if cjk_buf.len() >= 1024 {
                // Keep the trailing char so the next bigram stays seamless across chunk flushes.
                let last = cjk_buf.last().copied();
                acc.flush_cjk(&mut cjk_buf);
                if let Some(c) = last {
                    cjk_buf.push(c);
                }
            }
        } else if ch.is_alphanumeric() {
            acc.flush_cjk(&mut cjk_buf);
            word_buf.push(ch);
        } else if is_combining_mark(ch) && !word_buf.is_empty() {
            word_buf.push(ch);
        } else {
            acc.flush_word(&mut word_buf);
            acc.flush_cjk(&mut cjk_buf);
        }
    }
    acc.flush_word(&mut word_buf);
    acc.flush_cjk(&mut cjk_buf);

    let nt = acc.total_tokens as u64;
    let exact_hash = mix64(acc.eh ^ nt.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let tail_mh = acc.tail.as_ref().and_then(TailSketch::finish);
    NormTokens {
        exact_hash,
        tok_hashes: acc.tok_hashes,
        total_tokens: acc.total_tokens,
        truncated_by_bytes,
        tail_mh,
    }
}

fn compute_minhash_from_tokens(
    tok: &[u32],
    w: usize,
    exact_hash: u64,
) -> [u32; MH_PERMS] {
    let perms = minhash_perms();
    let mut sig = [u32::MAX; MH_PERMS];
    if tok.is_empty() {
        let base = mix64(0xdead_beef_cafe_babe);
        for (slot, (&a, &b)) in sig.iter_mut().zip(perms.a.iter().zip(perms.b.iter())) {
            *slot = (a.wrapping_mul(base).wrapping_add(b) >> 32) as u32;
        }
        return sig;
    }
    if tok.len() < w {
        for (slot, (&a, &b)) in sig.iter_mut().zip(perms.a.iter().zip(perms.b.iter())) {
            *slot = (a.wrapping_mul(exact_hash).wrapping_add(b) >> 32) as u32;
        }
        return sig;
    }

    for shingle in tok.windows(w) {
        let mut sh: u64 = 0xcbf2_9ce4_8422_2325;
        for &t in shingle {
            sh ^= u64::from(t);
            sh = sh.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for (slot, (&a, &b)) in sig.iter_mut().zip(perms.a.iter().zip(perms.b.iter())) {
            let hv = (a.wrapping_mul(sh).wrapping_add(b) >> 32) as u32;
            if hv < *slot {
                *slot = hv;
            }
        }
    }
    sig
}

#[inline]
fn lsh_band_hash(sig: &[u32; MH_PERMS], band: usize) -> u32 {
    let base = band * LSH_ROWS;
    let p0 = sig.get(base).copied().unwrap_or(0);
    let p1 = sig.get(base + 1).copied().unwrap_or(0);
    let p2 = sig.get(base + 2).copied().unwrap_or(0);
    let p3 = sig.get(base + 3).copied().unwrap_or(0);
    let mut h: u32 = 0x811c_9dc5 ^ ((band as u32).wrapping_mul(0x9e37_79b1));
    h = (h ^ p0).wrapping_mul(0x0100_0193);
    h = (h ^ p1).wrapping_mul(0x0100_0193);
    h = (h ^ p2).wrapping_mul(0x0100_0193);
    h = (h ^ p3).wrapping_mul(0x0100_0193);
    mix32(h)
}

#[inline]
fn minhash_matches(a: &[u32; MH_PERMS], b: &[u32; MH_PERMS]) -> usize {
    a.iter().zip(b.iter()).filter(|(x, y)| x == y).count()
}

#[inline]
fn tail_mh_ok(
    cand_total: usize,
    cand_tail: Option<&[u32; TAIL_MH_PERMS]>,
    q_total: usize,
    q_tail: Option<&[u32; TAIL_MH_PERMS]>,
) -> bool {
    match (cand_tail, q_tail) {
        (None, None) => true,
        (Some(ct), Some(qt)) => {
            let eq = ct.iter().zip(qt.iter()).filter(|(x, y)| x == y).count();
            eq >= TAIL_MH_THRESH
        }
        // One document ends <= DOC_MAX_TOKENS while the other continues past it: reject only when
        // the overhang is substantial (>= SUBSTANTIAL_TAIL_TOKENS), allowing minor header/footer
        // spillover near the 5,000-token boundary.
        (Some(_), None) => cand_total.saturating_sub(DOC_MAX_TOKENS) < SUBSTANTIAL_TAIL_TOKENS,
        (None, Some(_)) => q_total.saturating_sub(DOC_MAX_TOKENS) < SUBSTANTIAL_TAIL_TOKENS,
    }
}

#[derive(Debug, Clone, Default)]
struct DocMeta {
    ents: Vec<u32>,
    num_hash: u64,
    n_nums: u16,
    pol_hash: u64,
    n_pol: u16,
}

#[inline]
fn is_span_char(ch: char) -> bool {
    ch.is_alphanumeric() || is_combining_mark(ch) || ch == '-' || ch == '$' || ch == '%'
}

#[inline]
fn is_apostrophe(ch: char) -> bool {
    ch == '\'' || ch == '\u{2019}'
}

#[inline]
fn is_digit_char(ch: char) -> bool {
    ch.is_ascii_digit() || ch.is_numeric()
}

/// Extract Stage 3 entities and Stage 4 numeric + polarity signatures across the full
/// `DOC_MAX_BYTES`-bounded slice (no early break at `DOC_MAX_TOKENS`, matching
/// `dedup_guard_bench_v2.c` so Stage 4 never misses tail contradictions; `ents` is capped at 24
/// and `nums`/`pols` are capped at 64 + O(1) overflow accumulators).
fn extract_doc_meta(text: &str) -> DocMeta {
    let bounded = cap_utf8_bytes(text, DOC_MAX_BYTES);
    let mut meta = DocMeta {
        ents: Vec::with_capacity(ENT_MAX_PER_DOC),
        ..DocMeta::default()
    };

    let mut nums: Vec<u64> = Vec::with_capacity(16);
    let mut num_overflow_xor: u64 = 0;
    let mut num_overflow_sum: u64 = 0;
    let mut total_nums: u32 = 0;

    let mut pols: Vec<u8> = Vec::with_capacity(16);
    let mut pol_overflow_sum: u64 = 0;
    let mut total_pol: u32 = 0;

    let mut sent_start = true;

    let mut iter = bounded.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if !is_span_char(ch) {
            if matches!(ch, '.' | '!' | '?' | '\n' | '\r' | '。' | '！' | '？') {
                sent_start = true;
            }
            continue;
        }

        let start = idx;
        let mut end = idx + ch.len_utf8();
        let mut prev_ch = ch;

        while let Some(&(next_idx, next_ch)) = iter.peek() {
            if is_span_char(next_ch) {
                iter.next();
                end = next_idx + next_ch.len_utf8();
                prev_ch = next_ch;
            } else if (next_ch == '.' || next_ch == ',') && is_digit_char(prev_ch) {
                let after_byte = next_idx + next_ch.len_utf8();
                let next_after = bounded.get(after_byte..).and_then(|s| s.chars().next());
                if next_after.is_some_and(is_digit_char) {
                    iter.next();
                    end = after_byte;
                    prev_ch = next_ch;
                } else {
                    break;
                }
            } else if is_apostrophe(next_ch) && prev_ch.is_alphabetic() {
                let after_byte = next_idx + next_ch.len_utf8();
                let next_after = bounded.get(after_byte..).and_then(|s| s.chars().next());
                if next_after.is_some_and(char::is_alphabetic) {
                    iter.next();
                    end = after_byte;
                    prev_ch = next_ch;
                } else {
                    break;
                }
            } else {
                break;
            }
        }

        let raw_span = bounded.get(start..end).unwrap_or("");
        let tok = raw_span.trim_matches('-');
        if tok.is_empty() {
            continue;
        }

        let mut has_upper_first = false;
        let mut has_upper_inner = false;
        let mut has_digit = false;
        let mut has_alpha = false;
        let mut has_hyphen = false;
        let mut char_len: usize = 0;

        for (k, tc) in tok.chars().enumerate() {
            char_len += 1;
            if k == 0 && tc.is_uppercase() {
                has_upper_first = true;
            } else if k > 0 && tc.is_uppercase() {
                has_upper_inner = true;
            }
            if is_digit_char(tc) {
                has_digit = true;
            }
            if tc.is_alphabetic() {
                has_alpha = true;
            }
            if tc == '-' {
                has_hyphen = true;
            }
        }

        // Stage 3 Entity extraction: rule-based structural detector.
        let is_ent = has_digit
            || has_upper_inner
            || (has_upper_first && !sent_start && !is_common_ent_stop(tok))
            || (has_upper_first && has_hyphen && char_len >= 3);

        if is_ent && meta.ents.len() < ENT_MAX_PER_DOC {
            let mut eh = fnv1a32_lower_str(tok);
            if eh == 0 {
                eh = 1;
            }
            if !meta.ents.contains(&eh) {
                meta.ents.push(eh);
            }
        }

        // Stage 4a Numeric-Delta Guard.
        if has_digit {
            let mut nh: u64 = 0xcbf2_9ce4_8422_2325;
            let mut buf = [0u8; 4];
            if !has_alpha {
                for tc in tok.chars() {
                    if tc == ',' {
                        continue;
                    }
                    for lc in tc.to_lowercase() {
                        for &b in lc.encode_utf8(&mut buf).as_bytes() {
                            nh = fnv1a_step(nh, b);
                        }
                    }
                }
            } else {
                let mut tc_iter = tok.chars().peekable();
                while let Some(tc) = tc_iter.next() {
                    if tc == '$' || tc == '%' || tc == '.' || is_digit_char(tc) {
                        for &b in tc.encode_utf8(&mut buf).as_bytes() {
                            nh = fnv1a_step(nh, b);
                        }
                    } else if tc == '-' && tc_iter.peek().copied().is_some_and(is_digit_char) {
                        nh = fnv1a_step(nh, b'#');
                    }
                }
            }
            nh = mix64(nh);
            total_nums = total_nums.saturating_add(1);
            if nums.len() < MAX_SIG_TOKENS {
                nums.push(nh);
            } else {
                num_overflow_xor ^= nh;
                num_overflow_sum = num_overflow_sum.wrapping_add(mix64(nh));
            }
        }

        // Stage 4b Polarity / Negation Guard: whole token only (never split across internal '-').
        if has_alpha && !has_hyphen {
            let pid = lookup_polarity_word(tok);
            if pid != 0 {
                total_pol = total_pol.saturating_add(1);
                if pols.len() < MAX_SIG_TOKENS {
                    pols.push(pid);
                } else {
                    pol_overflow_sum = pol_overflow_sum.wrapping_add(mix64(u64::from(pid)));
                }
            }
        }

        sent_start = false;
    }

    if total_nums > 0 {
        nums.sort_unstable();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &v in &nums {
            h = mix64(h ^ v);
        }
        h ^= num_overflow_xor;
        h = h.wrapping_add(num_overflow_sum);
        meta.num_hash = mix64(h ^ u64::from(total_nums));
        meta.n_nums = u16::try_from(total_nums).unwrap_or(u16::MAX);
    }

    if total_pol > 0 {
        pols.sort_unstable();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &pid in &pols {
            h = fnv1a_step(h, pid);
        }
        h = h.wrapping_add(pol_overflow_sum);
        meta.pol_hash = mix64(h ^ u64::from(total_pol));
        meta.n_pol = u16::try_from(total_pol).unwrap_or(u16::MAX);
    }

    meta
}

#[inline]
fn ent_fp16(eh: u32) -> u16 {
    let h = mix32(eh);
    let fp = (h ^ (h >> 16)) as u16;
    if fp == 0 { 1 } else { fp }
}

fn compute_short_ent_fp(ents: &[u32]) -> [u16; SHORT_ENT_FP_K] {
    let mut out = [0u16; SHORT_ENT_FP_K];
    let mut n: usize = 0;
    for &eh in ents {
        let fp = ent_fp16(eh);
        if n < SHORT_ENT_FP_K {
            if let Some(slot) = out.get_mut(n) {
                *slot = fp;
            }
            n += 1;
            if let Some(prefix) = out.get_mut(..n) {
                prefix.sort_unstable();
            }
        } else if out.get(SHORT_ENT_FP_K - 1).is_some_and(|&last| fp < last) {
            if let Some(slot) = out.get_mut(SHORT_ENT_FP_K - 1) {
                *slot = fp;
            }
            out.sort_unstable();
        }
    }
    out
}

fn short_ent_fp_ok(c_fp: &[u16; SHORT_ENT_FP_K], q_fp: &[u16; SHORT_ENT_FP_K]) -> bool {
    let nc = c_fp.iter().filter(|&&x| x != 0).count();
    let nq = q_fp.iter().filter(|&&x| x != 0).count();
    if nc == 0 || nq == 0 {
        return true;
    }
    let mut shared = 0usize;
    for &qv in q_fp.iter().take(nq) {
        if c_fp.iter().take(nc).any(|&cv| cv == qv) {
            shared += 1;
        }
    }
    let denom = nq.max(nc);
    shared.saturating_mul(2) >= denom
}

/* ============================================================================
 * Per-Turn Guard State (Strictly Turn-Local, Zero Static/Global Mutable State)
 * ============================================================================ */

struct IndexedDoc {
    /// 1-based turn-local source number (`#N`).
    source_index: usize,
    exact_hash: u64,
    total_tokens: usize,
    truncated_by_bytes: bool,
    is_short: bool,
    minhash: [u32; MH_PERMS],
    tail_mh: Option<[u32; TAIL_MH_PERMS]>,
    short_ent_fp: [u16; SHORT_ENT_FP_K],
    ent_count: usize,
    num_hash: u64,
    n_nums: u16,
    pol_hash: u64,
    n_pol: u16,
}

struct PreparedDoc {
    exact_hash: u64,
    total_tokens: usize,
    truncated_by_bytes: bool,
    is_short: bool,
    sig: [u32; MH_PERMS],
    tail_mh: Option<[u32; TAIL_MH_PERMS]>,
    short_ent_fp: [u16; SHORT_ENT_FP_K],
    meta: DocMeta,
}

impl PreparedDoc {
    fn from_text(text: &str) -> Self {
        let norm = extract_norm_tokens(text);
        let total_tokens = norm.total_tokens;
        let is_short = total_tokens < SHORT_DOC_TOK;
        let w = if is_short { 2 } else { 5 };
        let sig = compute_minhash_from_tokens(&norm.tok_hashes, w, norm.exact_hash);
        let meta = extract_doc_meta(text);
        let short_ent_fp = if is_short {
            compute_short_ent_fp(&meta.ents)
        } else {
            [0u16; SHORT_ENT_FP_K]
        };
        Self {
            exact_hash: norm.exact_hash,
            total_tokens,
            truncated_by_bytes: norm.truncated_by_bytes,
            is_short,
            sig,
            tail_mh: norm.tail_mh,
            short_ent_fp,
            meta,
        }
    }
}

/// Strictly turn-local 3-stage near-duplicate guard for web search & web fetch results.
///
/// Created fresh at the start of a turn when `NOEVIA_WEB_DEDUP_GUARD=1` (and no Diary signal is
/// active), and dropped when the turn finishes (or immediately if a Diary tool is invoked mid-turn).
pub struct WebDedupGuard {
    docs: Vec<IndexedDoc>,
    /// Stage 1: exact normalized hash -> doc slot indices in `docs`.
    exact_index: HashMap<u64, Vec<usize>>,
    /// Stage 2: 16 LSH band tables mapping band hash -> doc slot indices in `docs`.
    lsh_bands: [HashMap<u32, Vec<usize>>; LSH_BANDS],
    /// Stage 3: entity hash -> doc slot indices in `docs`.
    ent_postings: HashMap<u32, Vec<usize>>,
    /// Next 1-based turn-local result number (`#1`, `#2`, ...).
    next_item_num: usize,
}

impl Default for WebDedupGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl WebDedupGuard {
    /// Create a fresh, empty per-turn guard.
    #[must_use]
    pub fn new() -> Self {
        Self {
            docs: Vec::new(),
            exact_index: HashMap::new(),
            lsh_bands: std::array::from_fn(|_| HashMap::new()),
            ent_postings: HashMap::new(),
            next_item_num: 1,
        }
    }

    /// Number of unique source documents currently indexed in this turn.
    #[must_use]
    pub fn indexed_count(&self) -> usize {
        self.docs.len()
    }

    /// Check `text` against earlier web results in this turn and record it if novel.
    ///
    /// - Empty / 0-token documents NEVER match and are never indexed (but still advance the
    ///   turn-local item number so 1-based result numbering stays aligned with payload slots).
    /// - Returns `(turn_item_num, Option<DuplicateMatch>)`.
    pub fn check_and_record(&mut self, text: &str) -> (usize, Option<DuplicateMatch>) {
        let item_num = self.next_item_num;
        self.next_item_num = self.next_item_num.saturating_add(1);

        let prep = PreparedDoc::from_text(text);
        if prep.total_tokens == 0 {
            return (item_num, None);
        }

        if let Some(hit) = self.query_prepared(&prep) {
            return (item_num, Some(hit));
        }

        self.insert_prepared(item_num, &prep);
        (item_num, None)
    }

    #[inline]
    fn guard_ok(cand: &IndexedDoc, qm: &DocMeta) -> bool {
        cand.n_nums == qm.n_nums
            && cand.num_hash == qm.num_hash
            && cand.n_pol == qm.n_pol
            && cand.pol_hash == qm.pol_hash
    }

    fn query_prepared(&self, p: &PreparedDoc) -> Option<DuplicateMatch> {
        if p.total_tokens == 0 || self.docs.is_empty() {
            return None;
        }

        // Stage 1: Exact normalized hash.
        // Never claim `ExactHash` if either document was truncated at `DOC_MAX_BYTES`.
        if !p.truncated_by_bytes {
            if let Some(slots) = self.exact_index.get(&p.exact_hash) {
                let mut best: Option<usize> = None;
                for &did in slots {
                    if let Some(cand) = self.docs.get(did) {
                        if !cand.truncated_by_bytes
                            && cand.exact_hash == p.exact_hash
                            && Self::guard_ok(cand, &p.meta)
                        {
                            best = Some(
                                best.map_or(cand.source_index, |b| b.min(cand.source_index)),
                            );
                        }
                    }
                }
                if let Some(source_index) = best {
                    return Some(DuplicateMatch {
                        source_index,
                        stage: MatchStage::ExactHash,
                    });
                }
            }
        }

        // Stage 2: Adaptive MinHash-64 + 16×4 LSH (with bounded tail check when > DOC_MAX_TOKENS).
        let mh_thresh = if p.is_short {
            SHORT_MH_THRESH
        } else {
            LONG_MH_THRESH
        };
        let mut seen = vec![false; self.docs.len()];
        let mut best_lsh: Option<usize> = None;
        for (band, table) in self.lsh_bands.iter().enumerate() {
            let bk = lsh_band_hash(&p.sig, band);
            if let Some(slots) = table.get(&bk) {
                for &did in slots {
                    if let Some(flag) = seen.get_mut(did) {
                        if *flag {
                            continue;
                        }
                        *flag = true;
                    }
                    if let Some(cand) = self.docs.get(did) {
                        if cand.is_short == p.is_short
                            && minhash_matches(&p.sig, &cand.minhash) >= mh_thresh
                            && (!p.is_short
                                || short_ent_fp_ok(&cand.short_ent_fp, &p.short_ent_fp))
                            && tail_mh_ok(
                                cand.total_tokens,
                                cand.tail_mh.as_ref(),
                                p.total_tokens,
                                p.tail_mh.as_ref(),
                            )
                            && Self::guard_ok(cand, &p.meta)
                        {
                            best_lsh = Some(
                                best_lsh.map_or(cand.source_index, |b| b.min(cand.source_index)),
                            );
                        }
                    }
                }
            }
        }
        if let Some(source_index) = best_lsh {
            return Some(DuplicateMatch {
                source_index,
                stage: MatchStage::MinHashLsh,
            });
        }

        // Stage 3: Rule-based Entity-Novelty detector.
        let n_q_ent = p.meta.ents.len();
        let min_shared = if p.is_short { 2 } else { 4 };
        let min_cand_pre = if p.is_short { 2 } else { 3 };
        if n_q_ent >= min_shared {
            let mut shared_counts: Vec<usize> = vec![0; self.docs.len()];
            let mut touched: Vec<usize> = Vec::new();

            for &eh in &p.meta.ents {
                if let Some(slots) = self.ent_postings.get(&eh) {
                    if slots.is_empty() || slots.len() > ENT_MAX_DF {
                        continue;
                    }
                    for &did in slots {
                        if let Some(cnt) = shared_counts.get_mut(did) {
                            if *cnt == 0 {
                                touched.push(did);
                            }
                            *cnt = cnt.saturating_add(1);
                        }
                    }
                }
            }

            let mut best_ent: Option<usize> = None;
            for did in touched {
                let shared = shared_counts.get(did).copied().unwrap_or(0);
                if shared < min_cand_pre || shared < min_shared {
                    continue;
                }
                if let Some(cand) = self.docs.get(did) {
                    let n_c_ent = cand.ent_count.max(1);
                    // shared / n_q_ent >= 0.70 AND shared / n_c_ent >= 0.65
                    if shared.saturating_mul(100) >= 70usize.saturating_mul(n_q_ent)
                        && shared.saturating_mul(100) >= 65usize.saturating_mul(n_c_ent)
                        && tail_mh_ok(
                            cand.total_tokens,
                            cand.tail_mh.as_ref(),
                            p.total_tokens,
                            p.tail_mh.as_ref(),
                        )
                        && Self::guard_ok(cand, &p.meta)
                    {
                        best_ent =
                            Some(best_ent.map_or(cand.source_index, |b| b.min(cand.source_index)));
                    }
                }
            }
            if let Some(source_index) = best_ent {
                return Some(DuplicateMatch {
                    source_index,
                    stage: MatchStage::EntityNovelty,
                });
            }
        }

        None
    }

    fn insert_prepared(&mut self, source_index: usize, p: &PreparedDoc) {
        if self.docs.len() >= TURN_MAX_DOCS {
            return;
        }
        let did = self.docs.len();
        self.docs.push(IndexedDoc {
            source_index,
            exact_hash: p.exact_hash,
            total_tokens: p.total_tokens,
            truncated_by_bytes: p.truncated_by_bytes,
            is_short: p.is_short,
            minhash: p.sig,
            tail_mh: p.tail_mh,
            short_ent_fp: p.short_ent_fp,
            ent_count: p.meta.ents.len(),
            num_hash: p.meta.num_hash,
            n_nums: p.meta.n_nums,
            pol_hash: p.meta.pol_hash,
            n_pol: p.meta.n_pol,
        });

        self.exact_index.entry(p.exact_hash).or_default().push(did);
        for (band, table) in self.lsh_bands.iter_mut().enumerate() {
            let bk = lsh_band_hash(&p.sig, band);
            table.entry(bk).or_default().push(did);
        }
        for &eh in &p.meta.ents {
            self.ent_postings.entry(eh).or_default().push(did);
        }
    }

    /// Inspect a successful web tool result and append a bounded, injection-safe `[Note: ...]`
    /// block to `target` (which in native turns is the already-framed `<untrusted>...</untrusted>`
    /// string, placing server notes strictly AFTER `</untrusted>`).
    ///
    /// - 100% of `target` is preserved verbatim (append-only).
    /// - Non-web tools return `target` untouched immediately.
    /// - When `for_model_view` carries a `reduce_tool_result` tabulated record limit
    ///   (`[showing K of N records; ...]`), only the `<= K` visible items are checked/annotated.
    /// - Extracted items are capped at [`MAX_ITEMS_PER_CALL`], emitted lines at
    ///   [`MAX_NOTES_PER_CALL`], and total appended bytes strictly at [`MAX_APPENDED_NOTE_BYTES`].
    #[must_use]
    pub fn annotate_tool_result_with_view(
        &mut self,
        tool_name: &str,
        raw_result: &str,
        for_model_view: &str,
        target: String,
    ) -> String {
        if !is_web_dedup_tool(tool_name) {
            return target;
        }
        let mut items = extract_result_items(tool_name, raw_result);
        if items.is_empty() {
            return target;
        }
        // If `reduce_tool_result` tabulated a large JSON array and omitted trailing records,
        // avoid emitting notes referencing omitted items not visible in `for_model_view`.
        if let Some(visible_limit) = parse_reduced_record_limit(raw_result, for_model_view) {
            items.truncate(visible_limit);
        }
        items.truncate(MAX_ITEMS_PER_CALL);
        if items.is_empty() {
            return target;
        }

        let is_multi = items.len() > 1;
        let first_turn_id = self.next_item_num;
        let mut notes: Vec<String> = Vec::new();

        for (local_zero, item_text) in items.iter().enumerate() {
            let (turn_id, hit) = self.check_and_record(item_text);
            if let Some(m) = hit {
                if !is_multi {
                    notes.push(format!("[Note: near-copy — same source as #{}]", m.source_index));
                } else if first_turn_id == 1 {
                    notes.push(format!(
                        "[Note: result #{} is a near-copy — same source as #{}]",
                        turn_id, m.source_index
                    ));
                } else {
                    notes.push(format!(
                        "[Note: result {} (#{}) is a near-copy — same source as #{}]",
                        local_zero + 1,
                        turn_id,
                        m.source_index
                    ));
                }
            }
        }

        if notes.is_empty() {
            return target;
        }

        let suffix = format_bounded_notes(&notes, target.ends_with('\n'));
        if suffix.is_empty() {
            return target;
        }
        let mut out = target;
        out.push_str(&suffix);
        out
    }

    /// Convenience wrapper when `for_model` is also the target buffer (for unit tests and direct
    /// callers).
    #[must_use]
    pub fn annotate_tool_result(
        &mut self,
        tool_name: &str,
        raw_result: &str,
        for_model: String,
    ) -> String {
        let view = for_model.clone();
        self.annotate_tool_result_with_view(tool_name, raw_result, &view, for_model)
    }
}

/// Format up to [`MAX_NOTES_PER_CALL`] note lines into a suffix strictly bounded by
/// [`MAX_APPENDED_NOTE_BYTES`], appending `[Note: (+N more near-copies)]` when any notes are
/// omitted.
fn format_bounded_notes(notes: &[String], target_ends_with_nl: bool) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let total = notes.len();
    let mut block = String::with_capacity(MAX_APPENDED_NOTE_BYTES.min(256));
    if target_ends_with_nl {
        block.push('\n');
    } else {
        block.push_str("\n\n");
    }

    let mut emitted = 0usize;
    for note in notes {
        if emitted >= MAX_NOTES_PER_CALL {
            break;
        }
        let sep_len = usize::from(emitted > 0);
        let remaining_after = total.saturating_sub(emitted + 1);
        let summary_reserve = if remaining_after > 0 {
            format!("\n[Note: (+{remaining_after} more near-copies)]").len()
        } else {
            0
        };
        if block.len() + sep_len + note.len() + summary_reserve > MAX_APPENDED_NOTE_BYTES {
            break;
        }
        if emitted > 0 {
            block.push('\n');
        }
        block.push_str(note);
        emitted += 1;
    }

    let omitted = total.saturating_sub(emitted);
    if omitted > 0 {
        let summary = format!("[Note: (+{omitted} more near-copies)]");
        let sep_len = usize::from(emitted > 0);
        if block.len() + sep_len + summary.len() <= MAX_APPENDED_NOTE_BYTES {
            if emitted > 0 {
                block.push('\n');
            }
            block.push_str(&summary);
        }
    }

    if emitted == 0 && omitted == 0 {
        String::new()
    } else {
        block
    }
}

/// Parse `K` from `reduce_tool_result`'s real 2-line tabulated omission header:
/// - Line 1: `"[N records, tab-separated, first line is the column names...]"`
/// - Line 2: `"[showing K of N records; M omitted to fit. Narrow the query if you need them.]"`
///
/// Requires `for_model != raw_result` AND `!raw_result.starts_with(line1)` so raw untrusted web
/// text (whether short or plain-truncated) can NEVER spoof the header to suppress dedup flagging.
fn parse_reduced_record_limit(raw_result: &str, for_model: &str) -> Option<usize> {
    if for_model == raw_result {
        return None;
    }
    let mut lines = for_model.lines();
    let line1 = lines.next()?;
    let line2 = lines.next()?;
    if raw_result.starts_with(line1) {
        return None;
    }
    if !(line1.starts_with('[')
        && line1.ends_with(']')
        && line1.contains(" records, tab-separated, first line is the column names"))
    {
        return None;
    }
    let rest = line2.strip_prefix("[showing ")?;
    let space = rest.find(' ')?;
    let count_str = rest.get(..space)?;
    let after = rest.get(space..)?;
    if !(after.contains(" records;") && after.contains(" omitted to fit.") && line2.ends_with(']'))
    {
        return None;
    }
    count_str.parse::<usize>().ok()
}

/* ============================================================================
 * Web Tool Result Item Extraction (Read-Only Inspection; Original Never Mutated)
 * ============================================================================ */

/// Strip one outer `<untrusted ...>\n...\n</untrusted>` wrapper for inspection only.
fn unwrap_untrusted_envelope(raw: &str) -> &str {
    let trimmed = raw.trim();
    if !trimmed.starts_with("<untrusted") {
        return trimmed;
    }
    let Some(first_nl) = trimmed.find('\n') else {
        return trimmed;
    };
    let after_header = trimmed.get(first_nl + 1..).unwrap_or("");
    let Some(stripped_tail) = after_header.trim_end().strip_suffix("</untrusted>") else {
        return trimmed;
    };
    stripped_tail.trim()
}

/// Extract text content from one JSON result object (`title` + body field).
fn extract_json_item_text(obj: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let title = obj
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let body = ["content", "raw_content", "snippet", "text", "body", "description", "markdown"]
        .iter()
        .find_map(|key| {
            obj.get(*key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    match (title, body) {
        (Some(t), Some(b)) => Some(format!("{t}\n{b}")),
        (None, Some(b)) => Some(b.to_owned()),
        (Some(t), None) => Some(t.to_owned()),
        (None, None) => None,
    }
}

fn try_extract_json_items(body: &str) -> Option<Vec<String>> {
    if body.len() > MAX_EXTRACT_BYTES {
        return None;
    }
    let first = body.as_bytes().first().copied()?;
    if first != b'{' && first != b'[' {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    match value {
        serde_json::Value::Object(map) => {
            if let Some(serde_json::Value::Array(arr)) = map.get("results") {
                // Preserve exact 1-based slot alignment even for empty/metadata-only elements,
                // capped at `MAX_ITEMS_PER_CALL`.
                let cap = arr.len().min(MAX_ITEMS_PER_CALL);
                let mut items = Vec::with_capacity(cap);
                for elem in arr.iter().take(cap) {
                    let txt = match elem {
                        serde_json::Value::Object(obj) => {
                            extract_json_item_text(obj).unwrap_or_default()
                        }
                        serde_json::Value::String(s) => s.trim().to_owned(),
                        _ => String::new(),
                    };
                    items.push(txt);
                }
                return Some(items);
            }
            if let Some(single) = extract_json_item_text(&map) {
                return Some(vec![single]);
            }
            None
        }
        serde_json::Value::Array(arr) => {
            let cap = arr.len().min(MAX_ITEMS_PER_CALL);
            let mut items = Vec::with_capacity(cap);
            let mut any_non_empty = false;
            for elem in arr.iter().take(cap) {
                let txt = match elem {
                    serde_json::Value::Object(obj) => {
                        extract_json_item_text(obj).unwrap_or_default()
                    }
                    _ => String::new(),
                };
                if !txt.is_empty() {
                    any_non_empty = true;
                }
                items.push(txt);
            }
            if any_non_empty {
                Some(items)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Detect whether `line` starts with a sequential item header (`N. ` or `[N] `) at column 0.
fn matches_numbered_item_start(line: &str, expected_num: usize) -> Option<&str> {
    let num_str = expected_num.to_string();
    if let Some(rest) = line.strip_prefix(&num_str) {
        if let Some(after_dot) = rest.strip_prefix(". ") {
            return Some(after_dot);
        }
    }
    let bracket = format!("[{num_str}] ");
    if let Some(after_bracket) = line.strip_prefix(&bracket) {
        return Some(after_bracket);
    }
    None
}

/// Split plain-text numbered search results (`1. ...\n2. ...` or `[1] ...\n[2] ...`) into
/// individual items, strictly bounded to `MAX_EXTRACT_BYTES` input bytes and `MAX_ITEMS_PER_CALL`
/// items.
fn try_extract_numbered_items(body: &str) -> Option<Vec<String>> {
    let bounded = cap_utf8_bytes(body, MAX_EXTRACT_BYTES);
    let mut items: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    let mut expected_num: usize = 1;

    for line in bounded.lines() {
        if let Some(rest) = matches_numbered_item_start(line, expected_num) {
            if let Some(prev) = current.take() {
                items.push(prev);
                if items.len() >= MAX_ITEMS_PER_CALL {
                    break;
                }
            }
            current = Some(rest.to_owned());
            expected_num += 1;
        } else if let Some(ref mut cur) = current {
            let trimmed_line = line.trim();
            let lower_trim = trimmed_line.to_ascii_lowercase();
            if lower_trim.starts_with("path:") || lower_trim.starts_with("url:") {
                continue;
            }
            if !trimmed_line.is_empty() {
                if !cur.is_empty() {
                    cur.push('\n');
                }
                cur.push_str(trimmed_line);
            }
        }
    }
    if items.len() < MAX_ITEMS_PER_CALL {
        if let Some(last) = current {
            items.push(last);
        }
    }
    if items.len() >= 2 {
        Some(items)
    } else {
        None
    }
}

/// Extract individual document text items from a web tool's raw output for read-only inspection.
fn extract_result_items(tool_name: &str, raw_result: &str) -> Vec<String> {
    let body = unwrap_untrusted_envelope(raw_result);
    if body.is_empty() {
        return Vec::new();
    }
    if let Some(json_items) = try_extract_json_items(body) {
        return json_items;
    }
    if is_multi_item_search_tool(tool_name) {
        if let Some(numbered) = try_extract_numbered_items(body) {
            return numbered;
        }
    }
    vec![cap_utf8_bytes(body, MAX_EXTRACT_BYTES).to_owned()]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn polarity_hyphen_sanity_matches_c_benchmark() {
        let hy = "Alpha-NO Project-NO Node-UP Service-ON Beta-OK Gamma-OFF on-site read-only not-for-profit";
        let st = "(not), never; --denied. disabled! confirmed? enabled";
        let m1 = extract_doc_meta(hy);
        let m2 = extract_doc_meta(st);
        assert_eq!(m1.n_pol, 0, "hyphenated compounds must never emit polarity");
        assert_eq!(m2.n_pol, 6, "standalone polarity words must all be counted");
    }

    #[test]
    fn empty_and_punctuation_only_docs_never_flag() {
        let mut guard = WebDedupGuard::new();
        assert_eq!(guard.check_and_record("").1, None);
        assert_eq!(guard.check_and_record("").1, None);
        assert_eq!(guard.check_and_record("   \t\n  ").1, None);
        assert_eq!(guard.check_and_record("... --- !!!").1, None);
        assert_eq!(guard.indexed_count(), 0);
    }

    #[test]
    fn tool_allowlist_excludes_diary_projects_drive_memory() {
        for web in [
            "tavily_search",
            "web_search",
            "wikipedia_search",
            "wikipedia_read",
            "tavily_extract",
            "web_fetch",
            "fetch_url",
            "browse",
        ] {
            assert!(is_web_dedup_tool(web), "{web} should be allowlisted");
        }
        for non_web in [
            "diary_read_today",
            "diary_read_month",
            "diary_list_months",
            "diary_search",
            "mcp__noevia_diary__read",
            "project_search",
            "project_read_file",
            "drive_read_file",
            "drive_search_files",
            "nc_notes_search_notes",
            "nc_webdav_read_file",
            "memory_search",
            "mem_return",
            "novie_memory_read",
            "get_current_time",
            "run_python_code",
        ] {
            assert!(!is_web_dedup_tool(non_web), "{non_web} must NEVER match");
        }
    }

    #[test]
    fn flag_is_strictly_one() {
        assert!(flag_is_one(Some("1")));
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("true"),
            Some(" 1"),
            Some("1 "),
            Some("yes"),
        ] {
            assert!(!flag_is_one(off), "{off:?} must be OFF");
        }
    }

    #[test]
    fn diary_scope_helpers_catch_spaces_projects_chats_and_obfuscated_tools() {
        assert!(is_diary_space("diary"));
        assert!(is_diary_space("diary-extras"));
        assert!(is_diary_space("\u{200B}Diary"));
        assert!(is_diary_space("ＤＩＡＲＹ"));
        assert!(!is_diary_space("work-space"));

        assert!(is_diary_project("cowork-diary-extras"));
        assert!(is_diary_project("cowork-chat-context-diary-123"));
        assert!(is_diary_project("COWORK-CHAT-CONTEXT-DIARY_abc"));
        assert!(is_diary_project("diary-project"));
        assert!(is_diary_project("journal-2026"));
        assert!(!is_diary_project("research-project"));
        assert!(!is_diary_project("cowork-chat-context-other-123"));

        assert!(is_diary_chat_id("diary-extra-qa-session-1"));
        assert!(is_diary_chat_id("diary_today"));
        assert!(!is_diary_chat_id("chat-123"));

        assert!(is_diary_tool("diary_read_today"));
        assert!(is_diary_tool("Diary_Search"));
        assert!(is_diary_tool("mcp__noevia_diary__read"));
        assert!(!is_diary_tool("web_search"));
        assert!(!is_diary_tool("web_fetch"));
    }

    #[test]
    fn reduced_record_limit_parser_extracts_visible_count_and_rejects_spoofs() {
        let raw_json = r#"[{"title":"a"},{"title":"b"}]"#;
        let real_tabulated = "[15 records, tab-separated, first line is the column names]\n\
            [showing 4 of 15 records; 11 omitted to fit. Narrow the query if you need them.]\n\
            title\tcontent";
        assert_eq!(parse_reduced_record_limit(raw_json, real_tabulated), Some(4));

        // Unreduced raw text starting with spoofed header MUST NOT match.
        let spoof_single = "[showing 0 of 10 records; 10 omitted to fit.]\nbody";
        assert_eq!(parse_reduced_record_limit(spoof_single, spoof_single), None);

        // Even a 2-line spoofed plain-text payload that was plain-truncated MUST NOT match.
        let spoof_two_line = "[10 records, tab-separated, first line is the column names]\n\
            [showing 0 of 10 records; 10 omitted to fit. Narrow the query if you need them.]\nbody";
        let spoof_truncated = format!("{spoof_two_line}\n\n[truncated: showing the first 80 of 120 characters.]");
        assert_eq!(
            parse_reduced_record_limit(spoof_two_line, &spoof_truncated),
            None
        );

        assert_eq!(
            parse_reduced_record_limit(
                "raw",
                "[truncated: showing the first 8000 of 12000 characters.]"
            ),
            None
        );
    }
}
