//! Read-only diagnostic hints for `project_replace_text` misses (`found == 0`).
//!
//! Strictly read-only and strictly opt-in behind `NOEVIA_EDIT_MISS_HINTS=1` (exact `"1"`).
//! Never alters matching or write semantics, and never echoes raw file contents or text snippets
//! into error messages — only structural diagnostics (line-ending style or 1-based line numbers).

use std::borrow::Cow;
use std::collections::HashMap;

/// Environment switch enabling read-only miss hints. Strictly `"1"` enables; all other values
/// (unset, `""`, `"0"`, `"false"`, `"true"`, etc.) keep legacy byte-for-byte refusal messages.
pub const ENV_SWITCH: &str = "NOEVIA_EDIT_MISS_HINTS";

/// Maximum byte length of `current` or `find` scanned for diagnostics (512 KiB).
pub const MAX_DIAG_BYTES: usize = 512 * 1024;

/// Maximum line count of `current` or `find` scanned for diagnostics.
pub const MAX_DIAG_LINES: usize = 10_000;

/// Minimum number of non-whitespace characters required for a unique Patience-anchor line so
/// common short boilerplate (`}`, `return;`, `else {`) never produces misleading anchors.
pub const MIN_ANCHOR_NON_WS_CHARS: usize = 8;

/// Safe structural diagnostic explaining why an exact-match `project_replace_text` missed.
///
/// Contains zero file text or snippets — only line-ending style or a 1-based line number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissHint {
    /// Normalized `\r\n` -> `\n` matches `expected` times and the target uses CRLF (`\r\n`).
    CrlfMismatch,
    /// Normalized `\r\n` -> `\n` matches `expected` times and the target uses LF (`\n`).
    LfMismatch,
    /// Trimming leading/trailing horizontal whitespace (`' '`, `'\t'`) produces a unique match
    /// starting at 1-based line `L`.
    WhitespaceNearLine(usize),
    /// The longest trimmed line in `find` with at least [`MIN_ANCHOR_NON_WS_CHARS`] non-whitespace
    /// characters that occurs exactly once in `current` is at 1-based line `L`.
    PatienceAnchorAtLine(usize),
}

impl MissHint {
    /// Safe structural suffix appended to the base refusal message.
    ///
    /// Never includes file contents, text snippets, or secrets.
    pub fn suffix(self) -> String {
        match self {
            Self::CrlfMismatch => " (matches if line endings use CRLF '\\r\\n')".to_owned(),
            Self::LfMismatch => " (matches if line endings use LF '\\n')".to_owned(),
            Self::WhitespaceNearLine(line) => {
                format!(" (differs only in indentation/whitespace near line {line})")
            }
            Self::PatienceAnchorAtLine(line) => {
                format!(" (closest anchor found at line {line})")
            }
        }
    }
}

/// Pure flag parser: strictly `Some("1")` enables hints; everything else is off.
pub fn parse_env_flag(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Reads [`ENV_SWITCH`] from the process environment (strictly `"1"`).
pub fn env_enabled() -> bool {
    parse_env_flag(std::env::var(ENV_SWITCH).ok().as_deref())
}

/// Formats the `found == 0` refusal message for `project_replace_text`.
///
/// When `hints_enabled` is `false`, returns the exact verbatim legacy message with zero extra work.
pub fn format_not_found(
    fname: &str,
    current: &str,
    find: &str,
    expected: usize,
    hints_enabled: bool,
) -> String {
    let base = format!("that exact text is not in \"{fname}\", so nothing was changed");
    if !hints_enabled {
        return base;
    }
    match diagnose_miss(current, find, expected) {
        Some(hint) => format!("{base}{}", hint.suffix()),
        None => base,
    }
}

/// Runs bounded, read-only miss diagnostics over `current` and `find`.
///
/// Returns `None` if inputs exceed [`MAX_DIAG_BYTES`] or [`MAX_DIAG_LINES`], if `find` or
/// `current` is empty, if `expected == 0`, or if no unambiguous structural cause is found.
pub fn diagnose_miss(current: &str, find: &str, expected: usize) -> Option<MissHint> {
    if find.is_empty()
        || current.is_empty()
        || expected == 0
        || current.len() > MAX_DIAG_BYTES
        || find.len() > MAX_DIAG_BYTES
    {
        return None;
    }

    let norm_current = normalize_crlf(current);
    let norm_find = normalize_crlf(find);
    if norm_find.is_empty() {
        return None;
    }

    // Enforce line cap before any further scanning so pathological single-char lines stay bounded.
    if norm_current.lines().nth(MAX_DIAG_LINES).is_some()
        || norm_find.lines().nth(MAX_DIAG_LINES).is_some()
    {
        return None;
    }

    // 1. Line-ending mismatch (CRLF vs LF).
    if let Some(hint) =
        check_line_ending_mismatch(current, find, &norm_current, &norm_find, expected)
    {
        return Some(hint);
    }

    let current_lines: Vec<(usize, &str)> = norm_current
        .lines()
        .enumerate()
        .map(|(i, line)| (i + 1, trim_horizontal(line)))
        .collect();
    let find_lines: Vec<&str> = norm_find.lines().map(trim_horizontal).collect();

    // 2. Line-trimmed horizontal whitespace mismatch.
    if let Some(line) = check_whitespace_mismatch(&current_lines, &find_lines) {
        return Some(MissHint::WhitespaceNearLine(line));
    }

    // 3. Unique Patience-anchor line.
    if let Some(line) = check_patience_anchor(&current_lines, &find_lines) {
        return Some(MissHint::PatienceAnchorAtLine(line));
    }

    None
}

fn normalize_crlf(s: &str) -> Cow<'_, str> {
    if s.contains("\r\n") {
        Cow::Owned(s.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(s)
    }
}

fn trim_horizontal(line: &str) -> &str {
    line.trim_matches(|c| c == ' ' || c == '\t')
}

fn check_line_ending_mismatch(
    current: &str,
    find: &str,
    norm_current: &str,
    norm_find: &str,
    expected: usize,
) -> Option<MissHint> {
    if !norm_find.contains('\n') {
        return None;
    }
    if norm_current.matches(norm_find).count() != expected {
        return None;
    }
    // Check whether converting `find` to pure CRLF or pure LF yields the exact expected count in
    // `current` (handles both uniform and mixed-line-ending files accurately).
    let find_crlf = norm_find.replace('\n', "\r\n");
    if find != find_crlf && current.matches(&find_crlf).count() == expected {
        return Some(MissHint::CrlfMismatch);
    }
    if find != norm_find && current.matches(norm_find).count() == expected {
        return Some(MissHint::LfMismatch);
    }
    // Fallback when the matched span inside `current` itself mixes CRLF and LF.
    let current_has_crlf = current.contains("\r\n");
    let find_has_crlf = find.contains("\r\n");
    if current_has_crlf && !find_has_crlf {
        return Some(MissHint::CrlfMismatch);
    }
    if !current_has_crlf && find_has_crlf {
        return Some(MissHint::LfMismatch);
    }
    None
}

/// Linear-time (KMP) search for the exact sequence of trimmed non-empty lines of `find` inside the
/// trimmed non-empty lines of `current`. Returns `Some(1-based line)` only when there is a single
/// unique match (rejects ambiguous or overlapping multiple matches).
fn check_whitespace_mismatch(
    current_lines: &[(usize, &str)],
    find_lines: &[&str],
) -> Option<usize> {
    let needle: Vec<&str> = find_lines
        .iter()
        .copied()
        .filter(|l| !l.is_empty())
        .collect();
    if needle.is_empty() {
        return None;
    }
    let haystack: Vec<(usize, &str)> = current_lines
        .iter()
        .copied()
        .filter(|(_, l)| !l.is_empty())
        .collect();
    if haystack.len() < needle.len() {
        return None;
    }

    // Build KMP failure table over `needle`.
    let mut fail = vec![0usize; needle.len()];
    let mut k = 0usize;
    for q in 1..needle.len() {
        while k > 0 && needle.get(q) != needle.get(k) {
            k = fail.get(k - 1).copied().unwrap_or(0);
        }
        if needle.get(q) == needle.get(k) {
            k += 1;
        }
        if let Some(slot) = fail.get_mut(q) {
            *slot = k;
        }
    }

    let mut matched = 0usize;
    let mut unique_start_line: Option<usize> = None;
    for (idx, &(_, line)) in haystack.iter().enumerate() {
        while matched > 0 && needle.get(matched) != Some(&line) {
            matched = fail.get(matched - 1).copied().unwrap_or(0);
        }
        if needle.get(matched) == Some(&line) {
            matched += 1;
        }
        if matched == needle.len() {
            let start_idx = idx + 1 - needle.len();
            let start_line = haystack.get(start_idx).map(|(ln, _)| *ln)?;
            if unique_start_line.is_some() {
                // Ambiguous: more than one match.
                return None;
            }
            unique_start_line = Some(start_line);
            // Allow overlapping match detection so ambiguous repeated lines return `None`.
            matched = fail.get(matched - 1).copied().unwrap_or(0);
        }
    }

    unique_start_line
}

#[derive(Clone, Copy)]
enum LineOccurrence {
    Once(usize),
    Multiple,
}

/// Bram Cohen's Patience anchor rule: find the longest trimmed line in `find` (with at least
/// [`MIN_ANCHOR_NON_WS_CHARS`] non-whitespace characters) that occurs exactly once in `current`.
fn check_patience_anchor(current_lines: &[(usize, &str)], find_lines: &[&str]) -> Option<usize> {
    let mut counts: HashMap<&str, LineOccurrence> = HashMap::with_capacity(current_lines.len());
    for &(line_no, trimmed) in current_lines {
        if trimmed.is_empty() {
            continue;
        }
        counts
            .entry(trimmed)
            .and_modify(|occ| *occ = LineOccurrence::Multiple)
            .or_insert(LineOccurrence::Once(line_no));
    }

    let mut best: Option<(usize, usize)> = None; // (char_len, 1-based line_no)
    for &trimmed in find_lines {
        let non_ws = trimmed.chars().filter(|c| !c.is_whitespace()).count();
        if non_ws < MIN_ANCHOR_NON_WS_CHARS {
            continue;
        }
        if let Some(LineOccurrence::Once(line_no)) = counts.get(trimmed).copied() {
            let char_len = trimmed.chars().count();
            let is_better = match best {
                None => true,
                Some((best_len, _)) => char_len > best_len,
            };
            if is_better {
                best = Some((char_len, line_no));
            }
        }
    }

    best.map(|(_, line_no)| line_no)
}
