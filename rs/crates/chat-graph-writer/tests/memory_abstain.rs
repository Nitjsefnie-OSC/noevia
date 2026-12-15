#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Abstention only: when memory does not support an answer, say so. Synthetic data only.
mod memory_support;
use chat_graph_writer::memory::*;
use chat_graph_writer::scope::{Caller, Settings, Target};
use memory_support::*;

fn ask_as(v: &MemoryView, viewer: &str, c: &Caller, s: &Settings, text: &str) -> Answer {
    let hits = v.search(&Query {
        viewer,
        caller: c,
        settings: s,
        text,
        now_ms: NOW,
        limit: 5,
        kinds: None,
    });
    answer(&hits, &AnswerConfig::default())
}

fn ask(v: &MemoryView, text: &str) -> Answer {
    ask_as(v, A, &caller(), &settings(), text)
}

#[test]
fn an_unrelated_question_abstains_with_no_evidence() {
    let v = corpus();
    for q in [
        "what is the boiler model",
        "capital of Norway",
        "who won the regatta",
    ] {
        assert_eq!(ask(&v, q), Answer::Abstain(Abstain::NoEvidence), "{q}");
    }
}

#[test]
fn a_question_only_partly_covered_abstains_with_low_confidence() {
    let v = corpus();
    // "tomato" is covered, the other three content words are not: 1/4 < 0.4
    assert_eq!(
        ask(&v, "tomato harvest yield forecast"),
        Answer::Abstain(Abstain::LowConfidence)
    );
}

#[test]
fn an_empty_memory_abstains() {
    assert_eq!(
        ask(&MemoryView::new(), "tomato seedlings"),
        Answer::Abstain(Abstain::NoEvidence)
    );
}

#[test]
fn forgotten_expired_and_foreign_facts_cannot_support_an_answer() {
    let mut v = corpus();
    v.forget(A, "p2", NOW).unwrap();
    v.set_expiry(A, "j1", Some(NOW - 1)).unwrap();
    assert_eq!(
        ask(&v, "where are the bees kept"),
        Answer::Abstain(Abstain::NoEvidence)
    );
    assert_eq!(
        ask(&v, "lemon tree repotted cold snap"),
        Answer::Abstain(Abstain::NoEvidence)
    );
    // account B asks A's question
    assert_eq!(
        ask_as(&v, B, &caller(), &settings(), "tomato seedlings grow light"),
        Answer::Abstain(Abstain::NoEvidence)
    );
}

#[test]
fn a_policy_denial_abstains_even_when_the_fact_exists() {
    let mut v = corpus();
    v.insert(item(
        "pj",
        A,
        Target::Project("proj-1".into()),
        Source::ProjectLog,
        "Pier depth is 90 cm",
        NOW,
    ))
    .unwrap();
    // free chat: project scope refused
    assert_eq!(ask(&v, "pier depth"), Answer::Abstain(Abstain::NoEvidence));
    // master switch off: everything refused
    let pc = Caller::project_chat("proj-1", "c");
    assert_eq!(
        ask_as(&v, A, &pc, &Settings::OFF, "pier depth"),
        Answer::Abstain(Abstain::NoEvidence)
    );
    // a tainted or temporary chat reads nothing
    let mut t = Caller::project_chat("proj-1", "c");
    t.tainted = true;
    assert_eq!(
        ask_as(&v, A, &t, &settings(), "pier depth"),
        Answer::Abstain(Abstain::NoEvidence)
    );
    let mut tmp = Caller::project_chat("proj-1", "c");
    tmp.temporary = true;
    assert_eq!(
        ask_as(&v, A, &tmp, &settings(), "pier depth"),
        Answer::Abstain(Abstain::NoEvidence)
    );
    // and the same fact is answered for the project's own chat, as a positive control
    assert!(matches!(
        ask_as(&v, A, &pc, &settings(), "pier depth"),
        Answer::Grounded { .. }
    ));
}
