//! Streaming repetition-loop guard (#4031, #4145).
//!
//! Local models without a repetition penalty can get stuck repeating a phrase, line, or multi-line
//! block indefinitely (in reasoning or answer text). This guard uses separate thresholds for
//! reasoning (`768` chars) and answer text (`4096` chars, `>= 32` copies for units under 256 chars,
//! and `8192` chars inside fenced code blocks or Markdown table rows) so legitimate repeated output
//! (HTML grids, JSON arrays, CSV rows, table rows, punishment lines) passes untouched while
//! runaway loops—including long paragraph loops up to `2048` chars—still stop early.

/// Maximum characters retained in the rolling tail window (`MAX_LONG_PERIOD * LONG_REPEATS`).
const WINDOW_CHARS: usize = 16_384;
/// Minimum total repeated characters at the tail for reasoning (`<think>`) streams.
const REASONING_MIN_TOTAL_CHARS: usize = 768;
/// Minimum total repeated characters at the tail for answer text (content) streams (#4145).
const CONTENT_MIN_TOTAL_CHARS: usize = 4096;
/// Higher threshold for structured answer text (fenced code blocks and Markdown table rows, #4145).
const CONTENT_STRUCTURED_MIN_TOTAL_CHARS: usize = 8192;
/// Reasoning period bounds.
const REASONING_MIN_LONG_PERIOD: usize = 32;
const REASONING_SHORT_REPEATS: usize = 30;
/// Content period bounds (#4145): units below `CONTENT_MIN_LONG_PERIOD` require both
/// `>= CONTENT_MIN_TOTAL_CHARS` (4 KB) and `>= CONTENT_SHORT_REPEATS` (32 copies).
const CONTENT_MIN_LONG_PERIOD: usize = 256;
const CONTENT_SHORT_REPEATS: usize = 32;
/// Shared long-period cap and repeat count (`2048 * 8 == WINDOW_CHARS`).
const MAX_LONG_PERIOD: usize = 2048;
const LONG_REPEATS: usize = 8;
/// Minimum short period (catches 2–5 char token loops like `"yes, "`, `"ok! "`, `"好的呀！"`).
const MIN_SHORT_PERIOD: usize = 2;
/// Minimum alphanumeric characters inside the repeated unit for periods >= 6.
const MIN_UNIT_ALNUM: usize = 3;
/// Minimum streamed SSE delta frames before the guard can trip.
const MIN_FRAMES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GuardConfig {
    min_total_chars: usize,
    structured_min_total_chars: usize,
    min_long_period: usize,
    short_repeats: usize,
}

impl GuardConfig {
    const REASONING: Self = Self {
        min_total_chars: REASONING_MIN_TOTAL_CHARS,
        structured_min_total_chars: REASONING_MIN_TOTAL_CHARS,
        min_long_period: REASONING_MIN_LONG_PERIOD,
        short_repeats: REASONING_SHORT_REPEATS,
    };

    const CONTENT: Self = Self {
        min_total_chars: CONTENT_MIN_TOTAL_CHARS,
        structured_min_total_chars: CONTENT_STRUCTURED_MIN_TOTAL_CHARS,
        min_long_period: CONTENT_MIN_LONG_PERIOD,
        short_repeats: CONTENT_SHORT_REPEATS,
    };
}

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

/// True when the user's prompt explicitly asks the model to repeat text many times
/// (e.g. "repeat X 20 times", "say hello 50 times", "print 'ok' 100 times"), so the content
/// repetition guard steps aside instead of cutting requested output.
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

#[derive(Debug, Clone)]
pub struct RepetitionGuard {
    tail: Vec<char>,
    frames: usize,
    tripped: bool,
    enabled: bool,
    config: GuardConfig,
    fence: Option<(char, usize)>,
    line_buf: String,
}

impl Default for RepetitionGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl RepetitionGuard {
    pub fn new() -> Self {
        Self::for_reasoning(true)
    }

    pub fn with_enabled(enabled: bool) -> Self {
        Self::for_reasoning(enabled)
    }

    /// Guard configured for `<think>` / `reasoning_content` streams (768-char threshold).
    pub fn for_reasoning(enabled: bool) -> Self {
        Self::with_config(enabled, GuardConfig::REASONING)
    }

    /// Guard configured for answer text streams (#4145: 4 KB & >=32 copies for short/medium units,
    /// 8 KB inside fenced code blocks or Markdown table rows, 8 copies for 256..=2048-char loops).
    pub fn for_content(enabled: bool) -> Self {
        Self::with_config(enabled, GuardConfig::CONTENT)
    }

    fn with_config(enabled: bool, config: GuardConfig) -> Self {
        Self {
            tail: Vec::new(),
            frames: 0,
            tripped: false,
            enabled,
            config,
            fence: None,
            line_buf: String::new(),
        }
    }

    pub fn tripped(&self) -> bool {
        self.tripped
    }

    pub fn reset(&mut self) {
        self.tail.clear();
        self.frames = 0;
        self.tripped = false;
        self.fence = None;
        self.line_buf.clear();
    }

    fn update_fence_state(&mut self, text: &str) {
        if self.config.structured_min_total_chars <= self.config.min_total_chars {
            return;
        }
        for c in text.chars() {
            if c == '\n' {
                self.process_fence_line();
                self.line_buf.clear();
            } else if self.line_buf.len() < 128 {
                self.line_buf.push(c);
            }
        }
    }

    fn process_fence_line(&mut self) {
        let line = self.line_buf.strip_suffix('\r').unwrap_or(&self.line_buf);
        let bytes = line.as_bytes();
        let mut indent = 0usize;
        while indent < 3 && bytes.get(indent) == Some(&b' ') {
            indent += 1;
        }
        let rest = line.get(indent..).unwrap_or("");
        let first = rest.as_bytes().first().copied();
        let Some(fc) = first.filter(|b| *b == b'`' || *b == b'~').map(char::from) else {
            return;
        };
        let count = rest.bytes().take_while(|b| *b == fc as u8).count();
        if count < 3 {
            return;
        }
        let after = rest.get(count..).unwrap_or("");
        match self.fence {
            None => {
                if fc == '`' && after.contains('`') {
                    return;
                }
                self.fence = Some((fc, count));
            }
            Some((open_char, open_len)) => {
                if fc == open_char
                    && count >= open_len
                    && after.bytes().all(|b| b == b' ' || b == b'\t')
                {
                    self.fence = None;
                }
            }
        }
    }

    /// Feeds one streamed delta frame into the rolling window and returns `true` once a runaway
    /// loop is detected.
    pub fn push(&mut self, text: &str) -> bool {
        if !self.enabled || self.tripped || text.is_empty() {
            return self.tripped;
        }
        self.frames = self.frames.saturating_add(1);
        self.update_fence_state(text);
        self.tail.extend(text.chars());
        if self.tail.len() > WINDOW_CHARS {
            let excess = self.tail.len() - WINDOW_CHARS;
            self.tail.drain(..excess);
        }
        if self.frames >= MIN_FRAMES
            && detect_tail_loop_span(&self.tail, self.config, self.fence.is_some()).is_some()
        {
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
    let Some((period, _)) = detect_tail_loop_span(window, GuardConfig::REASONING, false) else {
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
/// and slipping past `short_repeats` into `LONG_REPEATS`.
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

/// True when `unit` (or its newline-aligned cyclic rotation on mid-line chunks) consists solely of
/// Markdown table rows (`| ... |`), so legitimate placeholder tables get the higher structured bar.
fn is_markdown_table_unit(unit: &[char]) -> bool {
    if !unit.contains(&'|') {
        return false;
    }
    if let Some(nl_pos) = unit.iter().position(|&c| c == '\n') {
        let mut rotated = String::with_capacity(unit.len());
        if let Some(after) = unit.get(nl_pos + 1..) {
            rotated.extend(after);
        }
        if let Some(before) = unit.get(..=nl_pos) {
            rotated.extend(before);
        }
        let mut saw_line = false;
        for line in rotated.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            saw_line = true;
            let pipes = trimmed.chars().filter(|&c| c == '|').count();
            if !(trimmed.starts_with('|') && trimmed.ends_with('|') && pipes >= 2) {
                return false;
            }
        }
        return saw_line;
    }
    false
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
fn detect_tail_loop_span(
    tail: &[char],
    config: GuardConfig,
    in_fence: bool,
) -> Option<(usize, usize)> {
    let base_min_total = if in_fence {
        config.structured_min_total_chars
    } else {
        config.min_total_chars
    };
    let len = tail.len();
    if len < base_min_total {
        return None;
    }
    let &last_char = tail.last()?;
    let max_period = (len / LONG_REPEATS).min(MAX_LONG_PERIOD);
    if max_period < MIN_SHORT_PERIOD {
        return None;
    }
    // Fast skip for trailing runs of a single identical char (`"----"`, `"    "`, `"aaaa"`):
    // any period `<= same_tail` has only one distinct char and cannot pass `unit_has_real_content`.
    let mut same_tail = 1usize;
    while same_tail < len && tail.get(len - 1 - same_tail) == Some(&last_char) {
        same_tail += 1;
    }
    let start_period = MIN_SHORT_PERIOD.max(same_tail + 1);
    if start_period > max_period {
        return None;
    }
    // Fast skip when the last `max_period` chars contain no alphanumeric char at all
    // (rules, table dividers `|---`, indentation, banners `==`).
    if !tail
        .get(len - max_period..)
        .is_some_and(|s| s.iter().any(|c| c.is_alphanumeric()))
    {
        return None;
    }
    for period in start_period..=max_period {
        let min_repeats = if period < config.min_long_period {
            config.short_repeats
        } else {
            LONG_REPEATS
        };
        let mut repeats = min_repeats.max(base_min_total.div_ceil(period));
        if len < period.saturating_mul(repeats) {
            continue;
        }
        // Fast reject: check last char, first char, and immediately preceding period BEFORE scanning alnums.
        if tail.get(len - 1 - period) != Some(&last_char) {
            continue;
        }
        if tail.get(len - period) != tail.get(len - 2 * period) {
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
        if !in_fence
            && config.structured_min_total_chars > base_min_total
            && is_markdown_table_unit(unit)
        {
            repeats = min_repeats.max(config.structured_min_total_chars.div_ceil(period));
            if len < period.saturating_mul(repeats) {
                continue;
            }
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
        let mut g = RepetitionGuard::for_reasoning(true);
        let line = "Let me recalculate the total cost for item 3 carefully.\n";
        assert!(feed_tokens(&mut g, &line.repeat(16)));
    }

    #[test]
    fn catches_short_2_to_5_char_token_loops() {
        for phrase in ["yes, ", "ok! ", "wait ", "and ", "好的呀！", "ab"] {
            let mut g = RepetitionGuard::for_reasoning(true);
            let count = (REASONING_MIN_TOTAL_CHARS / phrase.chars().count()) + 10;
            assert!(
                feed_tokens(&mut g, &phrase.repeat(count)),
                "2-5 char reasoning loop should trip: {phrase:?}"
            );
            let mut gc = RepetitionGuard::for_content(true);
            let content_count = (CONTENT_MIN_TOTAL_CHARS / phrase.chars().count()) + 10;
            assert!(
                feed_tokens(&mut gc, &phrase.repeat(content_count)),
                "2-5 char content loop should trip: {phrase:?}"
            );
        }
    }

    #[test]
    fn catches_sustained_short_phrase_loop() {
        let mut g = RepetitionGuard::for_reasoning(true);
        let phrase = "retry next, ";
        assert!(feed_tokens(&mut g, &phrase.repeat(70)));
    }

    #[test]
    fn catches_multiline_block_loop() {
        let mut g = RepetitionGuard::for_reasoning(true);
        let block =
            "Step 1: parse the CSV rows.\nStep 2: sum quantity * price.\nStep 3: verify total.\n";
        assert!(feed_tokens(&mut g, &block.repeat(12)));
    }

    #[test]
    fn catches_long_paragraph_loops_up_to_2048_chars_4145() {
        let para_600 = "When evaluating the quarterly budget spreadsheet across all three regional offices, we must reconcile every line item against the audited ledger before computing the final variance and rolling forecast. Each department submits its cost center breakdown on the fifth business day, and the finance controller verifies currency conversions, accrual adjustments, and vendor credit memos against the master chart of accounts so that no duplicate invoice or unrecorded rebate distorts the consolidated operating margin reported to leadership at the close of the fiscal period.\n\n";
        assert!(
            para_600.chars().count() >= 550 && para_600.chars().count() <= 700,
            "paragraph length should be ~600 chars, got {}",
            para_600.chars().count()
        );
        // 7 copies (below LONG_REPEATS = 8) must NOT trip in either mode (kills LONG_REPEATS=4).
        let mut gr7 = RepetitionGuard::for_reasoning(true);
        assert!(
            !feed_tokens(&mut gr7, &para_600.repeat(7)),
            "7 copies of 600-char paragraph must not trip reasoning guard"
        );
        let mut gc7 = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut gc7, &para_600.repeat(7)),
            "7 copies of 600-char paragraph must not trip content guard"
        );
        // 8 copies (LONG_REPEATS = 8, ~4.8 KB >= 4 KB) MUST trip in both reasoning and content.
        let mut gr8 = RepetitionGuard::for_reasoning(true);
        assert!(
            feed_tokens(&mut gr8, &para_600.repeat(8)),
            "8 copies of 600-char paragraph must trip reasoning guard"
        );
        let mut gc8 = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens(&mut gc8, &para_600.repeat(8)),
            "8 copies of 600-char paragraph must trip content guard"
        );
        // Trimming collapses a 600-char paragraph loop back to a single copy.
        let full = format!("Summary:\n{}", para_600.repeat(10));
        let trimmed = trim_repeated_tail(&full);
        assert!(trimmed.starts_with("Summary:\n"));
        assert!(
            trimmed.chars().count() < para_600.chars().count() + 30,
            "600-char paragraph loop should trim to 1 copy, got len {}",
            trimmed.chars().count()
        );
    }

    #[test]
    fn pins_long_repeats_short_repeats_and_min_unit_alnum_mutants_4145() {
        // 1) Pin LONG_REPEATS = 8 in reasoning with a 200-char unit (7*200=1400 >= 768).
        let unit_200 = format!(
            "Checking intermediate ledger balance across accounts A, B, and C with reconciliation checkpoint {}. ",
            "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefghijklmno"
        );
        assert!(unit_200.chars().count() >= 180 && unit_200.chars().count() <= 220);
        let mut g_long7 = RepetitionGuard::for_reasoning(true);
        assert!(
            !feed_tokens(&mut g_long7, &unit_200.repeat(7)),
            "7 copies (< LONG_REPEATS=8) must not trip even when total >= 768"
        );
        let mut g_long8 = RepetitionGuard::for_reasoning(true);
        assert!(
            feed_tokens(&mut g_long8, &unit_200.repeat(8)),
            "8 copies (== LONG_REPEATS=8) must trip"
        );

        // 2) Pin REASONING_SHORT_REPEATS = 30 with a 30-char unit (29*30=870 >= 768).
        let unit_30 = "recheck row value carefully.\n ";
        assert_eq!(unit_30.chars().count(), 30);
        let mut g_short29 = RepetitionGuard::for_reasoning(true);
        assert!(
            !feed_tokens(&mut g_short29, &unit_30.repeat(29)),
            "29 copies (< REASONING_SHORT_REPEATS=30) must not trip"
        );
        let mut g_short30 = RepetitionGuard::for_reasoning(true);
        assert!(
            feed_tokens(&mut g_short30, &unit_30.repeat(30)),
            "30 copies (== REASONING_SHORT_REPEATS=30) must trip"
        );

        // 3) Pin CONTENT_SHORT_REPEATS = 32 with a 160-char unit (31*160=4960 >= 4096).
        let unit_160 = "Item status report: pending verification across warehouse zone alpha, ledger batch beta, shipment queue gamma, audit log delta, and dispatch desk epsilon.\n     ";
        assert_eq!(unit_160.chars().count(), 160);
        let mut g_cshort31 = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_cshort31, &unit_160.repeat(31)),
            "31 copies (< CONTENT_SHORT_REPEATS=32) must not trip content guard"
        );
        let mut g_cshort32 = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens(&mut g_cshort32, &unit_160.repeat(32)),
            "32 copies (== CONTENT_SHORT_REPEATS=32) must trip content guard"
        );

        // 4) Pin MIN_UNIT_ALNUM = 3: a period >= 6 unit with exactly 2 distinct alnums must NOT trip
        // (kills MIN_UNIT_ALNUM = 0/1/2), whereas 3 distinct alnums DOES trip.
        let two_alnum = "[a:b] --- ";
        assert_eq!(two_alnum.chars().count(), 10);
        let mut g_alnum2_r = RepetitionGuard::for_reasoning(true);
        assert!(
            !feed_tokens(&mut g_alnum2_r, &two_alnum.repeat(100)),
            "period>=6 unit with only 2 alnums must not trip reasoning guard"
        );
        let mut g_alnum2_c = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_alnum2_c, &two_alnum.repeat(500)),
            "period>=6 unit with only 2 alnums must not trip content guard"
        );
        let three_alnum = "[a:b:c] - ";
        let mut g_alnum3_r = RepetitionGuard::for_reasoning(true);
        assert!(
            feed_tokens(&mut g_alnum3_r, &three_alnum.repeat(100)),
            "period>=6 unit with 3 alnums must trip reasoning guard"
        );
    }

    #[test]
    fn content_guard_allows_all_4145_legitimate_repeated_outputs() {
        // 1) 8x8 HTML grid
        let html_row = format!("<tr>{}</tr>\n", "<td>cell</td>".repeat(8));
        let html_grid = format!("<table>\n{}</table>\n", html_row.repeat(8));
        let mut g_html = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_html, &html_grid),
            "8x8 HTML grid must pass untouched"
        );

        // 2) 40 identical JSON objects (raw and fenced)
        let json_obj = "  {\"id\": 0, \"status\": \"pending\", \"active\": false},\n";
        let json_raw = format!("[\n{}]\n", json_obj.repeat(40));
        let mut g_json = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_json, &json_raw),
            "40 identical JSON objects must pass untouched"
        );
        let json_wide = "  {\"id\": 0, \"status\": \"pending\", \"owner\": \"unassigned\", \"priority\": \"normal\", \"tags\": [\"default\"], \"active\": false},\n";
        let json_fenced = format!("```json\n[\n{}]\n```\n", json_wide.repeat(40));
        let mut g_json_fenced = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_json_fenced, &json_fenced),
            "40 wide fenced JSON objects must pass untouched"
        );

        // 3) 100 default CSV rows (raw and fenced)
        let csv_row = "default,0,pending,false\n";
        let csv_raw = format!("name,count,status,active\n{}", csv_row.repeat(100));
        let mut g_csv = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_csv, &csv_raw),
            "100 default CSV rows must pass untouched"
        );
        let csv_wide = "default_item,0,pending,unassigned,normal,false\n";
        let csv_fenced = format!("```csv\nheader\n{}```\n", csv_wide.repeat(100));
        let mut g_csv_fenced = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_csv_fenced, &csv_fenced),
            "100 wide fenced CSV rows must pass untouched"
        );

        // 4) 40 `| N/A |` Markdown table rows (normal and wide)
        let na_row = "| N/A | N/A | N/A | N/A |\n";
        let na_table = format!(
            "| A | B | C | D |\n|---|---|---|---|\n{}",
            na_row.repeat(40)
        );
        let mut g_na = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_na, &na_table),
            "40 | N/A | table rows must pass untouched"
        );
        let wide_na_row = "| N/A | Not Applicable | Pending Review | Unassigned Owner | No Notes Recorded Yet | Default Status Value |\n";
        let wide_na_table = format!(
            "| A | B | C | D | E | F |\n|---|---|---|---|---|---|\n{}",
            wide_na_row.repeat(45)
        );
        let mut g_na_wide = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_na_wide, &wide_na_table),
            "45 wide Markdown | N/A | table rows (>4KB) must pass untouched"
        );

        // 5) "I will not talk in class." x100 (without prompt exemption)
        let lines_100 = "I will not talk in class.\n".repeat(100);
        let mut g_lines = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut g_lines, &lines_100),
            "100 copies of punishment line must pass untouched in content guard"
        );
    }

    #[test]
    fn allows_legitimate_code_css_and_test_lines() {
        let mut g1 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(
            &mut g1,
            &"assert_eq!(response.status(), StatusCode::OK);\n".repeat(4)
        ));
        let mut g2 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(
            &mut g2,
            &"  border-color: var(--border-subtle);\n".repeat(4)
        ));
        let mut g3 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(
            &mut g3,
            &"const item = items.find((x) => x.id === id);\n".repeat(4)
        ));
    }

    #[test]
    fn allows_four_chorus_lines_bullets_and_table_rows() {
        let mut g1 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(
            &mut g1,
            &"Take me home to the quiet hills tonight.\n".repeat(4)
        ));
        let mut g2 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(
            &mut g2,
            &"- [ ] Review the deployment checklist before merge\n".repeat(4)
        ));
        let mut g3 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(
            &mut g3,
            &"| Pending | Not yet assigned | TBD | -- |\n".repeat(4)
        ));
    }

    #[test]
    fn allows_short_placeholder_cells_and_null_arrays() {
        let mut g1 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(&mut g1, &"| None ".repeat(12)));
        let mut g2 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(&mut g2, &format!("[{}]", "null, ".repeat(12))));
        let mut g3 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(&mut g3, &"Hello world!\n".repeat(20)));
    }

    #[test]
    fn allows_markdown_rules_table_borders_indentation_and_single_char_banners() {
        let mut g1 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(&mut g1, &"-".repeat(1200)));
        let mut g2 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(&mut g2, &"|---".repeat(300)));
        let mut g3 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(&mut g3, &"    ".repeat(300)));
        let mut g4 = RepetitionGuard::for_reasoning(true);
        assert!(!feed_tokens(&mut g4, &"a".repeat(1200)));
        let mut g5 = RepetitionGuard::for_reasoning(true);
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
        let mut g = RepetitionGuard::for_reasoning(true);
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
        let mut gz = RepetitionGuard::for_content(true);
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
        let mut g = RepetitionGuard::for_content(true);
        for chunk in table.as_bytes().chunks(8) {
            let s = std::str::from_utf8(chunk).unwrap();
            assert!(
                !g.push(s),
                "256-entry hex LUT must never trip repetition guard"
            );
        }
    }
}
