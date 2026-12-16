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
/// 12 placeholder cells, "repeat X 20 times") never false-positives.
const MIN_TOTAL_CHARS: usize = 768;
/// Longer block period bounds (`>= LONG_REPEATS` consecutive copies, and `>= MIN_TOTAL_CHARS`).
const MIN_LONG_PERIOD: usize = 32;
const MAX_LONG_PERIOD: usize = 512;
const LONG_REPEATS: usize = 8;
/// Shorter phrase period bounds (`>= SHORT_REPEATS` consecutive copies, and `>= MIN_TOTAL_CHARS`).
const MIN_SHORT_PERIOD: usize = 6;
const SHORT_REPEATS: usize = 30;
/// Minimum alphanumeric characters inside the repeated unit so horizontal rules, table borders,
/// blank lines, and indentation never false-positive.
const MIN_UNIT_ALNUM: usize = 3;
/// Minimum distinct alphanumeric characters so single-character filler/banners never false-positive.
const MIN_UNIT_DISTINCT_ALNUM: usize = 2;
/// Minimum streamed SSE delta frames before the guard can trip (real token streams emit one SSE
/// frame per token, so a >= 768-char loop spans dozens/hundreds of frames; a single pre-assembled
/// synthetic fixture frame stays untouched).
const MIN_FRAMES: usize = 4;

#[derive(Debug, Default, Clone)]
pub struct RepetitionGuard {
    tail: Vec<char>,
    frames: usize,
    tripped: bool,
}

impl RepetitionGuard {
    pub fn new() -> Self {
        Self::default()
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
        if self.tripped || text.is_empty() {
            return self.tripped;
        }
        self.frames = self.frames.saturating_add(1);
        self.tail.extend(text.chars());
        if self.tail.len() > WINDOW_CHARS {
            let excess = self.tail.len() - WINDOW_CHARS;
            self.tail.drain(..excess);
        }
        if self.frames >= MIN_FRAMES && detect_tail_loop(&self.tail) {
            self.tripped = true;
        }
        self.tripped
    }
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

fn detect_tail_loop(tail: &[char]) -> bool {
    let len = tail.len();
    if len < MIN_TOTAL_CHARS {
        return false;
    }
    let Some(&last_char) = tail.last() else {
        return false;
    };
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
        // Fast reject: the last character of the previous period must match.
        if tail.get(len - 1 - period) != Some(&last_char) {
            continue;
        }
        let Some(unit) = tail.get(len - period..len) else {
            continue;
        };
        let mut alnum = 0usize;
        let mut first_alnum: Option<char> = None;
        let mut has_second_alnum = false;
        for &c in unit {
            if c.is_alphanumeric() {
                alnum += 1;
                match first_alnum {
                    None => first_alnum = Some(c),
                    Some(first) if first != c => has_second_alnum = true,
                    _ => {}
                }
            }
        }
        if alnum < MIN_UNIT_ALNUM || (MIN_UNIT_DISTINCT_ALNUM >= 2 && !has_second_alnum) {
            continue;
        }
        let mut all_match = true;
        for k in 1..repeats {
            let end = len - k * period;
            let start = end - period;
            if tail.get(start..end) != Some(unit) {
                all_match = false;
                break;
            }
        }
        if all_match && is_primitive_period(unit) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `text` in realistic token-sized SSE frames (4 chars each) so every test exercises
    /// `frames >> MIN_FRAMES` and can never pass vacuously.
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

    // --- Real runaway loops (MUST trip) ---

    #[test]
    fn catches_runaway_csv_block_loop() {
        let mut g = RepetitionGuard::new();
        let row_block = "Alice,12,north\nBob,18,south\nCarol,25,east\n"; // 42 chars -> needs 19 copies (798 chars)
        let mut sample = String::from("Summary:\n");
        for _ in 0..25 {
            sample.push_str(row_block);
        }
        assert!(feed_tokens(&mut g, &sample));
    }

    #[test]
    fn catches_runaway_short_phrase_loop() {
        let mut g = RepetitionGuard::new();
        let phrase = "and then we check "; // 18 chars -> needs max(30, ceil(768/18)=43) = 43 copies (774 chars)
        let sample = phrase.repeat(50);
        assert!(feed_tokens(&mut g, &sample));
    }

    #[test]
    fn catches_runaway_long_reasoning_loop() {
        let mut g = RepetitionGuard::new();
        let sentence = "Let me double-check the exact total across all three rows in the CSV file again before answering.\n"; // 98 chars -> needs 8 copies (784 chars)
        let sample = sentence.repeat(10);
        assert!(feed_tokens(&mut g, &sample));
    }

    // --- False-positive suite (MUST NOT trip; each in its own guard with token-sized chunks) ---

    #[test]
    fn allows_four_identical_code_css_or_test_lines() {
        let cases = [
            "assert_eq!(result.status(), StatusCode::OK);\n".repeat(4),
            "  border-bottom: 1px solid var(--border);\n".repeat(4),
            "    <TableCell className=\"text-right\">0.00</TableCell>\n".repeat(4),
        ];
        for case in cases {
            let mut g = RepetitionGuard::new();
            assert!(
                !feed_tokens(&mut g, &case),
                "must not trip on 4 code/CSS/test lines: {case:?}"
            );
        }
    }

    #[test]
    fn allows_four_chorus_lines() {
        let mut g = RepetitionGuard::new();
        let chorus = "We are standing on the edge of the morning light tonight,\n".repeat(4);
        assert!(!feed_tokens(&mut g, &chorus));
    }

    #[test]
    fn allows_four_identical_bullets_and_placeholder_table_rows() {
        let mut g1 = RepetitionGuard::new();
        let bullets = "- Pending owner review and sign-off before deployment.\n".repeat(4);
        assert!(!feed_tokens(&mut g1, &bullets));

        let mut g2 = RepetitionGuard::new();
        let rows = "| TBD | Pending verification | Not yet assigned |\n".repeat(4);
        assert!(!feed_tokens(&mut g2, &rows));
    }

    #[test]
    fn allows_twelve_none_cells_without_period_aliasing() {
        let mut g = RepetitionGuard::new();
        let cells = "| None ".repeat(12);
        assert!(!feed_tokens(&mut g, &cells));
    }

    #[test]
    fn allows_twelve_null_array_elements_without_period_aliasing() {
        let mut g = RepetitionGuard::new();
        let json = format!("[{}]", "null, ".repeat(12));
        assert!(!feed_tokens(&mut g, &json));
    }

    #[test]
    fn allows_repeat_x_twenty_times() {
        for phrase in [
            "Hello world!\n",
            "Row placeholder item\n",
            "The quick brown fox jumps over it.\n",
        ] {
            let mut g = RepetitionGuard::new();
            let repeated = phrase.repeat(20);
            assert!(
                !feed_tokens(&mut g, &repeated),
                "must not trip on 20× {phrase:?}"
            );
        }
    }

    #[test]
    fn allows_markdown_rules_table_borders_indentation_and_single_char_banners() {
        let cases = [
            "----------------------------------------\n".repeat(30),
            "| --- | --- | --- |\n".repeat(60),
            "    \n".repeat(250),
            "a".repeat(2000),
            "=".repeat(2000),
        ];
        for case in cases {
            let mut g = RepetitionGuard::new();
            assert!(!feed_tokens(&mut g, &case));
        }
    }
}
