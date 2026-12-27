//! What a Code question says about the changes of its call (noevia#4607). `approval.requested`
//! had only `diff`: the call's first change, each text ending at 4,000 characters without a word.
//! A person could allow an edit they never saw. [`changes_of`] gives every change in the call's
//! order, and says of each text whether all of it is there.
//!
//! **The rule for a reader:** all of the call's changes are in the request exactly when `changes`
//! holds `changesTotal` entries and no entry has `oldCut` or `newCut`. `oldCut`/`newCut` say only
//! whether that text was truncated, nothing about the file itself: a `null` `oldText` with
//! `oldCut: false` is not cut, but it does not mean a new file — the agent simply gave no previous
//! text, which is a new file or an existing one written over (the Claude Code adapter sends `null`
//! for every Write, overwrite included). The reader must not present such an entry as a new file.
//! `changesTotal` 0 says only that the call described no change: a command, or an edit whose harness
//! puts it in `arguments` alone (opencode does), which the request holds uncut.
//!
//! **The limits.** The request is one line of the task's journal. A journal ends at 64 MiB
//! (`server_projects::task_journals::MAX_JOURNAL_BYTES`; a full one takes no question, and the
//! call is then refused) and is read and parsed whole at every event and every list; the waiting
//! question is sent again on each of the page's reads, one every few seconds. So:
//! - one text up to [`MAX_CHANGE_TEXT`]: a source file of some 1,500 lines, whole;
//! - all paths and texts of a request up to [`MAX_CHANGES_TEXT`], nearly two such edits: about 260 KB
//!   of line for plain text, under 1.6 MiB if every character needs a six-byte escape, so some forty
//!   of the worst ones still fit in a journal;
//! - up to [`MAX_CHANGES`] entries and [`MAX_CHANGE_PATH`] per path, so that very many or very
//!   odd changes stay inside that too.
//!
//! All counts are UTF-16 units, as the page's `length`.
use js_json::{wtf16, JValue};

/// What one `oldText` or `newText` keeps.
pub const MAX_CHANGE_TEXT: usize = 64 * 1024;
/// What all paths and texts of one request keep together.
pub const MAX_CHANGES_TEXT: usize = 256 * 1024;
/// How many changes one request lists; `changesTotal` counts the rest too.
pub const MAX_CHANGES: usize = 100;
/// A longer path is not shown: half a path names another file.
pub const MAX_CHANGE_PATH: usize = 4096;

/// `changes` and `changesTotal` of a call. Every block of its `content` counts, also one that is no
/// diff; content that is not a list is one block.
pub(crate) fn changes_of(tool_call: &JValue) -> (JValue, JValue) {
    let blocks = match tool_call.get("content") {
        JValue::Arr(blocks) => blocks.as_slice(),
        none if none.is_nullish() => &[],
        one => std::slice::from_ref(one),
    };
    let mut left = MAX_CHANGES_TEXT;
    let shown = blocks
        .iter()
        .take(MAX_CHANGES)
        .map(|b| change_of(b, &mut left))
        .collect();
    (JValue::Arr(shown), JValue::Num(blocks.len() as f64))
}

/// One entry: `{path, oldText, newText, oldCut, newCut}`. A block that is no diff, or names no path
/// that can be shown, has none of its texts and is marked cut on both sides.
fn change_of(block: &JValue, left: &mut usize) -> JValue {
    let path = block.get("path").as_str().filter(|p| {
        let units = wtf16::len(p);
        block.get("type").as_str() == Some("diff")
            && units > 0
            && units <= MAX_CHANGE_PATH.min(*left)
    });
    let Some(path) = path else {
        return entry(JValue::Null, (JValue::Null, true), (JValue::Null, true));
    };
    *left -= wtf16::len(path);
    let old = match block.get("oldText") {
        // No old text given: nothing is cut, but this is a new file OR an existing one written
        // over (the Claude Code adapter sends null for every Write) — not shown as a new file.
        none if none.is_nullish() => (JValue::Null, false),
        text => part(text, left),
    };
    let new = part(block.get("newText"), left);
    entry(JValue::from(path), old, new)
}

fn entry(path: JValue, old: (JValue, bool), new: (JValue, bool)) -> JValue {
    JValue::obj([
        ("path", path),
        ("oldText", old.0),
        ("newText", new.0),
        ("oldCut", JValue::Bool(old.1)),
        ("newCut", JValue::Bool(new.1)),
    ])
}

/// A text as far as the limits let it, and whether something of it is missing. What is no text
/// cannot be shown, and says so.
fn part(text: &JValue, left: &mut usize) -> (JValue, bool) {
    let Some(text) = text.as_str() else {
        return (JValue::Null, true);
    };
    let room = MAX_CHANGE_TEXT.min(*left);
    let units = wtf16::len(text);
    *left -= units.min(room);
    if units <= room {
        (JValue::from(text), false)
    } else {
        (JValue::Str(wtf16::slice(text, room)), true)
    }
}
