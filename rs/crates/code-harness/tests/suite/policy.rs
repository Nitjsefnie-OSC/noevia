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
    halts: std::sync::atomic::AtomicUsize,
}

impl PolicyHost {
    fn new(rows: &[(&str, &str)], answers: &[&str]) -> Arc<PolicyHost> {
        Arc::new(PolicyHost {
            asked: Mutex::new(Vec::new()),
            answers: Mutex::new(answers.iter().map(|a| (*a).to_string()).collect()),
            logs: Mutex::new(Vec::new()),
            policy: Mutex::new(Known::Profile(Profile::from_rows(rows.iter().copied()))),
            halts: std::sync::atomic::AtomicUsize::new(0),
        })
    }
    fn set(&self, rows: &[(&str, &str)]) {
        *self.policy.lock().unwrap() = Known::Profile(Profile::from_rows(rows.iter().copied()));
    }
    fn cards(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
    /// How many times the agent was told to stop (it runs a moment after the call that caused it).
    fn halts(&self) -> usize {
        std::thread::sleep(std::time::Duration::from_millis(400));
        self.halts.load(std::sync::atomic::Ordering::SeqCst)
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
        // `/unknown/...` is a path nobody could place.
        match path.as_str() {
            Some(p) if p.starts_with("/unknown/") => None,
            Some(p) => Some(p.starts_with("/ws/")),
            None => Some(false),
        }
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
    fn halt(&self) {
        self.halts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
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

fn ask_tool(session: &Session, id: &str, kind: &str, title: &str, raw: &str) -> String {
    let params = wtf16::parse(&format!(
        r#"{{"toolCall":{{"toolCallId":"{id}","kind":"{kind}","title":"{title}","rawInput":{raw}}},
            "options":[{{"optionId":"allow_once","kind":"allow_once","name":"Allow"}},
                       {{"optionId":"reject_once","kind":"reject_once","name":"Reject"}}]}}"#
    ))
    .unwrap();
    wtf16::stringify(&session.request_permission(&params).unwrap()).unwrap()
}

fn update(session: &Session, json: &str) {
    session
        .session_update(&wtf16::parse(json).unwrap())
        .unwrap();
}

#[test]
fn a_read_of_a_path_nobody_could_place_counts_as_outside_the_workspace() {
    // No profile: reading outside asks (the default), so a path that cannot be placed asks.
    let host = PolicyHost::new(&[], &["approve"]);
    let s = session(&host);
    assert!(ask(&s, "read", "/unknown/a.txt").contains("allow_once"));
    assert_eq!(
        host.cards(),
        1,
        "an unplaceable read asks, it is not taken for the workspace"
    );
    // Inside is still plain.
    ask(&s, "read", "/ws/a.txt");
    assert_eq!(host.cards(), 1);
    // Never for outside reads refuses it; the workspace stays readable.
    let host = PolicyHost::new(&[("code:read_outside_workspace", "block")], &["approve"]);
    let s = session(&host);
    let out = ask(&s, "read", "/unknown/a.txt");
    assert!(
        out.contains("reject_once") && out.contains("outside the workspace"),
        "{out}"
    );
    assert!(ask(&s, "read", "/ws/a.txt").contains("allow_once"));
    assert_eq!(host.cards(), 0);
}

#[test]
fn a_tool_with_no_command_is_a_connected_tool_and_not_a_shell_command() {
    // Never for commands does not refuse it; Never for connected tools does.
    let host = PolicyHost::new(&[("code:shell", "block")], &["approve"]);
    let s = session(&host);
    let out = ask_tool(&s, "t1", "other", "github_create_issue", r#"{"title":"x"}"#);
    assert!(out.contains("allow_once"), "{out}");
    assert_eq!(host.cards(), 1, "it asks like any call it did not know");
    let host = PolicyHost::new(&[("code:mcp_tools", "block")], &["approve"]);
    let s = session(&host);
    let out = ask_tool(&s, "t1", "other", "github_create_issue", r#"{"title":"x"}"#);
    assert!(
        out.contains("reject_once") && out.contains("connected tools"),
        "{out}"
    );
    assert_eq!(host.cards(), 0);
    // A call of kind other that does describe a command is still a command.
    let host = PolicyHost::new(&[("code:shell", "block")], &["approve"]);
    let s = session(&host);
    let out = ask_tool(&s, "t2", "other", "run", r#"{"command":"ls"}"#);
    assert!(out.contains("reject_once"), "{out}");
}

#[test]
fn the_backstop_stops_a_task_whose_harness_runs_a_never_call_without_asking() {
    // opencode reads, searches and lists without asking: the first such call in a Never category
    // ends the task.
    let host = PolicyHost::new(&[("code:read_workspace", "block")], &[]);
    let s = session(&host);
    update(
        &s,
        r#"{"sessionUpdate":"tool_call","toolCallId":"r1","kind":"read","title":"read a.txt","status":"in_progress","locations":[{"path":"/ws/a.txt"}]}"#,
    );
    let blocked = s.blocked().expect("the task is stopped");
    assert!(
        blocked.message.contains("never for reading files"),
        "{}",
        blocked.message
    );
    assert!(
        blocked.message.contains("without asking"),
        "{}",
        blocked.message
    );
    assert_eq!(host.halts(), 1, "and the agent is told to stop");
    assert!(s.ended().is_ended());
}

#[test]
fn the_backstop_also_watches_a_call_that_is_only_placed_by_a_later_update() {
    let host = PolicyHost::new(&[("code:read_outside_workspace", "block")], &[]);
    let s = session(&host);
    // Announced with no path (the workspace's own), then it names one outside: now it is a Never.
    update(
        &s,
        r#"{"sessionUpdate":"tool_call","toolCallId":"r2","kind":"read","title":"read","status":"pending"}"#,
    );
    assert!(s.blocked().is_none());
    update(
        &s,
        r#"{"sessionUpdate":"tool_call_update","toolCallId":"r2","status":"in_progress","locations":[{"path":"/etc/passwd"}]}"#,
    );
    assert!(s.blocked().is_some());
    assert_eq!(host.halts(), 1);
}

#[test]
fn the_backstop_stops_a_connected_tool_that_ran_without_asking() {
    let host = PolicyHost::new(&[("code:mcp_tools", "block")], &[]);
    let s = session(&host);
    update(
        &s,
        r#"{"sessionUpdate":"tool_call","toolCallId":"m1","kind":"other","title":"github_create_issue","status":"in_progress","rawInput":{"title":"x"}}"#,
    );
    assert!(s.blocked().is_some());
    assert_eq!(host.halts(), 1);
}

#[test]
fn a_call_the_permission_request_already_refused_does_not_stop_the_task() {
    // The harness asked, was told no, and moved on: that is the settings working.
    let host = PolicyHost::new(&[("code:edit_workspace", "block")], &[]);
    let s = session(&host);
    update(
        &s,
        r#"{"sessionUpdate":"tool_call","toolCallId":"e1","kind":"edit","title":"edit a.txt","status":"pending","locations":[{"path":"/ws/a.txt"}]}"#,
    );
    let params = wtf16::parse(
        r#"{"toolCall":{"toolCallId":"e1","kind":"edit","title":"edit a.txt","locations":[{"path":"/ws/a.txt"}]},
            "options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow"},{"optionId":"reject_once","kind":"reject_once","name":"Reject"}]}"#,
    )
    .unwrap();
    let out = wtf16::stringify(&s.request_permission(&params).unwrap()).unwrap();
    assert!(out.contains("reject_once"), "{out}");
    update(
        &s,
        r#"{"sessionUpdate":"tool_call_update","toolCallId":"e1","status":"failed"}"#,
    );
    assert!(s.blocked().is_none());
    assert_eq!(host.halts(), 0);
    // The same edit run with no request at all is what the backstop is for.
    update(
        &s,
        r#"{"sessionUpdate":"tool_call","toolCallId":"e2","kind":"edit","title":"edit b.txt","status":"in_progress","locations":[{"path":"/ws/b.txt"}]}"#,
    );
    assert!(s.blocked().is_some());
}

#[test]
fn the_backstop_leaves_everything_else_alone() {
    // Ask and Always categories, an unreadable profile, a call that has only been announced.
    let host = PolicyHost::new(&[("code:shell", "block")], &[]);
    let s = session(&host);
    update(
        &s,
        r#"{"sessionUpdate":"tool_call","toolCallId":"a","kind":"read","title":"read","status":"in_progress","locations":[{"path":"/ws/a.txt"}]}"#,
    );
    update(
        &s,
        r#"{"sessionUpdate":"tool_call","toolCallId":"b","kind":"execute","title":"ls","status":"pending","rawInput":{"command":"ls"}}"#,
    );
    assert!(s.blocked().is_none());
    let host = PolicyHost::new(&[], &[]);
    *host.policy.lock().unwrap() = Known::Unreadable;
    let s = session(&host);
    update(
        &s,
        r#"{"sessionUpdate":"tool_call","toolCallId":"c","kind":"edit","title":"edit","status":"in_progress","locations":[{"path":"/ws/a.txt"}]}"#,
    );
    assert!(
        s.blocked().is_none(),
        "an unreadable profile denies nothing up front; the session asks instead"
    );
    assert_eq!(host.halts(), 0);
}
