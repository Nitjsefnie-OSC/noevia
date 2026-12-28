//! Pure-Rust, state-aware tool-call loop & oscillation breaker for `chat-turn`.
//!
//! Strictly opt-in behind `NOEVIA_TOOL_LOOP_BREAKER=1` (OFF by default) and unconditionally
//! bypassed for Novie's turns (`novie_exempt = true` — owner rule: Novie is never restricted).
//!
//! Design goals:
//! - Bounded fixed-size ring buffer (`MAX_HISTORY = 32`, `< 4 KB` per turn, zero heap growth).
//! - Deterministic 128-bit hashing (pure-Rust SipHash-2-4, zero external Cargo deps) over
//!   depth/node-bounded canonical `(tool_name, args_json)` and normalized tool outcomes.
//! - Monotonic `state_epoch: u64` that increments whenever a mutating/non-read-only tool call
//!   succeeds, eliminating false positives on legitimate `read(f) -> write(f) -> read(f)` sequences.
//! - Zero-false-positive detection of:
//!   - Exact no-change repeats (`k = 3` identical `Ok` calls, or `k = 2` identical `Error`/`Empty`
//!     calls with unchanged `state_epoch`).
//!   - Period-2 (`A -> B -> A -> B`) and Period-3 (`A -> B -> C -> A -> B -> C`) oscillation
//!     cycles with identical `(tool, args, outcome)` and identical `state_epoch` across the cycle.
//! - Safe metadata-only logging (pattern kind, period, repeat count, outcome class, epoch, call
//!   count — never raw tool arguments, outputs, user text, or secrets).

use js_json::wtf16;

use crate::{js, parallel, prompt_prefix};

/// Opt-in environment variable name (strictly `"1"` enables; everything else is OFF).
pub const TOOL_LOOP_BREAKER_ENV: &str = "NOEVIA_TOOL_LOOP_BREAKER";

/// Fixed ring-buffer capacity (most recent tool calls tracked per turn).
pub const MAX_HISTORY: usize = 32;

/// Maximum UTF-8 byte length of tool arguments parsed into a `JValue` for JSON key canonicalization.
/// Larger payloads fall back to a bounded raw fingerprint (prefix + suffix + total length).
pub const MAX_ARGS_PARSE_BYTES: usize = 64 * 1024;

/// Maximum container nesting depth permitted during argument canonicalization.
pub const MAX_ARGS_CANONICAL_DEPTH: usize = 64;

/// Maximum total visited JSON nodes permitted during argument canonicalization.
pub const MAX_ARGS_NODES: usize = 16_384;

/// Maximum UTF-8 byte length of normalized outcome text hashed directly.
/// Larger outputs fall back to a bounded prefix + suffix + total-length fingerprint.
pub const MAX_OUTCOME_HASH_BYTES: usize = 128 * 1024;

const FALLBACK_SAMPLE_BYTES: usize = 4096;

/// Strict opt-in flag parser: returns `true` ONLY for exact `Some("1")`.
#[must_use]
pub fn flag_is_one(raw: Option<&str>) -> bool {
    prompt_prefix::flag_is_one(raw)
}

/// Whether `NOEVIA_TOOL_LOOP_BREAKER` is strictly `"1"` in the current process environment.
#[must_use]
pub fn tool_loop_breaker_enabled() -> bool {
    flag_is_one(std::env::var(TOOL_LOOP_BREAKER_ENV).ok().as_deref())
}

/// Returns `true` when an actor/space/role/client identifier belongs to Novie or her Hermes lane.
///
/// Splits on any non-ASCII-alphanumeric separator (spaces, `-`, `_`, `:`, `+`, `/`, `.`, `'`, etc.)
/// after ASCII lowercase folding and matches exact `"novie"`, `"novies"`, or `"hermes"` tokens,
/// avoiding false matches on unrelated words like `"novice"`, `"renovie"`, or `"movie"`.
#[must_use]
pub fn is_novie_identifier(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| matches!(tok, "novie" | "novies" | "hermes"))
}

/// Defense-in-depth turn-metadata check for Novie / Hermes turns (`space_id` or `role`).
#[must_use]
pub fn is_novie_turn_metadata(space_id: Option<&str>, role: Option<&str>) -> bool {
    space_id.is_some_and(is_novie_identifier) || role.is_some_and(is_novie_identifier)
}

/// Normalized outcome category for a completed tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeKind {
    Ok,
    Empty,
    Error,
}

impl OutcomeKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Empty => "empty",
            Self::Error => "error",
        }
    }

    const fn tag_byte(self) -> u8 {
        match self {
            Self::Ok => 1,
            Self::Empty => 2,
            Self::Error => 3,
        }
    }
}

/// Pattern classification for a detected tool-call loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopKind {
    ExactRepeat,
    Oscillation,
}

impl LoopKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExactRepeat => "exact_repeat",
            Self::Oscillation => "oscillation",
        }
    }
}

/// Structured loop-break verdict returned by [`ToolLoopBreaker::record_call`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopBreak {
    pub kind: LoopKind,
    pub period: u8,
    pub repeats: u8,
    pub outcome_kind: OutcomeKind,
    pub state_epoch: u64,
}

impl LoopBreak {
    /// Concise, secret-free guidance injected to stop further looping and produce a final answer.
    #[must_use]
    pub const fn guidance_note(self) -> &'static str {
        match (self.kind, self.outcome_kind) {
            (LoopKind::ExactRepeat, OutcomeKind::Error) => {
                "Tool loop breaker: the exact same tool call failed repeatedly with unchanged state. Stop retrying that call and answer directly using the results already gathered, or state clearly what could not be completed."
            }
            (LoopKind::ExactRepeat, OutcomeKind::Empty) => {
                "Tool loop breaker: the exact same tool call returned empty results repeatedly with unchanged state. Stop retrying that call and answer directly, or report that no matching results were found."
            }
            (LoopKind::ExactRepeat, OutcomeKind::Ok) => {
                "Tool loop breaker: the exact same tool call produced identical output repeatedly with unchanged state. Stop repeating the call and produce your final answer now."
            }
            (LoopKind::Oscillation, _) => {
                "Tool loop breaker: a repeating cycle of tool calls produced identical outcomes with unchanged state. Stop cycling and produce your final answer using the information already gathered."
            }
        }
    }

    /// Concise reply placed in `role: "tool"` / `tool_result` (`notRun: true`) for trailing calls
    /// in the same assistant round after a loop break fires, preserving valid `tool_call_id` pairing.
    #[must_use]
    pub const fn skipped_tool_note(self) -> &'static str {
        match self.kind {
            LoopKind::ExactRepeat => {
                "Not run: stopped repeated identical tool calls with unchanged state."
            }
            LoopKind::Oscillation => {
                "Not run: stopped oscillating tool-call cycle with unchanged state."
            }
        }
    }

    /// Secret-free structured metadata log line (never includes raw tool args, outputs, or user text).
    #[must_use]
    pub fn safe_log_line(self, total_calls: u64) -> String {
        format!(
            "[tool-loop] pattern={} period={} repeats={} outcome={} state_epoch={} calls={}",
            self.kind.as_str(),
            self.period,
            self.repeats,
            self.outcome_kind.as_str(),
            self.state_epoch,
            total_calls
        )
    }
}

/// Same `ERROR` boundary check as `gate.rs` (`ERROR` not followed by an identifier character).
#[must_use]
pub fn is_error_text(text: &str) -> bool {
    text.starts_with("ERROR")
        && !text
            .get(5..)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

/// True when a tool returned an empty / no-content payload.
#[must_use]
pub fn is_empty_result(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty() || matches!(trimmed, "[]" | "{}" | "null")
}

/// Classify a tool result into [`OutcomeKind::Error`], [`OutcomeKind::Empty`], or [`OutcomeKind::Ok`].
#[must_use]
pub fn classify_outcome(text: &str, is_error: bool) -> OutcomeKind {
    if is_error || is_error_text(text) {
        OutcomeKind::Error
    } else if is_empty_result(text) {
        OutcomeKind::Empty
    } else {
        OutcomeKind::Ok
    }
}

/// Conservative mutation classifier combining `gate.rs` write flags and `parallel.rs` read-only
/// allowlist:
/// - Any `Error` outcome is ALWAYS non-mutating so stuck failing/thrown/fence-blocked calls
///   (even to write or unknown tools) never advance `state_epoch`.
/// - Any call that actually applied a write (`applied == true`, i.e., `outcome.applied.is_some()`)
///   is mutating (even if its result payload was empty like `""` or `"{}"`).
/// - Unapplied `Empty` outcomes are non-mutating so repeated empty reads/searches do not advance
///   `state_epoch`.
/// - Known write/edit/once tools returning `Ok` are mutating.
/// - Explicitly allowlisted read-only tools (`parallel::is_parallel_safe_tool`) are non-mutating.
/// - Unknown/custom tools returning non-empty `Ok` are conservatively treated as potentially
///   mutating so legitimate `read -> custom_write -> read` sequences never false-positive.
#[must_use]
pub fn is_potentially_mutating(
    tool_name: &str,
    is_known_write: bool,
    outcome_kind: OutcomeKind,
    applied: bool,
) -> bool {
    if outcome_kind == OutcomeKind::Error {
        return false;
    }
    if applied {
        return true;
    }
    if outcome_kind != OutcomeKind::Ok {
        return false;
    }
    if is_known_write {
        return true;
    }
    !parallel::is_parallel_safe_tool(tool_name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CallRecord {
    call_hash: u128,
    outcome_hash: u128,
    state_epoch: u64,
    outcome_kind: OutcomeKind,
}

impl CallRecord {
    const EMPTY: Self = Self {
        call_hash: 0,
        outcome_hash: 0,
        state_epoch: 0,
        outcome_kind: OutcomeKind::Ok,
    };

    fn same_entry(self, other: Self) -> bool {
        self.call_hash == other.call_hash
            && self.outcome_kind == other.outcome_kind
            && self.outcome_hash == other.outcome_hash
            && self.state_epoch == other.state_epoch
    }
}

/// Fixed-size, per-turn tool-call loop & oscillation detector (`< 4 KB`, zero heap growth).
#[derive(Debug, Clone)]
pub struct ToolLoopBreaker {
    buf: [CallRecord; MAX_HISTORY],
    next: usize,
    len: usize,
    total_calls: u64,
    state_epoch: u64,
}

// Compile-time guard: per-turn breaker state stays strictly under 4 KB.
const _: () = assert!(std::mem::size_of::<ToolLoopBreaker>() < 4096);

impl Default for ToolLoopBreaker {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolLoopBreaker {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [CallRecord::EMPTY; MAX_HISTORY],
            next: 0,
            len: 0,
            total_calls: 0,
            state_epoch: 0,
        }
    }

    /// Current monotonic state epoch (incremented after every mutating tool execution).
    #[must_use]
    pub const fn state_epoch(&self) -> u64 {
        self.state_epoch
    }

    /// Number of entries currently stored in the bounded ring buffer (`0..=MAX_HISTORY`).
    #[must_use]
    pub const fn history_len(&self) -> usize {
        self.len
    }

    /// Total tool calls recorded across the turn (including entries evicted on wraparound).
    #[must_use]
    pub const fn total_calls(&self) -> u64 {
        self.total_calls
    }

    /// Explicitly advance `state_epoch` when turn state changed (e.g. `more_tools` widened tools or
    /// `render_ui` displayed a card).
    pub fn bump_state_epoch(&mut self) {
        self.state_epoch = self.state_epoch.saturating_add(1);
    }

    /// Record one completed tool call and check for deterministic exact-repeat or oscillation loops.
    ///
    /// When `mutating` is `true`, the call is recorded at the current epoch and `state_epoch` is
    /// then incremented (returning `None`, since a state-changing call is progress, not a loop).
    pub fn record_call(
        &mut self,
        tool_name: &str,
        args_json: &str,
        outcome_kind: OutcomeKind,
        outcome_text: &str,
        mutating: bool,
    ) -> Option<LoopBreak> {
        let call_hash = hash_canonical_call(tool_name, args_json);
        let outcome_hash = hash_outcome(outcome_kind, outcome_text);
        let rec = CallRecord {
            call_hash,
            outcome_hash,
            state_epoch: self.state_epoch,
            outcome_kind,
        };
        if let Some(slot) = self.buf.get_mut(self.next) {
            *slot = rec;
        }
        self.next = (self.next + 1) % MAX_HISTORY;
        if self.len < MAX_HISTORY {
            self.len += 1;
        }
        self.total_calls = self.total_calls.saturating_add(1);

        if mutating {
            self.bump_state_epoch();
            return None;
        }

        self.detect_loop()
    }

    fn rec_from_end(&self, offset: usize) -> Option<CallRecord> {
        if offset >= self.len {
            return None;
        }
        let idx = (self.next + MAX_HISTORY - 1 - offset) % MAX_HISTORY;
        self.buf.get(idx).copied()
    }

    fn detect_loop(&self) -> Option<LoopBreak> {
        let r0 = self.rec_from_end(0)?;

        // 1. Consecutive identical Error / Empty repeat (k = 2).
        if matches!(r0.outcome_kind, OutcomeKind::Error | OutcomeKind::Empty) {
            if let Some(r1) = self.rec_from_end(1) {
                if r0.same_entry(r1) {
                    return Some(LoopBreak {
                        kind: LoopKind::ExactRepeat,
                        period: 1,
                        repeats: 2,
                        outcome_kind: r0.outcome_kind,
                        state_epoch: r0.state_epoch,
                    });
                }
            }
        }

        // 2. Consecutive identical Ok exact repeat (k = 3).
        if let (Some(r1), Some(r2)) = (self.rec_from_end(1), self.rec_from_end(2)) {
            if r0.same_entry(r1) && r1.same_entry(r2) {
                return Some(LoopBreak {
                    kind: LoopKind::ExactRepeat,
                    period: 1,
                    repeats: 3,
                    outcome_kind: r0.outcome_kind,
                    state_epoch: r0.state_epoch,
                });
            }
        }

        // 3. Period-2 oscillation (A -> B -> A -> B, A != B, identical state_epoch across cycle).
        if let (Some(a1), Some(b1), Some(a2)) = (
            self.rec_from_end(3),
            self.rec_from_end(2),
            self.rec_from_end(1),
        ) {
            let b2 = r0;
            if a1.same_entry(a2)
                && b1.same_entry(b2)
                && a1.state_epoch == b1.state_epoch
                && !a1.same_entry(b1)
            {
                return Some(LoopBreak {
                    kind: LoopKind::Oscillation,
                    period: 2,
                    repeats: 2,
                    outcome_kind: b2.outcome_kind,
                    state_epoch: b2.state_epoch,
                });
            }
        }

        // 4. Period-3 oscillation (A -> B -> C -> A -> B -> C, not all equal, identical state_epoch).
        if let (Some(a1), Some(b1), Some(c1), Some(a2), Some(b2)) = (
            self.rec_from_end(5),
            self.rec_from_end(4),
            self.rec_from_end(3),
            self.rec_from_end(2),
            self.rec_from_end(1),
        ) {
            let c2 = r0;
            let all_same = a1.same_entry(b1) && b1.same_entry(c1);
            if a1.same_entry(a2)
                && b1.same_entry(b2)
                && c1.same_entry(c2)
                && a1.state_epoch == b1.state_epoch
                && b1.state_epoch == c1.state_epoch
                && !all_same
            {
                return Some(LoopBreak {
                    kind: LoopKind::Oscillation,
                    period: 3,
                    repeats: 2,
                    outcome_kind: c2.outcome_kind,
                    state_epoch: c2.state_epoch,
                });
            }
        }

        None
    }
}

/// Compute a deterministic 128-bit hash of `(canonical_tool_name, canonical_args_json)`.
///
/// JSON objects are recursively key-sorted up to [`MAX_ARGS_CANONICAL_DEPTH`] /
/// [`MAX_ARGS_NODES`] and [`MAX_ARGS_PARSE_BYTES`] so `{"a":1,"b":2}` and `{"b":2,"a":1}` hash
/// identically. Oversized, malformed, or overly deep inputs fall back safely to a bounded raw
/// fingerprint without panicking or allocating unbounded memory.
#[must_use]
pub fn hash_canonical_call(tool_name: &str, args_json: &str) -> u128 {
    let name = tool_name.trim();
    let trimmed = args_json.trim();
    let mut h = Hash128::new();
    h.write_tag_and_str(b"tool", name);

    if trimmed.is_empty() {
        h.write_tag_and_str(b"json", "{}");
        return h.finish();
    }

    if trimmed.len() <= MAX_ARGS_PARSE_BYTES {
        if let Ok(parsed) = wtf16::parse(trimmed) {
            let within = prompt_prefix::check_value_bounds(
                &parsed,
                MAX_ARGS_CANONICAL_DEPTH,
                MAX_ARGS_NODES,
            )
            .is_ok();
            let canonical_str = if within {
                prompt_prefix::try_canonicalize_value_with_limit(&parsed, MAX_ARGS_CANONICAL_DEPTH)
                    .ok()
                    .map(|canon| {
                        let s = js::stringify(&canon);
                        prompt_prefix::drop_jvalue(canon);
                        s
                    })
            } else {
                None
            };
            prompt_prefix::drop_jvalue(parsed);
            if let Some(canon_json) = canonical_str {
                h.write_tag_and_str(b"json", &canon_json);
                return h.finish();
            }
        }
    }

    h.write_tag_and_bounded_bytes(b"raw", trimmed.as_bytes(), MAX_ARGS_PARSE_BYTES);
    h.finish()
}

/// Compute a deterministic 128-bit hash of `(outcome_kind, normalized_outcome_text)`.
#[must_use]
pub fn hash_outcome(kind: OutcomeKind, text: &str) -> u128 {
    let trimmed = text.trim();
    let mut h = Hash128::new();
    h.write_bytes(&[kind.tag_byte()]);
    h.write_tag_and_bounded_bytes(b"out", trimmed.as_bytes(), MAX_OUTCOME_HASH_BYTES);
    h.finish()
}

/// Pure-Rust deterministic 128-bit hash composed of two independent SipHash-2-4 lanes
/// (fixed domain keys, zero external dependencies, zero unsafe).
struct Hash128 {
    lo: SipHash24,
    hi: SipHash24,
}

impl Hash128 {
    fn new() -> Self {
        Self {
            lo: SipHash24::new(0x0706_0504_0302_0100, 0x0f0e_0d0c_0b0a_0908),
            hi: SipHash24::new(0x9e37_79b9_7f4a_7c15, 0xbf58_476d_1ce4_e5b9),
        }
    }

    fn write_bytes(&mut self, data: &[u8]) {
        self.lo.write(data);
        self.hi.write(data);
    }

    fn write_u64(&mut self, n: u64) {
        self.write_bytes(&n.to_le_bytes());
    }

    fn write_tag_and_str(&mut self, tag: &[u8], text: &str) {
        self.write_u64(tag.len() as u64);
        self.write_bytes(tag);
        let bytes = text.as_bytes();
        self.write_u64(bytes.len() as u64);
        self.write_bytes(bytes);
    }

    fn write_tag_and_bounded_bytes(&mut self, tag: &[u8], bytes: &[u8], max_full: usize) {
        self.write_u64(tag.len() as u64);
        self.write_bytes(tag);
        self.write_u64(bytes.len() as u64);
        if bytes.len() <= max_full {
            self.write_bytes(&[0]);
            self.write_bytes(bytes);
        } else {
            self.write_bytes(&[1]);
            if let Some(head) = bytes.get(..FALLBACK_SAMPLE_BYTES) {
                self.write_bytes(head);
            }
            let mid_start = bytes.len().saturating_sub(FALLBACK_SAMPLE_BYTES) / 2;
            let mid_end = mid_start
                .saturating_add(FALLBACK_SAMPLE_BYTES)
                .min(bytes.len());
            if let Some(mid) = bytes.get(mid_start..mid_end) {
                self.write_bytes(mid);
            }
            let tail_start = bytes.len().saturating_sub(FALLBACK_SAMPLE_BYTES);
            if let Some(tail) = bytes.get(tail_start..) {
                self.write_bytes(tail);
            }
        }
    }

    fn finish(self) -> u128 {
        let a = self.lo.finish();
        let b = self.hi.finish();
        (u128::from(b) << 64) | u128::from(a)
    }
}

/// Standard SipHash-2-4 (Aumasson & Bernstein) in pure safe Rust.
struct SipHash24 {
    v0: u64,
    v1: u64,
    v2: u64,
    v3: u64,
    tail: u64,
    tail_len: usize,
    total_len: usize,
}

impl SipHash24 {
    const fn new(k0: u64, k1: u64) -> Self {
        Self {
            v0: k0 ^ 0x736f_6d65_7073_6575,
            v1: k1 ^ 0x646f_7261_6e64_6f6d,
            v2: k0 ^ 0x6c79_6765_6e65_7261,
            v3: k1 ^ 0x7465_6462_7974_6573,
            tail: 0,
            tail_len: 0,
            total_len: 0,
        }
    }

    #[inline]
    fn sipround(&mut self) {
        self.v0 = self.v0.wrapping_add(self.v1);
        self.v1 = self.v1.rotate_left(13);
        self.v1 ^= self.v0;
        self.v0 = self.v0.rotate_left(32);
        self.v2 = self.v2.wrapping_add(self.v3);
        self.v3 = self.v3.rotate_left(16);
        self.v3 ^= self.v2;
        self.v0 = self.v0.wrapping_add(self.v3);
        self.v3 = self.v3.rotate_left(21);
        self.v3 ^= self.v0;
        self.v2 = self.v2.wrapping_add(self.v1);
        self.v1 = self.v1.rotate_left(17);
        self.v1 ^= self.v2;
        self.v2 = self.v2.rotate_left(32);
    }

    #[inline]
    fn compress(&mut self, m: u64) {
        self.v3 ^= m;
        self.sipround();
        self.sipround();
        self.v0 ^= m;
    }

    fn write(&mut self, data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len());
        let mut iter = data.iter();
        if self.tail_len > 0 {
            while self.tail_len < 8 {
                let Some(&b) = iter.next() else {
                    return;
                };
                self.tail |= u64::from(b) << (self.tail_len * 8);
                self.tail_len += 1;
            }
            let block = self.tail;
            self.tail = 0;
            self.tail_len = 0;
            self.compress(block);
        }
        let (chunks, rem) = iter.as_slice().as_chunks::<8>();
        for &chunk in chunks {
            self.compress(u64::from_le_bytes(chunk));
        }
        for &b in rem {
            self.tail |= u64::from(b) << (self.tail_len * 8);
            self.tail_len += 1;
        }
    }

    fn finish(mut self) -> u64 {
        let b = ((self.total_len as u64) << 56) | self.tail;
        self.compress(b);
        self.v2 ^= 0xff;
        self.sipround();
        self.sipround();
        self.sipround();
        self.sipround();
        self.v0 ^ self.v1 ^ self.v2 ^ self.v3
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn strict_env_flag_parsing_only_accepts_exact_one() {
        assert!(flag_is_one(Some("1")));
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("true"),
            Some("yes"),
            Some("on"),
            Some(" 1"),
            Some("1 "),
            Some(" 1 "),
            Some("2"),
        ] {
            assert!(!flag_is_one(off), "expected OFF for {off:?}");
        }
    }

    #[test]
    fn novie_identifier_and_metadata_detection() {
        for yes in [
            "novie",
            "Novie",
            "NOVIE",
            "Novie AI",
            "Novie Door",
            "Novie's Place",
            "novies-place",
            "novie-door",
            "novie_agent",
            "agent-novie",
            "space/novie",
            "novie.example",
            "service:novie:chat",
            "service:mix:chat+novie",
            "hermes",
            "Hermes Agent",
            "Hermes-Loop",
            "my_hermes",
            "agent:hermes",
            "service:mix:chat+hermes",
        ] {
            assert!(is_novie_identifier(yes), "expected Novie match for {yes:?}");
        }
        for no in [
            "",
            "   ",
            "sebastian",
            "qa-user",
            "general",
            "chat",
            "work",
            "novice",
            "renovie",
            "movie",
            "normal-user",
            "service:n8n:chat",
        ] {
            assert!(!is_novie_identifier(no), "unexpected match for {no:?}");
        }
        assert!(is_novie_turn_metadata(Some("novie"), None));
        assert!(is_novie_turn_metadata(Some("space/novie"), None));
        assert!(is_novie_turn_metadata(Some("novies-place"), None));
        assert!(is_novie_turn_metadata(None, Some("hermes-autonomous")));
        assert!(!is_novie_turn_metadata(Some("general"), Some("smart")));
    }

    #[test]
    fn canonical_json_key_order_hashes_identically() {
        let h1 = hash_canonical_call("web_search", r#"{"a":1,"b":2,"nested":{"y":true,"x":null}}"#);
        let h2 = hash_canonical_call("web_search", r#"{ "nested": { "x": null, "y": true }, "b": 2, "a": 1 }"#);
        assert_eq!(h1, h2);

        // Different values or tool names must produce distinct hashes.
        let h3 = hash_canonical_call("web_search", r#"{"a":1,"b":3,"nested":{"y":true,"x":null}}"#);
        let h4 = hash_canonical_call("project_search", r#"{"a":1,"b":2,"nested":{"y":true,"x":null}}"#);
        assert_ne!(h1, h3);
        assert_ne!(h1, h4);
    }

    #[test]
    fn exact_repeat_ok_breaks_on_third_call() {
        let mut br = ToolLoopBreaker::new();
        assert_eq!(
            br.record_call("web_search", r#"{"q":"rust"}"#, OutcomeKind::Ok, "hits", false),
            None
        );
        assert_eq!(
            br.record_call("web_search", r#"{"q":"rust"}"#, OutcomeKind::Ok, "hits", false),
            None
        );
        let hit = br
            .record_call("web_search", r#"{"q":"rust"}"#, OutcomeKind::Ok, "hits", false)
            .expect("3rd identical Ok call must trigger");
        assert_eq!(hit.kind, LoopKind::ExactRepeat);
        assert_eq!(hit.period, 1);
        assert_eq!(hit.repeats, 3);
        assert_eq!(hit.outcome_kind, OutcomeKind::Ok);
    }

    #[test]
    fn exact_repeat_error_and_empty_break_on_second_call() {
        let mut br = ToolLoopBreaker::new();
        assert_eq!(
            br.record_call("web_search", r#"{"q":"x"}"#, OutcomeKind::Error, "ERROR: boom", false),
            None
        );
        let hit = br
            .record_call("web_search", r#"{"q":"x"}"#, OutcomeKind::Error, "ERROR: boom", false)
            .expect("2nd identical Error call must trigger");
        assert_eq!(hit.kind, LoopKind::ExactRepeat);
        assert_eq!(hit.repeats, 2);
        assert_eq!(hit.outcome_kind, OutcomeKind::Error);

        let mut br_empty = ToolLoopBreaker::new();
        assert_eq!(
            br_empty.record_call("project_search", r#"{"q":"missing"}"#, OutcomeKind::Empty, "[]", false),
            None
        );
        let hit_empty = br_empty
            .record_call("project_search", r#"{"q":"missing"}"#, OutcomeKind::Empty, "[]", false)
            .expect("2nd identical Empty call must trigger");
        assert_eq!(hit_empty.kind, LoopKind::ExactRepeat);
        assert_eq!(hit_empty.repeats, 2);
        assert_eq!(hit_empty.outcome_kind, OutcomeKind::Empty);
    }

    #[test]
    fn period_2_and_period_3_oscillations_detected_on_second_full_cycle() {
        let mut br2 = ToolLoopBreaker::new();
        assert!(br2.record_call("web_search", r#"{"q":"a"}"#, OutcomeKind::Ok, "ra", false).is_none());
        assert!(br2.record_call("web_fetch", r#"{"url":"u"}"#, OutcomeKind::Ok, "rb", false).is_none());
        assert!(br2.record_call("web_search", r#"{"q":"a"}"#, OutcomeKind::Ok, "ra", false).is_none());
        let hit2 = br2
            .record_call("web_fetch", r#"{"url":"u"}"#, OutcomeKind::Ok, "rb", false)
            .expect("A->B->A->B must trigger on 4th call");
        assert_eq!(hit2.kind, LoopKind::Oscillation);
        assert_eq!(hit2.period, 2);
        assert_eq!(hit2.repeats, 2);

        let mut br3 = ToolLoopBreaker::new();
        for i in 0..5 {
            let (t, a, o) = match i % 3 {
                0 => ("web_search", r#"{"q":"a"}"#, "ra"),
                1 => ("web_fetch", r#"{"url":"b"}"#, "rb"),
                _ => ("project_search", r#"{"q":"c"}"#, "rc"),
            };
            assert!(br3.record_call(t, a, OutcomeKind::Ok, o, false).is_none());
        }
        let hit3 = br3
            .record_call("project_search", r#"{"q":"c"}"#, OutcomeKind::Ok, "rc", false)
            .expect("A->B->C->A->B->C must trigger on 6th call");
        assert_eq!(hit3.kind, LoopKind::Oscillation);
        assert_eq!(hit3.period, 3);
        assert_eq!(hit3.repeats, 2);
    }

    #[test]
    fn zero_false_positives_on_write_between_reads_pagination_and_polling() {
        // 1. read(f) -> write(f) -> read(f) (state_epoch bumps on write)
        let mut br = ToolLoopBreaker::new();
        assert!(br
            .record_call("read_project_file", r#"{"path":"a.txt"}"#, OutcomeKind::Ok, "v1", false)
            .is_none());
        assert_eq!(br.state_epoch(), 0);
        assert!(br
            .record_call("project_replace_text", r#"{"path":"a.txt","text":"v2"}"#, OutcomeKind::Ok, "ok", true)
            .is_none());
        assert_eq!(br.state_epoch(), 1);
        assert!(br
            .record_call("read_project_file", r#"{"path":"a.txt"}"#, OutcomeKind::Ok, "v1", false)
            .is_none());
        // Even repeating read -> write -> read -> write never triggers because state_epoch advances.
        assert!(br
            .record_call("project_replace_text", r#"{"path":"a.txt","text":"v2"}"#, OutcomeKind::Ok, "ok", true)
            .is_none());
        assert!(br
            .record_call("read_project_file", r#"{"path":"a.txt"}"#, OutcomeKind::Ok, "v1", false)
            .is_none());
        assert_eq!(br.state_epoch(), 2);

        // 2. Pagination (page=1 -> page=2 -> page=3 -> page=4)
        let mut br_page = ToolLoopBreaker::new();
        for page in 1..=10 {
            let args = format!(r#"{{"page":{page}}}"#);
            assert!(br_page
                .record_call("project_search", &args, OutcomeKind::Ok, "item", false)
                .is_none());
        }

        // 3. Polling with changing outcomes (pending -> running -> done)
        let mut br_poll = ToolLoopBreaker::new();
        for status in ["pending", "queued", "running", "finishing", "done"] {
            assert!(br_poll
                .record_call("web_fetch", r#"{"job":1}"#, OutcomeKind::Ok, status, false)
                .is_none());
        }
    }

    #[test]
    fn ring_wraparound_over_40_calls_still_detects_loops_and_stays_bounded() {
        let mut br = ToolLoopBreaker::new();
        for i in 0..45 {
            let args = format!(r#"{{"page":{i}}}"#);
            assert!(br
                .record_call("project_search", &args, OutcomeKind::Ok, "ok", false)
                .is_none());
        }
        assert_eq!(br.history_len(), MAX_HISTORY);
        assert_eq!(br.total_calls(), 45);

        // After wraparound, A->B->A->B still triggers cleanly.
        assert!(br.record_call("web_search", r#"{"q":"x"}"#, OutcomeKind::Ok, "rx", false).is_none());
        assert!(br.record_call("web_fetch", r#"{"u":"y"}"#, OutcomeKind::Ok, "ry", false).is_none());
        assert!(br.record_call("web_search", r#"{"q":"x"}"#, OutcomeKind::Ok, "rx", false).is_none());
        let hit = br
            .record_call("web_fetch", r#"{"u":"y"}"#, OutcomeKind::Ok, "ry", false)
            .expect("oscillation after ring wraparound must trigger");
        assert_eq!(hit.kind, LoopKind::Oscillation);
        assert_eq!(hit.period, 2);
        assert_eq!(br.history_len(), MAX_HISTORY);
        assert_eq!(br.total_calls(), 49);
    }

    #[test]
    fn deeply_nested_and_oversized_args_and_outcomes_never_panic() {
        let deep = format!("{}{}", "[".repeat(512), "]".repeat(512));
        let huge = format!(r#"{{"blob":"{}"}}"#, "x".repeat(200_000));
        let huge_out = "y".repeat(300_000);

        let mut br = ToolLoopBreaker::new();
        assert!(br.record_call("web_search", &deep, OutcomeKind::Ok, &huge_out, false).is_none());
        assert!(br.record_call("web_search", &deep, OutcomeKind::Ok, &huge_out, false).is_none());
        let hit = br
            .record_call("web_search", &deep, OutcomeKind::Ok, &huge_out, false)
            .expect("deep args repeat still detected deterministically");
        assert_eq!(hit.kind, LoopKind::ExactRepeat);

        let h1 = hash_canonical_call("web_search", &huge);
        let h2 = hash_canonical_call("web_search", &huge);
        assert_eq!(h1, h2);
    }

    #[test]
    fn oversized_outcome_middle_only_changes_produce_distinct_hashes_and_no_false_loop() {
        // Fixed 100 KB head + changing middle + fixed 100 KB tail (> 128 KB MAX_OUTCOME_HASH_BYTES).
        let pad = "A".repeat(100_000);
        let out1 = format!("{pad}status=pending-001{pad}");
        let out2 = format!("{pad}status=running-002{pad}");
        let out3 = format!("{pad}status=finishing-3{pad}");
        assert_eq!(out1.len(), out2.len());
        assert_eq!(out2.len(), out3.len());
        assert!(out1.len() > MAX_OUTCOME_HASH_BYTES);

        let h1 = hash_outcome(OutcomeKind::Ok, &out1);
        let h2 = hash_outcome(OutcomeKind::Ok, &out2);
        let h3 = hash_outcome(OutcomeKind::Ok, &out3);
        assert_ne!(h1, h2);
        assert_ne!(h2, h3);
        assert_ne!(h1, h3);

        let mut br = ToolLoopBreaker::new();
        assert!(br
            .record_call("web_fetch", r#"{"job":42}"#, OutcomeKind::Ok, &out1, false)
            .is_none());
        assert!(br
            .record_call("web_fetch", r#"{"job":42}"#, OutcomeKind::Ok, &out2, false)
            .is_none());
        assert!(br
            .record_call("web_fetch", r#"{"job":42}"#, OutcomeKind::Ok, &out3, false)
            .is_none());
    }

    #[test]
    fn safe_log_line_contains_only_metadata_and_no_secrets() {
        let lb = LoopBreak {
            kind: LoopKind::Oscillation,
            period: 2,
            repeats: 2,
            outcome_kind: OutcomeKind::Ok,
            state_epoch: 1,
        };
        let line = lb.safe_log_line(4);
        assert_eq!(
            line,
            "[tool-loop] pattern=oscillation period=2 repeats=2 outcome=ok state_epoch=1 calls=4"
        );
    }

    #[test]
    fn mutation_classification_matches_parallel_allowlist_and_gate_writes() {
        // Allowlisted read-only tools are non-mutating on Ok.
        assert!(!is_potentially_mutating(
            "web_search",
            false,
            OutcomeKind::Ok,
            false
        ));
        assert!(!is_potentially_mutating(
            "read_project_file",
            false,
            OutcomeKind::Ok,
            false
        ));
        // Known write tools are mutating on Ok or when applied=true (even if Empty payload).
        assert!(is_potentially_mutating(
            "project_replace_text",
            true,
            OutcomeKind::Ok,
            false
        ));
        assert!(is_potentially_mutating(
            "project_replace_text",
            true,
            OutcomeKind::Empty,
            true
        ));
        // Failing calls NEVER mutate state, even if applied/known_write were true.
        assert!(!is_potentially_mutating(
            "project_replace_text",
            true,
            OutcomeKind::Error,
            false
        ));
        assert!(!is_potentially_mutating(
            "project_replace_text",
            true,
            OutcomeKind::Error,
            true
        ));
        assert!(!is_potentially_mutating(
            "custom_unknown_tool",
            false,
            OutcomeKind::Error,
            false
        ));
        assert!(!is_potentially_mutating(
            "custom_unknown_tool",
            false,
            OutcomeKind::Empty,
            false
        ));
        // Unknown tools returning Ok are conservatively treated as potentially mutating.
        assert!(is_potentially_mutating(
            "custom_unknown_tool",
            false,
            OutcomeKind::Ok,
            false
        ));
    }
}
