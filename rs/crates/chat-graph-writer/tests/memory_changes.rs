#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Correction and deletion through the view layer, written back to the graph and read again from disk.
//! Synthetic pages and accounts only.
mod memory_support;
use chat_graph_writer::changes::*;
use chat_graph_writer::memory::*;
use chat_graph_writer::scope::Target;
use chat_graph_writer::Target as ReadTarget;
use chat_graph_writer::{
    GraphError, GraphReader, GraphWriter, PageBlock, PageDump, ReadLimits, Relation, Written,
};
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

/// Ten topic pages of ten keyed facts each (100 items).
fn many(t: &Path) {
    for p in 0..10 {
        let mut s = format!("title:: Topic {p}\n\n");
        for i in 0..10 {
            s.push_str(&format!(
                "- Fact number {p}-{i}\n  noevia-owned:: f-{p}-{i}\n"
            ));
        }
        put(t, &format!("pages/Topic {p}.md"), &s);
    }
}

fn long_change(target: &str) -> MemoryChange {
    MemoryChange {
        reason: "r".repeat(200),
        ..change(target, ChangeAction::Deleted)
    }
}

// The reviewer's probe, adopted: the overlay outgrew the loader's 8 KiB per-page cut, so later changes came back.
#[test]
fn many_deletions_survive_a_reload() {
    let t = tempfile::tempdir().unwrap();
    many(t.path());
    let w = GraphWriter::open(t.path()).unwrap();
    let ids: Vec<String> = load(t.path(), A)
        .items
        .iter()
        .map(|i| i.id.clone())
        .collect();
    assert_eq!(ids.len(), 100);
    for id in &ids {
        w.record_memory_change(&long_change(id)).unwrap();
    }
    let bytes = fs::metadata(t.path().join(CHANGES_PAGE)).unwrap().len();
    assert!(
        bytes > 8 * 1024,
        "the overlay must outgrow the old per-page cut ({bytes})"
    );
    let again = load(t.path(), A);
    let deleted = again
        .items
        .iter()
        .filter(|i| matches!(i.status, Status::Deleted { .. }))
        .count();
    assert_eq!(deleted, ids.len(), "recorded deletions lost on reload");
    assert!(!again.truncated && !again.overlay_unreadable);
}

#[test]
fn the_overlay_is_not_dropped_by_the_page_cap() {
    let t = tempfile::tempdir().unwrap();
    for p in 0..10 {
        put(
            t.path(),
            &format!("pages/Aaa {p}.md"),
            &format!("title:: Aaa {p}\n\n- Fact {p}\n  noevia-owned:: a-{p}\n"),
        );
    }
    let w = GraphWriter::open(t.path()).unwrap();
    let load5 = |root: &Path| {
        let reader = GraphReader::open(root).unwrap();
        let cfg = LoadConfig {
            owner: A,
            scope: Target::Global,
            current_chat: None,
            max_item_chars: 2000,
        };
        // Five pages: "Memory changes" sorts after all ten, so a page list cut at five never reaches it.
        load_graph(&reader, &cfg, &ReadLimits::default(), 5)
    };
    let id = load5(t.path()).items[0].id.clone();
    w.record_memory_change(&change(&id, ChangeAction::Deleted))
        .unwrap();
    let l = load5(t.path());
    assert!(l.truncated, "the cap still reports itself");
    assert!(matches!(
        l.items.iter().find(|i| i.id == id).unwrap().status,
        Status::Deleted { .. }
    ));
}

#[test]
fn a_full_overlay_refuses_the_change_instead_of_losing_it() {
    let t = tempfile::tempdir().unwrap();
    let w = GraphWriter::open(t.path()).unwrap();
    let mut done = Vec::new();
    let mut refused = None;
    for n in 0..2000 {
        let target = format!("tag.item-{n}");
        match w.record_memory_change(&long_change(&target)) {
            Ok(_) => done.push(target),
            Err(e) => {
                refused = Some(e);
                break;
            }
        }
    }
    assert_eq!(refused, Some(GraphError::ChangeLogFull));
    assert!(done.len() > 100, "{}", done.len());
    let text = fs::read_to_string(t.path().join(CHANGES_PAGE)).unwrap();
    assert!(
        !text.contains("omitted"),
        "no marker block: nothing was dropped"
    );
    assert!(text.len() <= chat_graph_writer::MAX_PAGE_BYTES);
    // Every change that was answered as recorded is still there, and the refused one is not.
    for t in &done {
        assert!(text.contains(&format!("target:: {t}")), "{t}");
    }
    assert!(!text.contains(&format!("target:: tag.item-{}", done.len())));
    // Taking one back makes room again.
    w.undo_memory_change(&done[0], ChangeAction::Deleted)
        .unwrap();
    w.record_memory_change(&long_change(&format!("tag.item-{}", done.len())))
        .unwrap();
}

#[test]
fn an_overlay_that_cannot_be_read_shows_nothing_as_active() {
    let g = graph();
    assert!(!load(g.path(), A).items.is_empty());
    fs::create_dir_all(g.path().join("pages")).unwrap();
    fs::write(g.path().join(CHANGES_PAGE), [0xff, 0xfe, 0xfd, b'\n']).unwrap();
    let l = load(g.path(), A);
    assert!(l.overlay_unreadable);
    assert!(l.items.is_empty(), "fail closed");
}

fn current(ctx: &chat_graph_writer::GraphContext) -> &chat_graph_writer::ContextPage {
    ctx.pages
        .iter()
        .find(|p| p.relation == Relation::Current)
        .unwrap()
}

#[test]
fn a_deleted_item_does_not_reach_the_chat_context() {
    let g = tempfile::tempdir().unwrap();
    put(
        g.path(),
        "pages/Garden.md",
        "title:: Garden\n\n- Keyed secret fact\n  noevia-owned:: k-1\n  child note under keyed\n- Plain hand-written secret\n- Kept line about beans\n- See [[Memory changes]] and [[Other]]\n",
    );
    put(g.path(), "pages/Other.md", "title:: Other\n\n- Also kept\n");
    let w = GraphWriter::open(g.path()).unwrap();
    let l = load(g.path(), A);
    for needle in ["Keyed secret", "Plain hand-written secret"] {
        let id = l
            .items
            .iter()
            .find(|i| i.text.contains(needle))
            .unwrap()
            .id
            .clone();
        w.record_memory_change(&change(&id, ChangeAction::Deleted))
            .unwrap();
    }
    let reader = GraphReader::open(g.path()).unwrap();
    let cfg = LoadConfig {
        owner: A,
        scope: Target::Global,
        current_chat: None,
        max_item_chars: 2000,
    };
    let hidden = Hidden::of(&reader, &cfg).unwrap().unwrap();
    let target = ReadTarget::Page {
        name: "Garden".into(),
    };
    let hide = |p: &PageDump, b: &PageBlock| hidden.hides(p, b);
    let ctx = reader
        .read_context_hiding(&target, NOW, &ReadLimits::default(), Some(&hide))
        .unwrap();
    let all = format!("{ctx:?}");
    assert!(!all.contains("secret"), "{all}");
    assert!(!all.contains("child note under keyed"), "{all}");
    assert!(
        all.contains("Kept line about beans") && all.contains("Also kept"),
        "{all}"
    );
    // The log of what was hidden, and why, is not context either.
    assert!(!all.contains("asked to forget it"), "{all}");
    assert!(ctx.pages.iter().all(|p| p.name != "Memory changes"));
    // Without the filter the page is read as before (the reader itself is unchanged).
    let raw = reader
        .read_context(&target, NOW, &ReadLimits::default())
        .unwrap();
    assert!(format!("{:?}", current(&raw)).contains("secret"));
}

#[test]
fn no_overlay_means_no_filter() {
    let g = graph();
    let reader = GraphReader::open(g.path()).unwrap();
    let cfg = LoadConfig {
        owner: A,
        scope: Target::Global,
        current_chat: None,
        max_item_chars: 2000,
    };
    assert!(Hidden::of(&reader, &cfg).unwrap().is_none());
}

fn chat_text(root: &Path, page: &str) -> String {
    let reader = GraphReader::open(root).unwrap();
    let cfg = LoadConfig {
        owner: A,
        scope: Target::Global,
        current_chat: None,
        max_item_chars: 2000,
    };
    let hidden = Hidden::of(&reader, &cfg).unwrap().unwrap();
    let hide = |p: &PageDump, b: &PageBlock| hidden.hides(p, b);
    let ctx = reader
        .read_context_hiding(
            &ReadTarget::Page { name: page.into() },
            NOW,
            &ReadLimits::default(),
            Some(&hide),
        )
        .unwrap();
    format!("{ctx:?}")
}

fn record(w: &GraphWriter, target: &str, action: ChangeAction) {
    w.record_memory_change(&change(target, action)).unwrap();
}

// The reviewer's round-2 probe, adopted. Two pages each start a section with the same hand-written header bullet:
// the view shows ONE item "Notes" (the first), so deleting it must not take anything from the other page, and
// must not take the blocks nested under the header (the view does not show those).
#[test]
fn deleting_one_header_hides_only_the_block_the_view_shows() {
    let t = tempfile::tempdir().unwrap();
    put(
        t.path(),
        "pages/Garden.md",
        "title:: Garden\n\n- Notes\n  - tomatoes need full sun\n- See [[Kitchen]]\n",
    );
    put(
        t.path(),
        "pages/Kitchen.md",
        "title:: Kitchen\n\n- Notes\n  - the oven runs hot\n- Pantry is stocked\n",
    );
    let w = GraphWriter::open(t.path()).unwrap();
    let l = load(t.path(), A);
    let notes: Vec<_> = l.items.iter().filter(|i| i.text == "Notes").collect();
    assert_eq!(notes.len(), 1, "the view keeps one item for the same text");
    record(&w, &notes[0].id.clone(), ChangeAction::Deleted);
    for page in ["Garden", "Kitchen"] {
        let ctx = chat_text(t.path(), page);
        assert!(
            ctx.contains("Pantry is stocked"),
            "{page}: probe invalid {ctx}"
        );
        assert!(
            ctx.contains("oven runs hot"),
            "{page}: another page's child was hidden: {ctx}"
        );
        assert!(
            ctx.contains("tomatoes need full sun"),
            "{page}: a nested block was hidden: {ctx}"
        );
    }
    // The header itself is gone from the page the view item comes from (Garden sorts first), and only there.
    let garden = chat_text(t.path(), "Garden");
    let kitchen = chat_text(t.path(), "Kitchen");
    assert!(
        garden.contains(
            "name: \"Garden\", title: \"Garden\", user_blocks: [\"tomatoes need full sun\""
        ),
        "{garden}"
    );
    assert!(
        kitchen.contains("user_blocks: [\"Notes\\n- the oven runs hot\""),
        "{kitchen}"
    );
}

#[test]
fn a_superseded_item_does_not_reach_the_chat_context_either() {
    let g = tempfile::tempdir().unwrap();
    put(
        g.path(),
        "pages/Garden.md",
        "title:: Garden\n\n- Old frost date is May 1\n  noevia-owned:: fr-1\n- Kept watering note\n",
    );
    let w = GraphWriter::open(g.path()).unwrap();
    let id = load(g.path(), A)
        .items
        .iter()
        .find(|i| i.text.contains("frost"))
        .unwrap()
        .id
        .clone();
    record(&w, &id, ChangeAction::Superseded);
    let ctx = chat_text(g.path(), "Garden");
    assert!(!ctx.contains("frost date"), "{ctx}");
    assert!(ctx.contains("Kept watering note"), "{ctx}");
}

#[test]
fn only_the_canonical_overlay_changes_items_in_the_view_and_in_chat() {
    let t = tempfile::tempdir().unwrap();
    put(
        t.path(),
        "pages/Topic.md",
        "title:: Topic\n\n- Secret gamma fact\n  noevia-owned:: fg\n- Fact delta\n  noevia-owned:: fd\n",
    );
    let w = GraphWriter::open(t.path()).unwrap();
    let l = load(t.path(), A);
    let g = l
        .items
        .iter()
        .find(|i| i.text.contains("gamma"))
        .unwrap()
        .id
        .clone();
    let d = l
        .items
        .iter()
        .find(|i| i.text.contains("delta"))
        .unwrap()
        .id
        .clone();
    record(&w, &d, ChangeAction::Deleted);
    put(
        t.path(),
        "pages/Old changes.md",
        &format!("log-kind:: changes\n\n- x\n  target:: {g}\n  action:: deleted\n  reason:: by hand\n  by:: me\n  at:: {NOW}\n"),
    );
    let l = load(t.path(), A);
    let status = |id: &str| {
        l.items
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.status.clone())
    };
    assert_eq!(
        status(&g),
        Some(Status::Active),
        "a second change page is not an overlay"
    );
    assert!(matches!(status(&d), Some(Status::Deleted { .. })));
    assert!(
        chat_text(t.path(), "Topic").contains("Secret gamma"),
        "view and chat agree"
    );
    // The log pages are not memory: none of their blocks became items.
    assert!(l.items.iter().all(|i| !i.text.contains("target::")));
}

#[test]
fn an_overlay_page_without_changes_is_still_kept_out_of_chat_context() {
    let t = tempfile::tempdir().unwrap();
    put(
        t.path(),
        "pages/Topic.md",
        "title:: Topic\n\n- Fact one\n  noevia-owned:: f1\n- See [[Memory changes]]\n",
    );
    put(
        t.path(),
        CHANGES_PAGE,
        "title:: Memory changes\nlog-kind:: changes\n\n- hand-written reason text nobody should send to a model\n",
    );
    let ctx = chat_text(t.path(), "Topic");
    assert!(
        ctx.contains("Fact one") && !ctx.contains("hand-written reason"),
        "{ctx}"
    );
}

#[test]
fn a_hard_linked_overlay_fails_closed() {
    // What a crash in the first publish of the page can leave behind: the page under two names.
    let g = graph();
    let w = GraphWriter::open(g.path()).unwrap();
    let id = id_of(&load(g.path(), A), "metric units");
    record(&w, &id, ChangeAction::Deleted);
    fs::hard_link(
        g.path().join(CHANGES_PAGE),
        g.path().join("pages/Spare name.md"),
    )
    .unwrap();
    let l = load(g.path(), A);
    assert!(l.overlay_unreadable && l.items.is_empty());
    let reader = GraphReader::open(g.path()).unwrap();
    let cfg = LoadConfig {
        owner: A,
        scope: Target::Global,
        current_chat: None,
        max_item_chars: 2000,
    };
    assert!(Hidden::of(&reader, &cfg).is_err());
    // Removing the extra name is the whole repair.
    fs::remove_file(g.path().join("pages/Spare name.md")).unwrap();
    assert!(!load(g.path(), A).overlay_unreadable);
}

// The page cap counts the whole page: a block that fits exactly is recorded, one byte more is refused.
#[test]
fn the_page_cap_is_exact_at_the_edge() {
    const PROPS: &str = "title:: Memory changes\ntype:: memory-log\nlog-kind:: changes\n\n";
    const RESERVE: usize = 128; // the writer's marker reserve (OMIT_RESERVE)
    let one = change("tag.edge", ChangeAction::Deleted);
    // How many bytes this change adds to a page that already has its properties.
    let scratch = tempfile::tempdir().unwrap();
    put(scratch.path(), CHANGES_PAGE, PROPS);
    GraphWriter::open(scratch.path())
        .unwrap()
        .record_memory_change(&one)
        .unwrap();
    let block = fs::metadata(scratch.path().join(CHANGES_PAGE))
        .unwrap()
        .len() as usize
        - PROPS.len();
    let cap = chat_graph_writer::MAX_PAGE_BYTES - RESERVE;
    let page_of = |len: usize| {
        let mut s = String::from(PROPS);
        let mut lines = 0;
        while s.len() + 40 < len {
            s.push_str(&format!("- user line {lines:>25}\n"));
            lines += 1;
        }
        let pad = len - s.len() - 2;
        s.push_str(&format!("- {}\n", "y".repeat(pad - 1)));
        assert_eq!(s.len(), len);
        s
    };
    for (len, fits) in [(cap - block, true), (cap - block + 1, false)] {
        let g = tempfile::tempdir().unwrap();
        put(g.path(), CHANGES_PAGE, &page_of(len));
        let r = GraphWriter::open(g.path())
            .unwrap()
            .record_memory_change(&one);
        assert_eq!(
            r.is_ok(),
            fits,
            "page of {len} bytes (block {block}): {r:?}"
        );
        if !fits {
            assert_eq!(r, Err(GraphError::ChangeLogFull));
        }
    }
}
