//! Streaming repetition-loop guard (#4031).
//!
//! Local models without a repetition penalty can get stuck repeating a phrase, line, or multi-line
//! block indefinitely (in reasoning or answer text). This guard is intentionally conservative: it
//! only trips on sustained runaway loops covering at least [`MIN_TOTAL_CHARS`] consecutive repeated
//! characters at the tail, using primitive-period detection so short phrases can never alias onto
//! longer periods (`2×period`, `3×period`, …).

/// Maximum characters retained in the rolling tail window (`MAX_LONG_PERIOD * LONG_REPEATS`).
const WINDOW_CHARS: usize = 4096;
/// Minimum total repeated characters at the tail (`period * repeats >= MIN_TOTAL_CHARS`) required
/// for any loop to trip, so short legitimate repetition (4 lines of code/CSS/tests/chorus/bullets,
/// 12 placeholder cells, short repeated examples) never false-positives.
const MIN_TOTAL_CHARS: usize = 768;
/// Longer block period bounds (`>= LONG_REPEATS` consecutive copies, and `>= MIN_TOTAL_CHARS`).
const MIN_LONG_PERIOD: usize = 32;
const MAX_LONG_PERIOD: usize = 512;
const LONG_REPEATS: usize = 8;
/// Shorter phrase period bounds (`>= SHORT_REPEATS` consecutive copies, and `>= MIN_TOTAL_CHARS`).
/// Starts at 2 so short token loops (`"yes, "`, `"ok! "`, `"wait "`, CJK `"好的呀！"`) are caught
/// while still requiring at least `MIN_TOTAL_CHARS` consecutive repeated characters.
const MIN_SHORT_PERIOD: usize = 2;
const SHORT_REPEATS: usize = 30;
/// Minimum alphanumeric characters inside the repeated unit for periods >= 6.
const MIN_UNIT_ALNUM: usize = 3;
/// Minimum streamed SSE delta frames before the guard can trip.
const MIN_FRAMES: usize = 4;

/// Kill switch + provider gate for the streaming repetition guard (#4031).
///
/// Defaults to enabled on local engine providers only (cloud/external providers stay untouched).
/// Set `NOEVIA_REPETITION_GUARD=0` (or `false`/`off`) to disable globally, or `1`/`true`/`on` to
/// enable on all providers.
pub fn guard_enabled(local_engine: bool) -> bool {
    if let Ok(raw) = std::env::var("NOEVIA_REPETITION_GUARD") {
        let v = raw.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "0" | "false" | "off" | "no") {
            return false;
        }
        if matches!(v.as_str(), "1" | "true" | "on" | "yes") {
            return true;
        }
    }
    local_engine
}

/// True when the user's prompt explicitly asks the model to repeat text many times
/// (e.g. "repeat X 20 times", "say hello 50 times", "print 'ok' 100 times"), so the content
/// repetition guard steps aside instead of cutting requested output.
/// True when `lower` contains a standalone count `>= 5` immediately followed (with optional spaces)
/// by `times`, `x`, or `×` (e.g. `"100 times"`, `"50x"`, `"20 ×"`), with word boundaries around the
/// number and multiplier so unrelated words like `"fix the 10 tests"` never match.
fn has_count_multiplier(lower: &str) -> bool {
    let chars: Vec<char> = lower.chars().collect();
    let len = chars.len();
    let mut i = 0;
    while i < len {
        let Some(&c) = chars.get(i) else {
            break;
        };
        if !c.is_ascii_digit() {
            i += 1;
            continue;
        }
        // Require non-alphanumeric boundary before the number.
        if i > 0 && chars.get(i - 1).is_some_and(|p| p.is_ascii_alphanumeric()) {
            i += 1;
            continue;
        }
        let start = i;
        while chars.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
        let num: u32 = chars
            .get(start..i)
            .unwrap_or_default()
            .iter()
            .collect::<String>()
            .parse()
            .unwrap_or(0);
        if num < 5 {
            continue;
        }
        let mut j = i;
        while chars.get(j).is_some_and(|ch| *ch == ' ' || *ch == '\t') {
            j += 1;
        }
        let matched_end = match chars.get(j) {
            Some('x' | '×') => Some(j + 1),
            Some('t') if chars.get(j..j + 5) == Some(&['t', 'i', 'm', 'e', 's']) => Some(j + 5),
            _ => None,
        };
        if let Some(end) = matched_end {
            let boundary_after = chars.get(end).is_none_or(|ch| !ch.is_ascii_alphanumeric());
            if boundary_after {
                return true;
            }
        }
    }
    false
}

pub fn user_requests_repetition(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    let has_repeat_verb = lower.contains("repeat ")
        || lower.contains("repeating ")
        || lower.contains("repeated ")
        || lower.contains("repetitions")
        || lower.contains("copies of")
        || lower.contains("times in a row");
    if has_repeat_verb {
        return true;
    }
    let has_emit_verb = lower.contains("say ")
        || lower.contains("write ")
        || lower.contains("print ")
        || lower.contains("output ")
        || lower.contains("list ")
        || lower.contains("generate ");
    has_emit_verb && has_count_multiplier(&lower)
}

#[derive(Debug, Default, Clone)]
pub struct RepetitionGuard {
    tail: Vec<char>,
    frames: usize,
    tripped: bool,
    enabled: bool,
}

impl RepetitionGuard {
    pub fn new() -> Self {
        Self {
            tail: Vec::new(),
            frames: 0,
            tripped: false,
            enabled: true,
        }
    }

    pub fn with_enabled(enabled: bool) -> Self {
        Self {
            tail: Vec::new(),
            frames: 0,
            tripped: false,
            enabled,
        }
    }

    pub fn tripped(&self) -> bool {
        self.tripped
    }

    pub fn reset(&mut self) {
        self.tail.clear();
        self.frames = 0;
        self.tripped = false;
    }

    /// Feeds one streamed delta frame into the rolling window and returns `true` once a runaway
    /// loop is detected.
    pub fn push(&mut self, text: &str) -> bool {
        if !self.enabled || self.tripped || text.is_empty() {
            return self.tripped;
        }
        self.frames = self.frames.saturating_add(1);
        self.tail.extend(text.chars());
        if self.tail.len() > WINDOW_CHARS {
            let excess = self.tail.len() - WINDOW_CHARS;
            self.tail.drain(..excess);
        }
        if self.frames >= MIN_FRAMES && detect_tail_loop_span(&self.tail).is_some() {
            self.tripped = true;
        }
        self.tripped
    }
}

/// Trims a runaway repeated tail from `text` before persistence, keeping the clean prefix and at
/// most one copy of the repeated unit so transcripts do not store hundreds of duplicate lines.
pub fn trim_repeated_tail(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let window_start = chars.len().saturating_sub(WINDOW_CHARS);
    let Some(window) = chars.get(window_start..) else {
        return text.to_owned();
    };
    let Some((period, _)) = detect_tail_loop_span(window) else {
        return text.to_owned();
    };
    let len = chars.len();
    let Some(unit) = chars.get(len.saturating_sub(period)..len) else {
        return text.to_owned();
    };
    let mut run_start = len - period;
    while run_start >= period && chars.get(run_start - period..run_start) == Some(unit) {
        run_start -= period;
    }
    let keep_chars = (run_start + period).min(len);
    let trimmed: String = chars.get(..keep_chars).unwrap_or(&chars).iter().collect();
    trimmed.trim_end().to_owned()
}

/// True when `unit` is NOT an exact integer multiple of any smaller non-empty sub-period `d | len`.
/// Prevents short phrases (e.g. `| None ` of len 7) from aliasing onto `2×period`, `5×period`, etc.
/// and slipping past [`SHORT_REPEATS`] into [`LONG_REPEATS`].
fn is_primitive_period(unit: &[char]) -> bool {
    let p = unit.len();
    let mut d = 1usize;
    while d * 2 <= p {
        if p.is_multiple_of(d) {
            if let Some(sub) = unit.get(..d) {
                if unit.chunks_exact(d).all(|chunk| chunk == sub) {
                    return false;
                }
            }
        }
        d += 1;
    }
    true
}

/// True when every alphanumeric char in `unit` is part of a zero/hex-zero placeholder literal
/// (e.g. `"0x00, "`, `"0x0000, "`, `"0, "`, `"0.0, "`), so legitimate zero-filled arrays/tables
/// never trip the runaway-loop guard.
fn is_zero_literal_unit(unit: &[char]) -> bool {
    let mut saw_zero = false;
    for (idx, &c) in unit.iter().enumerate() {
        if !c.is_alphanumeric() {
            continue;
        }
        if c == '0' {
            saw_zero = true;
            continue;
        }
        if (c == 'x' || c == 'X') && idx > 0 && unit.get(idx - 1) == Some(&'0') {
            continue;
        }
        return false;
    }
    saw_zero
}

fn unit_has_real_content(unit: &[char]) -> bool {
    if is_zero_literal_unit(unit) {
        return false;
    }
    let p = unit.len();
    let min_alnum = if p < 4 {
        1
    } else if p < 6 {
        2
    } else {
        MIN_UNIT_ALNUM
    };
    let mut alnum = 0usize;
    let mut first_char: Option<char> = None;
    let mut has_second_char = false;
    let mut first_alnum: Option<char> = None;
    let mut has_second_alnum = false;
    for &c in unit {
        match first_char {
            None => first_char = Some(c),
            Some(f) if f != c => has_second_char = true,
            _ => {}
        }
        if c.is_alphanumeric() {
            alnum += 1;
            match first_alnum {
                None => first_alnum = Some(c),
                Some(first) if first != c => has_second_alnum = true,
                _ => {}
            }
        }
    }
    if alnum < min_alnum || !has_second_char {
        return false;
    }
    p < 4 || has_second_alnum
}

/// Returns `Some((period, repeats))` when `tail` ends with a sustained runaway repetition loop.
fn detect_tail_loop_span(tail: &[char]) -> Option<(usize, usize)> {
    let len = tail.len();
    if len < MIN_TOTAL_CHARS {
        return None;
    }
    let &last_char = tail.last()?;
    let max_period = (len / LONG_REPEATS).min(MAX_LONG_PERIOD);
    for period in MIN_SHORT_PERIOD..=max_period {
        let min_repeats = if period < MIN_LONG_PERIOD {
            SHORT_REPEATS
        } else {
            LONG_REPEATS
        };
        let repeats = min_repeats.max(MIN_TOTAL_CHARS.div_ceil(period));
        if len < period.saturating_mul(repeats) {
            continue;
        }
        // Fast reject: check last char and immediately preceding period BEFORE scanning alnums (LOW 2).
        if tail.get(len - 1 - period) != Some(&last_char) {
            continue;
        }
        let Some(unit) = tail.get(len - period..len) else {
            continue;
        };
        if tail.get(len - 2 * period..len - period) != Some(unit) {
            continue;
        }
        if !unit_has_real_content(unit) {
            continue;
        }
        let mut all_match = true;
        for k in 2..repeats {
            let end = len - k * period;
            let start = end - period;
            if tail.get(start..end) != Some(unit) {
                all_match = false;
                break;
            }
        }
        if all_match && is_primitive_period(unit) {
            return Some((period, repeats));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_tokens(guard: &mut RepetitionGuard, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(4) {
            let s: String = chunk.iter().collect();
            if guard.push(&s) {
                return true;
            }
        }
        false
    }

    #[test]
    fn catches_sustained_sentence_loop() {
        let mut g = RepetitionGuard::new();
        let line = "Let me recalculate the total cost for item 3 carefully.\n";
        assert!(feed_tokens(&mut g, &line.repeat(16)));
    }

    #[test]
    fn catches_short_2_to_5_char_token_loops() {
        for phrase in ["yes, ", "ok! ", "wait ", "and ", "好的呀！", "ab"] {
            let mut g = RepetitionGuard::new();
            let count = (MIN_TOTAL_CHARS / phrase.chars().count()) + 10;
            assert!(
                feed_tokens(&mut g, &phrase.repeat(count)),
                "2-5 char loop should trip: {phrase:?}"
            );
        }
    }

    #[test]
    fn catches_sustained_short_phrase_loop() {
        let mut g = RepetitionGuard::new();
        let phrase = "retry next, ";
        assert!(feed_tokens(&mut g, &phrase.repeat(70)));
    }

    #[test]
    fn catches_multiline_block_loop() {
        let mut g = RepetitionGuard::new();
        let block =
            "Step 1: parse the CSV rows.\nStep 2: sum quantity * price.\nStep 3: verify total.\n";
        assert!(feed_tokens(&mut g, &block.repeat(12)));
    }

    #[test]
    fn allows_legitimate_code_css_and_test_lines() {
        let mut g1 = RepetitionGuard::new();
        assert!(!feed_tokens(
            &mut g1,
            &"assert_eq!(response.status(), StatusCode::OK);\n".repeat(4)
        ));
        let mut g2 = RepetitionGuard::new();
        assert!(!feed_tokens(
            &mut g2,
            &"  border-color: var(--border-subtle);\n".repeat(4)
        ));
        let mut g3 = RepetitionGuard::new();
        assert!(!feed_tokens(
            &mut g3,
            &"const item = items.find((x) => x.id === id);\n".repeat(4)
        ));
    }

    #[test]
    fn allows_four_chorus_lines_bullets_and_table_rows() {
        let mut g1 = RepetitionGuard::new();
        assert!(!feed_tokens(
            &mut g1,
            &"Take me home to the quiet hills tonight.\n".repeat(4)
        ));
        let mut g2 = RepetitionGuard::new();
        assert!(!feed_tokens(
            &mut g2,
            &"- [ ] Review the deployment checklist before merge\n".repeat(4)
        ));
        let mut g3 = RepetitionGuard::new();
        assert!(!feed_tokens(
            &mut g3,
            &"| Pending | Not yet assigned | TBD | -- |\n".repeat(4)
        ));
    }

    #[test]
    fn allows_short_placeholder_cells_and_null_arrays() {
        let mut g1 = RepetitionGuard::new();
        assert!(!feed_tokens(&mut g1, &"| None ".repeat(12)));
        let mut g2 = RepetitionGuard::new();
        assert!(!feed_tokens(&mut g2, &format!("[{}]", "null, ".repeat(12))));
        let mut g3 = RepetitionGuard::new();
        assert!(!feed_tokens(&mut g3, &"Hello world!\n".repeat(20)));
    }

    #[test]
    fn allows_markdown_rules_table_borders_indentation_and_single_char_banners() {
        let mut g1 = RepetitionGuard::new();
        assert!(!feed_tokens(&mut g1, &"-".repeat(1200)));
        let mut g2 = RepetitionGuard::new();
        assert!(!feed_tokens(&mut g2, &"|---".repeat(300)));
        let mut g3 = RepetitionGuard::new();
        assert!(!feed_tokens(&mut g3, &"    ".repeat(300)));
        let mut g4 = RepetitionGuard::new();
        assert!(!feed_tokens(&mut g4, &"a".repeat(1200)));
        let mut g5 = RepetitionGuard::new();
        assert!(!feed_tokens(&mut g5, &"==".repeat(600)));
    }

    #[test]
    fn user_requested_repetition_detection() {
        assert!(user_requests_repetition("Repeat 'hello world' 50 times"));
        assert!(user_requests_repetition(
            "Please say ok 20 times in your reply"
        ));
        assert!(user_requests_repetition("Write the word test 100 times"));
        assert!(!user_requests_repetition(
            "Summarize this 3-row CSV and compute total cost"
        ));
        assert!(!user_requests_repetition("Compare these 2 items"));
    }

    #[test]
    fn trim_repeated_tail_keeps_prefix_and_single_copy() {
        let line = "Let me recalculate the total cost for item 3 carefully.\n";
        let full = format!("Intro summary.\n{}", line.repeat(20));
        let trimmed = trim_repeated_tail(&full);
        assert!(trimmed.starts_with("Intro summary.\n"));
        assert!(
            trimmed.len() < 120,
            "expected repeated tail trimmed: {trimmed:?}"
        );
    }

    #[test]
    fn disabled_guard_never_trips() {
        let mut g = RepetitionGuard::with_enabled(false);
        let line = "Let me recalculate the total cost for item 3 carefully.\n";
        assert!(!feed_tokens(&mut g, &line.repeat(30)));
    }

    #[test]
    fn reset_clears_state_for_forced_answer() {
        let mut g = RepetitionGuard::new();
        let line = "Wait, let me double check the CSV multiplication again.\n";
        assert!(feed_tokens(&mut g, &line.repeat(16)));
        g.reset();
        assert!(!g.tripped());
        assert!(!feed_tokens(&mut g, "The total cost is $12.50."));
    }

    #[test]
    fn exempts_write_n_times_and_allows_256_entry_hex_lookup_table() {
        assert!(user_requests_repetition(
            "write 'I will not talk in class.' 100 times"
        ));
        assert!(user_requests_repetition("print 'ok' 50x"));
        assert!(user_requests_repetition("output hi 20 ×"));
        // Negative cases: words ending in 'x' or counts without a multiplier must NOT exempt.
        assert!(!user_requests_repetition("fix the 10 tests"));
        assert!(!user_requests_repetition("write a fix for the 10 tests"));
        assert!(!user_requests_repetition("fix the 10x slower query"));
        // Zero-filled byte arrays ("0x00, " x 256) must never trip the guard.
        let zero_arr = format!("const ZEROS: [u8; 256] = [{}];", "0x00, ".repeat(256));
        let mut gz = RepetitionGuard::new();
        for chunk in zero_arr.as_bytes().chunks(8) {
            let s = std::str::from_utf8(chunk).unwrap();
            assert!(
                !gz.push(s),
                "zero-filled 256-entry array must not trip guard"
            );
        }
        // A 256-entry varying hex lookup table must never trip the guard.
        let mut table = String::from("const LUT: [u8; 256] = [\n");
        for row in 0..16u16 {
            table.push_str("    ");
            for col in 0..16u16 {
                let v = row * 16 + col;
                table.push_str(&format!("0x{v:02x}, "));
            }
            table.push('\n');
        }
        table.push_str("];\n");
        let mut g = RepetitionGuard::new();
        for chunk in table.as_bytes().chunks(8) {
            let s = std::str::from_utf8(chunk).unwrap();
            assert!(
                !g.push(s),
                "256-entry hex LUT must never trip repetition guard"
            );
        }
    }
}
