use super::index::{cosine, Embedder, Index, Slot};
use super::model::{Item, Note, Source, Status};
use crate::scope::Target;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryError {
    /// No such item for this account (another account's item is reported the same way).
    NotFound,
    /// The item is already replaced or forgotten.
    NotActive,
    /// The id is held by another account's item.
    IdTaken,
    /// There is no earlier index to go back to.
    NoPreviousIndex,
    /// A correction with no text.
    Empty,
}

pub(crate) fn scope_key(t: &Target) -> String {
    match t {
        Target::Global => "global:".to_owned(),
        Target::Project(p) => format!("project:{p}"),
        Target::Chat(c) => format!("chat:{c}"),
    }
}

/// The working set of memory items and one embedding index per account.
#[derive(Default)]
pub struct MemoryView {
    pub(crate) items: BTreeMap<String, Item>,
    pub(crate) indexes: BTreeMap<String, Index>,
}

impl MemoryView {
    pub fn new() -> MemoryView {
        MemoryView::default()
    }

    /// Add an item read from a store. Returns whether it changed anything. An item that was replaced or
    /// forgotten stays so: a stale copy of the source can never bring it back. An id held by another account
    /// is refused.
    pub fn insert(&mut self, item: Item) -> Result<bool, MemoryError> {
        if let Some(old) = self.items.get(&item.id) {
            if old.owner() != item.owner() {
                return Err(MemoryError::IdTaken);
            }
            if old.status != Status::Active {
                return Ok(false);
            }
        }
        let live_now = item.status == Status::Active;
        let id = item.id.clone();
        let owner = item.owner().to_owned();
        let text = item.text.clone();
        self.items.insert(id.clone(), item);
        if let Some(idx) = self.indexes.get_mut(&owner) {
            if live_now {
                if let Some(slot) = idx.active.as_mut() {
                    let v = slot.embedder.embed(&text);
                    slot.vectors.insert(id, v);
                }
            } else {
                idx.purge(&id);
            }
        }
        Ok(true)
    }

    /// Mark an item superseded by `by` (empty: no successor) and drop its vector from every slot.
    pub fn supersede(&mut self, viewer: &str, id: &str, by: &str) -> Result<(), MemoryError> {
        let old = self.get(viewer, id).ok_or(MemoryError::NotFound)?;
        if old.status != Status::Active {
            return Err(MemoryError::NotActive);
        }
        if let Some(i) = self.items.get_mut(id) {
            i.status = Status::Superseded { by: by.to_owned() };
        }
        if let Some(idx) = self.indexes.get_mut(viewer) {
            idx.purge(id);
        }
        Ok(())
    }

    /// Set or clear the who/when/why note of an item.
    pub fn set_note(
        &mut self,
        viewer: &str,
        id: &str,
        note: Option<Note>,
    ) -> Result<(), MemoryError> {
        self.get(viewer, id).ok_or(MemoryError::NotFound)?;
        if let Some(i) = self.items.get_mut(id) {
            i.note = note;
        }
        Ok(())
    }

    /// Put an item back as a fresh load has it (the undo of a change): unlike [`MemoryView::insert`] this
    /// replaces a superseded or forgotten entry. Another account's id is refused.
    pub fn reinstate(&mut self, item: Item) -> Result<(), MemoryError> {
        if let Some(old) = self.items.get(&item.id) {
            if old.owner() != item.owner() {
                return Err(MemoryError::IdTaken);
            }
        }
        self.items.remove(&item.id);
        self.insert(item)?;
        Ok(())
    }

    /// All of an account's items (any status), sorted by id.
    pub fn items(&self, viewer: &str) -> Vec<&Item> {
        self.items
            .values()
            .filter(|i| i.owner() == viewer)
            .collect()
    }

    /// The item, only for its owner.
    pub fn get(&self, viewer: &str, id: &str) -> Option<&Item> {
        self.items.get(id).filter(|i| i.owner() == viewer)
    }

    /// Replace an item's text with a correction. The old item is kept, marked superseded, and leaves the
    /// index; the new one carries the old subject, kind, scope and pin and a correction provenance.
    pub fn correct(
        &mut self,
        viewer: &str,
        id: &str,
        new_text: &str,
        now_ms: i64,
    ) -> Result<String, MemoryError> {
        let text = new_text.trim();
        if text.is_empty() {
            return Err(MemoryError::Empty);
        }
        let old = self.get(viewer, id).ok_or(MemoryError::NotFound)?;
        if old.status != Status::Active {
            return Err(MemoryError::NotActive);
        }
        let mut new_id = format!("{id}~{now_ms}");
        while self.items.contains_key(&new_id) {
            new_id.push('+');
        }
        let mut new = old.clone();
        new.id = new_id.clone();
        new.text = text.to_owned();
        new.prov.source = Source::Correction;
        new.prov.at_ms = now_ms;
        new.status = Status::Active;
        if let Some(o) = self.items.get_mut(id) {
            o.status = Status::Superseded { by: new_id.clone() };
        }
        if let Some(idx) = self.indexes.get_mut(viewer) {
            idx.purge(id);
        }
        self.insert(new)?;
        Ok(new_id)
    }

    /// Forget an item: its text is dropped (a tombstone stays) and its vector leaves every slot of the
    /// account, the preserved previous one included. Idempotent. Returns the number of vectors removed.
    pub fn forget(&mut self, viewer: &str, id: &str, now_ms: i64) -> Result<usize, MemoryError> {
        let old = self.get(viewer, id).ok_or(MemoryError::NotFound)?;
        if matches!(old.status, Status::Deleted { .. }) {
            return Ok(0);
        }
        if let Some(i) = self.items.get_mut(id) {
            i.status = Status::Deleted { at_ms: now_ms };
            i.text.clear();
            i.subject = None;
        }
        Ok(self.indexes.get_mut(viewer).map_or(0, |idx| idx.purge(id)))
    }

    /// Set or clear an item's expiry. An expired item is not retrieved; [`MemoryView::sweep`] drops its vector.
    pub fn set_expiry(
        &mut self,
        viewer: &str,
        id: &str,
        at_ms: Option<i64>,
    ) -> Result<(), MemoryError> {
        self.get(viewer, id).ok_or(MemoryError::NotFound)?;
        if let Some(i) = self.items.get_mut(id) {
            i.expires_at_ms = at_ms;
        }
        Ok(())
    }

    /// Drop the vectors of items that have expired. Returns how many.
    pub fn sweep(&mut self, now_ms: i64) -> usize {
        let dead: Vec<(String, String)> = self
            .items
            .values()
            .filter(|i| i.expired(now_ms))
            .map(|i| (i.owner().to_owned(), i.id.clone()))
            .collect();
        dead.iter()
            .map(|(o, id)| self.indexes.get_mut(o).map_or(0, |ix| ix.purge(id)))
            .sum()
    }

    /// Build a new slot over the account's live items with `embedder` and make it active. The slot it replaces
    /// is kept as the previous index (the one before that is dropped).
    pub fn reindex(&mut self, viewer: &str, embedder: Arc<dyn Embedder>, now_ms: i64) -> usize {
        let vectors: BTreeMap<String, Vec<f32>> = self
            .items
            .values()
            .filter(|i| i.owner() == viewer && i.live(now_ms))
            .map(|i| (i.id.clone(), embedder.embed(&i.text)))
            .collect();
        let n = vectors.len();
        let idx = self.indexes.entry(viewer.to_owned()).or_default();
        idx.previous = idx.active.take();
        idx.active = Some(Slot { embedder, vectors });
        n
    }

    /// Go back to the previous index. The index replaced becomes the previous one, so a rollback can itself
    /// be undone. Items added since the previous index was built are embedded into it.
    pub fn rollback(&mut self, viewer: &str, now_ms: i64) -> Result<(), MemoryError> {
        let idx = self
            .indexes
            .get_mut(viewer)
            .ok_or(MemoryError::NoPreviousIndex)?;
        let mut restored = idx.previous.take().ok_or(MemoryError::NoPreviousIndex)?;
        idx.previous = idx.active.take();
        for i in self
            .items
            .values()
            .filter(|i| i.owner() == viewer && i.live(now_ms))
        {
            if !restored.vectors.contains_key(&i.id) {
                restored
                    .vectors
                    .insert(i.id.clone(), restored.embedder.embed(&i.text));
            }
        }
        idx.active = Some(restored);
        Ok(())
    }

    /// (active embedder id, previous embedder id, vectors in active, vectors in previous) for an account.
    pub fn index_state(&self, viewer: &str) -> (Option<String>, Option<String>, usize, usize) {
        let Some(ix) = self.indexes.get(viewer) else {
            return (None, None, 0, 0);
        };
        let name = |s: &Option<Slot>| s.as_ref().map(|s| s.embedder.id().to_owned());
        let len = |s: &Option<Slot>| s.as_ref().map_or(0, |s| s.vectors.len());
        (
            name(&ix.active),
            name(&ix.previous),
            len(&ix.active),
            len(&ix.previous),
        )
    }

    /// Whether the account's vector for `id` is in the active slot, the previous slot.
    pub fn has_vector(&self, viewer: &str, id: &str) -> (bool, bool) {
        let Some(ix) = self.indexes.get(viewer) else {
            return (false, false);
        };
        let has = |s: &Option<Slot>| s.as_ref().is_some_and(|s| s.vectors.contains_key(id));
        (has(&ix.active), has(&ix.previous))
    }

    /// Similarity of `text` to an item's vector in the active slot (`None`: no index or no vector).
    pub(crate) fn semantic(&self, owner: &str, id: &str, text: &str) -> Option<f64> {
        let slot = self.indexes.get(owner)?.active.as_ref()?;
        let v = slot.vectors.get(id)?;
        Some(cosine(&slot.embedder.embed(text), v).clamp(0.0, 1.0))
    }
}

/// Of the live items, drop the ones that lose a conflict: items of one account, scope, kind and subject
/// compete; the newest record wins, then the higher source rank, then the smaller id. The order of the input
/// never matters. Items with no subject never conflict. Output is sorted by id.
pub fn resolve<'a>(items: impl Iterator<Item = &'a Item>) -> Vec<&'a Item> {
    let mut groups: BTreeMap<(String, String, u8, String), &'a Item> = BTreeMap::new();
    let mut free: Vec<&'a Item> = Vec::new();
    for it in items {
        let Some(subject) = &it.subject else {
            free.push(it);
            continue;
        };
        let key = (
            it.owner().to_owned(),
            scope_key(&it.prov.scope),
            it.kind as u8,
            subject.clone(),
        );
        let rank = |i: &Item| (i.prov.at_ms, i.prov.source.rank(), Reverse(i.id.clone()));
        match groups.get(&key) {
            Some(cur) if rank(cur) >= rank(it) => {}
            _ => {
                groups.insert(key, it);
            }
        }
    }
    free.extend(groups.into_values());
    free.sort_by(|a, b| a.id.cmp(&b.id));
    free
}
