//! noevia#4607: a question of the coding agent holds all changes of its call and says what is cut
//! or missing. Made-up calls through the real session, its real journal and the task's view.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use code_harness::changes::{MAX_CHANGES, MAX_CHANGES_TEXT, MAX_CHANGE_PATH, MAX_CHANGE_TEXT};
use code_harness::session::{Ended, Host, Session, Task, MAX_TEXT};
use js_json::{wtf16, JValue};
use server_projects::task_journals::{self as journals, Loaded};
use server_projects::task_store::{NewJob, Options as StoreOptions, Store};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const TASK: &str = "00000000-0000-4000-8000-0000000000cc";

/// Writes the events to a real journal; every question is allowed.
struct JournalHost {
    store: Store,
    asked: Mutex<Vec<JValue>>,
}

impl Host for JournalHost {
    fn event(&self, kind: &str, data: JValue) -> Result<(), String> {
        self.store
            .append(TASK, kind, data)
            .map(|_| ())
            .map_err(|e| e.message)
    }
    fn ask_approval(&self, request: &JValue, _ended: &Arc<Ended>) -> String {
        self.asked.lock().unwrap().push(request.clone());
        "approve".into()
    }
    fn contains(&self, _path: &JValue) -> Option<bool> {
        Some(true)
    }
    fn root(&self) -> Option<String> {
        Some("/ws".into())
    }
    fn log(&self, _entry: JValue) {}
    fn now(&self) -> f64 {
        0.0
    }
    fn halt(&self) {}
}

fn s(t: &str) -> JValue {
    JValue::Str(t.into())
}

fn text(v: &JValue) -> String {
    wtf16::stringify(v).unwrap()
}

fn diff(path: &str, old: JValue, new: &str) -> JValue {
    JValue::obj([
        ("type", s("diff")),
        ("path", s(path)),
        ("oldText", old),
        ("newText", s(new)),
    ])
}

fn store_at(dir: &std::path::Path) -> Store {
    let store = Store::with(
        dir,
        StoreOptions {
            kinds: Some(vec!["code".into()]),
            durable: false,
            retain_ms: 14.0 * 86_400_000.0,
            max_jobs: 50,
        },
        Box::new(|| 5000.0),
        Box::new(|| TASK.to_string()),
    );
    store
        .create(NewJob {
            kind: "code",
            project_id: Some("qa-project"),
            parent_id: None,
            capabilities: &["edit_file".to_string()],
        })
        .unwrap();
    store
}

fn journal_file(dir: &std::path::Path) -> PathBuf {
    dir.join("jobs").join(format!("{TASK}.jsonl"))
}

/// A session whose events go to a real journal in `dir`.
fn session_in(dir: &std::path::Path) -> (Arc<JournalHost>, Session) {
    let host = Arc::new(JournalHost {
        store: store_at(dir),
        asked: Mutex::new(Vec::new()),
    });
    let session = Session::new(
        host.clone(),
        Task {
            task_id: TASK.into(),
            capabilities: vec!["edit_file".into()],
            domains: Vec::new(),
            harness: "opencode".into(),
            model: JValue::Null,
            workspace_path: "/ws".into(),
            guarded: false,
        },
    );
    (host, session)
}

/// One edit call with this `content`: the question as the person's card has it. It is the same one
/// in the journal, the task still reads as waiting from that journal, and its view gives the card on
/// whole.
fn question(content: JValue) -> JValue {
    let dir = tempfile::tempdir().unwrap();
    let (host, session) = session_in(dir.path());
    let option = |id: &str| JValue::obj([("optionId", s(id)), ("kind", s(id)), ("name", s("QA"))]);
    let answer = session
        .request_permission(&JValue::obj([
            (
                "toolCall",
                JValue::obj([
                    ("toolCallId", s("c1")),
                    ("kind", s("edit")),
                    ("title", s("QA edit")),
                    ("content", content),
                ]),
            ),
            (
                "options",
                JValue::Arr(vec![option("allow_once"), option("reject_once")]),
            ),
        ]))
        .unwrap();
    assert!(text(&answer).contains("allow_once"));
    let asked = host.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    let raw = std::fs::read_to_string(journal_file(dir.path())).unwrap();
    let rows: Vec<&str> = raw.lines().collect();
    let at = rows
        .iter()
        .position(|l| l.contains(r#""type":"approval.requested""#))
        .unwrap();
    let row = wtf16::parse(rows[at]).unwrap();
    assert_eq!(text(row.get("data")), text(&asked[0]), "the journal's row");
    // The journal as it was while the person was being asked.
    std::fs::write(
        journal_file(dir.path()),
        format!("{}\n", rows[..=at].join("\n")),
    )
    .unwrap();
    let Loaded::Job(job) = journals::load(&journal_file(dir.path()), TASK) else {
        panic!("the journal does not read")
    };
    let view = journals::code_view(&job, &asked[0]);
    assert_eq!(view.get("status").as_str(), Some("waiting_approval"));
    assert_eq!(text(view.get("approval")), text(&asked[0]), "the view");
    asked[0].clone()
}

fn changes(q: &JValue) -> Vec<JValue> {
    match q.get("changes") {
        JValue::Arr(c) => c.clone(),
        other => panic!("no changes: {other:?}"),
    }
}

fn total(q: &JValue) -> f64 {
    q.get("changesTotal").as_num().expect("changesTotal")
}

fn units(v: &JValue) -> usize {
    v.as_str().map_or(0, wtf16::len)
}

fn cuts(c: &JValue) -> (bool, bool) {
    (
        c.get("oldCut").as_bool().unwrap(),
        c.get("newCut").as_bool().unwrap(),
    )
}

/// The reader's rule in `code_harness::changes`.
fn whole(q: &JValue) -> bool {
    let c = changes(q);
    c.len() as f64 == total(q) && c.iter().all(|x| cuts(x) == (false, false))
}

#[test]
fn a_text_over_the_old_limit_is_whole_and_the_old_diff_stays_as_it_was() {
    for n in [MAX_TEXT, MAX_TEXT + 1] {
        let (old, new) = ("o".repeat(n), "n".repeat(n));
        let q = question(JValue::Arr(vec![diff("/ws/a.txt", s(&old), &new)]));
        assert_eq!(
            text(q.get("changes")),
            text(&JValue::Arr(vec![JValue::obj([
                ("path", s("/ws/a.txt")),
                ("oldText", s(&old)),
                ("newText", s(&new)),
                ("oldCut", JValue::Bool(false)),
                ("newCut", JValue::Bool(false)),
            ])])),
            "{n}"
        );
        assert!(whole(&q));
        // What older pages read: the first 4,000 characters, and no other field.
        assert_eq!(
            text(q.get("diff")),
            text(&JValue::obj([
                ("path", s("/ws/a.txt")),
                ("oldText", s(&old[..MAX_TEXT])),
                ("newText", s(&new[..MAX_TEXT])),
            ]))
        );
    }
}

#[test]
fn a_text_at_the_limit_is_whole_and_one_more_is_cut_and_says_so() {
    let at = "x".repeat(MAX_CHANGE_TEXT);
    let over = "x".repeat(MAX_CHANGE_TEXT + 1);
    for (old, new, want) in [
        (&at, &at, (false, false)),
        (&over, &at, (true, false)),
        (&at, &over, (false, true)),
        (&over, &over, (true, true)),
    ] {
        let q = question(JValue::Arr(vec![diff("/ws/a.txt", s(old), new)]));
        let c = changes(&q);
        assert_eq!(cuts(&c[0]), want);
        assert_eq!(units(c[0].get("oldText")), MAX_CHANGE_TEXT);
        assert_eq!(units(c[0].get("newText")), MAX_CHANGE_TEXT);
        assert_eq!(whole(&q), want == (false, false));
    }
}

#[test]
fn a_call_with_two_files_shows_both_in_order() {
    let q = question(JValue::Arr(vec![
        diff("/ws/b.txt", s("b1"), "b2"),
        diff("/ws/a.txt", JValue::Null, "new file"),
    ]));
    assert_eq!(
        text(q.get("changes")),
        concat!(
            r#"[{"path":"/ws/b.txt","oldText":"b1","newText":"b2","oldCut":false,"newCut":false},"#,
            r#"{"path":"/ws/a.txt","oldText":null,"newText":"new file","oldCut":false,"newCut":false}]"#
        )
    );
    assert_eq!(total(&q), 2.0);
    assert!(whole(&q), "a null oldText is not cut: nothing is missing (new file or an overwrite)");
    assert_eq!(q.get("diff").get("path").as_str(), Some("/ws/b.txt"));
}

#[test]
fn two_changes_to_one_file_are_two_changes() {
    let q = question(JValue::Arr(vec![
        diff("/ws/a.txt", s("one"), "1"),
        diff("/ws/a.txt", s("two"), "2"),
    ]));
    let c = changes(&q);
    assert_eq!((c.len(), total(&q)), (2, 2.0));
    assert_eq!(c[0].get("oldText").as_str(), Some("one"));
    assert_eq!(c[1].get("oldText").as_str(), Some("two"));
    assert_eq!(c[1].get("path").as_str(), Some("/ws/a.txt"));
}

#[test]
fn more_changes_than_the_list_takes_are_counted() {
    for (n, listed) in [(MAX_CHANGES, MAX_CHANGES), (MAX_CHANGES + 1, MAX_CHANGES)] {
        let q = question(JValue::Arr(
            (0..n)
                .map(|i| diff(&format!("/ws/{i}.txt"), s("a"), "b"))
                .collect(),
        ));
        assert_eq!((changes(&q).len(), total(&q)), (listed, n as f64));
        assert_eq!(whole(&q), n == listed);
    }
}

#[test]
fn a_call_over_the_whole_limit_marks_every_change_that_is_not_there() {
    let big = "x".repeat(MAX_CHANGE_TEXT);
    let q = question(JValue::Arr(
        (0..5)
            .map(|i| diff(&format!("/ws/{i}"), s(&big), &big))
            .collect(),
    ));
    let c = changes(&q);
    assert_eq!((c.len(), total(&q)), (5, 5.0));
    // Two of 128 Ki and their paths leave the second a little short; the rest finds no room.
    assert_eq!(cuts(&c[0]), (false, false));
    assert_eq!(cuts(&c[1]), (false, true));
    let none = r#"{"path":null,"oldText":null,"newText":null,"oldCut":true,"newCut":true}"#;
    for late in &c[2..] {
        assert_eq!(text(late), none);
    }
    let kept: usize = c
        .iter()
        .flat_map(|x| ["path", "oldText", "newText"].map(|k| units(x.get(k))))
        .sum();
    assert_eq!(kept, MAX_CHANGES_TEXT, "all of the room, and no more");
    assert!(!whole(&q));
}

#[test]
fn the_worst_text_keeps_the_line_small() {
    // Six bytes a character in JSON, in every change the list takes.
    let worst = "\u{1}".repeat(MAX_CHANGE_TEXT * 2);
    let q = question(JValue::Arr(
        (0..MAX_CHANGES + 5)
            .map(|i| diff(&format!("/ws/{i}"), s(&worst), &worst))
            .collect(),
    ));
    let line = text(q.get("changes")).len();
    assert!(line < 1_600 * 1024, "{line}");
    assert_eq!(total(&q), (MAX_CHANGES + 5) as f64);
}

#[test]
fn what_is_no_change_that_can_be_shown_counts_and_is_marked() {
    let none = r#"{"path":null,"oldText":null,"newText":null,"oldCut":true,"newCut":true}"#;
    let raw = |t: &str| wtf16::parse(t).unwrap();
    let long = "p".repeat(MAX_CHANGE_PATH + 1);
    for odd in [
        raw(r#"{"type":"diff","oldText":"a","newText":"b"}"#),
        raw(r#"{"type":"diff","path":"","oldText":"a","newText":"b"}"#),
        raw(r#"{"type":"diff","path":7,"oldText":"a","newText":"b"}"#),
        raw(r#"{"type":"content","content":{"type":"text","text":"QA"}}"#),
        raw(r#"{"type":"terminal","path":"/ws/a.txt","newText":"b"}"#),
        raw("null"),
        raw("5"),
        diff(&long, s("a"), "b"),
    ] {
        let q = question(JValue::Arr(vec![
            odd.clone(),
            diff("/ws/a.txt", s("a"), "b"),
        ]));
        let c = changes(&q);
        assert_eq!((c.len(), total(&q)), (2, 2.0), "{odd:?}");
        assert_eq!(text(&c[0]), none, "{odd:?}");
        assert_eq!(c[1].get("path").as_str(), Some("/ws/a.txt"));
        assert!(!whole(&q));
    }
    // The longest path that is shown.
    let q = question(JValue::Arr(vec![diff(&long[1..], s("a"), "b")]));
    assert!(whole(&q));
    // Content that is not a list is one change; no content is none.
    let q = question(raw(r#"{"text":"QA"}"#));
    assert_eq!(
        (text(q.get("changes")), total(&q)),
        (format!("[{none}]"), 1.0)
    );
    let q = question(JValue::Null);
    assert_eq!(
        (text(q.get("changes")).as_str(), total(&q)),
        ("[]", 0.0),
        "the call named no change at all"
    );
}

#[test]
fn a_text_that_is_no_text_is_marked_on_its_own_side() {
    for (block, want) in [
        (
            r#"{"type":"diff","path":"/ws/a","oldText":7,"newText":"b"}"#,
            (true, false),
        ),
        (
            r#"{"type":"diff","path":"/ws/a","oldText":"a"}"#,
            (false, true),
        ),
        (
            r#"{"type":"diff","path":"/ws/a","oldText":"a","newText":null}"#,
            (false, true),
        ),
        (
            r#"{"type":"diff","path":"/ws/a","newText":"b"}"#,
            (false, false),
        ),
        (
            r#"{"type":"diff","path":"/ws/a","oldText":"","newText":""}"#,
            (false, false),
        ),
    ] {
        let q = question(JValue::Arr(vec![wtf16::parse(block).unwrap()]));
        let c = changes(&q);
        assert_eq!(cuts(&c[0]), want, "{block}");
        assert_eq!(c[0].get("path").as_str(), Some("/ws/a"));
    }
}

#[test]
fn an_emoji_at_the_cut_is_halved_as_the_page_counts_and_says_so() {
    // The emoji is two UTF-16 units: whole at the limit, its first half when it starts on the last.
    let fits = format!("{}\u{1F600}", "x".repeat(MAX_CHANGE_TEXT - 2));
    let over = format!("{}\u{1F600}", "x".repeat(MAX_CHANGE_TEXT - 1));
    let q = question(JValue::Arr(vec![diff("/ws/a.txt", s(&fits), &over)]));
    let c = changes(&q);
    assert_eq!(cuts(&c[0]), (false, true));
    assert_eq!(c[0].get("oldText").as_str(), Some(fits.as_str()));
    let new = c[0].get("newText").as_str().unwrap();
    assert_eq!(wtf16::len(new), MAX_CHANGE_TEXT);
    assert_eq!(
        new.chars().last().and_then(wtf16::lone_unit),
        Some(0xD83D),
        "the pair's first half, as JavaScript's slice leaves it"
    );
    // The journal and the view hold it too (`question` compares them).
    assert!(text(&c[0]).contains(r"\ud83d"));
}

#[test]
fn a_journal_without_the_fields_still_reads() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_at(dir.path());
    let old = wtf16::parse(
        r#"{"taskId":"t","action":"edit_file","title":"QA","kind":"edit","command":"","paths":["/ws/a"],"reason":"QA","arguments":null,"diff":{"path":"/ws/a","oldText":"a","newText":"b"}}"#,
    )
    .unwrap();
    store
        .append(TASK, "approval.requested", old.clone())
        .unwrap();
    let Loaded::Job(job) = journals::load(&journal_file(dir.path()), TASK) else {
        panic!("the old journal does not read")
    };
    let view = journals::code_view(&job, &old);
    assert_eq!(view.get("status").as_str(), Some("waiting_approval"));
    assert_eq!(text(view.get("approval")), text(&old));
}

/// What a call changed goes into the journal in two numbers when it ends (noevia#4629), and the task's `work` reads them there. A call that failed, or sent no
/// change, has neither.
#[test]
fn the_session_writes_files_and_lines_of_a_finished_call_into_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let (_host, session) = session_in(dir.path());
    let update = |id: &str, kind: &str, status: &str, content: JValue| {
        session
            .session_update(&JValue::obj([
                ("sessionUpdate", s(kind)),
                ("toolCallId", s(id)),
                ("kind", s("edit")),
                ("title", s("QA edit")),
                ("status", s(status)),
                ("content", content),
            ]))
            .unwrap();
    };
    let two = || {
        JValue::Arr(vec![
            diff("/ws/a.txt", s("one\ntwo\n"), "one\n2\n"),
            diff("/ws/b.txt", JValue::Null, "new\nfile\n"),
        ])
    };
    let none = || JValue::Arr(Vec::new());
    // With the end; with the start only; failed; no change at all.
    update("c1", "tool_call", "in_progress", none());
    update("c1", "tool_call_update", "completed", two());
    update("c2", "tool_call", "in_progress", two());
    update("c2", "tool_call_update", "completed", none());
    update("c3", "tool_call", "in_progress", two());
    update("c3", "tool_call_update", "failed", none());
    update("c4", "tool_call", "in_progress", none());
    update("c4", "tool_call_update", "completed", none());
    let raw = std::fs::read_to_string(journal_file(dir.path())).unwrap();
    let numbers: Vec<(String, Option<f64>, Option<f64>)> = raw
        .lines()
        .map(|l| wtf16::parse(l).unwrap())
        .filter(|r| r.get("type").as_str() == Some("tool.completed"))
        .map(|r| {
            let d = r.get("data");
            (
                d.get("id").as_str().unwrap().to_string(),
                d.get("files").as_num(),
                d.get("lines").as_num(),
            )
        })
        .collect();
    let row = |id: &str, files, lines| (id.to_string(), files, lines);
    assert_eq!(
        numbers,
        [
            row("c1", Some(2.0), Some(4.0)),
            row("c2", Some(2.0), Some(4.0)),
            row("c3", None, None),
            row("c4", None, None),
        ]
    );
    let Loaded::Job(job) = journals::load(&journal_file(dir.path()), TASK) else {
        panic!("the journal does not read")
    };
    let work = text(&journals::work_view(&job));
    assert_eq!(work.matches(r#""files":2,"lines":4"#).count(), 2, "{work}");
}
