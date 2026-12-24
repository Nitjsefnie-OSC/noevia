//! How much one tool call changed, counted from the diffs the assistant sent with it: files, and lines added
//! plus removed. Numbers only. What cannot be known (no diff, a diff without its new text, one too big to
//! compare) is not there: never a 0 and never a guess.

use js_json::JValue;

/// The most cells the comparisons of one call may take together.
const MAX_CELLS: usize = 4_000_000;

#[derive(Debug, PartialEq, Eq)]
pub struct Size {
    pub files: usize,
    pub lines: Option<usize>,
}

fn diffs(call: &JValue) -> Vec<&JValue> {
    match call.get("content") {
        JValue::Arr(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").as_str() == Some("diff") && b.get("path").truthy())
            .collect(),
        _ => Vec::new(),
    }
}

/// The size of a call that ended with `end`; `before` is what was known of it until then.
pub fn of_call(end: &JValue, before: Option<&JValue>) -> Option<Size> {
    let mut found = diffs(end);
    if found.is_empty() {
        found = before.map(diffs).unwrap_or_default();
    }
    let mut paths: Vec<&str> = Vec::new();
    let mut cells = MAX_CELLS;
    let mut lines = Some(0);
    for diff in found {
        let path = diff.get("path").as_str()?;
        if !paths.contains(&path) {
            paths.push(path);
        }
        // No old text is a new file.
        let changed = match (diff.get("oldText"), diff.get("newText").as_str()) {
            (JValue::Str(old), Some(new)) => changed_lines(old, new, &mut cells),
            (old, Some(new)) if old.is_nullish() => changed_lines("", new, &mut cells),
            _ => None,
        };
        lines = lines.zip(changed).map(|(a, b): (usize, usize)| a + b);
    }
    (!paths.is_empty()).then_some(Size {
        files: paths.len(),
        lines,
    })
}

/// Lines removed plus lines added; `None` when comparing would take more than what is left of `cells`.
fn changed_lines(old: &str, new: &str, cells: &mut usize) -> Option<usize> {
    let a: Vec<&str> = old.split_inclusive('\n').collect();
    let b: Vec<&str> = new.split_inclusive('\n').collect();
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (a, b) = (a.get(start..)?, b.get(start..)?);
    let end = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (a.get(..a.len() - end)?, b.get(..b.len() - end)?);
    *cells = cells.checked_sub(a.len().checked_mul(b.len())?)?;
    // The longest common run of lines, one row at a time.
    let mut row = vec![0usize; b.len() + 1];
    for x in a {
        let mut corner = 0;
        let mut left = 0;
        for (cell, y) in row.iter_mut().skip(1).zip(b) {
            let above = *cell;
            left = if x == y { corner + 1 } else { above.max(left) };
            corner = above;
            *cell = left;
        }
    }
    let same = row.last().copied().unwrap_or(0);
    Some(a.len() + b.len() - 2 * same)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn call(json: &str) -> JValue {
        js_json::wtf16::parse(json).unwrap()
    }
    fn size(files: usize, lines: Option<usize>) -> Option<Size> {
        Some(Size { files, lines })
    }

    #[test]
    fn added_and_removed_lines_are_counted_over_all_diffs_and_files_once() {
        let end = call(
            r#"{"content":[{"type":"text","text":"done"},
            {"type":"diff","path":"a","oldText":"1\n2\n3\n","newText":"1\nB\nC\n3\n"},
            {"type":"diff","path":"a","oldText":"x\n","newText":"x\n"},
            {"type":"diff","path":"b","oldText":null,"newText":"new\nfile"}]}"#,
        );
        assert_eq!(of_call(&end, None), size(2, Some(5)));
    }

    #[test]
    fn a_diff_sent_before_the_end_counts_and_the_end_s_own_goes_first() {
        let one = call(r#"{"content":[{"type":"diff","path":"a","oldText":"a","newText":"b"}]}"#);
        let end = call(r#"{"content":[{"type":"text","text":"ok"}]}"#);
        assert_eq!(of_call(&end, Some(&one)), size(1, Some(2)));
        let two =
            call(r#"{"content":[{"type":"diff","path":"a","oldText":"a\nb","newText":"c\nd"}]}"#);
        assert_eq!(of_call(&two, Some(&one)), size(1, Some(4)));
    }

    #[test]
    fn what_is_not_known_is_not_there() {
        assert_eq!(of_call(&call("{}"), None), None);
        assert_eq!(
            of_call(
                &call(r#"{"content":[{"type":"text","text":"+1 -1"}]}"#),
                None
            ),
            None
        );
        let no_text = call(
            r#"{"content":[{"type":"diff","path":"a"},{"type":"diff","path":"b","oldText":"1","newText":"2"}]}"#,
        );
        assert_eq!(of_call(&no_text, None), size(2, None));
        let many = |c: &str| (0..2100).map(|n| format!("{c}{n}\n")).collect::<String>();
        assert_eq!(
            changed_lines(&many("a"), &many("b"), &mut { MAX_CELLS }),
            None
        );
        assert_eq!(
            changed_lines(&many("a"), &many("a"), &mut { MAX_CELLS }),
            Some(0)
        );
    }
}
