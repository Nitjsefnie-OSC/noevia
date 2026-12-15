//! One page file as a preamble (page properties) plus top-level blocks, and the merge that
//! replaces Noevia-owned blocks while keeping every user-written block where it was.
//!
//! A top-level block starts at a column-0 `- ` (or a bare `-`) line and runs to the next one.
//! A block is Noevia-owned when one of its own lines (after the first, before any child block)
//! is the block property `noevia-owned:: <key>`. Child blocks (indented `- ` lines) under an
//! owned block are the user's: they are carried over to the replacement block.
//!
//! Inside an owned block's own text, two kinds of line are not Noevia's and survive a
//! replacement: block properties other than the ownership mark (`id::` that the outliner adds
//! for block references, `collapsed::`, ...), and non-empty column-0 text lines (Noevia indents
//! every continuation line, so such a line was typed by the user). Every other edit inside an
//! owned block is overwritten on the next update.
//!
//! A file's line ending (CRLF when its first line ends in CRLF) and byte-order mark are kept.

use std::collections::{HashMap, HashSet};

/// The block property that marks a Noevia-owned block. Its value is the block's stable key.
pub const OWNED_PROP: &str = "noevia-owned";
const MAX_KEY_BYTES: usize = 48;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Doc {
    /// Lines before the first top-level block (page properties, blank lines, anything else).
    pub pre: Vec<String>,
    pub blocks: Vec<Block>,
    /// The file used CRLF line endings.
    pub crlf: bool,
    /// The file started with a byte-order mark.
    pub bom: bool,
}

fn is_top_block_start(line: &str) -> bool {
    line == "-" || line.starts_with("- ")
}

fn is_child_start(line: &str) -> bool {
    if !line.starts_with([' ', '\t']) {
        return false;
    }
    let t = line.trim_start();
    t == "-" || t.starts_with("- ")
}

pub(crate) fn valid_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= MAX_KEY_BYTES
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `key:: value` (the value may be empty), or `None`.
pub(crate) fn property(line: &str) -> Option<(&str, &str)> {
    let (k, rest) = line.split_once("::")?;
    if k.is_empty()
        || !k
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    if !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    Some((k, rest.trim()))
}

pub(crate) fn parse(text: &str) -> Doc {
    let mut doc = Doc::default();
    let text = match text.strip_prefix('\u{FEFF}') {
        Some(t) => {
            doc.bom = true;
            t
        }
        None => text,
    };
    doc.crlf = text
        .split_once('\n')
        .is_some_and(|(first, _)| first.ends_with('\r'));
    let body = text.strip_suffix('\n').unwrap_or(text);
    if body.is_empty() && text.is_empty() {
        return doc;
    }
    for raw in body.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw).to_string();
        if is_top_block_start(&line) {
            doc.blocks.push(Block { lines: vec![line] });
        } else if let Some(b) = doc.blocks.last_mut() {
            b.lines.push(line);
        } else {
            doc.pre.push(line);
        }
    }
    doc
}

pub(crate) fn render(doc: &Doc) -> String {
    let mut out = String::new();
    if doc.bom {
        out.push('\u{FEFF}');
    }
    let eol = if doc.crlf { "\r\n" } else { "\n" };
    for l in doc
        .pre
        .iter()
        .chain(doc.blocks.iter().flat_map(|b| b.lines.iter()))
    {
        out.push_str(l);
        out.push_str(eol);
    }
    out
}

impl Block {
    /// Index of the first child-block line, or `lines.len()`.
    fn child_start(&self) -> usize {
        self.lines
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, l)| is_child_start(l))
            .map_or(self.lines.len(), |(i, _)| i)
    }

    /// The key of a Noevia-owned block.
    pub fn owner(&self) -> Option<&str> {
        let end = self.child_start();
        self.lines.get(1..end)?.iter().find_map(|l| {
            if !l.starts_with([' ', '\t']) {
                return None;
            }
            match property(l.trim()) {
                Some((OWNED_PROP, v)) if valid_key(v) => Some(v),
                _ => None,
            }
        })
    }

    /// The block's own lines (no children), for readers outside this module.
    pub(crate) fn own(&self) -> &[String] {
        self.own_lines()
    }

    /// The block's own lines (no children).
    fn own_lines(&self) -> &[String] {
        self.lines.get(..self.child_start()).unwrap_or(&[])
    }

    /// Whether own line `i` (not the first) is not Noevia's: a block property other than the
    /// ownership mark, or non-empty column-0 text.
    fn is_kept_line(&self, i: usize) -> bool {
        let Some(l) = self.lines.get(i) else {
            return false;
        };
        if i == 0 || l.is_empty() {
            return false;
        }
        if !l.starts_with([' ', '\t']) {
            return true;
        }
        matches!(property(l.trim()), Some((k, _)) if k != OWNED_PROP)
    }

    /// The lines of an owned block's own text that survive a replacement, as
    /// `(block properties, column-0 text)`.
    pub(crate) fn kept_lines(&self) -> (Vec<&String>, Vec<&String>) {
        let mut props = Vec::new();
        let mut text = Vec::new();
        for i in 1..self.child_start() {
            if self.is_kept_line(i) {
                if let Some(l) = self.lines.get(i) {
                    if l.starts_with([' ', '\t']) {
                        props.push(l);
                    } else {
                        text.push(l);
                    }
                }
            }
        }
        (props, text)
    }

    /// The owned block's own text as Noevia wrote it (kept lines left out).
    pub(crate) fn noevia_text(&self) -> String {
        let mut text = String::new();
        for (i, l) in self.own_lines().iter().enumerate() {
            if !self.is_kept_line(i) {
                text.push_str(l);
                text.push('\n');
            }
        }
        text
    }

    /// Child-block lines (always user-written).
    pub(crate) fn children(&self) -> &[String] {
        self.lines.get(self.child_start()..).unwrap_or(&[])
    }

    fn has_children(&self) -> bool {
        !self.children().is_empty()
    }

    /// The same block with its ownership mark removed: it becomes the user's.
    fn disowned(&self) -> Block {
        let end = self.child_start();
        let lines = self
            .lines
            .iter()
            .enumerate()
            .filter(|(i, l)| {
                *i == 0 || *i >= end || !matches!(property(l.trim()), Some((OWNED_PROP, _)))
            })
            .map(|(_, l)| l.clone())
            .collect();
        Block { lines }
    }
}

/// Owned blocks currently in `doc`, in file order, as `(key, own text)`; duplicates dropped.
pub(crate) fn owned_items(doc: &Doc) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for b in &doc.blocks {
        if let Some(k) = b.owner() {
            if seen.insert(k.to_string()) {
                out.push((k.to_string(), b.noevia_text()));
            }
        }
    }
    out
}

/// Byte size of everything in `doc` that is not a Noevia-owned block's own text.
pub(crate) fn user_bytes(doc: &Doc) -> usize {
    let pre: usize = doc.pre.iter().map(|l| l.len() + 1).sum();
    let blocks: usize = doc
        .blocks
        .iter()
        .map(|b| {
            let lines = if b.owner().is_some() {
                b.children()
            } else {
                b.lines.as_slice()
            };
            lines.iter().map(|l| l.len() + 1).sum::<usize>()
        })
        .sum();
    pre + blocks
}

fn text_block(text: &str) -> Block {
    let body = text.strip_suffix('\n').unwrap_or(text);
    Block {
        lines: body.split('\n').map(str::to_string).collect(),
    }
}

/// `new` (Noevia's fresh text for an owned block) with the kept lines of `old` carried over:
/// its extra block properties right after the ownership mark (properties must follow the
/// first line to stay properties), its column-0 text after the block text, then its children.
fn replacement(old: &Block, new: &str) -> Block {
    let mut nb = text_block(new);
    let (props, text) = old.kept_lines();
    let have: HashSet<String> = nb
        .lines
        .iter()
        .skip(1)
        .filter_map(|l| property(l.trim()).map(|(k, _)| k.to_string()))
        .collect();
    let at = nb
        .lines
        .iter()
        .position(|l| matches!(property(l.trim()), Some((OWNED_PROP, _))))
        .map_or(1, |i| i + 1)
        .min(nb.lines.len());
    let props: Vec<String> = props
        .into_iter()
        .filter(|l| property(l.trim()).is_some_and(|(k, _)| !have.contains(k)))
        .cloned()
        .collect();
    nb.lines.splice(at..at, props);
    nb.lines.extend(text.into_iter().cloned());
    nb.lines.extend(old.children().iter().cloned());
    nb
}

/// Replace the owned blocks of `doc` with `items` (`(key, block text)`, in order).
///
/// - A user block (no ownership mark) stays, in its place and order.
/// - An owned block whose key is in `items` is replaced in place; its user children, extra
///   block properties and column-0 text are kept (see the module docs).
/// - An owned block whose key is gone is dropped, unless it has user children: then it is kept
///   with its mark removed, so the user's children keep their parent.
/// - A new key goes right after the nearest earlier item that is already in the file; with none,
///   before the first kept owned block, or at the end of the page when there is none.
pub(crate) fn merge(doc: &Doc, items: &[(String, String)]) -> Doc {
    let old_keys: HashSet<&str> = doc.blocks.iter().filter_map(Block::owner).collect();
    let mut new_text: HashMap<&str, &str> = HashMap::new();
    let mut after: HashMap<Option<&str>, Vec<&str>> = HashMap::new();
    let mut anchor: Option<&str> = None;
    for (k, text) in items {
        if new_text.insert(k.as_str(), text.as_str()).is_some() {
            continue;
        }
        if old_keys.contains(k.as_str()) {
            anchor = Some(k.as_str());
        } else {
            after.entry(anchor).or_default().push(k.as_str());
        }
    }

    let mut out = Doc {
        pre: doc.pre.clone(),
        blocks: Vec::with_capacity(items.len() + doc.blocks.len()),
        crlf: doc.crlf,
        bom: doc.bom,
    };
    let emit = |keys: Option<Vec<&str>>, out: &mut Doc| {
        for k in keys.unwrap_or_default() {
            if let Some(t) = new_text.get(k) {
                out.blocks.push(text_block(t));
            }
        }
    };
    let mut head_done = false;
    let mut done: HashSet<&str> = HashSet::new();
    for b in &doc.blocks {
        match b.owner() {
            None => out.blocks.push(b.clone()),
            Some(k) => match new_text.get(k) {
                Some(t) if done.insert(k) => {
                    if !head_done {
                        emit(after.remove(&None), &mut out);
                        head_done = true;
                    }
                    out.blocks.push(replacement(b, t));
                    emit(after.remove(&Some(k)), &mut out);
                }
                _ => {
                    if b.has_children() {
                        out.blocks.push(b.disowned());
                    }
                }
            },
        }
    }
    emit(after.remove(&None), &mut out);
    out
}

/// Set Noevia's page properties in the preamble: each owned key is replaced in place (first
/// occurrence; later duplicates removed), removed when its new value is empty, and appended at
/// the end of the leading property run when missing. Every other preamble line is kept.
pub(crate) fn set_props(pre: &[String], props: &[(&str, String)]) -> Vec<String> {
    let owned: HashMap<&str, &str> = props.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut placed: HashSet<&str> = HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(pre.len() + props.len());
    let mut run_end = 0usize; // index in `out` just past the leading property run
    let mut in_run = true;
    for l in pre {
        let prop = property(l).map(|(k, _)| k);
        match prop.and_then(|k| owned.get_key_value(k)) {
            Some((&k, &v)) => {
                if placed.insert(k) && !v.is_empty() {
                    out.push(format!("{k}:: {v}"));
                }
            }
            None => out.push(l.clone()),
        }
        if in_run {
            if prop.is_some() {
                run_end = out.len();
            } else {
                in_run = false;
            }
        }
    }
    let missing: Vec<String> = props
        .iter()
        .filter(|(k, v)| !placed.contains(k) && !v.is_empty())
        .map(|(k, v)| format!("{k}:: {v}"))
        .collect();
    let fresh = out.is_empty();
    let tail = out.split_off(run_end.min(out.len()));
    out.extend(missing);
    if fresh {
        // A new page: one blank line between the properties and the first block.
        out.push(String::new());
    }
    out.extend(tail);
    out
}

/// The value of page property `key` in the preamble.
pub(crate) fn page_prop<'a>(doc: &'a Doc, key: &str) -> Option<&'a str> {
    doc.pre.iter().find_map(|l| match property(l) {
        Some((k, v)) if k == key => Some(v),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
    use super::*;

    fn item(k: &str, t: &str) -> (String, String) {
        (k.to_string(), format!("- {t}\n  noevia-owned:: {k}\n"))
    }

    #[test]
    fn parse_render_round_trip() {
        for text in [
            "",
            "title:: A\ntype:: chat\n\n- one\n  noevia-owned:: m-0\n- user\n\t- child\n",
            "plain paragraph\n- block\n\n  continued\n-\n",
        ] {
            assert_eq!(render(&parse(text)), text);
        }
        // CRLF and a byte-order mark are kept; a missing final newline gets one.
        assert_eq!(render(&parse("a:: b\r\n- x")), "a:: b\r\n- x\r\n");
        assert_eq!(render(&parse("\u{FEFF}- x\n")), "\u{FEFF}- x\n");
        assert_eq!(render(&parse("- x")), "- x\n");
    }

    #[test]
    fn owner_needs_the_property_on_the_block_itself() {
        let d = parse("- a\n  noevia-owned:: m-1\n- b\n  - child\n    noevia-owned:: m-2\n- c\nnoevia-owned:: m-3\n- d\n  noevia-owned:: BAD KEY\n");
        let owners: Vec<_> = d.blocks.iter().map(Block::owner).collect();
        assert_eq!(owners, vec![Some("m-1"), None, None, None]);
    }

    #[test]
    fn merge_keeps_user_blocks_in_place_and_new_keys_follow_their_predecessor() {
        let d = parse(
            "- u0\n- A\n  noevia-owned:: a\n- u1\n- B\n  noevia-owned:: b\n  - user child\n- u2\n- C\n  noevia-owned:: c\n",
        );
        let m = merge(
            &d,
            &[
                item("a", "A2"),
                item("x", "X"),
                item("b", "B2"),
                item("y", "Y"),
            ],
        );
        assert_eq!(
            render(&m),
            "- u0\n- A2\n  noevia-owned:: a\n- X\n  noevia-owned:: x\n- u1\n- B2\n  noevia-owned:: b\n  - user child\n- Y\n  noevia-owned:: y\n- u2\n"
        );
    }

    #[test]
    fn removed_owned_block_with_user_children_becomes_the_users() {
        let d = parse("- A\n  noevia-owned:: a\n  - mine\n- B\n  noevia-owned:: b\n");
        let m = merge(&d, &[]);
        assert_eq!(render(&m), "- A\n  - mine\n");
    }

    #[test]
    fn replacement_keeps_block_properties_and_user_text_but_not_edits() {
        let d = parse(
            "- A old\n  noevia-owned:: a\n  id:: 6571f0aa-1111-4222-8333-944445555666\n  collapsed:: true\n  old body\nmy own line\n  - child\n",
        );
        let m = merge(&d, &[item("a", "A new")]);
        let want = "- A new\n  noevia-owned:: a\n  id:: 6571f0aa-1111-4222-8333-944445555666\n  collapsed:: true\nmy own line\n  - child\n";
        assert_eq!(render(&m), want);
        // Idempotent: the kept lines are not duplicated, also not via owned_items.
        assert_eq!(render(&merge(&m, &[item("a", "A new")])), want);
        let again = owned_items(&m);
        assert_eq!(
            again,
            vec![("a".to_string(), "- A new\n  noevia-owned:: a\n".to_string())]
        );
        assert_eq!(render(&merge(&m, &again)), want);
    }

    #[test]
    fn new_items_go_to_the_end_when_nothing_is_owned_yet() {
        let d = parse("title:: X\n\n- my note\n");
        let m = merge(&d, &[item("a", "A")]);
        assert_eq!(
            render(&m),
            "title:: X\n\n- my note\n- A\n  noevia-owned:: a\n"
        );
    }

    #[test]
    fn set_props_replaces_owned_keys_in_place_and_keeps_the_rest() {
        let pre: Vec<String> = [
            "title:: Old",
            "mine:: keep",
            "tags:: [[t]]",
            "tags:: dup",
            "",
            "free text",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let out = set_props(
            &pre,
            &[
                ("title", "New".into()),
                ("tags", String::new()),
                ("type", "chat".into()),
            ],
        );
        assert_eq!(
            out,
            vec!["title:: New", "mine:: keep", "type:: chat", "", "free text"]
        );
        let fresh = set_props(&[], &[("type", "chat".into())]);
        assert_eq!(fresh, vec!["type:: chat", ""]);
    }
}
