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

/// Full Unicode `Default_Ignorable_Code_Point` table (Unicode 17.0: 17 ranges, 4,174 code points),
/// stripped everywhere before trimming and prefix matching so look-alikes (`\u{200B}Diary`,
/// `\u{202A}Diary`, `\u{2066}Diary`, `D\u{FE0F}iary`, `\u{061C}Diary`, `\u{E0001}Diary`,
/// `\u{3164}Diary`, `\u{17B4}Diary`, ...) fail closed as Diary (noevia#4222, noevia#4249).
/// Kept as an explicit range table identical to `core/server/diary-scope.cjs` (no extra crate).
pub fn is_invisible(c: char) -> bool {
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
