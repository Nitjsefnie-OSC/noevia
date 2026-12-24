//! noevia#4498: a reply the server saves itself keeps its note and the time to its first word, as the web client
//! saves them, so a reload or a second tab shows what the tab that watched it showed.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use chat_turn::record::TurnRecord;
use js_json::wtf16;

const FIRST: &str = r#"{"type":"telemetry","phase":"streaming","timeToFirstToken":0.42}"#;
const THOUGHT: &str = r#"{"type":"reasoning","text":"QA thinking"}"#;
const NOTE: &str = r#"{"type":"warning","text":"Thinking reached its budget."}"#;
const ANSWER: &str = r#"{"type":"delta","text":"QA answer"}"#;
const USAGE: &str =
    r#"{"type":"usage","completionTokens":18,"tokensPerSecond":41.2,"timeToFirstToken":0.42}"#;

fn replay(events: &[&str]) -> TurnRecord {
    let mut record = TurnRecord::at(0);
    for e in events {
        record.observe(&wtf16::parse(e).unwrap());
    }
    record
}

fn saved(events: &[&str]) -> String {
    wtf16::stringify(&replay(events).assistant_entry().expect("an entry")).unwrap()
}

#[test]
fn a_finished_reply_keeps_its_note_and_first_word_time() {
    assert_eq!(
        saved(&[FIRST, THOUGHT, NOTE, ANSWER, USAGE]),
        r#"{"role":"assistant","content":"QA answer","reasoning":"QA thinking","stats":{"completionTokens":18,"tokensPerSecond":41.2,"elapsedMs":0,"firstTokenSeconds":0.42},"warning":"Thinking reached its budget."}"#
    );
}

#[test]
fn the_time_is_kept_when_no_usage_came_and_a_null_does_not_erase_it() {
    let stats = r#""stats":{"firstTokenSeconds":0.42}"#;
    assert!(saved(&[FIRST, ANSWER]).contains(stats));
    let unknown = r#"{"type":"telemetry","phase":"complete","timeToFirstToken":null}"#;
    assert!(saved(&[FIRST, ANSWER, unknown]).contains(stats));
}

#[test]
fn the_last_note_wins_and_nothing_is_invented() {
    let later = r#"{"type":"warning","text":"Later."}"#;
    assert!(saved(&[NOTE, ANSWER, later]).contains(r#""warning":"Later.""#));
    assert_eq!(
        saved(&[ANSWER, r#"{"type":"warning"}"#]),
        r#"{"role":"assistant","content":"QA answer"}"#
    );
    // A reply that kept nothing is only the Stopped placeholder.
    assert!(!saved(&[NOTE]).contains("warning"));
}

#[test]
fn a_reply_cut_off_partway_keeps_them_too() {
    let entry = replay(&[FIRST, NOTE, ANSWER]).partial_entry().unwrap();
    assert_eq!(
        wtf16::stringify(&entry).unwrap(),
        r#"{"role":"assistant","content":"QA answer","stats":{"firstTokenSeconds":0.42},"warning":"Thinking reached its budget.","interrupted":true}"#
    );
}
