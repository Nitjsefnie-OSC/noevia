#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Ranking only: the order of what is retrieved. Synthetic data only.
mod memory_support;
use chat_graph_writer::memory::*;
use memory_support::*;

fn ids(v: &MemoryView, text: &str) -> Vec<String> {
    let (c, s) = (caller(), settings());
    v.search(&Query {
        viewer: A,
        caller: &c,
        settings: &s,
        text,
        now_ms: NOW,
        limit: 10,
        kinds: None,
    })
    .into_iter()
    .map(|h| h.id)
    .collect()
}

#[test]
fn a_fuller_match_ranks_above_a_partial_one() {
    let mut v = MemoryView::new();
    v.insert(global(
        "full",
        A,
        Source::TopicPage,
        "Hive inspection happens every ten days",
        NOW,
    ))
    .unwrap();
    v.insert(global(
        "part",
        A,
        Source::TopicPage,
        "Hive paint is white",
        NOW,
    ))
    .unwrap();
    assert_eq!(ids(&v, "hive inspection every ten days"), ["full", "part"]);
}

#[test]
fn newer_beats_older_at_equal_relevance_and_pinned_beats_unpinned() {
    let mut v = MemoryView::new();
    v.insert(global(
        "old",
        A,
        Source::TopicPage,
        "Rain barrel capacity is large",
        NOW - 700 * DAY,
    ))
    .unwrap();
    v.insert(global(
        "new",
        A,
        Source::TopicPage,
        "Rain barrel capacity is large",
        NOW - DAY,
    ))
    .unwrap_or(false);
    // identical text from the same owner and scope has the same derived id only when built by the parser,
    // so these two ids stay distinct items.
    assert_eq!(ids(&v, "rain barrel capacity"), ["new", "old"]);
    let mut pinned = global(
        "pin",
        A,
        Source::TopicPage,
        "Rain barrel capacity is large",
        NOW - 700 * DAY,
    );
    pinned.pinned = true;
    v.insert(pinned).unwrap();
    // pin (x1.25) outweighs two years of age here? 700 days: factor 0.343 vs 0.997, so no: age wins
    assert_eq!(
        ids(&v, "rain barrel capacity").first().map(String::as_str),
        Some("new")
    );
    let mut pinned_new = global(
        "pin2",
        A,
        Source::TopicPage,
        "Rain barrel capacity is large",
        NOW - DAY,
    );
    pinned_new.pinned = true;
    v.insert(pinned_new).unwrap();
    assert_eq!(
        ids(&v, "rain barrel capacity").first().map(String::as_str),
        Some("pin2")
    );
}

#[test]
fn ties_break_by_id_so_the_order_is_stable() {
    let mut v = MemoryView::new();
    for id in ["b", "c", "a"] {
        v.insert(global(
            id,
            A,
            Source::TopicPage,
            "Seed tray is on the shelf",
            NOW,
        ))
        .unwrap();
    }
    for _ in 0..5 {
        assert_eq!(ids(&v, "seed tray shelf"), ["a", "b", "c"]);
    }
}

#[test]
fn ranking_is_the_same_whatever_order_items_were_loaded_in() {
    let make = |rev: bool| {
        let mut items = vec![
            global(
                "i1",
                A,
                Source::TopicPage,
                "Frost cloth covers the beans",
                NOW - 3 * DAY,
            ),
            global(
                "i2",
                A,
                Source::Journal,
                "Beans sprouted under frost cloth",
                NOW - DAY,
            ),
            global(
                "i3",
                A,
                Source::TopicPage,
                "Beans like warm soil",
                NOW - 9 * DAY,
            ),
        ];
        if rev {
            items.reverse();
        }
        let mut v = MemoryView::new();
        for i in items {
            v.insert(i).unwrap();
        }
        v.reindex(A, Hashed::arc("m", 3), NOW);
        v
    };
    assert_eq!(
        ids(&make(false), "beans frost cloth"),
        ids(&make(true), "beans frost cloth")
    );
}

#[test]
fn scores_are_ordered_and_bounded() {
    let v = corpus();
    let (c, s) = (caller(), settings());
    let hits = v.search(&Query {
        viewer: A,
        caller: &c,
        settings: &s,
        text: "Maren lemon tomato bees",
        now_ms: NOW,
        limit: 10,
        kinds: None,
    });
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score));
    assert!(hits
        .iter()
        .all(|h| h.score > 0.0 && h.score <= 1.25 && h.relevance <= 1.0));
}
