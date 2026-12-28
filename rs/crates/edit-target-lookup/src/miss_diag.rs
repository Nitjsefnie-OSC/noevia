//! Read-only diagnostic hints for `project_replace_text` misses (`found == 0`).
//!
//! Strictly read-only and strictly opt-in behind `NOEVIA_EDIT_MISS_HINTS=1` (exact `"1"`).
//! Never alters matching or write semantics, and never echoes raw file contents or text snippets
//! into error messages — only structural diagnostics (line-ending style or 1-based line numbers).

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

/// Maximum UTF-16 code units preserved by `inapp::error_result`. Hints that would exceed this cap
/// are omitted so error messages are never clipped mid-sentence.
pub const MAX_ERROR_UTF16_UNITS: usize = 300;

/// Safe structural diagnostic explaining why an exact-match `project_replace_text` missed.
///
/// Contains zero file text or snippets — only line-ending style or a 1-based line number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissHint {
    /// Converting bare `\n` in `find` to `\r\n` matches `current` `expected` times.
    CrlfMismatch,
    /// Converting `\r\n` in `find` to `\n` matches `current` `expected` times.
    LfMismatch,
    /// Trimming leading/trailing horizontal whitespace (`' '`, `'\t'`) on every line (preserving
    /// blank lines) produces a unique match starting at 1-based line `L` with a real horizontal
    /// whitespace difference (`expected == 1`).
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
/// When `hints_enabled` is `true`, appends a hint suffix only if it fits within
/// [`MAX_ERROR_UTF16_UNITS`] so `inapp::error_result` never clips a hint mid-sentence.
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
        Some(hint) => {
            let suffix = hint.suffix();
            if base.encode_utf16().count() + suffix.encode_utf16().count() <= MAX_ERROR_UTF16_UNITS
            {
                format!("{base}{suffix}")
            } else {
                base
            }
        }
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

    // Enforce line cap before any further scanning so pathological single-char lines stay bounded.
    if split_lines(current).nth(MAX_DIAG_LINES).is_some()
        || split_lines(find).nth(MAX_DIAG_LINES).is_some()
    {
        return None;
    }

    // 1. Exact line-ending mismatch (CRLF vs LF).
    if let Some(hint) = check_line_ending_mismatch(current, find, expected) {
        return Some(hint);
    }

    let current_lines: Vec<(usize, &str, &str)> = split_lines(current)
        .enumerate()
        .map(|(i, raw)| (i + 1, raw, trim_horizontal(raw)))
        .collect();
    let find_lines: Vec<(&str, &str)> = split_lines(find)
        .map(|raw| (raw, trim_horizontal(raw)))
        .collect();

    // 2. Line-trimmed horizontal whitespace mismatch (preserving blank lines, `expected == 1`
    //    only, and verifying a genuine horizontal whitespace difference on the matched lines).
    if let Some(line) = check_whitespace_mismatch(&current_lines, &find_lines, expected) {
        return Some(MissHint::WhitespaceNearLine(line));
    }

    // 3. Unique Patience-anchor line.
    if let Some(line) = check_patience_anchor(&current_lines, &find_lines) {
        return Some(MissHint::PatienceAnchorAtLine(line));
    }

    None
}

/// Splits `s` on `'\n'`, stripping at most one trailing `'\r'` from segments that ended with
/// `'\n'`. Unlike `s.replace("\r\n", "\n").lines()`, this preserves an extra `'\r'` in `"\r\r\n"`
/// (`"foo\r\r\n"` -> `"foo\r"`) and ignores a final trailing newline while keeping extra blank
/// lines (`"a\nb\n"` -> `["a", "b"]`, `"a\nb\n\n"` -> `["a", "b", ""]`).
fn split_lines(s: &str) -> impl Iterator<Item = &str> {
    s.split_inclusive('\n')
        .map(|seg| match seg.strip_suffix('\n') {
            Some(without_lf) => without_lf.strip_suffix('\r').unwrap_or(without_lf),
            None => seg,
        })
}

fn trim_horizontal(line: &str) -> &str {
    line.trim_matches(|c| c == ' ' || c == '\t')
}

fn bare_lf_to_crlf(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_cr = false;
    for ch in s.chars() {
        if ch == '\n' && !prev_cr {
            out.push('\r');
        }
        out.push(ch);
        prev_cr = ch == '\r';
    }
    out
}

fn check_line_ending_mismatch(current: &str, find: &str, expected: usize) -> Option<MissHint> {
    if !find.contains('\n') {
        return None;
    }
    // If `find` already matches `expected` times verbatim, there is no line-ending mismatch.
    if current.matches(find).count() == expected {
        return None;
    }
    // Verify converting bare `\n` in `find` to `\r\n` yields exactly `expected` matches.
    let crlf_find = bare_lf_to_crlf(find);
    if crlf_find != find && current.matches(&crlf_find).count() == expected {
        return Some(MissHint::CrlfMismatch);
    }
    // Verify converting `\r\n` in `find` to `\n` yields exactly `expected` matches (rejecting
    // `\r\r\n` artifacts where a synthetic `\r\n` would remain after replacement).
    if find.contains("\r\n") {
        let lf_find = find.replace("\r\n", "\n");
        if !lf_find.contains("\r\n") && current.matches(&lf_find).count() == expected {
            return Some(MissHint::LfMismatch);
        }
    }
    None
}

/// Linear-time (KMP) search for the exact sequence of trimmed lines of `find` (preserving blank
/// lines in place) inside the trimmed lines of `current`. Returns `Some(1-based line)` only when:
/// - `expected == 1` (single-location hint),
/// - `find_lines` contains at least one non-empty trimmed line,
/// - there is a single unique (non-overlapping and non-repeated) match, and
/// - at least one matched line genuinely differs in raw horizontal whitespace.
fn check_whitespace_mismatch(
    current_lines: &[(usize, &str, &str)],
    find_lines: &[(&str, &str)],
    expected: usize,
) -> Option<usize> {
    if expected != 1
        || find_lines.is_empty()
        || find_lines.iter().all(|(_, trimmed)| trimmed.is_empty())
        || current_lines.len() < find_lines.len()
    {
        return None;
    }

    // Build KMP failure table over `find_lines` trimmed values.
    let mut fail = vec![0usize; find_lines.len()];
    let mut k = 0usize;
    for q in 1..find_lines.len() {
        while k > 0 && find_lines.get(q).map(|(_, t)| *t) != find_lines.get(k).map(|(_, t)| *t) {
            k = fail.get(k - 1).copied().unwrap_or(0);
        }
        if find_lines.get(q).map(|(_, t)| *t) == find_lines.get(k).map(|(_, t)| *t) {
            k += 1;
        }
        if let Some(slot) = fail.get_mut(q) {
            *slot = k;
        }
    }

    let mut matched = 0usize;
    let mut unique_start_idx: Option<usize> = None;
    for (idx, &(_, _, trimmed)) in current_lines.iter().enumerate() {
        while matched > 0 && find_lines.get(matched).map(|(_, t)| *t) != Some(trimmed) {
            matched = fail.get(matched - 1).copied().unwrap_or(0);
        }
        if find_lines.get(matched).map(|(_, t)| *t) == Some(trimmed) {
            matched += 1;
        }
        if matched == find_lines.len() {
            let start_idx = idx + 1 - find_lines.len();
            if unique_start_idx.is_some() {
                // Ambiguous: more than one match.
                return None;
            }
            unique_start_idx = Some(start_idx);
            // Allow overlapping match detection so ambiguous repeated lines return `None`.
            matched = fail.get(matched - 1).copied().unwrap_or(0);
        }
    }

    let start_idx = unique_start_idx?;
    let matched_slice = current_lines.get(start_idx..start_idx + find_lines.len())?;

    // Only emit `WhitespaceNearLine` when at least one matched line actually differs in raw
    // horizontal whitespace (not merely line endings or EOF trailing newline).
    let has_horizontal_diff = matched_slice
        .iter()
        .zip(find_lines.iter())
        .any(|(&(_, cur_raw, _), &(find_raw, _))| cur_raw != find_raw);
    if !has_horizontal_diff {
        return None;
    }

    matched_slice.first().map(|&(line_no, _, _)| line_no)
}

#[derive(Clone, Copy)]
enum LineOccurrence {
    Once(usize),
    Multiple,
}

/// Bram Cohen's Patience anchor rule: find the longest trimmed line in `find` (with at least
/// [`MIN_ANCHOR_NON_WS_CHARS`] non-whitespace characters) that occurs exactly once in `current`.
fn check_patience_anchor(
    current_lines: &[(usize, &str, &str)],
    find_lines: &[(&str, &str)],
) -> Option<usize> {
    let mut counts: HashMap<&str, LineOccurrence> = HashMap::with_capacity(current_lines.len());
    for &(line_no, _, trimmed) in current_lines {
        if trimmed.is_empty() {
            continue;
        }
        counts
            .entry(trimmed)
            .and_modify(|occ| *occ = LineOccurrence::Multiple)
            .or_insert(LineOccurrence::Once(line_no));
    }

    let mut best: Option<(usize, usize)> = None; // (char_len, 1-based line_no)
    for &(_, trimmed) in find_lines {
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
