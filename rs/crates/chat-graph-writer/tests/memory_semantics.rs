#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Memory view semantics: kind table, block round trip, provenance, correction, expiry, deletion, conflicts,
//! cross-account isolation, rollback of the index. Synthetic data only.
mod memory_support;
use chat_graph_writer::memory::*;
use chat_graph_writer::scope::Target;
use memory_support::*;

fn q<'a>(
    viewer: &'a str,
    c: &'a chat_graph_writer::scope::Caller,
    s: &'a chat_graph_writer::scope::Settings,
    text: &'a str,
) -> Query<'a> {
    Query {
        viewer,
        caller: c,
        settings: s,
        text,
        now_ms: NOW,
        limit: 10,
        kinds: None,
    }
}

#[test]
fn every_source_maps_to_exactly_one_of_the_seven_kinds() {
    let all = [
        Source::ChatPage,
        Source::PastChat,
        Source::Journal,
        Source::TopicPage,
        Source::Profile,
        Source::ProjectPage,
        Source::ProjectLog,
        Source::ToolLog,
        Source::CorrectionLog,
        Source::AccountMemory,
        Source::ProjectMemory,
        Source::MindItem,
        Source::MindFact,
        Source::MindMethod,
        Source::MindLesson,
        Source::Correction,
    ];
    let mut seen = std::collections::BTreeSet::new();
    for s in all {
        assert_eq!(Source::parse(s.as_str()), Some(s));
        seen.insert(kind_of(s));
    }
    assert_eq!(
        seen.len(),
        ALL_KINDS.len(),
        "each kind has at least one store"
    );
}

#[test]
fn a_block_round_trips_with_provenance_and_unknown_properties_are_ignored() {
    let mut it = item(
        "k1",
        A,
        Target::Project("proj-1".into()),
        Source::ProjectLog,
        "Use cedar for the north wall",
        NOW,
    )
    .with_subject("North Wall");
    it.expires_at_ms = Some(NOW + DAY);
    it.pinned = true;
    let text = render_block(&it);
    let back = parse_block(
        A,
        &Target::Project("proj-1".into()),
        Source::ProjectLog,
        &text,
        0,
    )
    .unwrap();
    assert_eq!(back, it);
    let with_extra = format!("{text}  collapsed:: true\n");
    assert_eq!(
        parse_block(
            A,
            &Target::Project("proj-1".into()),
            Source::ProjectLog,
            &with_extra,
            0
        )
        .unwrap(),
        it
    );
    // A user block with no mark gets a stable id from owner, scope, source and text.
    let u1 = parse_block(
        A,
        &Target::Global,
        Source::TopicPage,
        "- Bees swarm in May",
        7,
    )
    .unwrap();
    let u2 = parse_block(
        A,
        &Target::Global,
        Source::TopicPage,
        "- Bees swarm in May",
        9,
    )
    .unwrap();
    assert_eq!(u1.id, u2.id);
    assert_eq!(u1.prov.at_ms, 7);
    let other = parse_block(
        B,
        &Target::Global,
        Source::TopicPage,
        "- Bees swarm in May",
        7,
    )
    .unwrap();
    assert_ne!(u1.id, other.id, "the owner is part of the id");
}

#[test]
fn conflicting_facts_resolve_the_same_way_in_every_input_order() {
    // Same account, scope, kind (personal) and subject. The time decides; at equal time the smaller id.
    let facts = [
        global(
            "c-old",
            A,
            Source::AccountMemory,
            "The shed door is blue",
            NOW - 3 * DAY,
        )
        .with_subject("shed door"),
        global(
            "c-new",
            A,
            Source::AccountMemory,
            "The shed door is green",
            NOW - DAY,
        )
        .with_subject("shed door"),
        global(
            "c-tie",
            A,
            Source::Profile,
            "The shed door is red",
            NOW - DAY,
        )
        .with_subject("Shed Door"),
        global(
            "c-aaa",
            A,
            Source::Profile,
            "The shed door is grey",
            NOW - DAY,
        )
        .with_subject("shed door"),
        global(
            "free",
            A,
            Source::AccountMemory,
            "Ladders live in the barn",
            NOW,
        ),
        // project kind: at equal time the higher-ranked source wins, whatever the ids
        item(
            "pm",
            A,
            Target::Global,
            Source::ProjectMemory,
            "Pier depth is 90 cm",
            NOW - DAY,
        )
        .with_subject("pier"),
        item(
            "pp",
            A,
            Target::Global,
            Source::ProjectPage,
            "Pier depth is 80 cm",
            NOW - DAY,
        )
        .with_subject("pier"),
        item(
            "pa",
            A,
            Target::Global,
            Source::ProjectPage,
            "Pier depth is 70 cm",
            NOW - DAY,
        )
        .with_subject("pier"),
    ];
    let mut winners = Vec::new();
    for r in 0..facts.len() {
        for rev in [false, true] {
            let mut v: Vec<_> = facts.to_vec();
            v.rotate_left(r);
            if rev {
                v.reverse();
            }
            let ids: Vec<String> = resolve(v.iter()).iter().map(|i| i.id.clone()).collect();
            winners.push(ids);
        }
    }
    assert!(winners.windows(2).all(|w| w[0] == w[1]), "{winners:?}");
    assert_eq!(
        winners[0],
        vec!["c-aaa".to_owned(), "free".to_owned(), "pm".to_owned()]
    );
}

#[test]
fn facts_of_different_kinds_do_not_conflict_even_on_one_subject() {
    let a =
        global("k1", A, Source::TopicPage, "Door code is synthetic-1", NOW).with_subject("door");
    let b = global(
        "k2",
        A,
        Source::Profile,
        "Door code is synthetic-2",
        NOW - DAY,
    )
    .with_subject("door");
    assert_ne!(a.kind, b.kind);
    let ids: Vec<_> = resolve([&a, &b].into_iter())
        .iter()
        .map(|i| i.id.clone())
        .collect();
    assert_eq!(ids, ["k1", "k2"]);
}

#[test]
fn conflicts_do_not_cross_accounts_or_scopes() {
    let a =
        global("x1", A, Source::TopicPage, "Gate code is synthetic-1", NOW).with_subject("gate");
    let b = global(
        "x2",
        B,
        Source::TopicPage,
        "Gate code is synthetic-2",
        NOW - DAY,
    )
    .with_subject("gate");
    let p = item(
        "x3",
        A,
        Target::Project("p".into()),
        Source::ProjectLog,
        "Gate code is synthetic-3",
        NOW - 2 * DAY,
    )
    .with_subject("gate");
    let ids: Vec<_> = resolve([&a, &b, &p].into_iter())
        .iter()
        .map(|i| i.id.clone())
        .collect();
    assert_eq!(ids, ["x1", "x2", "x3"]);
}

#[test]
fn a_correction_supersedes_keeps_provenance_and_leaves_the_index() {
    let mut v = corpus();
    v.reindex(A, Hashed::arc("m1", 1), NOW);
    let new = v
        .correct(A, "t1", "Tomato seedlings need 16 hours of grow light", NOW)
        .unwrap();
    assert_eq!(
        v.get(A, "t1").unwrap().status,
        Status::Superseded { by: new.clone() }
    );
    let n = v.get(A, &new).unwrap();
    assert_eq!(n.prov.source, Source::Correction);
    assert_eq!(n.prov.owner, A);
    assert_eq!(
        n.kind,
        v.get(A, "t1").unwrap().kind,
        "a correction keeps the kind"
    );
    assert_eq!(v.has_vector(A, "t1"), (false, false));
    assert_eq!(v.has_vector(A, &new), (true, false));
    let (c, s) = (caller(), settings());
    let hits = v.search(&q(A, &c, &s, "tomato seedlings grow light hours"));
    assert_eq!(hits.first().map(|h| h.id.as_str()), Some(new.as_str()));
    assert!(hits.iter().all(|h| h.id != "t1"));
    assert_eq!(
        v.correct(A, "t1", "again", NOW),
        Err(MemoryError::NotActive)
    );
    assert_eq!(v.correct(A, &new, "  ", NOW), Err(MemoryError::Empty));
}

#[test]
fn an_expired_item_is_not_retrieved_and_sweep_drops_its_vector() {
    let mut v = corpus();
    v.reindex(A, Hashed::arc("m1", 1), NOW);
    v.set_expiry(A, "j1", Some(NOW - 1)).unwrap();
    let (c, s) = (caller(), settings());
    let hits = v.search(&q(A, &c, &s, "lemon tree repotted"));
    assert!(hits.is_empty(), "{hits:?}");
    assert_eq!(
        v.has_vector(A, "j1"),
        (true, false),
        "still indexed until the sweep"
    );
    assert_eq!(v.sweep(NOW), 1);
    assert_eq!(v.has_vector(A, "j1"), (false, false));
    v.set_expiry(A, "j1", None).unwrap();
    assert_eq!(
        v.search(&q(A, &c, &s, "lemon tree repotted"))
            .first()
            .map(|h| h.id.as_str()),
        Some("j1")
    );
}

#[test]
fn a_deleted_item_and_its_embedding_are_gone_from_retrieval() {
    let mut v = corpus();
    v.reindex(A, Hashed::arc("old", 1), NOW);
    v.reindex(A, Hashed::arc("new", 2), NOW); // "old" is now the preserved previous index
    assert_eq!(v.has_vector(A, "p2"), (true, true));
    let (c, s) = (caller(), settings());
    assert_eq!(
        v.search(&q(A, &c, &s, "bees orchard fence"))
            .first()
            .map(|h| h.id.as_str()),
        Some("p2")
    );
    assert_eq!(
        v.forget(A, "p2", NOW).unwrap(),
        2,
        "removed from the active and the previous slot"
    );
    assert_eq!(v.has_vector(A, "p2"), (false, false));
    assert!(v
        .search(&q(A, &c, &s, "bees orchard fence"))
        .iter()
        .all(|h| h.id != "p2"));
    let t = v.get(A, "p2").unwrap();
    assert!(
        t.text.is_empty() && t.subject.is_none(),
        "the tombstone holds no text"
    );
    assert_eq!(v.forget(A, "p2", NOW).unwrap(), 0, "idempotent");
    // rolling back must not bring the vector back
    v.rollback(A, NOW).unwrap();
    assert_eq!(v.has_vector(A, "p2"), (false, false));
    assert!(v
        .search(&q(A, &c, &s, "bees orchard fence"))
        .iter()
        .all(|h| h.id != "p2"));
    // a stale copy of the source cannot revive it
    let stale = global(
        "p2",
        A,
        Source::AccountMemory,
        "Maren keeps bees behind the orchard fence",
        NOW,
    );
    assert_eq!(v.insert(stale), Ok(false));
    assert!(v
        .search(&q(A, &c, &s, "bees orchard fence"))
        .iter()
        .all(|h| h.id != "p2"));
    assert!(render_block(v.get(A, "p2").unwrap()).contains("(forgotten)"));
}

#[test]
fn account_b_can_never_read_account_a() {
    let mut v = corpus();
    v.reindex(A, Hashed::arc("m1", 1), NOW);
    v.reindex(B, Hashed::arc("m1", 1), NOW);
    v.insert(global(
        "b1",
        B,
        Source::TopicPage,
        "Quince jam needs two lemons",
        NOW,
    ))
    .unwrap();
    let (c, s) = (caller(), settings());
    // every word of A's items, asked by B, finds nothing of A's
    for text in [
        "Maren prefers metric units",
        "bees orchard fence",
        "tomato seedlings grow light",
        "lemon tree repotted",
        "soil probe recalibration",
    ] {
        let hits = v.search(&q(B, &c, &s, text));
        assert!(hits.iter().all(|h| h.id == "b1"), "{text}: {hits:?}");
    }
    assert!(v.get(B, "p1").is_none(), "no read by id");
    assert_eq!(v.correct(B, "p1", "x", NOW), Err(MemoryError::NotFound));
    assert_eq!(v.forget(B, "p1", NOW), Err(MemoryError::NotFound));
    assert_eq!(v.set_expiry(B, "p1", Some(1)), Err(MemoryError::NotFound));
    assert!(v.get(A, "p1").is_some(), "and A's item is untouched");
    assert_eq!(v.get(A, "p1").unwrap().status, Status::Active);
    // B cannot claim A's id
    assert_eq!(
        v.insert(global("p1", B, Source::Profile, "mine now", NOW)),
        Err(MemoryError::IdTaken)
    );
    // B's index holds only B's vectors
    assert_eq!(v.index_state(B).2, 1);
    assert_eq!(v.has_vector(B, "p1"), (false, false));
}

#[test]
fn a_scope_the_gate_refuses_is_not_retrieved() {
    let mut v = corpus();
    v.insert(item(
        "pr1",
        A,
        Target::Project("proj-9".into()),
        Source::ProjectLog,
        "Pier depth is 90 cm",
        NOW,
    ))
    .unwrap();
    let s = settings();
    // a free chat cannot read a project scope
    assert!(v.search(&q(A, &caller(), &s, "pier depth")).is_empty());
    // the project's own chat can, and sees global too while include_global is on
    let pc = chat_graph_writer::scope::Caller::project_chat("proj-9", "chat-9");
    assert_eq!(v.search(&q(A, &pc, &s, "pier depth")).len(), 1);
    // another project's chat cannot
    let other = chat_graph_writer::scope::Caller::project_chat("proj-8", "chat-8");
    assert!(v.search(&q(A, &other, &s, "pier depth")).is_empty());
    // master off denies everything
    let off = chat_graph_writer::scope::Settings::OFF;
    assert!(v.search(&q(A, &pc, &off, "pier depth")).is_empty());
}

#[test]
fn the_previous_index_is_preserved_and_rollback_restores_it_and_can_be_undone() {
    let mut v = corpus();
    let n1 = v.reindex(A, Hashed::arc("model-1", 1), NOW);
    let n2 = v.reindex(A, Hashed::arc("model-2", 2), NOW);
    assert_eq!((n1, n2), (7, 7));
    assert_eq!(
        v.index_state(A),
        (Some("model-2".into()), Some("model-1".into()), 7, 7)
    );
    // an item added after the previous index was built
    v.insert(global(
        "late",
        A,
        Source::TopicPage,
        "Frost date is late April",
        NOW,
    ))
    .unwrap();
    assert_eq!(v.index_state(A).2, 8);
    assert_eq!(
        v.index_state(A).3,
        7,
        "the preserved slot is not touched by new items"
    );
    v.rollback(A, NOW).unwrap();
    assert_eq!(
        v.index_state(A),
        (Some("model-1".into()), Some("model-2".into()), 8, 8)
    );
    let (c, s) = (caller(), settings());
    assert_eq!(
        v.search(&q(A, &c, &s, "frost date april"))
            .first()
            .map(|h| h.id.as_str()),
        Some("late")
    );
    v.rollback(A, NOW).unwrap(); // undo
    assert_eq!(v.index_state(A).0.as_deref(), Some("model-2"));
    // nothing to go back to for an account that never reindexed
    assert_eq!(v.rollback(B, NOW), Err(MemoryError::NoPreviousIndex));
    let mut fresh = corpus();
    fresh.reindex(A, Hashed::arc("only", 1), NOW);
    assert_eq!(fresh.rollback(A, NOW), Err(MemoryError::NoPreviousIndex));
}
