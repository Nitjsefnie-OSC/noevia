//! Streaming repetition-loop guard (#4031).
//!
//! Local models without a repetition penalty can get stuck repeating a phrase, line, or multi-line
//! block indefinitely (in reasoning or answer text). This guard keeps a bounded rolling character
//! tail and trips when a non-trivial period repeats consecutively enough times at the tail.

/// Maximum characters retained in the rolling tail window.
const WINDOW_CHARS: usize = 3072;
/// Longer block period bounds (`>= LONG_REPEATS` consecutive copies).
const MIN_LONG_PERIOD: usize = 24;
const MAX_LONG_PERIOD: usize = 512;
const LONG_REPEATS: usize = 4;
/// Shorter phrase period bounds (`>= SHORT_REPEATS` consecutive copies).
const MIN_SHORT_PERIOD: usize = 6;
const SHORT_REPEATS: usize = 12;
/// Minimum alphanumeric characters inside the repeated unit so horizontal rules, table borders,
/// blank lines, and indentation never false-positive.
const MIN_UNIT_ALNUM: usize = 3;
/// Minimum distinct alphanumeric characters so single-character filler/banners never false-positive.
const MIN_UNIT_DISTINCT_ALNUM: usize = 2;
/// Minimum streamed chunks before the guard can trip (real token streams emit one token per chunk,
/// so genuine loops span dozens of chunks rather than a single pre-assembled block).
const MIN_CHUNKS: usize = 4;
#[derive(Debug, Default, Clone)]
pub struct RepetitionGuard {
    tail: Vec<char>,
    chunks: usize,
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
        self.chunks = 0;
        self.tripped = false;
    }

    /// Feeds streamed text into the rolling window and returns `true` once a loop is detected.
    pub fn push(&mut self, text: &str) -> bool {
        if self.tripped || text.is_empty() {
            return self.tripped;
        }
        self.chunks = self.chunks.saturating_add(1);
        self.tail.extend(text.chars());
        if self.tail.len() > WINDOW_CHARS {
            let excess = self.tail.len() - WINDOW_CHARS;
            self.tail.drain(..excess);
        }
        if self.chunks >= MIN_CHUNKS && detect_tail_loop(&self.tail) {
            self.tripped = true;
        }
        self.tripped
    }
}

fn detect_tail_loop(tail: &[char]) -> bool {
    let len = tail.len();
    if len < MIN_SHORT_PERIOD * SHORT_REPEATS {
        return false;
    }
    let Some(&last_char) = tail.last() else {
        return false;
    };
    let max_long = (len / LONG_REPEATS).min(MAX_LONG_PERIOD);
    if has_periodic_tail(tail, last_char, MIN_LONG_PERIOD, max_long, LONG_REPEATS) {
        return true;
    }
    let max_short = (len / SHORT_REPEATS).min(MIN_LONG_PERIOD.saturating_sub(1));
    has_periodic_tail(tail, last_char, MIN_SHORT_PERIOD, max_short, SHORT_REPEATS)
}

fn has_periodic_tail(
    tail: &[char],
    last_char: char,
    min_period: usize,
    max_period: usize,
    repeats: usize,
) -> bool {
    let len = tail.len();
    if max_period < min_period {
        return false;
    }
    for period in min_period..=max_period {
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
        if all_match {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_repeated_csv_block_loop() {
        let mut g = RepetitionGuard::new();
        let row_block = "Alice,12,north\nBob,18,south\nCarol,25,east\n";
        assert!(!g.push("Summary:\n"));
        assert!(!g.push(row_block));
        assert!(!g.push(row_block));
        assert!(!g.push(row_block));
        assert!(g.push(row_block));
        assert!(g.tripped());
    }

    #[test]
    fn catches_short_phrase_loop() {
        // 7-char phrase: 11 repeats (77 chars) stays below both 4x>=24 and 12x7; 12th repeat trips.
        let mut g = RepetitionGuard::new();
        for i in 0..11 {
            assert!(!g.push("ok now "), "should not trip at repeat {i}");
        }
        assert!(g.push("ok now "));
        assert!(g.tripped());

        // 13-char phrase: 7 repeats (91 chars) stays below 4x26 (104 chars); 8th repeat trips.
        let mut g2 = RepetitionGuard::new();
        for i in 0..7 {
            assert!(!g2.push("let me check "), "should not trip at repeat {i}");
        }
        assert!(g2.push("let me check "));
        assert!(g2.tripped());
    }

    #[test]
    fn ignores_markdown_rules_tables_and_normal_code() {
        let mut g = RepetitionGuard::new();
        assert!(!g.push(&"-".repeat(400)));
        assert!(!g.push(&"\n| --- | --- | --- | --- |\n".repeat(20)));
        assert!(!g.push(&"    \n".repeat(100)));
        assert!(!g.push(
            "def parse_semver(s):\n    parts = s.split('.')\n    if len(parts) != 3:\n        raise ValueError('bad')\n    return tuple(int(p) for p in parts)\n"
        ));
        assert!(!g.tripped());
    }

    #[test]
    fn reset_clears_tripped_state() {
        let mut g = RepetitionGuard::new();
        let block = "Wait, let me reconsider the CSV rows again.\n";
        for _ in 0..4 {
            g.push(block);
        }
        assert!(g.tripped());
        g.reset();
        assert!(!g.tripped());
        assert!(!g.push("Final clean answer."));
    }

    #[test]
    fn near_miss_three_repeats_and_structured_tables_do_not_trip() {
        let mut g = RepetitionGuard::new();
        let block = "Alice,12,north\nBob,18,south\nCarol,25,east\n";
        assert!(!g.push(block));
        assert!(!g.push(block));
        assert!(!g.push(block));
        assert!(!g.tripped());

        let mut table = RepetitionGuard::new();
        assert!(!table.push(
            "| Col A | Col B | Col C |\n| ----- | ----- | ----- |\n| 1     | alpha | true  |\n| 2     | beta  | false |\n| 3     | gamma | true  |\n| 4     | delta | false |\n"
        ));
        assert!(!table.tripped());

        let mut py = RepetitionGuard::new();
        assert!(!py.push(
            "def parse_semver(s):\n    if not s:\n        raise ValueError('empty')\n    parts = s.split('.')\n    if len(parts) != 3:\n        raise ValueError('parts')\n    return tuple(int(x) for x in parts)\n"
        ));
        assert!(!py.tripped());
    }
}
