//! sbstndalton/noevia#4089: the session follows the person's Always / Ask / Never profile when it
//! decides a permission request and a file call, reads it again at each request, and never
//! becomes more permissive when the profile cannot be read.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use code_actions::policy::{Known, Profile};
use code_harness::session::{Ended, Host, Session, Task};
use js_json::{wtf16, JValue};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

struct PolicyHost {
    asked: Mutex<Vec<JValue>>,
    answers: Mutex<VecDeque<String>>,
    logs: Mutex<Vec<JValue>>,
    policy: Mutex<Known>,
}

impl PolicyHost {
    fn new(rows: &[(&str, &str)], answers: &[&str]) -> Arc<PolicyHost> {
        Arc::new(PolicyHost {
            asked: Mutex::new(Vec::new()),
            answers: Mutex::new(answers.iter().map(|a| (*a).to_string()).collect()),
            logs: Mutex::new(Vec::new()),
            policy: Mutex::new(Known::Profile(Profile::from_rows(rows.iter().copied()))),
        })
    }
    fn set(&self, rows: &[(&str, &str)]) {
        *self.policy.lock().unwrap() = Known::Profile(Profile::from_rows(rows.iter().copied()));
    }
    fn cards(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl Host for PolicyHost {
    fn event(&self, _kind: &str, _data: JValue) -> Result<(), String> {
        Ok(())
    }
    fn ask_approval(&self, request: &JValue, _ended: &Arc<Ended>) -> String {
        self.asked.lock().unwrap().push(request.clone());
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "deny".into())
    }
    fn contains(&self, path: &JValue) -> Option<bool> {
        Some(path.as_str().is_some_and(|p| p.starts_with("/ws/")))
    }
    fn root(&self) -> Option<String> {
        Some("/ws".into())
    }
    fn log(&self, entry: JValue) {
        self.logs.lock().unwrap().push(entry);
    }
    fn now(&self) -> f64 {
        0.0
    }
    fn halt(&self) {}
    fn policy(&self) -> Known {
        self.policy.lock().unwrap().clone()
    }
}

fn session(host: &Arc<PolicyHost>) -> Session {
    Session::new(
        host.clone(),
        Task {
            task_id: "00000000-0000-4000-8000-0000000000bb".into(),
            capabilities: Vec::new(),
            domains: Vec::new(),
            harness: "opencode".into(),
            model: JValue::Str("qa-model".into()),
            workspace_path: "/ws".into(),
            guarded: false,
        },
    )
}

fn ask(session: &Session, kind: &str, path: &str) -> String {
    let params = wtf16::parse(&format!(
        r#"{{"toolCall":{{"toolCallId":"c","kind":"{kind}","title":"{kind} {path}","locations":[{{"path":"{path}"}}]}},
            "options":[{{"optionId":"allow_once","kind":"allow_once","name":"Allow"}},
                       {{"optionId":"reject_once","kind":"reject_once","name":"Reject"}}]}}"#
    ))
    .unwrap();
    wtf16::stringify(&session.request_permission(&params).unwrap()).unwrap()
}

#[test]
fn without_a_profile_reading_is_allowed_and_an_edit_asks() {
    let host = PolicyHost::new(&[], &["approve"]);
    let s = session(&host);
    assert!(ask(&s, "read", "/ws/a.txt").contains("allow_once"));
    assert_eq!(host.cards(), 0);
    assert!(ask(&s, "edit", "/ws/a.txt").contains("allow_once"));
    assert_eq!(host.cards(), 1);
}

#[test]
fn never_refuses_without_a_card_and_blocks_the_files_too() {
    let host = PolicyHost::new(
        &[
            ("code:read_workspace", "block"),
            ("code:edit_workspace", "block"),
        ],
        &["approve", "approve"],
    );
    let s = session(&host);
    let read = ask(&s, "read", "/ws/a.txt");
    assert!(read.contains("reject_once"), "{read}");
    assert!(read.contains("never for reading files"), "{read}");
    let edit = ask(&s, "edit", "/ws/a.txt");
    assert!(
        edit.contains("reject_once") && edit.contains("never for editing files"),
        "{edit}"
    );
    assert_eq!(host.cards(), 0);
    // The agent's own file calls through noevia follow the same two settings.
    let path = JValue::Str("/ws/a.txt".into());
    let read = s
        .read_text_file(&JValue::obj([("path", path.clone())]))
        .unwrap_err();
    assert!(
        read.message.contains("never for reading files"),
        "{}",
        read.message
    );
    let write = s
        .write_text_file(&JValue::obj([
            ("path", path),
            ("content", JValue::Str("x".into())),
        ]))
        .unwrap_err();
    assert!(
        write.message.contains("never for editing files"),
        "{}",
        write.message
    );
}

#[test]
fn ask_on_a_read_makes_a_card() {
    let host = PolicyHost::new(&[("code:read_workspace", "ask")], &["approve"]);
    let s = session(&host);
    assert!(ask(&s, "read", "/ws/a.txt").contains("allow_once"));
    assert_eq!(host.cards(), 1);
}

#[test]
fn an_unreadable_profile_asks_about_everything() {
    let host = PolicyHost::new(&[], &["deny", "deny"]);
    *host.policy.lock().unwrap() = Known::Unreadable;
    let s = session(&host);
    let read = ask(&s, "read", "/ws/a.txt");
    assert!(read.contains("reject_once"), "{read}");
    assert_eq!(host.cards(), 1);
    ask(&s, "edit", "/ws/a.txt");
    assert_eq!(host.cards(), 2);
}

#[test]
fn always_on_a_write_category_still_asks() {
    // A row written around the rules (allow on an edit) reads as ask.
    let host = PolicyHost::new(&[("code:edit_workspace", "allow")], &["deny"]);
    let s = session(&host);
    let edit = ask(&s, "edit", "/ws/a.txt");
    assert!(edit.contains("reject_once"), "{edit}");
    assert_eq!(host.cards(), 1);
}

#[test]
fn a_change_applies_to_the_next_request_even_after_allow_for_this_task() {
    let host = PolicyHost::new(&[], &["approve_all"]);
    let s = session(&host);
    assert!(ask(&s, "edit", "/ws/a.txt").contains("allow_once"));
    // "Allow for this task" now stands, so a second edit does not ask.
    assert!(ask(&s, "edit", "/ws/b.txt").contains("allow_once"));
    assert_eq!(host.cards(), 1);
    // Then the person says never in Settings: the very next request is refused.
    host.set(&[("code:edit_workspace", "block")]);
    assert!(ask(&s, "edit", "/ws/c.txt").contains("reject_once"));
    assert_eq!(host.cards(), 1);
}

#[test]
fn a_write_outside_the_workspace_is_still_refused_whatever_the_profile_says() {
    let host = PolicyHost::new(&[("code:edit_workspace", "ask")], &["approve"]);
    let s = session(&host);
    let edit = ask(&s, "edit", "/etc/passwd");
    assert!(edit.contains("reject_once"), "{edit}");
    assert_eq!(host.cards(), 0);
}
