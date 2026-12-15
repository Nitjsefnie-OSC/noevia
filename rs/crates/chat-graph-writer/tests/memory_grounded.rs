#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Grounded answers only: an answer uses and cites retrieved memory, and nothing else. Synthetic data only.
mod memory_support;
use chat_graph_writer::memory::*;
use memory_support::*;

fn ask(v: &MemoryView, text: &str) -> (Vec<Hit>, Answer) {
    let (c, s) = (caller(), settings());
    let hits = v.search(&Query {
        viewer: A,
        caller: &c,
        settings: &s,
        text,
        now_ms: NOW,
        limit: 5,
        kinds: None,
    });
    let a = answer(&hits, &AnswerConfig::default());
    (hits, a)
}

#[test]
fn the_answer_is_the_cited_items_own_text() {
    let v = corpus();
    let (_, a) = ask(&v, "how long do tomato seedlings need grow light");
    let Answer::Grounded { text, citations } = a else {
        panic!("expected a grounded answer")
    };
    assert_eq!(citations, ["t1"]);
    assert_eq!(text, v.get(A, "t1").unwrap().text);
}

#[test]
fn every_citation_resolves_to_a_live_item_of_the_asker() {
    let v = corpus();
    for q in [
        "where are the bees kept",
        "units Maren prefer",
        "watering before sunrise",
    ] {
        let (hits, a) = ask(&v, q);
        let Answer::Grounded { text, citations } = a else {
            panic!("{q}")
        };
        assert!(!citations.is_empty());
        for c in &citations {
            let it = v.get(A, c).unwrap();
            assert_eq!(it.status, Status::Active);
            assert!(text.contains(&it.text));
            assert!(hits.iter().any(|h| &h.id == c));
        }
        // no text beyond the cited items' text
        let joined = citations
            .iter()
            .map(|c| v.get(A, c).unwrap().text.clone())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(text, joined);
    }
}

#[test]
fn a_corrected_fact_is_answered_with_the_correction_and_cites_it() {
    let mut v = corpus();
    let new = v
        .correct(A, "t2", "Compost heap turns every Sunday", NOW)
        .unwrap();
    let (_, a) = ask(&v, "when does the compost heap turn");
    assert_eq!(
        a,
        Answer::Grounded {
            text: "Compost heap turns every Sunday".into(),
            citations: vec![new]
        }
    );
}

#[test]
fn a_forgotten_fact_is_never_in_an_answer() {
    let mut v = corpus();
    v.forget(A, "p2", NOW).unwrap();
    let (_, a) = ask(&v, "where are the bees kept");
    assert!(
        !matches!(&a, Answer::Grounded { text, .. } if text.contains("bees")),
        "{a:?}"
    );
}

#[test]
fn at_most_the_configured_number_of_items_is_cited() {
    let mut v = MemoryView::new();
    for n in 0..6 {
        v.insert(global(
            &format!("w{n}"),
            A,
            Source::TopicPage,
            "Watering can holds nine litres",
            NOW - n * DAY,
        ))
        .unwrap();
    }
    let (_, a) = ask(&v, "watering can litres");
    let Answer::Grounded { citations, .. } = a else {
        panic!()
    };
    assert_eq!(citations.len(), 3);
}
