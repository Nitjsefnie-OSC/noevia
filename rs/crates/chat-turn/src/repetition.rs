//! Streaming repetition-loop guard (#4031, #4145, #4151).
//!
//! Local models without a repetition penalty can get stuck repeating a phrase, line, or multi-line
//! block indefinitely (in reasoning or answer text). This guard uses separate thresholds for:
//! - **Reasoning (`<think>`):** `768` chars, `>= 30` short copies (`2..32`), `>= 8` long copies (`32..=2048`).
//! - **Answer text (prose):** `4096` chars, `>= 32` copies for `< 256`-char units, and `max(4, ceil(4096 / p))`
//!   copies for `256..=2048`-char units (so long 600–2048-char prose loops trip cleanly at 4–7 copies).
//! - **Structured answer text** (fenced code blocks OR unfenced non-prose whole-line data/markup
//!   such as JSON/JSONL, XML/HTML/SVG, CSS, CSV, SQL, YAML, indented/asm code, or wrapped base64):
//!   `16_384` chars (16 KB) upper limit. Identical structured output up to ~16 KB passes untouched;
//!   runaway structured loops trip by <= 17 KB (identical structured payloads > 16 KB hit this ceiling).
//! - **Markdown tables** (`| ... |` rows): `24_576` chars (24 KB) upper limit. Identical table rows
//!   up to ~24 KB (e.g. 200-row narrow/medium tables or 400-row tables ~18–20 KB) pass untouched;
//!   runaway table loops trip by <= 25 KB (identical tables > 24 KB hit this ceiling).

/// Maximum characters retained in the rolling tail window.
/// Covers `CONTENT_TABLE_MIN_TOTAL_CHARS + MAX_LONG_PERIOD` (`24_576 + 2048 = 26_624 < 28_672`)
/// so every period `2..=2048` fits cleanly with zero blind spots.
const WINDOW_CHARS: usize = 28_672;
/// Minimum total repeated characters at the tail for reasoning (`<think>`) streams.
const REASONING_MIN_TOTAL_CHARS: usize = 768;
/// Minimum total repeated characters at the tail for prose answer text streams (#4145).
const CONTENT_MIN_TOTAL_CHARS: usize = 4096;
/// Higher bar for structured answer text (fenced code blocks and unfenced JSON/XML/HTML/SVG/CSS, #4151).
const CONTENT_STRUCTURED_MIN_TOTAL_CHARS: usize = 16_384;
/// Higher bar for Markdown table rows (`| ... |`) so wide 200-row placeholder tables pass (#4151).
const CONTENT_TABLE_MIN_TOTAL_CHARS: usize = 24_576;
/// Reasoning period bounds.
const REASONING_MIN_LONG_PERIOD: usize = 32;
const REASONING_SHORT_REPEATS: usize = 30;
const REASONING_LONG_REPEATS: usize = 8;
/// Content period bounds (#4145, #4151): units below `CONTENT_MIN_LONG_PERIOD` require both
/// `>= CONTENT_MIN_TOTAL_CHARS` (4 KB) and `>= CONTENT_SHORT_REPEATS` (32 copies); units
/// `>= 256` require `max(CONTENT_LONG_REPEATS, ceil(min_total / period))` copies.
const CONTENT_MIN_LONG_PERIOD: usize = 256;
const CONTENT_SHORT_REPEATS: usize = 32;
const CONTENT_LONG_REPEATS: usize = 4;
/// Shared long-period cap (catches 600–2048-char paragraph loops).
const MAX_LONG_PERIOD: usize = 2048;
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
    table_min_total_chars: usize,
    min_long_period: usize,
    short_repeats: usize,
    long_repeats: usize,
}

impl GuardConfig {
    const REASONING: Self = Self {
        min_total_chars: REASONING_MIN_TOTAL_CHARS,
        structured_min_total_chars: REASONING_MIN_TOTAL_CHARS,
        table_min_total_chars: REASONING_MIN_TOTAL_CHARS,
        min_long_period: REASONING_MIN_LONG_PERIOD,
        short_repeats: REASONING_SHORT_REPEATS,
        long_repeats: REASONING_LONG_REPEATS,
    };

    const CONTENT: Self = Self {
        min_total_chars: CONTENT_MIN_TOTAL_CHARS,
        structured_min_total_chars: CONTENT_STRUCTURED_MIN_TOTAL_CHARS,
        table_min_total_chars: CONTENT_TABLE_MIN_TOTAL_CHARS,
        min_long_period: CONTENT_MIN_LONG_PERIOD,
        short_repeats: CONTENT_SHORT_REPEATS,
        long_repeats: CONTENT_LONG_REPEATS,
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

    /// Guard configured for answer text streams (#4145, #4151).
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
        if self.tail.len() > WINDOW_CHARS + 4096 {
            let excess = self.tail.len() - WINDOW_CHARS;
            self.tail.drain(..excess);
        }
        let window_start = self.tail.len().saturating_sub(WINDOW_CHARS);
        let window = self.tail.get(window_start..).unwrap_or(&self.tail);
        if self.frames >= MIN_FRAMES
            && detect_tail_loop_span(window, self.config, self.fence.is_some()).is_some()
        {
            self.tripped = true;
        }
        self.tripped
    }
}

/// #4160: trims a runaway repeated tail from answer `text` using ONLY `GuardConfig::CONTENT`
/// with full Markdown fence tracking, so structured/table/fenced content is never collapsed under
/// reasoning thresholds and compound long-unit loops trim to 1 copy of the outer unit.
pub fn trim_repeated_content_tail(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let window_start = chars.len().saturating_sub(WINDOW_CHARS);
    let Some(window) = chars.get(window_start..) else {
        return text.to_owned();
    };
    let mut fence_tracker = RepetitionGuard::for_content(true);
    fence_tracker.update_fence_state(text);
    let in_fence = fence_tracker.fence.is_some();
    let Some((period, _)) = detect_tail_loop_span(window, GuardConfig::CONTENT, in_fence) else {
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

/// Trims a runaway repeated tail from `text` before persistence, keeping the clean prefix and at
/// most one copy of the repeated unit so transcripts do not store hundreds of duplicate lines.
pub fn trim_repeated_tail(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let window_start = chars.len().saturating_sub(WINDOW_CHARS);
    let Some(window) = chars.get(window_start..) else {
        return text.to_owned();
    };
    let Some((period, _)) = detect_tail_loop_span(window, GuardConfig::REASONING, false)
        .or_else(|| detect_tail_loop_span(window, GuardConfig::CONTENT, false))
    else {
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
        // Check predecessor cyclically so mid-token rotations (e.g. `"x00, 0"`) stay exempt (#4151 LOW1).
        let prev = if idx > 0 {
            unit.get(idx - 1)
        } else {
            unit.last()
        };
        if (c == 'x' || c == 'X') && prev == Some(&'0') {
            continue;
        }
        return false;
    }
    saw_zero
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StructuredUnit {
    Table,
    Data,
}

/// True when `lines` look like natural-language prose rather than structured data/code (#4151 MED2):
/// - sentence punctuation (`". "`, `"? "`, `"! "` followed by an alphabetic char, or CJK `。`/`？`/`！`),
/// - a line with >= 3 whitespace-separated words ending in sentence punctuation (`.`, `?`, `!`), or
/// - Markdown inline link syntax (`](`).
fn has_sentence_prose(lines: &[&str]) -> bool {
    for &line in lines {
        if line.contains("](") || line.contains('。') || line.contains('？') || line.contains('！')
        {
            return true;
        }
        let chars: Vec<char> = line.chars().collect();
        for w in chars.windows(3) {
            if let [p, ' ', next] = *w {
                if matches!(p, '.' | '?' | '!') && next.is_alphabetic() {
                    return true;
                }
            }
        }
        if (line.ends_with('.') || line.ends_with('?') || line.ends_with('!'))
            && line.split_whitespace().count() >= 3
        {
            return true;
        }
    }
    false
}

/// True when a single non-empty line (with no sentence prose) belongs to a structured data/code
/// class: CSV/TSV delimited rows, YAML key-value or `- ` list lines, `;`-terminated statements
/// (SQL/code), indented code/assembly lines, dot-prefixed directives (`.byte`), or dense wrapped
/// base64/hex lines (>= 32 chars with no whitespace). Bare unindented short words like `"ok"` return
/// `false` so short prose/token loops stay at the 4 KB bar (#4151 MED2).
fn is_non_prose_structured_line(raw: &str, trimmed: &str) -> bool {
    if raw.starts_with("  ") || raw.starts_with('\t') {
        return true;
    }
    if trimmed.ends_with(';') {
        return true;
    }
    if trimmed.starts_with("- ") || trimmed.contains(": ") || trimmed.ends_with(':') {
        return true;
    }
    if trimmed.bytes().filter(|&b| b == b',').count() >= 2
        || trimmed.bytes().filter(|&b| b == b'\t').count() >= 2
    {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix('.') {
        if rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return true;
        }
    }
    trimmed.len() >= 32 && !trimmed.chars().any(char::is_whitespace)
}

/// Classifies `unit` (using newline- or delimiter-aligned cyclic rotation so mid-line chunk
/// boundaries never break detection) as a Markdown table (24 KB bar) or unfenced structured
/// data/markup/code (16 KB bar) (#4151 MED2, LOW2).
fn classify_structured_unit(unit: &[char]) -> Option<StructuredUnit> {
    if let Some(nl_pos) = unit.iter().position(|&c| c == '\n') {
        let mut rotated = String::with_capacity(unit.len());
        if let Some(after) = unit.get(nl_pos + 1..) {
            rotated.extend(after);
        }
        if let Some(before) = unit.get(..=nl_pos) {
            rotated.extend(before);
        }
        let raw_lines: Vec<&str> = rotated.lines().filter(|l| !l.trim().is_empty()).collect();
        if raw_lines.is_empty() {
            return None;
        }
        let lines: Vec<&str> = raw_lines.iter().map(|l| l.trim()).collect();
        // 1) Markdown table rows (`| ... |` with at least 2 pipes on every line).
        if lines.iter().all(|l| {
            l.starts_with('|') && l.ends_with('|') && l.chars().filter(|&c| c == '|').count() >= 2
        }) {
            return Some(StructuredUnit::Table);
        }
        // 2) XML / HTML / SVG markup lines (`<...>` on every line).
        if lines.iter().all(|l| l.starts_with('<') && l.ends_with('>')) {
            return Some(StructuredUnit::Data);
        }
        // 3) JSON / JSONL lines or multi-line JSON objects/arrays (#4151 LOW2: lines starting with
        //    `[` count as JSON only when they carry `":` or close with `]`/`],`/`},` or are bare `[`).
        let has_json_delim = rotated.contains('{') || rotated.contains('[');
        if has_json_delim
            && lines.iter().all(|l| {
                l.starts_with('{')
                    || l.starts_with('}')
                    || l.starts_with(']')
                    || (l.starts_with('[')
                        && (*l == "["
                            || l.contains("\":")
                            || l.ends_with(']')
                            || l.ends_with("],")
                            || l.ends_with("},")))
                    || (l.starts_with('"') && l.contains("\":"))
            })
        {
            return Some(StructuredUnit::Data);
        }
        // 4) CSS rule blocks (single-line `sel { prop: val; }` or multi-line blocks).
        let has_braces = rotated.contains('{') && rotated.contains('}');
        if has_braces
            && lines.iter().all(|l| {
                (l.contains('{') && l.ends_with('}'))
                    || l.ends_with('{')
                    || *l == "}"
                    || (l.contains(':') && l.ends_with(';') && !l.contains(". "))
            })
        {
            return Some(StructuredUnit::Data);
        }
        // 5) General non-prose whole-line structured class (#4151 MED2): CSV, SQL, YAML, asm/code,
        //    wrapped base64 — anything made of whole structured lines with no sentence prose.
        if !has_sentence_prose(&lines)
            && raw_lines
                .iter()
                .zip(lines.iter())
                .all(|(&raw, &trimmed)| is_non_prose_structured_line(raw, trimmed))
        {
            return Some(StructuredUnit::Data);
        }
        return None;
    }

    // Single-line (no newline) repeated markup tags (`<path .../>`, `<td>...</td>`) or JSON objects (`{...},`).
    if let Some(lt) = unit.iter().position(|&c| c == '<') {
        let mut rotated = String::with_capacity(unit.len());
        if let Some(after) = unit.get(lt..) {
            rotated.extend(after);
        }
        if let Some(before) = unit.get(..lt) {
            rotated.extend(before);
        }
        let trimmed = rotated.trim();
        let opens = trimmed.chars().filter(|&c| c == '<').count();
        let closes = trimmed.chars().filter(|&c| c == '>').count();
        if trimmed.starts_with('<') && trimmed.ends_with('>') && opens >= 1 && opens == closes {
            return Some(StructuredUnit::Data);
        }
    }
    if let Some(lb) = unit.iter().position(|&c| c == '{') {
        let mut rotated = String::with_capacity(unit.len());
        if let Some(after) = unit.get(lb..) {
            rotated.extend(after);
        }
        if let Some(before) = unit.get(..lb) {
            rotated.extend(before);
        }
        let trimmed = rotated.trim();
        if trimmed.starts_with('{')
            && (trimmed.ends_with('}') || trimmed.ends_with("},"))
            && trimmed.contains("\":")
        {
            return Some(StructuredUnit::Data);
        }
    }
    None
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
    let max_period = (len / config.long_repeats).min(MAX_LONG_PERIOD);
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
    let raises_structured = config.structured_min_total_chars > config.min_total_chars
        || config.table_min_total_chars > config.min_total_chars;
    // Periods that hold across the entire trailing `max_period` slice: any multiple `q <= max_period`
    // of such a period is mathematically guaranteed non-primitive (`is_primitive_period == false`),
    // so skipping `q % fp == 0` is 100% equivalent and avoids O(max_period^2) scans on zero arrays
    // and large structured tables.
    let mut full_periods = [0usize; 4];
    let mut full_period_count = 0usize;
    let record_if_full = |period: usize, fps: &mut [usize; 4], count: &mut usize| {
        if *count >= fps.len() || period >= max_period {
            return;
        }
        let span_start = len - max_period;
        if tail.get(span_start..len - period) == tail.get(span_start + period..len) {
            if let Some(slot) = fps.get_mut(*count) {
                *slot = period;
                *count += 1;
            }
        }
    };
    for period in start_period..=max_period {
        if full_periods
            .get(..full_period_count)
            .is_some_and(|fps| fps.iter().any(|&fp| period.is_multiple_of(fp)))
        {
            continue;
        }
        let min_repeats = if period < config.min_long_period {
            config.short_repeats
        } else {
            config.long_repeats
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
            record_if_full(period, &mut full_periods, &mut full_period_count);
            continue;
        }
        if raises_structured {
            if let Some(kind) = classify_structured_unit(unit) {
                let raised = match kind {
                    StructuredUnit::Table => config.table_min_total_chars,
                    StructuredUnit::Data => config.structured_min_total_chars,
                };
                if raised > base_min_total {
                    repeats = min_repeats.max(raised.div_ceil(period));
                    if len < period.saturating_mul(repeats) {
                        record_if_full(period, &mut full_periods, &mut full_period_count);
                        continue;
                    }
                }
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
        feed_tokens_offset(guard, text).is_some()
    }

    fn feed_tokens_offset(guard: &mut RepetitionGuard, text: &str) -> Option<usize> {
        let chars: Vec<char> = text.chars().collect();
        let mut fed = 0usize;
        for chunk in chars.chunks(4) {
            let s: String = chunk.iter().collect();
            fed += chunk.len();
            if guard.push(&s) {
                return Some(fed);
            }
        }
        None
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
    fn catches_long_paragraph_loops_600_and_1500_chars_4145_4151() {
        let para_600 = "When evaluating the quarterly budget spreadsheet across all three regional offices, we must reconcile every line item against the audited ledger before computing the final variance and rolling forecast. Each department submits its cost center breakdown on the fifth business day, and the finance controller verifies currency conversions, accrual adjustments, and vendor credit memos against the master chart of accounts so that no duplicate invoice or unrecorded rebate distorts the consolidated operating margin reported to leadership at the close of the fiscal period.\n\n";
        assert!(
            para_600.chars().count() >= 550 && para_600.chars().count() <= 700,
            "paragraph length should be ~600 chars, got {}",
            para_600.chars().count()
        );
        // Reasoning still pins REASONING_LONG_REPEATS = 8 (7 copies must NOT trip; 8 copies MUST trip).
        let mut gr7 = RepetitionGuard::for_reasoning(true);
        assert!(
            !feed_tokens(&mut gr7, &para_600.repeat(7)),
            "7 copies of 600-char paragraph must not trip reasoning guard"
        );
        let mut gr8 = RepetitionGuard::for_reasoning(true);
        assert!(
            feed_tokens(&mut gr8, &para_600.repeat(8)),
            "8 copies of 600-char paragraph must trip reasoning guard"
        );
        // Content uses max(4, ceil(4096 / p)): 600-char paragraph trips at 7 copies (~4200 chars), not 6.
        let mut gc6 = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut gc6, &para_600.repeat(6)),
            "6 copies of ~600-char paragraph (< 4096) must not trip content guard"
        );
        let mut gc10 = RepetitionGuard::for_content(true);
        let off_600 = feed_tokens_offset(&mut gc10, &para_600.repeat(10));
        assert!(
            off_600.is_some(),
            "600-char paragraph x10 must trip content guard"
        );

        // 1500-char paragraph: pins CONTENT_LONG_REPEATS = 4 (3 copies = 4500 chars must NOT trip;
        // 5 copies MUST trip at copy 4 ~6000 chars).
        let para_1500 = format!(
            "{} {} {}",
            "In the first section of the quarterly engineering retrospective, the platform team reviewed latency percentiles across regional clusters, cache eviction behavior under burst loads, and cold-start timings observed during scheduled maintenance windows across every node.",
            "In the second section of the quarterly engineering retrospective, the reliability engineers documented incident timelines, failover verification results, queue depth spikes during peak traffic hours, and automated recovery thresholds validated in staging environments.",
            "In the third section of the quarterly engineering retrospective, the storage maintainers summarized compaction throughput, write-amplification ratios, backup verification checksums, disk headroom projections for the next two quarters, and schema migration steps that keep online reads responsive while background indexing completes without stalling interactive requests or triggering alert fatigue across on-call rotations during weekend releases. Furthermore, every service owner audited timeout budgets, retry backoff caps, circuit-breaker recovery intervals, telemetry cardinality limits, structured log retention windows, and dependency version pins across the build graph so reproducible artifacts can be promoted cleanly from staging into production without manual overrides or undocumented configuration drift. Finally, the release coordinator confirmed canary rollback procedures, alert routing tables, and post-deploy verification checklists.\n\n"
        );
        assert!(
            para_1500.chars().count() >= 1400 && para_1500.chars().count() <= 1600,
            "paragraph length should be ~1500 chars, got {}",
            para_1500.chars().count()
        );
        let mut gc1500_3 = RepetitionGuard::for_content(true);
        assert!(
            !feed_tokens(&mut gc1500_3, &para_1500.repeat(3)),
            "3 copies (< CONTENT_LONG_REPEATS=4) of 1500-char paragraph must not trip content guard"
        );
        let mut gc1500_5 = RepetitionGuard::for_content(true);
        let off_1500 = feed_tokens_offset(&mut gc1500_5, &para_1500.repeat(5));
        assert!(
            off_1500.is_some(),
            "1500-char paragraph x5 must trip content guard at copy 4 (~6000 chars)"
        );
        // Trimming collapses both 600-char and 1500-char x5 loops back to 1 copy.
        let trimmed_600 = trim_repeated_tail(&format!("Summary:\n{}", para_600.repeat(10)));
        assert!(trimmed_600.starts_with("Summary:\n"));
        assert!(trimmed_600.chars().count() < para_600.chars().count() + 30);
        let trimmed_1500 = trim_repeated_tail(&format!("Intro:\n{}", para_1500.repeat(5)));
        assert!(trimmed_1500.starts_with("Intro:\n"));
        assert!(trimmed_1500.chars().count() < para_1500.chars().count() + 30);
    }

    #[test]
    fn pins_long_repeats_short_repeats_and_min_unit_alnum_mutants_4145() {
        // 1) Pin REASONING_LONG_REPEATS = 8 with a 200-char unit (7*200=1400 >= 768).
        let unit_200 = format!(
            "Checking intermediate ledger balance across accounts A, B, and C with reconciliation checkpoint {}. ",
            "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefghijklmno"
        );
        assert!(unit_200.chars().count() >= 180 && unit_200.chars().count() <= 220);
        let mut g_long7 = RepetitionGuard::for_reasoning(true);
        assert!(
            !feed_tokens(&mut g_long7, &unit_200.repeat(7)),
            "7 copies (< REASONING_LONG_REPEATS=8) must not trip even when total >= 768"
        );
        let mut g_long8 = RepetitionGuard::for_reasoning(true);
        assert!(
            feed_tokens(&mut g_long8, &unit_200.repeat(8)),
            "8 copies (== REASONING_LONG_REPEATS=8) must trip"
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

    /// #4151: full Opus T2 false-positive corpus + real-loop corpus regression test.
    #[test]
    fn opus_t2_full_legitimate_and_real_loop_corpus_4151() {
        // --- Legitimate cases: ZERO trips ---
        let html_row = format!("<tr>{}</tr>\n", "<td>cell</td>".repeat(8));
        let html_grid = format!("<table>\n{}</table>\n", html_row.repeat(8));

        let json_obj = "  {\"id\": 0, \"status\": \"pending\", \"active\": false},\n";
        let json_40 = format!("[\n{}]\n", json_obj.repeat(40));

        let csv_row = "default,0,pending,false\n";
        let csv_100 = format!("name,count,status,active\n{}", csv_row.repeat(100));

        let na_40 = format!(
            "| A | B | C | D |\n|---|---|---|---|\n{}",
            "| N/A | N/A | N/A | N/A |\n".repeat(40)
        );
        let class_100 = "I will not talk in class.\n".repeat(100);
        let c_array = format!(
            "static const uint8_t buf[256] = {{\n{}}};\n",
            "  0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,\n".repeat(32)
        );

        let table_200_narrow = format!(
            "| Col1 | Col2 |\n|---|---|\n{}",
            "| N/A | -- |\n".repeat(200)
        );
        let table_200_medium = format!(
            "| Col1 | Col2 | Col3 | Col4 |\n|---|---|---|---|\n{}",
            "| N/A | Pending | Unassigned | -- |\n".repeat(200)
        );
        let wide_row = "| N/A      | Pending Review | Unassigned  | Default Value   |\n";
        assert!(wide_row.chars().count() >= 62);
        let table_200_wide = format!(
            "| Col1 | Col2 | Col3 | Col4 |\n|---|---|---|---|\n{}",
            wide_row.repeat(200)
        );

        let json_log_line = "{\"ts\":\"2026-12-16T00:00:00Z\",\"level\":\"info\",\"service\":\"worker\",\"msg\":\"heartbeat\"}\n";
        let json_logs_raw = json_log_line.repeat(60);
        assert!(json_logs_raw.chars().count() > 4500);
        let json_logs_fenced = format!("```jsonl\n{json_logs_raw}```\n");

        let mut base64_body = String::from("-----BEGIN CERTIFICATE-----\n");
        let b64_alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        for row in 0..80usize {
            for col in 0..76usize {
                let idx = (row * 13 + col * 7 + (row ^ col)) % b64_alphabet.len();
                base64_body.push(b64_alphabet.get(idx).copied().unwrap_or(b'A') as char);
            }
            base64_body.push('\n');
        }
        base64_body.push_str("-----END CERTIFICATE-----\n");

        let svg_path = "<path d=\"M0 0 L10 10 L20 0 Z\" fill=\"none\" stroke=\"#333333\" />\n";
        let svg_100_raw = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\">\n{}</svg>\n",
            svg_path.repeat(100)
        );
        assert!(svg_100_raw.chars().count() > 5000);
        let svg_100_fenced = format!("```svg\n{svg_100_raw}```\n");

        let css_rule = ".card {\n  display: flex;\n  padding: 12px;\n  border: 1px solid #cccccc;\n  border-radius: 6px;\n}\n";
        let css_50_raw = css_rule.repeat(50);
        assert!(css_50_raw.chars().count() > 4500);
        let css_50_fenced = format!("```css\n{css_50_raw}```\n");

        let mut numbered_list = String::new();
        for i in 1..=100 {
            numbered_list.push_str(&format!(
                "{i}. Verify checklist entry {i} before release.\n"
            ));
        }
        let poem_chorus = "Carry the lantern over the quiet ridge tonight,\nHold to the harbor lamp until the morning light.\n\n".repeat(6);
        let mut index_tests = String::new();
        for i in 0..40 {
            index_tests.push_str(&format!("assert_eq!(rows[{i}].status, Status::Ready);\n"));
        }
        let cjk_30 = "这是一段用于验证重复检测守卫不会误伤正常中文回复的测试文本。\n".repeat(30);

        let legit_cases: [(&str, String); 19] = [
            ("8x8 HTML grid", html_grid),
            ("40 JSON objects", json_40),
            ("100 CSV rows", csv_100),
            ("40 | N/A | table rows", na_40),
            ("class lines x100", class_100),
            ("C array", c_array),
            ("200-row table narrow", table_200_narrow),
            ("200-row table medium", table_200_medium),
            ("200-row table wide (12.8KB)", table_200_wide),
            ("60 JSON logs raw", json_logs_raw),
            ("60 JSON logs fenced", json_logs_fenced),
            ("base64 certificate", base64_body),
            ("SVG 100 paths raw", svg_100_raw),
            ("SVG 100 paths fenced", svg_100_fenced),
            ("CSS 50 rules raw", css_50_raw),
            ("CSS 50 rules fenced", css_50_fenced),
            ("numbered list 1..100", numbered_list),
            ("poem chorus x6", poem_chorus),
            ("index tests", index_tests),
        ];
        for (name, sample) in legit_cases {
            let mut g = RepetitionGuard::for_content(true);
            let tripped_at = feed_tokens_offset(&mut g, &sample);
            assert!(
                tripped_at.is_none(),
                "legitimate case {name:?} (len={}) must NOT trip, but tripped at {tripped_at:?}",
                sample.chars().count()
            );
        }
        let mut g_cjk = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens_offset(&mut g_cjk, &cjk_30).is_none(),
            "CJK x30 must NOT trip"
        );

        // --- Real loops: MUST trip ---
        // 1) "ok\n" x 2000 (content)
        let mut g_ok = RepetitionGuard::for_content(true);
        let off_ok = feed_tokens_offset(&mut g_ok, &"ok\n".repeat(2000));
        assert!(off_ok.is_some(), "ok\\n x2000 must trip content guard");

        // 2) 600-char x 10 (content)
        let para_600 = "When evaluating the quarterly budget spreadsheet across all three regional offices, we must reconcile every line item against the audited ledger before computing the final variance and rolling forecast. Each department submits its cost center breakdown on the fifth business day, and the finance controller verifies currency conversions, accrual adjustments, and vendor credit memos against the master chart of accounts so that no duplicate invoice or unrecorded rebate distorts the consolidated operating margin reported to leadership at the close of the fiscal period.\n\n";
        let mut g_600 = RepetitionGuard::for_content(true);
        let off_600 = feed_tokens_offset(&mut g_600, &para_600.repeat(10));
        assert!(off_600.is_some(), "600-char x10 must trip content guard");

        // 3) 1500-char x 5 (content)
        let para_1500 = format!(
            "{} {} {}",
            "In the first section of the quarterly engineering retrospective, the platform team reviewed latency percentiles across regional clusters, cache eviction behavior under burst loads, and cold-start timings observed during scheduled maintenance windows across every node.",
            "In the second section of the quarterly engineering retrospective, the reliability engineers documented incident timelines, failover verification results, queue depth spikes during peak traffic hours, and automated recovery thresholds validated in staging environments.",
            "In the third section of the quarterly engineering retrospective, the storage maintainers summarized compaction throughput, write-amplification ratios, backup verification checksums, disk headroom projections for the next two quarters, and schema migration steps that keep online reads responsive while background indexing completes without stalling interactive requests or triggering alert fatigue across on-call rotations during weekend releases. Furthermore, every service owner audited timeout budgets, retry backoff caps, circuit-breaker recovery intervals, telemetry cardinality limits, structured log retention windows, and dependency version pins across the build graph so reproducible artifacts can be promoted cleanly from staging into production without manual overrides or undocumented configuration drift. Finally, the release coordinator confirmed canary rollback procedures, alert routing tables, and post-deploy verification checklists.\n\n"
        );
        let mut g_1500 = RepetitionGuard::for_content(true);
        let off_1500 = feed_tokens_offset(&mut g_1500, &para_1500.repeat(5));
        assert!(off_1500.is_some(), "1500-char x5 must trip content guard");

        // 4) 200-char x 20 (reasoning)
        let thought_200 = format!(
            "Re-checking the intermediate subtotal and currency conversion across all three spreadsheet columns before writing the reply {}. ",
            "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456"
        );
        let mut g_200r = RepetitionGuard::for_reasoning(true);
        let off_200r = feed_tokens_offset(&mut g_200r, &thought_200.repeat(20));
        assert!(off_200r.is_some(), "200-char x20 must trip reasoning guard");

        // 5) alternating x 100 (content)
        let alt_pair = "First let me recheck the first branch carefully.\nSecond let me recheck the second branch carefully.\n";
        let mut g_alt = RepetitionGuard::for_content(true);
        let off_alt = feed_tokens_offset(&mut g_alt, &alt_pair.repeat(100));
        assert!(
            off_alt.is_some(),
            "alternating x100 must trip content guard"
        );
        println!(
            "OFFSETS: ok_2000={:?} para_600x10={:?} para_1500x5={:?} thought_200x20={:?} alt_100={:?}",
            off_ok, off_600, off_1500, off_200r, off_alt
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
        assert!(
            !feed_tokens(&mut gz, &zero_arr),
            "zero-filled 256-entry array must not trip guard"
        );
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
        assert!(
            !feed_tokens(&mut g, &table),
            "256-entry hex LUT must never trip repetition guard"
        );
    }

    /// #4151 MED1/MED2/LOW1/LOW2/LOW5: pins structured (16 KB) & table (24 KB) bars from both
    /// sides, cyclic zero-literal rotations, single-line minified JSON (`},`), 2-pipe tables,
    /// CSS `. ` prose rejection, `[1]`/`[link]` prose rejection, and `CONTENT_LONG_REPEATS == 4`.
    #[test]
    fn pins_structured_table_bars_and_reviewer_mutants_4151() {
        // M1 (16K->8K) & M3 (16K->32K): ~12 KB JSONL/SVG/CSV pass; runaway trips <= 17 KB.
        let jlog = "{\"ts\":\"2026-01-01T00:00:00Z\",\"level\":\"info\",\"service\":\"api\",\"msg\":\"health ok\",\"status\":200}\n";
        let mut g_jl_12k = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens_offset(&mut g_jl_12k, &jlog.repeat(130)).is_none(),
            "~12 KB JSONL must pass under 16 KB structured bar"
        );
        let mut g_jl_loop = RepetitionGuard::for_content(true);
        let jl_off = feed_tokens_offset(&mut g_jl_loop, &jlog.repeat(300));
        assert!(
            jl_off.is_some_and(|v| v <= 17_000),
            "JSONL loop must trip <= 17 KB, got {jl_off:?}"
        );

        let csv_row = "2026-01-01,widget,0,0.00,pending,warehouse-a\n";
        let mut g_csv_12k = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens_offset(&mut g_csv_12k, &csv_row.repeat(280)).is_none(),
            "~12.6 KB raw CSV must pass under 16 KB structured bar"
        );
        let mut g_csv_loop = RepetitionGuard::for_content(true);
        let csv_off = feed_tokens_offset(&mut g_csv_loop, &csv_row.repeat(500));
        assert!(
            csv_off.is_some_and(|v| v <= 17_000),
            "CSV loop must trip <= 17 KB, got {csv_off:?}"
        );

        let svg_line = "  <path d=\"M10 10 L20 20 L30 10 Z\" stroke=\"#000\" fill=\"none\"/>\n";
        let mut g_svg_12k = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens_offset(&mut g_svg_12k, &svg_line.repeat(185)).is_none(),
            "~12 KB raw SVG must pass under 16 KB structured bar"
        );

        // M2 (24K->16K), M4 (2-pipe table), & M8 (Table->Data): ~20 KB 2-pipe table passes; runaway trips <= 25 KB.
        let one_col_row = "| Placeholder cell value |\n"; // 26 chars, exactly 2 pipes
        let mut g_tbl_20k = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens_offset(&mut g_tbl_20k, &one_col_row.repeat(780)).is_none(),
            "~20.3 KB 2-pipe Markdown table must pass under 24 KB table bar"
        );
        let mut g_tbl_loop = RepetitionGuard::for_content(true);
        let tbl_off = feed_tokens_offset(&mut g_tbl_loop, &one_col_row.repeat(1200));
        assert!(
            tbl_off.is_some_and(|v| v <= 25_000),
            "table loop must trip <= 25 KB, got {tbl_off:?}"
        );

        // M6 (single-line minified JSON `},`): ~12 KB single-line JSON passes; runaway trips <= 17 KB.
        let min_obj = "{\"id\":0,\"name\":\"\",\"tags\":[],\"active\":false},";
        let min_12k = format!(
            "[{}{}]",
            min_obj.repeat(270),
            "{\"id\":0,\"name\":\"\",\"tags\":[],\"active\":false}"
        );
        let mut g_min = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens_offset(&mut g_min, &min_12k).is_none(),
            "~12 KB single-line minified JSON must pass under 16 KB structured bar"
        );
        let mut g_min_loop = RepetitionGuard::for_content(true);
        let min_off = feed_tokens_offset(&mut g_min_loop, &format!("[{}", min_obj.repeat(500)));
        assert!(
            min_off.is_some_and(|v| v <= 17_000),
            "minified JSON loop must trip <= 17 KB, got {min_off:?}"
        );

        // M7 (CSS drop `. ` check): prose with `{`, `}`, `:`, `. `, `;` must stay at 4 KB prose bar.
        let css_like_prose = "{\n  Note: check this value. Verify the result again;\n}\n";
        let mut g_css_prose = RepetitionGuard::for_content(true);
        let css_p_off = feed_tokens_offset(&mut g_css_prose, &css_like_prose.repeat(150));
        assert!(
            css_p_off.is_some_and(|v| v <= 5_000),
            "prose inside braces with `. ` must trip at 4 KB bar, got {css_p_off:?}"
        );

        // LOW1: cyclic zero-literal rotation across 4096 entries with unaligned chunking.
        let zero_4096 = format!(
            "static const uint8_t buf[4096] = {{\n{}}};\n",
            "0x00, ".repeat(4096)
        );
        let mut g_z = RepetitionGuard::for_content(true);
        assert!(
            feed_tokens_offset(&mut g_z, &zero_4096).is_none(),
            "4096-entry zero array must pass on any chunk alignment"
        );

        // LOW2: `[1] ...` citations and `[text](url)` markdown links trip at 4 KB prose bar.
        let cite =
            "[1] See the official documentation at https://example.com/docs for more details.\n";
        let mut g_cite = RepetitionGuard::for_content(true);
        let cite_off = feed_tokens_offset(&mut g_cite, &cite.repeat(100));
        assert!(
            cite_off.is_some_and(|v| v <= 5_000),
            "citation loop must trip at 4 KB bar, got {cite_off:?}"
        );

        let md_link = "[Read the full guide here](https://example.com/guide)\n";
        let mut g_link = RepetitionGuard::for_content(true);
        let link_off = feed_tokens_offset(&mut g_link, &md_link.repeat(150));
        assert!(
            link_off.is_some_and(|v| v <= 5_000),
            "markdown link loop must trip at 4 KB bar, got {link_off:?}"
        );

        // LOW5 / M10 (CONTENT_LONG_REPEATS 4->5): 1500-char x5 MUST trip at copy 4 (<= 6020).
        let words = [
            "the",
            "model",
            "reviews",
            "quarterly",
            "figures",
            "carefully",
            "before",
            "drafting",
            "a",
            "summary",
            "for",
            "stakeholders",
            "who",
            "expect",
            "clear",
            "numbers",
            "and",
            "honest",
            "caveats",
            "about",
            "risk",
            "timing",
            "budget",
            "scope",
        ];
        let mut p1500 = String::from("Q");
        let mut k = 7usize;
        while p1500.chars().count() < 1500 {
            k = (k * 31 + 17) % 9973;
            p1500.push(' ');
            p1500.push_str(words.get(k % words.len()).copied().unwrap_or("the"));
            if k.is_multiple_of(11) {
                p1500.push('.');
            }
        }
        let p1500: String = p1500.chars().take(1499).collect::<String>() + "\n";
        assert_eq!(p1500.chars().count(), 1500);
        let mut g_1500 = RepetitionGuard::for_content(true);
        let off_1500 = feed_tokens_offset(&mut g_1500, &p1500.repeat(5));
        assert!(
            off_1500.is_some_and(|v| v <= 6020),
            "1500-char x5 must trip at copy 4 (<= 6020 chars, pinning CONTENT_LONG_REPEATS=4), got {off_1500:?}"
        );
    }

    #[test]
    fn trim_repeated_content_tail_preserves_300_row_csv_and_trims_compound_1200_char_loop_4160() {
        // (a) 300-row CSV (~13.2 KB < 16 KB structured bar) must remain completely intact.
        let header = "date,item,qty,price,status,warehouse\n";
        let row = "2026-01-01,widget,0,0.00,pending,warehouse-a\n";
        let csv = format!("{header}{}", row.repeat(300));
        let kept_csv = trim_repeated_content_tail(&csv);
        assert_eq!(kept_csv.matches(row).count(), 300);

        // Fenced code block under 16 KB must also remain intact.
        let code_line = "const value = compute(item);\n";
        let fenced = format!("```js\n{}", code_line.repeat(80));
        let kept_fenced = trim_repeated_content_tail(&fenced);
        assert_eq!(kept_fenced.matches(code_line).count(), 80);

        // (b) Compound loop: a 1,200-char unit whose tail has 20x a 40-char line (800 chars,
        // which would trip GuardConfig::REASONING at 768 chars and under-trim), repeated 4 times.
        let short_line = "Status check ok for sector alpha-0001.\n"; // 39 chars
        assert!(short_line.len() >= 38 && short_line.len() <= 42);
        let head = format!(
            "Section report: {} ",
            "detailed narrative sentence describing the full harbour dispatch summary. ".repeat(5)
        );
        let long_unit = format!("{head}\n{}", short_line.repeat(20));
        assert!(
            long_unit.len() >= 1150 && long_unit.len() <= 1300,
            "long_unit len={}",
            long_unit.len()
        );
        let looped = format!("Intro:\n{}", long_unit.repeat(4));
        let trimmed = trim_repeated_content_tail(&looped);
        assert!(trimmed.starts_with("Intro:\n"));
        let long_copies = trimmed.matches(head.as_str()).count();
        assert!(
            (1..=2).contains(&long_copies),
            "compound loop must trim to 1..=2 copies of the 1,200-char unit, got {long_copies} (len={})",
            trimmed.len()
        );
    }
}
