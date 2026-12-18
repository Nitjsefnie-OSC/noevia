//! Shared fail-closed Diary-space, chat-id, tool-name, and journal-marker normaliser (noevia#4222).
//!
//! Mirrors `core/server/diary-scope.cjs` with one explicit Unicode `White_Space` set (all 25
//! code points, including U+0085 NEL and U+3000 ideographic space), one explicit invisible /
//! default-ignorable strip set, full-width ASCII folding (`U+FF01..=U+FF5E`), and Unicode
//! case-folding (including Turkish dotted `İ` U+0130 -> `i`). Both sides are pinned against the
//! same vector table (`core/contracts/diary-scope-parity.v1.vectors.json`).

/// Explicit Unicode `White_Space` set (all 25 code points, including U+0085 NEL and U+3000).
/// Kept explicit rather than relying on `char::is_whitespace` vs JS `String.prototype.trim`
/// so Node and Rust always agree on every character.
pub fn is_unicode_whitespace(c: char) -> bool {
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

/// Invisible / default-ignorable characters stripped everywhere before trimming and prefix matching
/// so look-alikes (`\u{200B}Diary`, `D\u{200B}iary`, `Di\u{00AD}ary`, `\u{FEFF}Diary`, ...)
/// fail closed as Diary.
pub fn is_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD | 0x034F | 0x180E | 0x200B..=0x200F | 0x2060..=0x2064 | 0xFEFF
    )
}

/// Normalise an identifier with the exact same pipeline as `core/server/diary-scope.cjs`:
/// 1. Strip every character in [`is_invisible`].
/// 2. Trim leading and trailing [`is_unicode_whitespace`].
/// 3. Fold full-width ASCII (`U+FF01..=U+FF5E`) to ASCII (`cp - 0xFEE0`).
/// 4. Map `U+0130` (`İ`) -> `'i'` and Unicode-lowercase every remaining character.
#[must_use]
pub fn normalise(s: &str) -> String {
    let cleaned: String = s.chars().filter(|&c| !is_invisible(c)).collect();
    let trimmed = cleaned.trim_matches(is_unicode_whitespace);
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

/// Whether `s` names a Diary space (`diary`, `Diary`, `DIARY`, `Diary-notes`, `\u{0085}Diary`,
/// `ＤＩＡＲＹ`, `\u{200B}Diary`, ...): fails closed everywhere (noevia#4222).
#[must_use]
pub fn is_diary_space(s: &str) -> bool {
    normalise(s).starts_with("diary")
}

/// Whether `s` names a Diary chat id (`diary-...` or `diary_...` after normalisation).
#[must_use]
pub fn is_diary_chat_id(s: &str) -> bool {
    let n = normalise(s);
    n.starts_with("diary-") || n.starts_with("diary_")
}

/// Whether `name` names a Diary tool (`diary`, `diary_*`, `diary-*`, `noevia_diary*`,
/// `noevia-diary*`) in any segment split on `__`, `.`, `/`, or `:` after normalisation.
#[must_use]
pub fn is_diary_tool(name: &str) -> bool {
    let norm = normalise(name);
    norm.split("__")
        .flat_map(|part| part.split(['.', '/', ':']))
        .any(|seg| {
            let seg = seg.trim_matches(is_unicode_whitespace);
            seg == "diary"
                || seg.starts_with("diary_")
                || seg.starts_with("diary-")
                || seg.starts_with("noevia_diary")
                || seg.starts_with("noevia-diary")
        })
}

/// Whether `s` is a Diary or journal marker (used by autorouter shadow / brain handover):
/// `diary...`, `journal...`, or `cowork-diary-extras` after normalisation.
#[must_use]
pub fn is_diary_or_journal_marker(s: &str) -> bool {
    let n = normalise(s);
    n.starts_with("diary") || n.starts_with("journal") || n == "cowork-diary-extras"
}
