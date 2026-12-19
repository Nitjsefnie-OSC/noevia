//! Corrections and deletions made through the memory view, written back to the graph.
//!
//! The graph writer never rewrites a block it did not write, so a change is not an edit of the source page. It is
//! an overlay: one Noevia-owned block per change on the page `Memory changes`, in the scope's own root. The
//! loader applies the overlay when it builds the view, so a deleted item stays deleted after a reload, and an
//! undo is the removal of the block. Each block records what was changed, why, by whom and when.
//!
//! The loader reads the overlay page whole (outside the per-page cut and the page-count cap of a graph read) and
//! fails closed when it cannot: see `GraphReader::read_whole_page` and `Loaded::overlay_unreadable`. A change
//! that does not fit the page budget is refused (`GraphError::ChangeLogFull`), never recorded and lost.
//!
//! Limit: the overlay hides an item from the view, its index slots and retrieval. The words on the source page
//! stay there until the user removes them; the layer never edits user text.

use crate::memory::{Item, MemoryError, MemoryView, Note, Status};
use crate::{doc, names, GraphError, GraphWriter, Written};

/// The overlay page, relative to a scope root.
pub const CHANGES_PAGE: &str = "pages/Memory changes.md";
/// The overlay page's file stem (what a listing of `pages/` shows).
pub(crate) const CHANGES_STEM: &str = "Memory changes";
const MAX_REASON: usize = 300;
const MAX_WHO: usize = 120;
const MAX_TARGET: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeAction {
    Superseded,
    Deleted,
}

impl ChangeAction {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeAction::Superseded => "superseded",
            ChangeAction::Deleted => "deleted",
        }
    }
    fn short(self) -> &'static str {
        match self {
            ChangeAction::Superseded => "sup",
            ChangeAction::Deleted => "del",
        }
    }
    pub fn parse(s: &str) -> Option<ChangeAction> {
        match s {
            "superseded" => Some(ChangeAction::Superseded),
            "deleted" => Some(ChangeAction::Deleted),
            _ => None,
        }
    }
}

/// One recorded change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryChange {
    /// The view id of the item.
    pub target: String,
    pub action: ChangeAction,
    pub reason: String,
    /// Who made the change (the admin's account name).
    pub by: String,
    pub at_ms: i64,
    /// For a supersede: the view id of the item that replaces it.
    pub replaced_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeError {
    Graph(GraphError),
    View(MemoryError),
}

impl From<GraphError> for ChangeError {
    fn from(e: GraphError) -> Self {
        ChangeError::Graph(e)
    }
}

impl From<MemoryError> for ChangeError {
    fn from(e: MemoryError) -> Self {
        ChangeError::View(e)
    }
}

/// One line of at most `max` characters, no control characters.
fn clean(s: &str, max: usize) -> String {
    let one: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    one.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

fn block_key(target: &str, action: ChangeAction) -> String {
    format!("chg-{}-{}", names::hash_hex(target), action.short())
}

fn render(c: &MemoryChange, key: &str) -> String {
    let mut out = format!(
        "- Memory change: {}\n  noevia-owned:: {key}\n  target:: {}\n  action:: {}\n  reason:: {}\n  by:: {}\n  at:: {}\n",
        c.action.as_str(),
        clean(&c.target, MAX_TARGET),
        c.action.as_str(),
        clean(&c.reason, MAX_REASON),
        clean(&c.by, MAX_WHO),
        c.at_ms
    );
    if let Some(r) = &c.replaced_by {
        out.push_str(&format!("  replaced-by:: {}\n", clean(r, MAX_TARGET)));
    }
    out
}

/// Read one overlay block (its text as the reader gives it). Anything malformed is ignored: the page is text
/// anyone with the folder can write, so an overlay block can only hide an item, never show or add one.
pub(crate) fn parse_change(block: &str) -> Option<MemoryChange> {
    let (mut target, mut action, mut reason, mut by) = (None, None, None, None);
    let (mut at, mut replaced_by) = (0i64, None);
    for (n, raw) in block.lines().enumerate() {
        if n == 0 {
            continue;
        }
        match doc::property(raw.trim()) {
            Some(("target", v)) if !v.is_empty() => target = Some(v.to_owned()),
            Some(("action", v)) => action = ChangeAction::parse(v),
            Some(("reason", v)) => reason = Some(v.to_owned()),
            Some(("by", v)) => by = Some(v.to_owned()),
            Some(("at", v)) => at = v.parse::<i64>().unwrap_or(0),
            Some(("replaced-by", v)) if !v.is_empty() => replaced_by = Some(v.to_owned()),
            _ => {}
        }
    }
    Some(MemoryChange {
        target: target?,
        action: action?,
        reason: reason.unwrap_or_default(),
        by: by.unwrap_or_default(),
        at_ms: at,
        replaced_by,
    })
}

/// Apply recorded changes to loaded items: first every supersede, then every delete, so a delete always wins.
/// A change whose target is not in `items` is ignored.
pub(crate) fn overlay(items: &mut [Item], changes: &[MemoryChange]) {
    let mut sorted: Vec<&MemoryChange> = changes.iter().collect();
    sorted.sort_by(|a, b| a.at_ms.cmp(&b.at_ms).then_with(|| a.target.cmp(&b.target)));
    for pass in [ChangeAction::Superseded, ChangeAction::Deleted] {
        for c in sorted.iter().filter(|c| c.action == pass) {
            let Some(it) = items.iter_mut().find(|i| i.id == c.target) else {
                continue;
            };
            let note = Note {
                action: c.action.as_str().to_owned(),
                reason: c.reason.clone(),
                by: c.by.clone(),
                at_ms: c.at_ms,
            };
            match c.action {
                ChangeAction::Superseded => {
                    if it.status == Status::Active {
                        it.status = Status::Superseded {
                            by: c.replaced_by.clone().unwrap_or_default(),
                        };
                        it.note = Some(note);
                    }
                }
                ChangeAction::Deleted => {
                    it.status = Status::Deleted { at_ms: c.at_ms };
                    it.text.clear();
                    it.subject = None;
                    it.note = Some(note);
                }
            }
        }
    }
}

impl GraphWriter {
    /// Record a change on the overlay page. Idempotent: the same change twice is one block. The change needs a
    /// target, a reason and an author.
    pub fn record_memory_change(&self, c: &MemoryChange) -> Result<Written, GraphError> {
        if clean(&c.target, MAX_TARGET).is_empty()
            || clean(&c.reason, MAX_REASON).is_empty()
            || clean(&c.by, MAX_WHO).is_empty()
        {
            return Err(GraphError::InvalidChange);
        }
        let key = block_key(&c.target, c.action);
        let block = render(c, &key);
        let full = std::cell::Cell::new(false);
        let _lock = self.root.lock(self.lock_wait)?;
        let written = self.update(CHANGES_PAGE, &|mut d| {
            d.pre = doc::set_props(
                &d.pre,
                &[
                    ("title", "Memory changes".to_owned()),
                    ("type", "memory-log".to_owned()),
                    ("log-kind", "changes".to_owned()),
                ],
            );
            let mut items: Vec<(String, String)> = doc::owned_items(&d)
                .into_iter()
                .filter(|(k, _)| k != crate::OMITTED_KEY)
                .collect();
            if !items.iter().any(|(k, _)| *k == key) {
                // The writer keeps only Noevia's own lines of a block inside its page budget (a block's other
                // property lines count as the user's), so it does not bound this page. The page is held to
                // `MAX_PAGE_BYTES` as a whole, far under what the loader reads (`MAX_EXISTING_BYTES`). A change
                // that does not fit is refused: it would be answered as recorded and lost on the next load.
                let page = doc::render(&d).len();
                if page + block.len() > crate::MAX_PAGE_BYTES.saturating_sub(crate::OMIT_RESERVE) {
                    full.set(true);
                } else {
                    items.push((key.clone(), block.clone()));
                }
            }
            (d, items)
        })?;
        if full.get() {
            return Err(GraphError::ChangeLogFull);
        }
        Ok(written)
    }

    /// Take a recorded change back (the item is live again after the next load). Removing nothing is fine.
    pub fn undo_memory_change(
        &self,
        target: &str,
        action: ChangeAction,
    ) -> Result<Written, GraphError> {
        let key = block_key(target, action);
        let _lock = self.root.lock(self.lock_wait)?;
        self.update(CHANGES_PAGE, &|d| {
            let items = doc::owned_items(&d)
                .into_iter()
                .filter(|(k, _)| *k != key)
                .collect();
            (d, items)
        })
    }
}

/// Mark an item superseded or deleted: write the change through the writer, then update the view and drop the
/// item's vector from every slot. The view is left alone when the write fails. An account can only change its own
/// items (another account's id is `NotFound`).
pub fn apply_change(
    writer: &GraphWriter,
    view: &mut MemoryView,
    viewer: &str,
    change: &MemoryChange,
) -> Result<(), ChangeError> {
    let cur = view
        .get(viewer, &change.target)
        .ok_or(MemoryError::NotFound)?;
    if matches!(cur.status, Status::Deleted { .. }) {
        return Err(MemoryError::NotActive.into());
    }
    if change.action == ChangeAction::Superseded {
        if cur.status != Status::Active {
            return Err(MemoryError::NotActive.into());
        }
        if let Some(r) = &change.replaced_by {
            view.get(viewer, r).ok_or(MemoryError::NotFound)?;
        }
    }
    writer.record_memory_change(change)?;
    let note = Note {
        action: change.action.as_str().to_owned(),
        reason: change.reason.clone(),
        by: change.by.clone(),
        at_ms: change.at_ms,
    };
    match change.action {
        ChangeAction::Deleted => {
            view.forget(viewer, &change.target, change.at_ms)?;
        }
        ChangeAction::Superseded => {
            view.supersede(
                viewer,
                &change.target,
                change.replaced_by.as_deref().unwrap_or(""),
            )?;
        }
    }
    view.set_note(viewer, &change.target, Some(note))?;
    Ok(())
}

/// Take a change back: remove its block, then put the item as `reload` (a fresh load of the graph, called after
/// the block is gone) has it into the view, its vector included. If the item is not in what `reload` gives, the
/// view is left as it is.
pub fn undo_change(
    writer: &GraphWriter,
    view: &mut MemoryView,
    viewer: &str,
    target: &str,
    action: ChangeAction,
    reload: &dyn Fn() -> Vec<Item>,
) -> Result<(), ChangeError> {
    view.get(viewer, target).ok_or(MemoryError::NotFound)?;
    writer.undo_memory_change(target, action)?;
    if let Some(it) = reload().into_iter().find(|i| i.id == target) {
        view.reinstate(it)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stem_is_the_page_name() {
        assert_eq!(CHANGES_PAGE, format!("pages/{CHANGES_STEM}.md"));
    }
}
