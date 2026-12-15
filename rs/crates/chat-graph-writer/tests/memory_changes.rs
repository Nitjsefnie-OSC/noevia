#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Correction and deletion through the view layer, written back to the graph and read again from disk.
//! Synthetic pages and accounts only.
mod memory_support;
use chat_graph_writer::changes::*;
use chat_graph_writer::memory::*;
use chat_graph_writer::scope::Target;
use chat_graph_writer::{GraphError, GraphReader, GraphWriter, ReadLimits, Written};
use memory_support::*;
use std::fs;
use std::path::Path;

const PAGE: &str = "title:: Profile\npinned:: true\n\n- Maren prefers metric units\n  noevia-owned:: prof-1\n  id:: 6571f0aa-1111-4222-8333-944445555666\n\n- My own line about tea\n";
const TOPIC: &str = "title:: Garden notes\nupdated:: 2026-11-18T02:25:00Z\n\n- Compost heap turns every second Sunday\n  noevia-owned:: comp-1\n- Compost heap turns every third Sunday\n  noevia-owned:: comp-2\n";

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn graph() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    put(t.path(), "pages/Profile.md", PAGE);
    put(t.path(), "pages/Garden notes.md", TOPIC);
    t
}

fn load(root: &Path, owner: &str) -> Loaded {
    let reader = GraphReader::open(root).unwrap();
    let cfg = LoadConfig {
        owner,
        scope: Target::Global,
        current_chat: None,
        max_item_chars: 2000,
    };
    load_graph(&reader, &cfg, &ReadLimits::default(), 100)
}

fn view_of(l: Loaded) -> MemoryView {
    let mut v = MemoryView::new();
    for i in l.items {
        v.insert(i).unwrap();
    }
    v
}

fn id_of(l: &Loaded, needle: &str) -> String {
    l.items
        .iter()
        .find(|i| i.text.contains(needle) || (i.text.is_empty() && i.id.ends_with("prof-1")))
        .unwrap()
        .id
        .clone()
}

fn change(target: &str, action: ChangeAction) -> MemoryChange {
    MemoryChange {
        target: target.to_owned(),
        action,
        reason: "asked to forget it".to_owned(),
        by: "admin-1".to_owned(),
        at_ms: NOW,
        replaced_by: None,
    }
}

fn hits(v: &MemoryView, text: &str) -> Vec<String> {
    let (c, s) = (caller(), settings());
    v.search(&Query {
        viewer: A,
        caller: &c,
        settings: &s,
        text,
        now_ms: NOW,
        limit: 5,
        kinds: None,
    })
    .into_iter()
    .map(|h| h.id)
    .collect()
}

#[test]
fn a_deletion_round_trips_through_the_graph_with_who_when_and_why() {
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    let id = id_of(&l, "metric units");
    let mut v = view_of(l);
    apply_change(&w, &mut v, A, &change(&id, ChangeAction::Deleted)).unwrap();

    let again = load(g.path(), A);
    let it = again.items.iter().find(|i| i.id == id).unwrap();
    assert_eq!(it.status, Status::Deleted { at_ms: NOW });
    assert!(it.text.is_empty() && it.subject.is_none());
    let note = it.note.clone().unwrap();
    assert_eq!(
        (
            note.action.as_str(),
            note.reason.as_str(),
            note.by.as_str(),
            note.at_ms
        ),
        ("deleted", "asked to forget it", "admin-1", NOW)
    );
    // The overlay is not memory, and the user's own page is untouched byte for byte.
    assert!(again
        .items
        .iter()
        .all(|i| !i.text.contains("Memory change")));
    assert_eq!(
        fs::read_to_string(g.path().join("pages/Profile.md")).unwrap(),
        PAGE
    );
    let overlay = fs::read_to_string(g.path().join(CHANGES_PAGE)).unwrap();
    assert!(overlay.contains("log-kind:: changes") && overlay.contains("by:: admin-1"));
}

#[test]
fn a_supersede_marks_the_item_and_names_the_replacement() {
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    let (old, new) = (id_of(&l, "second Sunday"), id_of(&l, "third Sunday"));
    let mut v = view_of(l);
    let mut c = change(&old, ChangeAction::Superseded);
    c.replaced_by = Some(new.clone());
    apply_change(&w, &mut v, A, &c).unwrap();
    let again = load(g.path(), A);
    let it = again.items.iter().find(|i| i.id == old).unwrap();
    assert_eq!(it.status, Status::Superseded { by: new.clone() });
    assert_eq!(it.text, "Compost heap turns every second Sunday");
    assert_eq!(it.note.as_ref().unwrap().by, "admin-1");
    // A replacement that is not there is refused and nothing is written for it.
    let mut bad = change(&new, ChangeAction::Superseded);
    bad.replaced_by = Some("nope".to_owned());
    assert_eq!(
        apply_change(&w, &mut v, A, &bad),
        Err(ChangeError::View(MemoryError::NotFound))
    );
    assert!(load(g.path(), A)
        .items
        .iter()
        .any(|i| i.id == new && i.status == Status::Active));
}

#[test]
fn another_account_can_neither_change_nor_see_the_change() {
    let ga = graph();
    let gb = graph(); // the same block keys, another account's folder
    let (wa, wb) = (
        GraphWriter::open(ga.path()).unwrap(),
        GraphWriter::open(gb.path()).unwrap(),
    );
    let la = load(ga.path(), A);
    let a_id = id_of(&la, "metric units");
    let mut vb = view_of(load(gb.path(), B));
    let b_id = id_of(&load(gb.path(), B), "metric units");
    assert_ne!(a_id, b_id, "view ids carry the account");
    // B's session naming A's item: not found, nothing written in B's graph.
    assert_eq!(
        apply_change(&wb, &mut vb, B, &change(&a_id, ChangeAction::Deleted)),
        Err(ChangeError::View(MemoryError::NotFound))
    );
    assert!(!gb.path().join(CHANGES_PAGE).exists());
    // A deletes its own item: B's copy of the same text is still there.
    let mut va = view_of(la);
    apply_change(&wa, &mut va, A, &change(&a_id, ChangeAction::Deleted)).unwrap();
    assert!(load(gb.path(), B)
        .items
        .iter()
        .any(|i| i.id == b_id && i.status == Status::Active));
    // B's view cannot even read A's change note.
    assert!(vb.get(B, &a_id).is_none());
}

#[test]
fn a_deleted_item_is_gone_from_retrieval_and_from_both_index_slots() {
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    let id = id_of(&l, "metric units");
    let mut v = view_of(l);
    v.reindex(A, Hashed::arc("m1", 1), NOW);
    v.reindex(A, Hashed::arc("m2", 2), NOW); // the first becomes the previous slot
    assert_eq!(v.has_vector(A, &id), (true, true));
    assert!(hits(&v, "which units does Maren prefer").contains(&id));
    apply_change(&w, &mut v, A, &change(&id, ChangeAction::Deleted)).unwrap();
    assert_eq!(v.has_vector(A, &id), (false, false));
    assert!(!hits(&v, "which units does Maren prefer").contains(&id));
    // A rollback of the index does not bring it back.
    v.rollback(A, NOW).unwrap();
    assert_eq!(v.has_vector(A, &id), (false, false));
    // Nor does a fresh load of the stale page: the overlay holds it down.
    let mut fresh = view_of(load(g.path(), A));
    fresh.reindex(A, Hashed::arc("m3", 3), NOW);
    assert_eq!(fresh.has_vector(A, &id), (false, false));
    assert!(!hits(&fresh, "which units does Maren prefer").contains(&id));
}

#[test]
fn undo_brings_the_item_back_into_the_view_and_the_index() {
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    let id = id_of(&l, "metric units");
    let mut v = view_of(l);
    v.reindex(A, Hashed::arc("m1", 1), NOW);
    apply_change(&w, &mut v, A, &change(&id, ChangeAction::Deleted)).unwrap();
    assert!(!hits(&v, "metric units").contains(&id));
    let gp = g.path().to_path_buf();
    undo_change(&w, &mut v, A, &id, ChangeAction::Deleted, &|| {
        load(&gp, A).items
    })
    .unwrap();
    let it = v.get(A, &id).unwrap();
    assert_eq!(it.status, Status::Active);
    assert_eq!(it.text, "Maren prefers metric units");
    assert!(it.note.is_none());
    assert_eq!(v.has_vector(A, &id), (true, false));
    assert!(hits(&v, "metric units").contains(&id));
    // On disk too: the block is gone, the page the user wrote never moved.
    let l2 = load(g.path(), A);
    assert!(l2
        .items
        .iter()
        .any(|i| i.id == id && i.status == Status::Active && i.note.is_none()));
    assert!(!fs::read_to_string(g.path().join(CHANGES_PAGE))
        .unwrap()
        .contains("chg-"));
    assert_eq!(
        fs::read_to_string(g.path().join("pages/Profile.md")).unwrap(),
        PAGE
    );
    // Undoing what is not there is harmless.
    assert_eq!(
        w.undo_memory_change(&id, ChangeAction::Deleted).unwrap(),
        Written::Unchanged
    );
}

#[test]
fn undo_of_a_supersede_makes_the_item_current_again() {
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    let id = id_of(&l, "second Sunday");
    let mut v = view_of(l);
    apply_change(&w, &mut v, A, &change(&id, ChangeAction::Superseded)).unwrap();
    assert!(matches!(
        v.get(A, &id).unwrap().status,
        Status::Superseded { .. }
    ));
    let gp = g.path().to_path_buf();
    undo_change(&w, &mut v, A, &id, ChangeAction::Superseded, &|| {
        load(&gp, A).items
    })
    .unwrap();
    assert_eq!(v.get(A, &id).unwrap().status, Status::Active);
}

#[test]
fn a_change_needs_a_reason_and_an_author_and_is_idempotent() {
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let id = id_of(&load(g.path(), A), "metric units");
    let mut c = change(&id, ChangeAction::Deleted);
    c.reason = "  \n ".to_owned();
    assert_eq!(w.record_memory_change(&c), Err(GraphError::InvalidChange));
    c.reason = "ok".to_owned();
    c.by = String::new();
    assert_eq!(w.record_memory_change(&c), Err(GraphError::InvalidChange));
    assert!(!g.path().join(CHANGES_PAGE).exists(), "nothing was written");
    let good = change(&id, ChangeAction::Deleted);
    assert_eq!(w.record_memory_change(&good).unwrap(), Written::Created);
    assert_eq!(w.record_memory_change(&good).unwrap(), Written::Unchanged);
    let text = fs::read_to_string(g.path().join(CHANGES_PAGE)).unwrap();
    assert_eq!(text.matches("noevia-owned:: chg-").count(), 1);
}

#[test]
fn a_delete_wins_over_a_supersede_of_the_same_item_in_any_order() {
    for order in [[0, 1], [1, 0]] {
        let g = graph();
        let w = GraphWriter::open(g.path()).unwrap();
        let id = id_of(&load(g.path(), A), "second Sunday");
        let mut sup = change(&id, ChangeAction::Superseded);
        let mut del = change(&id, ChangeAction::Deleted);
        sup.at_ms = NOW + 5;
        del.at_ms = NOW;
        let both = [sup, del];
        for i in order {
            w.record_memory_change(&both[i]).unwrap();
        }
        let l = load(g.path(), A);
        let it = l.items.iter().find(|i| i.id == id).unwrap();
        assert!(matches!(it.status, Status::Deleted { .. }), "{order:?}");
        assert!(it.text.is_empty());
    }
}

#[test]
fn text_in_a_reason_cannot_forge_properties_or_other_blocks() {
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    let id = id_of(&l, "second Sunday");
    let other = id_of(&l, "third Sunday");
    let mut c = change(&id, ChangeAction::Superseded);
    c.reason = format!("because\n  target:: {other}\n  action:: deleted\n- extra block");
    w.record_memory_change(&c).unwrap();
    let l = load(g.path(), A);
    assert!(matches!(
        l.items.iter().find(|i| i.id == id).unwrap().status,
        Status::Superseded { .. }
    ));
    assert_eq!(
        l.items.iter().find(|i| i.id == other).unwrap().status,
        Status::Active
    );
    let text = fs::read_to_string(g.path().join(CHANGES_PAGE)).unwrap();
    assert_eq!(text.matches("\n  target:: ").count(), 1);
}

#[test]
fn a_hand_written_overlay_can_only_hide_items_and_the_users_own_blocks_survive() {
    let g = graph();
    // A forged line for an item that does not exist, plus the user's own block on the overlay page.
    put(
        g.path(),
        CHANGES_PAGE,
        "title:: Memory changes\ntype:: memory-log\nlog-kind:: changes\n\n- my note about changes\n- Memory change: deleted\n  noevia-owned:: chg-forged\n  target:: no-such-item\n  action:: deleted\n  reason:: x\n  by:: someone\n  at:: 1\n",
    );
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    assert!(l.items.iter().all(|i| i.status == Status::Active));
    let id = id_of(&l, "metric units");
    w.record_memory_change(&change(&id, ChangeAction::Deleted))
        .unwrap();
    w.undo_memory_change(&id, ChangeAction::Deleted).unwrap();
    let text = fs::read_to_string(g.path().join(CHANGES_PAGE)).unwrap();
    assert!(text.contains("- my note about changes"));
}

#[test]
fn nothing_but_the_graph_can_unmake_a_deletion_in_the_view() {
    // `insert` of a stale copy never revives a deleted item; only `undo_change` does.
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    let id = id_of(&l, "metric units");
    let stale = l.items.iter().find(|i| i.id == id).unwrap().clone();
    let mut v = view_of(l);
    apply_change(&w, &mut v, A, &change(&id, ChangeAction::Deleted)).unwrap();
    assert!(!v.insert(stale).unwrap());
    assert!(matches!(
        v.get(A, &id).unwrap().status,
        Status::Deleted { .. }
    ));
    assert_eq!(
        apply_change(&w, &mut v, A, &change(&id, ChangeAction::Deleted)),
        Err(ChangeError::View(MemoryError::NotActive))
    );
}
