#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Retrieval only: does the right item come back (and only items that should). Synthetic data only.
mod memory_support;
use chat_graph_writer::memory::*;
use memory_support::*;

fn run(v: &MemoryView, text: &str, kinds: Option<&[Kind]>, limit: usize) -> Vec<Hit> {
    let (c, s) = (caller(), settings());
    v.search(&Query {
        viewer: A,
        caller: &c,
        settings: &s,
        text,
        now_ms: NOW,
        limit,
        kinds,
    })
}

#[test]
fn lexical_retrieval_finds_the_matching_item_without_any_index() {
    let v = corpus();
    for (text, want) in [
        ("what units does Maren prefer", "p1"),
        ("where are the bees kept", "p2"),
        ("how long do tomato seedlings need grow light", "t1"),
        ("when does the compost heap turn", "t2"),
        ("lemon tree repotted", "j1"),
        ("watering before sunrise", "r1"),
        ("soil probe recalibration battery", "m1"),
    ] {
        assert_eq!(
            run(&v, text, None, 3).first().map(|h| h.id.as_str()),
            Some(want),
            "{text}"
        );
    }
}

#[test]
fn semantic_index_adds_recall_when_the_wording_differs_only_partly() {
    let mut v = corpus();
    v.reindex(A, Hashed::arc("m", 1), NOW);
    let hits = run(&v, "bees orchard", None, 3);
    assert_eq!(hits.first().map(|h| h.id.as_str()), Some("p2"));
    assert!(hits
        .first()
        .is_some_and(|h| h.relevance > 0.0 && h.relevance <= 1.0));
}

#[test]
fn kind_filter_limits_the_views() {
    let v = corpus();
    let p = run(&v, "Maren", Some(&[Kind::Personal]), 10);
    assert!(!p.is_empty() && p.iter().all(|h| h.kind == Kind::Personal));
    assert!(run(&v, "Maren", Some(&[Kind::Procedural]), 10).is_empty());
    for k in kinds() {
        // every filter returns only its own kind
        assert!(run(
            &v,
            "soil lemon bees tomato compost watering Maren",
            Some(&[k]),
            20
        )
        .iter()
        .all(|h| h.kind == k));
    }
}

#[test]
fn limit_zero_and_empty_questions_return_nothing() {
    let v = corpus();
    assert!(run(&v, "tomato", None, 0).is_empty());
    assert!(run(&v, "the of a", None, 5).is_empty(), "stop words only");
    assert!(run(&v, "", None, 5).is_empty());
}

#[test]
fn a_superseded_item_is_not_retrieved_beside_its_correction() {
    let mut v = corpus();
    let new = v
        .correct(A, "m1", "The soil probe needs recalibration monthly", NOW)
        .unwrap();
    let ids: Vec<_> = run(&v, "soil probe recalibration", None, 5)
        .into_iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(ids, vec![new]);
}
