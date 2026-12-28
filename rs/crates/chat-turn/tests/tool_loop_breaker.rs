//! End-to-end native turn integration tests for the opt-in tool-call loop & oscillation breaker
//! (`NOEVIA_TOOL_LOOP_BREAKER=1`) and the unconditional Novie exemption (`novie_exempt`).
//!
//! Synthetic tools and fixtures only — zero private data, zero Diary paths.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use chat_turn::host::{
    Answer, EditTarget, EngineRequest, GateRefusal, Host, Ran, Read, Scrub, Skill, Target, ToolRun,
};
use chat_turn::js;
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::prepared::Prepared;
use js_json::{wtf16, JValue};

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

struct MockBody {
    chunks: VecDeque<Vec<u8>>,
}

impl MockBody {
    fn sse(lines: Vec<String>) -> Self {
        Self {
            chunks: lines.into_iter().map(String::into_bytes).collect(),
        }
    }
}

fn sse_tool_calls(calls: &[(&str, &str, &str)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (idx, (id, name, args)) in calls.iter().enumerate() {
        let chunk = js::obj([(
            "choices",
            JValue::Arr(vec![js::obj([(
                "delta",
                js::obj([(
                    "tool_calls",
                    JValue::Arr(vec![js::obj([
                        ("index", js::n(idx as f64)),
                        ("id", js::s((*id).to_string())),
                        ("type", js::s("function")),
                        (
                            "function",
                            js::obj([
                                ("name", js::s((*name).to_string())),
                                ("arguments", js::s((*args).to_string())),
                            ]),
                        ),
                    ])]),
                )]),
            )])]),
        )]);
        lines.push(format!("data: {}\n\n", js::stringify(&chunk)));
    }
    let done = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            ("delta", JValue::Obj(Vec::new())),
            ("finish_reason", js::s("tool_calls")),
        ])]),
    )]);
    lines.push(format!("data: {}\n\n", js::stringify(&done)));
    lines.push("data: [DONE]\n\n".to_string());
    lines
}

fn sse_answer(text: &str) -> Vec<String> {
    let chunk = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            ("delta", js::obj([("content", js::s(text.to_string()))])),
            ("finish_reason", JValue::Null),
        ])]),
    )]);
    let done = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            ("delta", JValue::Obj(Vec::new())),
            ("finish_reason", js::s("stop")),
        ])]),
    )]);
    vec![
        format!("data: {}\n\n", js::stringify(&chunk)),
        format!("data: {}\n\n", js::stringify(&done)),
        "data: [DONE]\n\n".to_string(),
    ]
}

type ToolResponder = Box<dyn Fn(&ToolRun, usize) -> Ran + Send + Sync>;

struct LoopHost {
    enabled: bool,
    novie_exempt: bool,
    write_policy: String,
    revoked_skills_after_round0: Mutex<Option<Vec<(String, String)>>>,
    revoked_checks: AtomicUsize,
    replies: Mutex<VecDeque<Vec<String>>>,
    responder: ToolResponder,
    requests: Mutex<Vec<JValue>>,
    events: Mutex<Vec<JValue>>,
    audits: Mutex<Vec<(String, JValue)>>,
    stage_logs: Mutex<Vec<String>>,
    executed: Mutex<Vec<(String, String)>>,
    uuids: AtomicUsize,
}

impl LoopHost {
    fn new(
        enabled: bool,
        novie_exempt: bool,
        replies: Vec<Vec<String>>,
        responder: impl Fn(&ToolRun, usize) -> Ran + Send + Sync + 'static,
    ) -> Self {
        Self {
            enabled,
            novie_exempt,
            write_policy: "allow".to_string(),
            revoked_skills_after_round0: Mutex::new(None),
            revoked_checks: AtomicUsize::new(0),
            replies: Mutex::new(replies.into()),
            responder: Box::new(responder),
            requests: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            audits: Mutex::new(Vec::new()),
            stage_logs: Mutex::new(Vec::new()),
            executed: Mutex::new(Vec::new()),
            uuids: AtomicUsize::new(1),
        }
    }

    fn with_write_policy(mut self, policy: &str) -> Self {
        self.write_policy = policy.to_string();
        self
    }

    fn with_mid_round_skill_revocation(self, file: &str, name: &str) -> Self {
        *self.revoked_skills_after_round0.lock().unwrap() =
            Some(vec![(file.to_string(), name.to_string())]);
        self
    }

    fn audits(&self) -> Vec<(String, JValue)> {
        self.audits.lock().unwrap().clone()
    }

    fn requests(&self) -> Vec<JValue> {
        self.requests.lock().unwrap().clone()
    }

    fn events(&self) -> Vec<JValue> {
        self.events.lock().unwrap().clone()
    }

    fn stage_logs(&self) -> Vec<String> {
        self.stage_logs.lock().unwrap().clone()
    }

    fn executed(&self) -> Vec<(String, String)> {
        self.executed.lock().unwrap().clone()
    }
}

impl Host for LoopHost {
    type Body = MockBody;

    fn emit(&self, event: &JValue) {
        self.events.lock().unwrap().push(event.clone());
    }

    fn left(&self) -> bool {
        false
    }

    fn now_ms(&self) -> f64 {
        1000.0
    }

    async fn lease(&self, _model: &str) -> Result<Option<Vec<(String, String)>>, GateRefusal> {
        Ok(None)
    }

    fn release_lease(&self) {}

    async fn health(&self) -> Option<JValue> {
        None
    }

    async fn load(&self, _model: &str) -> bool {
        false
    }

    async fn template_allows_tools(&self, _model: &str) -> bool {
        true
    }

    async fn request(&self, req: &EngineRequest) -> Result<Answer<Self::Body>, String> {
        let parsed = wtf16::parse(&req.body).expect("valid request json");
        self.requests.lock().unwrap().push(parsed);
        let lines = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| sse_answer("Final fallback answer."));
        Ok(Answer {
            status: 200,
            headers: Vec::new(),
            body: MockBody::sse(lines),
        })
    }

    async fn read(&self, body: &mut Self::Body, _idle_ms: Option<u64>) -> Read {
        match body.chunks.pop_front() {
            Some(bytes) => Read::Chunk(bytes),
            None => Read::End,
        }
    }

    async fn text(&self, _body: Self::Body, _cap: usize) -> (String, bool) {
        (String::new(), false)
    }

    fn read_state(&self, _id: &str) -> JValue {
        JValue::Obj(Vec::new())
    }

    fn save_state(&self, _id: &str, _state: &JValue) -> Result<(), String> {
        Ok(())
    }

    fn mark_tools_unsupported(&self, _model: &str) {}

    async fn engine_busy(&self) -> bool {
        false
    }

    async fn title_auto_named(&self, _l: Option<&str>, _c: &str, _f: &str) -> bool {
        false
    }

    async fn chat_used_diary(&self, _chat: &str) -> bool {
        false
    }

    fn title_save(&self, _l: Option<&str>, _c: &str, _t: &str, _f: &str) {}

    fn record_usage(&self, _model: &str, _reported: &JValue) {}

    fn user_id(&self) -> String {
        "qa-user".to_string()
    }

    fn uuid(&self) -> String {
        format!("u{}", self.uuids.fetch_add(1, Ordering::Relaxed))
    }

    fn tool_policy(&self, _name: &str, write: bool) -> String {
        if write {
            self.write_policy.clone()
        } else {
            "allow".to_string()
        }
    }

    fn tool_loop_breaker(&self) -> bool {
        self.enabled
    }

    fn novie_exempt(&self) -> bool {
        self.novie_exempt
    }

    fn stage_log(&self, line: &str) {
        self.stage_logs.lock().unwrap().push(line.to_string());
    }

    async fn write_target(&self, _n: &str, _a: &str, _k: Option<&str>) -> Target {
        Target::None
    }

    async fn edit_target(&self, _p: Option<&str>, _n: &str, _a: &str) -> EditTarget {
        EditTarget::Refused("unused".to_string())
    }

    async fn permission_binding(
        &self,
        chat_id: Option<&str>,
        scope: &str,
        _h: &JValue,
    ) -> Result<JValue, ()> {
        match chat_id {
            Some(id) => Ok(js::obj([
                ("canonicalChatId", js::s(id.to_string())),
                ("scope", js::s(scope.to_string())),
            ])),
            None => Ok(JValue::Null),
        }
    }

    async fn chat_wide_approved(
        &self,
        _c: Option<&str>,
        _s: &str,
        _b: &JValue,
        _e: &str,
    ) -> Option<String> {
        None
    }

    async fn open_approval(&self, _r: &JValue) -> bool {
        true
    }

    async fn await_approval(&self, _r: &JValue) -> String {
        "deny".to_string()
    }

    async fn revoke_grant(&self, _c: Option<&str>) {}

    fn audit(&self, event: &str, details: &JValue) {
        self.audits
            .lock()
            .unwrap()
            .push((event.to_string(), details.clone()));
    }

    async fn execute_tool(&self, run: &ToolRun) -> Ran {
        let idx = {
            let mut exec = self.executed.lock().unwrap();
            let i = exec.len();
            exec.push((run.name.clone(), run.args.clone()));
            i
        };
        (self.responder)(run, idx)
    }

    async fn skills_revoked(&self, _p: &str, _l: &[Skill]) -> Option<Vec<(String, String)>> {
        // First check runs at round 0 start (before the stream); revoke starting on the 2nd check
        // (inside round 0's tool gate) to exercise mid-round revocation cleanly.
        let n = self.revoked_checks.fetch_add(1, Ordering::Relaxed);
        if n >= 1 {
            if let Some(list) = self.revoked_skills_after_round0.lock().unwrap().clone() {
                return Some(list);
            }
        }
        Some(Vec::new())
    }

    async fn skills_read(
        &self,
        _p: &str,
        _c: Option<&str>,
        _cand: &[Skill],
        _a: &str,
        _r: &str,
    ) -> Option<Vec<Skill>> {
        Some(Vec::new())
    }

    async fn skills_scrub(
        &self,
        _p: &str,
        _c: Option<&str>,
        _m: &[JValue],
    ) -> Option<Scrub> {
        Some(Scrub::default())
    }

    fn prefill_sample(&self, _m: &str, _p: f64, _ft: f64) {}

    fn mtp_evidence(&self, _m: &str, _d: f64, _a: f64) {}

    fn gate_record(&self, _event: &str, _tool: &str) {}

    async fn supervise(&self, _r: i32, _o: &[JValue], _g: &str, _w: bool) -> String {
        "continue".to_string()
    }

    async fn condense(
        &self,
        _k: &str,
        _m: &str,
        _t: &str,
        _r: &str,
        _model: &str,
    ) -> Option<(String, JValue)> {
        None
    }

    async fn reasoner_trace(&self, _t: &JValue, _c: f64, _ms: f64) {}
}

fn helpers() -> Helpers<'static> {
    Helpers {
        clean_search_args: &|_name, args| args.to_string(),
        announces_tool_action: &|_| false,
        announced_note: "Run the tool now.",
        reduce_tool_result: &|text, _cap| text.to_string(),
        source_links: &|_| Vec::new(),
        fallback_text: &|_| "Fallback answer.".to_string(),
        final_answer_note: "Write the final answer now.",
        tool_result_cap: 16_000,
    }
}

fn tool_schema(name: &str) -> JValue {
    js::obj([
        ("type", js::s("function")),
        (
            "function",
            js::obj([
                ("name", js::s(name.to_string())),
                ("description", js::s(format!("Synthetic {name}"))),
                (
                    "parameters",
                    js::obj([("type", js::s("object")), ("properties", JValue::Obj(vec![]))]),
                ),
            ]),
        ),
    ])
}

fn prepared_with(
    tool_names: &[&str],
    writes: &[&str],
    novie_exempt: bool,
    space_id: Option<&str>,
    role: Option<&str>,
) -> Prepared {
    let tools_json = js::stringify(&JValue::Arr(
        tool_names.iter().map(|n| tool_schema(n)).collect(),
    ));
    let writes_json = js::stringify(&JValue::Arr(
        writes.iter().map(|w| js::s((*w).to_string())).collect(),
    ));
    let space_part = match space_id {
        Some(s) => format!(r#","spaceId":"{s}""#),
        None => String::new(),
    };
    let role_part = match role {
        Some(r) => format!(r#","role":"{r}""#),
        None => String::new(),
    };
    let novie_part = if novie_exempt {
        r#","novieExempt":true"#
    } else {
        ""
    };
    let raw = format!(
        r#"{{"type":"prepared","v":1,"startedAt":1,"model":"qa-model","effort":"default"{role_part},
"provider":{{"id":"qa-provider","label":"QA","localEngine":true,"capabilities":null}},
"upstreamUrl":"http://127.0.0.1:9/v1/chat/completions","limitScope":"qa",
"messages":[{{"role":"system","content":"You are a helpful assistant."}},{{"role":"user","content":"QA prompt with secret-user-token-999"}}],
"tools":{tools_json},"routes":[],"writes":{writes_json},"public":[],"automaticOnlyWrites":[],
"managerEnabled":false,"modelLease":false{novie_part},
"chat":{{"id":"qa-chat","grantScope":"chat","grantHolder":null,"recentWrites":[],
"title":{{"chatId":"qa-chat","firstMessage":"QA","enabled":false}}}},
"turn":{{"message":"QA prompt with secret-user-token-999","streamIdleMs":0{space_part}}}}}"#
    );
    Prepared::read(&wtf16::parse(&raw).unwrap()).unwrap()
}

/// Verify every `assistant(tool_calls)` message in `messages` is immediately followed by an exact
/// 1-to-1 matching set of `role: "tool"` messages with identical `tool_call_id`s.
fn assert_valid_tool_call_pairing(request_body: &JValue) {
    let JValue::Arr(messages) = request_body.get("messages") else {
        panic!("request missing messages array");
    };
    let mut i = 0;
    while i < messages.len() {
        let msg = &messages[i];
        if msg.get("role").as_str() == Some("assistant") {
            if let JValue::Arr(tool_calls) = msg.get("tool_calls") {
                if !tool_calls.is_empty() {
                    let expected_ids: Vec<String> = tool_calls
                        .iter()
                        .map(|tc| tc.get("id").as_str().expect("tool call id").to_string())
                        .collect();
                    let mut actual_ids = Vec::with_capacity(expected_ids.len());
                    for j in 0..expected_ids.len() {
                        let tool_msg = messages
                            .get(i + 1 + j)
                            .expect("missing paired role:tool message");
                        assert_eq!(
                            tool_msg.get("role").as_str(),
                            Some("tool"),
                            "expected role:tool right after assistant(tool_calls) at index {}",
                            i + 1 + j
                        );
                        let got_id = tool_msg
                            .get("tool_call_id")
                            .as_str()
                            .expect("tool_call_id")
                            .to_string();
                        actual_ids.push(got_id);
                    }
                    assert_eq!(
                        actual_ids, expected_ids,
                        "tool_call_id pairing mismatch in request messages"
                    );
                    i += 1 + expected_ids.len();
                    continue;
                }
            }
        }
        i += 1;
    }
}

#[test]
fn flag_off_preserves_exact_baseline_behavior_on_repeats_and_oscillation() {
    let replies = vec![
        sse_tool_calls(&[
            ("c1", "web_search", r#"{"q":"a"}"#),
            ("c2", "web_fetch", r#"{"u":"b"}"#),
        ]),
        sse_tool_calls(&[
            ("c3", "web_search", r#"{"q":"a"}"#),
            ("c4", "web_fetch", r#"{"u":"b"}"#),
        ]),
        sse_tool_calls(&[("c5", "web_search", r#"{"q":"c"}"#)]),
        sse_answer("Done after 3 tool rounds."),
    ];
    let host = LoopHost::new(false, false, replies, |run, _| Ran::Done {
        text: format!("res:{}", run.name),
        failed: false,
        not_run: false,
    });
    let p = prepared_with(&["web_search", "web_fetch"], &[], false, None, None);
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);

    // All 3 tool rounds + 1 final pass ran (4 engine requests total).
    let reqs = host.requests();
    assert_eq!(reqs.len(), 4);
    assert!(
        matches!(reqs[2].get("tools"), JValue::Arr(_)),
        "round 2 must still offer tools when breaker is OFF"
    );
    assert!(
        !host
            .stage_logs()
            .iter()
            .any(|l| l.starts_with("[tool-loop]")),
        "no [tool-loop] log when flag is OFF"
    );
    for req in &reqs {
        assert_valid_tool_call_pairing(req);
    }
}

#[test]
fn oscillation_a_b_a_b_breaks_immediately_skips_trailing_calls_and_preserves_pairing() {
    // Round 0: [A, B, A, B, C] -> breaks on 4th call (B), skips C as notRun with paired tool reply,
    // and immediately switches Round 1 to final_pass (no tools offered).
    let replies = vec![
        sse_tool_calls(&[
            ("c1", "web_search", r#"{"a":1,"b":"secret-arg-xyz"}"#),
            ("c2", "web_fetch", r#"{"u":"https://qa.example/secret-url"}"#),
            ("c3", "web_search", r#"{"b":"secret-arg-xyz","a":1}"#),
            ("c4", "web_fetch", r#"{"u":"https://qa.example/secret-url"}"#),
            ("c5", "project_search", r#"{"q":"never-run"}"#),
        ]),
        sse_answer("Stopped looping and answered directly."),
    ];
    let host = LoopHost::new(true, false, replies, |run, _| Ran::Done {
        text: format!("secret-output-payload:{}", run.name),
        failed: false,
        not_run: false,
    });
    let p = prepared_with(
        &["web_search", "web_fetch", "project_search"],
        &[],
        false,
        None,
        None,
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);

    // Only 2 engine requests total (round 0 + immediate final_pass round 1).
    let reqs = host.requests();
    assert_eq!(reqs.len(), 2, "expected immediate transition to final_pass");
    assert_eq!(
        reqs[1].get("tools"),
        &JValue::Undefined,
        "final_pass request must not offer tools"
    );
    assert_valid_tool_call_pairing(&reqs[1]);

    // Trailing call c5 must NOT have executed and must be marked notRun in events.
    assert!(
        !host
            .executed()
            .iter()
            .any(|(name, _)| name == "project_search"),
        "trailing call after loop break must not execute"
    );
    let c5_not_run = host.events().iter().any(|ev| {
        ev.get("type").as_str() == Some("tool_result")
            && ev.get("name").as_str() == Some("project_search")
            && ev.get("notRun") == &JValue::Bool(true)
    });
    assert!(c5_not_run, "trailing call must emit tool_result with notRun=true");

    // Final-pass user prompt includes the loop-breaker guidance note.
    let JValue::Arr(msgs) = reqs[1].get("messages") else {
        panic!("messages array");
    };
    let last_user = msgs
        .last()
        .and_then(|m| m.get("content").as_str())
        .unwrap_or("");
    assert!(
        last_user.contains("Tool loop breaker:"),
        "expected loop-breaker guidance in final-pass prompt, got: {last_user}"
    );

    // Safe metadata-only log check: no raw args, outputs, URLs, or user prompt text!
    let loop_logs: Vec<String> = host
        .stage_logs()
        .into_iter()
        .filter(|l| l.starts_with("[tool-loop]"))
        .collect();
    assert_eq!(loop_logs.len(), 1, "expected exactly one [tool-loop] log");
    let log = &loop_logs[0];
    assert!(log.contains("pattern=oscillation"), "{log}");
    assert!(log.contains("period=2"), "{log}");
    for forbidden in [
        "secret-arg-xyz",
        "secret-url",
        "secret-output-payload",
        "secret-user-token-999",
        "web_search",
        "web_fetch",
    ] {
        assert!(!log.contains(forbidden), "leaked {forbidden} in {log}");
    }
}

#[test]
fn failing_and_empty_exact_repeats_break_on_second_call_across_rounds() {
    // Failing A -> A across rounds 0 and 1 breaks immediately after round 1 (no round 2 tool pass).
    let replies = vec![
        sse_tool_calls(&[("c1", "web_search", r#"{"q":"broken"}"#)]),
        sse_tool_calls(&[("c2", "web_search", r#"{"q":"broken"}"#)]),
        sse_answer("Reported error without burning round 2."),
    ];
    let host = LoopHost::new(true, false, replies, |_, _| Ran::Done {
        text: "ERROR: upstream failed".to_string(),
        failed: true,
        not_run: false,
    });
    let p = prepared_with(&["web_search"], &[], false, None, None);
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);

    let reqs = host.requests();
    assert_eq!(reqs.len(), 3, "round 0 + round 1 + final_pass");
    assert_eq!(reqs[2].get("tools"), &JValue::Undefined);
    assert_valid_tool_call_pairing(&reqs[2]);
    assert!(host
        .stage_logs()
        .iter()
        .any(|l| l.contains("pattern=exact_repeat") && l.contains("outcome=error")));

    // Empty A -> A breaks on 2nd call too.
    let empty_replies = vec![
        sse_tool_calls(&[("e1", "project_search", r#"{"q":"nothing"}"#)]),
        sse_tool_calls(&[("e2", "project_search", r#"{"q":"nothing"}"#)]),
        sse_answer("No matches found."),
    ];
    let empty_host = LoopHost::new(true, false, empty_replies, |_, _| Ran::Done {
        text: "[]".to_string(),
        failed: false,
        not_run: false,
    });
    let p2 = prepared_with(&["project_search"], &[], false, None, None);
    assert_eq!(
        block_on(native::run(&empty_host, &Process::default(), &helpers(), &p2)),
        Ended::Done
    );
    let empty_reqs = empty_host.requests();
    assert_eq!(empty_reqs.len(), 3);
    assert_eq!(empty_reqs[2].get("tools"), &JValue::Undefined);
    assert!(empty_host
        .stage_logs()
        .iter()
        .any(|l| l.contains("pattern=exact_repeat") && l.contains("outcome=empty")));
}

#[test]
fn period_3_oscillation_breaks_cleanly_in_native_turn() {
    let replies = vec![
        sse_tool_calls(&[
            ("a1", "web_search", r#"{"q":"1"}"#),
            ("b1", "web_fetch", r#"{"u":"2"}"#),
            ("c1", "project_search", r#"{"q":"3"}"#),
        ]),
        sse_tool_calls(&[
            ("a2", "web_search", r#"{"q":"1"}"#),
            ("b2", "web_fetch", r#"{"u":"2"}"#),
            ("c2", "project_search", r#"{"q":"3"}"#),
        ]),
        sse_answer("Period-3 cycle broken."),
    ];
    let host = LoopHost::new(true, false, replies, |run, _| Ran::Done {
        text: format!("ok:{}", run.name),
        failed: false,
        not_run: false,
    });
    let p = prepared_with(
        &["web_search", "web_fetch", "project_search"],
        &[],
        false,
        None,
        None,
    );
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    let reqs = host.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[2].get("tools"), &JValue::Undefined);
    assert_valid_tool_call_pairing(&reqs[2]);
    assert!(host
        .stage_logs()
        .iter()
        .any(|l| l.contains("pattern=oscillation") && l.contains("period=3")));
}

#[test]
fn zero_false_positives_for_read_write_read_pagination_and_polling_in_native_turn() {
    // Round 0: read(f) -> write(f) -> read(f) (state_epoch increments on write -> NO break).
    // Round 1: pagination page=1, page=2, page=3 (different args -> NO break).
    // Round 2: polling with changing output -> NO break.
    let replies = vec![
        sse_tool_calls(&[
            ("r1", "read_project_file", r#"{"path":"notes.md"}"#),
            ("w1", "project_replace_text", r#"{"path":"notes.md","text":"new"}"#),
            ("r2", "read_project_file", r#"{"path":"notes.md"}"#),
        ]),
        sse_tool_calls(&[
            ("p1", "project_search", r#"{"page":1}"#),
            ("p2", "project_search", r#"{"page":2}"#),
            ("p3", "project_search", r#"{"page":3}"#),
        ]),
        sse_tool_calls(&[("s1", "web_fetch", r#"{"job":1}"#)]),
        sse_answer("Completed all steps without false positive."),
    ];
    let host = LoopHost::new(true, false, replies, |run, idx| Ran::Done {
        text: match run.name.as_str() {
            "read_project_file" => "same-content".to_string(),
            "project_replace_text" => "written".to_string(),
            "web_fetch" => format!("status-{idx}"),
            _ => format!("page-{idx}"),
        },
        failed: false,
        not_run: false,
    });
    let p = prepared_with(
        &["read_project_file", "project_replace_text", "project_search", "web_fetch"],
        &["project_replace_text"],
        false,
        None,
        None,
    );
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    let reqs = host.requests();
    assert_eq!(reqs.len(), 4, "all 3 tool rounds + final pass must run");
    assert!(
        matches!(reqs[1].get("tools"), JValue::Arr(_))
            && matches!(reqs[2].get("tools"), JValue::Arr(_)),
        "tools must remain offered across legitimate rounds"
    );
    assert!(
        !host
            .stage_logs()
            .iter()
            .any(|l| l.starts_with("[tool-loop]")),
        "zero [tool-loop] logs expected on legitimate workflow"
    );
}

#[test]
fn novie_exempt_completely_bypasses_loop_breaker_even_when_flag_is_on() {
    // Test all three Novie exemption surfaces:
    // 1. Host::novie_exempt() == true
    // 2. Prepared::novie_exempt == true
    // 3. Prepared metadata (space_id = "novie" / role = "hermes")
    for (label, host_exempt, frame_exempt, space, role) in [
        ("host_flag", true, false, None, None),
        ("prepared_flag", false, true, None, None),
        ("novie_space", false, false, Some("novie"), None),
        ("hermes_role", false, false, None, Some("hermes")),
    ] {
        // Both A->A->A->A and A->B->A->B must run unrestricted with zero breaks!
        let replies = vec![
            sse_tool_calls(&[
                ("a1", "web_search", r#"{"q":"same"}"#),
                ("a2", "web_search", r#"{"q":"same"}"#),
                ("a3", "web_search", r#"{"q":"same"}"#),
                ("a4", "web_search", r#"{"q":"same"}"#),
            ]),
            sse_tool_calls(&[
                ("x1", "web_search", r#"{"q":"x"}"#),
                ("y1", "web_fetch", r#"{"u":"y"}"#),
                ("x2", "web_search", r#"{"q":"x"}"#),
                ("y2", "web_fetch", r#"{"u":"y"}"#),
            ]),
            sse_tool_calls(&[("z1", "web_search", r#"{"q":"z"}"#)]),
            sse_answer("Novie completed every round unrestricted."),
        ];
        let host = LoopHost::new(true, host_exempt, replies, |run, _| Ran::Done {
            text: format!("res:{}", run.name),
            failed: false,
            not_run: false,
        });
        let p = prepared_with(
            &["web_search", "web_fetch"],
            &[],
            frame_exempt,
            space,
            role,
        );
        let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
        assert_eq!(ended, Ended::Done, "case {label}");

        let reqs = host.requests();
        assert_eq!(
            reqs.len(),
            4,
            "case {label}: Novie must run all 3 tool rounds + final pass unrestricted"
        );
        assert!(
            matches!(reqs[1].get("tools"), JValue::Arr(_))
                && matches!(reqs[2].get("tools"), JValue::Arr(_)),
            "case {label}: tools must stay offered across all Novie rounds"
        );
        assert!(
            !host
                .stage_logs()
                .iter()
                .any(|l| l.starts_with("[tool-loop]")),
            "case {label}: Novie must never trigger [tool-loop]"
        );
        let any_not_run = host.events().iter().any(|ev| {
            ev.get("type").as_str() == Some("tool_result") && ev.get("notRun") == &JValue::Bool(true)
        });
        assert!(
            !any_not_run,
            "case {label}: Novie must never have any tool call skipped"
        );
    }
}

#[test]
fn failing_and_thrown_writes_do_not_bump_state_epoch_and_break_at_k2_and_oscillation() {
    // 1. Failing write (Ran::Done { failed: true }) repeated twice breaks right on call 2 (k = 2).
    let replies_fail = vec![
        sse_tool_calls(&[("w1", "project_replace_text", r#"{"path":"a.md","old":"missing"}"#)]),
        sse_tool_calls(&[("w2", "project_replace_text", r#"{"path":"a.md","old":"missing"}"#)]),
        sse_answer("Reported failing write without round 2."),
    ];
    let host_fail = LoopHost::new(true, false, replies_fail, |_, _| Ran::Done {
        text: "ERROR: old text not found".to_string(),
        failed: true,
        not_run: false,
    });
    let p_fail = prepared_with(
        &["project_replace_text"],
        &["project_replace_text"],
        false,
        None,
        None,
    );
    assert_eq!(
        block_on(native::run(&host_fail, &Process::default(), &helpers(), &p_fail)),
        Ended::Done
    );
    let reqs_fail = host_fail.requests();
    assert_eq!(reqs_fail.len(), 3, "round 0 + round 1 + immediate final_pass");
    assert_eq!(reqs_fail[2].get("tools"), &JValue::Undefined);
    assert_valid_tool_call_pairing(&reqs_fail[2]);
    assert!(host_fail
        .stage_logs()
        .iter()
        .any(|l| l.contains("pattern=exact_repeat")
            && l.contains("outcome=error")
            && l.contains("state_epoch=0")));

    // 2. Thrown write (Ran::Threw) repeated twice also breaks right on call 2 (k = 2).
    let replies_throw = vec![
        sse_tool_calls(&[("t1", "project_replace_text", r#"{"path":"a.md","old":"x"}"#)]),
        sse_tool_calls(&[("t2", "project_replace_text", r#"{"path":"a.md","old":"x"}"#)]),
        sse_answer("Reported thrown write without round 2."),
    ];
    let host_throw = LoopHost::new(true, false, replies_throw, |_, _| {
        Ran::Threw("disk full".to_string())
    });
    assert_eq!(
        block_on(native::run(&host_throw, &Process::default(), &helpers(), &p_fail)),
        Ended::Done
    );
    let reqs_throw = host_throw.requests();
    assert_eq!(reqs_throw.len(), 3);
    assert_eq!(reqs_throw[2].get("tools"), &JValue::Undefined);
    assert!(host_throw
        .stage_logs()
        .iter()
        .any(|l| l.contains("pattern=exact_repeat")
            && l.contains("outcome=error")
            && l.contains("state_epoch=0")));

    // 3. Failing write A -> B -> A -> B oscillation breaks on 4th call (period 2, state_epoch=0).
    let replies_osc = vec![
        sse_tool_calls(&[
            ("a1", "project_replace_text", r#"{"path":"a.md","old":"1"}"#),
            ("b1", "project_create_file", r#"{"path":"b.md"}"#),
        ]),
        sse_tool_calls(&[
            ("a2", "project_replace_text", r#"{"path":"a.md","old":"1"}"#),
            ("b2", "project_create_file", r#"{"path":"b.md"}"#),
            ("c3", "web_search", r#"{"q":"never-run"}"#),
        ]),
        sse_answer("Stopped failing write oscillation."),
    ];
    let host_osc = LoopHost::new(true, false, replies_osc, |run, _| Ran::Done {
        text: format!("ERROR: {} failed", run.name),
        failed: true,
        not_run: false,
    });
    let p_osc = prepared_with(
        &["project_replace_text", "project_create_file", "web_search"],
        &["project_replace_text", "project_create_file"],
        false,
        None,
        None,
    );
    assert_eq!(
        block_on(native::run(&host_osc, &Process::default(), &helpers(), &p_osc)),
        Ended::Done
    );
    let reqs_osc = host_osc.requests();
    assert_eq!(reqs_osc.len(), 3, "round 0 + round 1 + immediate final_pass");
    assert_eq!(reqs_osc[2].get("tools"), &JValue::Undefined);
    assert_valid_tool_call_pairing(&reqs_osc[2]);
    assert!(!host_osc.executed().iter().any(|(n, _)| n == "web_search"));
    assert!(host_osc
        .stage_logs()
        .iter()
        .any(|l| l.contains("pattern=oscillation")
            && l.contains("period=2")
            && l.contains("state_epoch=0")));
}

#[test]
fn cached_non_error_prefixed_failing_read_breaks_on_second_call() {
    // LOW #5: a read tool returning failed=true without an "ERROR" text prefix must still break at k=2.
    let replies = vec![
        sse_tool_calls(&[("r1", "web_search", r#"{"q":"flaky"}"#)]),
        sse_tool_calls(&[("r2", "web_search", r#"{"q":"flaky"}"#)]),
        sse_answer("Stopped retrying failing read."),
    ];
    let host = LoopHost::new(true, false, replies, |_, _| Ran::Done {
        text: "service unavailable".to_string(),
        failed: true,
        not_run: false,
    });
    let p = prepared_with(&["web_search"], &[], false, None, None);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    let reqs = host.requests();
    assert_eq!(reqs.len(), 3, "round 0 + round 1 + immediate final_pass");
    assert_eq!(reqs[2].get("tools"), &JValue::Undefined);
    assert_valid_tool_call_pairing(&reqs[2]);
    assert!(host
        .stage_logs()
        .iter()
        .any(|l| l.contains("pattern=exact_repeat")
            && l.contains("repeats=2")
            && l.contains("outcome=error")));
}

#[test]
fn mid_round_skill_revocation_and_earlier_decline_preserve_audits_and_never_trip_loop_breaker() {
    // 1. Mid-round skill revocation across [c1=web_search, c2=web_search, c3=web_fetch]:
    //    c3 must still be refused by the skill gate (emitting tool.denied skill-revoked),
    //    and zero [tool-loop] log lines may be emitted.
    let replies_skill = vec![sse_tool_calls(&[
        ("s1", "web_search", r#"{"q":"same"}"#),
        ("s2", "web_search", r#"{"q":"same"}"#),
        ("s3", "web_fetch", r#"{"u":"https://qa.example"}"#),
    ])];
    let host_skill = LoopHost::new(true, false, replies_skill, |_, _| Ran::Done {
        text: "should not run".to_string(),
        failed: false,
        not_run: false,
    })
    .with_mid_round_skill_revocation("skill.md", "QA Skill");

    let mut p_skill = prepared_with(&["web_search", "web_fetch"], &[], false, None, None);
    p_skill.project_id = Some("qa-proj".to_string());
    p_skill.skills = Some(chat_turn::prepared::Skills {
        loaded: vec![Skill {
            file: "skill.md".to_string(),
            hash: "h1".to_string(),
            name: "QA Skill".to_string(),
        }],
        enabled: Vec::new(),
        revoked_in_history: Vec::new(),
        image_warning: String::new(),
        coverage_warning: String::new(),
    });
    assert_eq!(
        block_on(native::run(&host_skill, &Process::default(), &helpers(), &p_skill)),
        Ended::Error
    );
    assert!(
        !host_skill
            .stage_logs()
            .iter()
            .any(|l| l.starts_with("[tool-loop]")),
        "mid-round skill revocation must never trigger [tool-loop]"
    );
    let skill_denied_tools: Vec<String> = host_skill
        .audits()
        .into_iter()
        .filter(|(ev, d)| ev == "tool.denied" && d.get("reason").as_str() == Some("skill-revoked"))
        .filter_map(|(_, d)| d.get("tool").as_str().map(str::to_string))
        .collect();
    assert!(
        skill_denied_tools.contains(&"web_fetch".to_string()),
        "trailing call c3 must still emit tool.denied(skill-revoked), got {skill_denied_tools:?}"
    );

    // 2. Earlier-decline write cascade (decline_ends_reply=true):
    //    c1 declined -> c2, c3, c4 all refused as earlier-decline with proper tool.denied audit
    //    and zero [tool-loop] log lines.
    let replies_decline = vec![sse_tool_calls(&[
        ("d1", "project_replace_text", r#"{"path":"a.md","old":"1"}"#),
        ("d2", "project_replace_text", r#"{"path":"b.md","old":"2"}"#),
        ("d3", "project_replace_text", r#"{"path":"b.md","old":"2"}"#),
        ("d4", "project_create_file", r#"{"path":"c.md"}"#),
    ])];
    let host_decline = LoopHost::new(true, false, replies_decline, |_, _| Ran::Done {
        text: "should not run".to_string(),
        failed: false,
        not_run: false,
    })
    .with_write_policy("ask");
    let mut p_decline = prepared_with(
        &["project_replace_text", "project_create_file"],
        &["project_replace_text", "project_create_file"],
        false,
        None,
        None,
    );
    p_decline.decline_ends_reply = true;
    assert_eq!(
        block_on(native::run(&host_decline, &Process::default(), &helpers(), &p_decline)),
        Ended::Done
    );
    assert!(
        !host_decline
            .stage_logs()
            .iter()
            .any(|l| l.starts_with("[tool-loop]")),
        "declined-write cascade must never trigger [tool-loop]"
    );
    let earlier_decline_tools: Vec<String> = host_decline
        .audits()
        .into_iter()
        .filter(|(ev, d)| {
            ev == "tool.denied" && d.get("reason").as_str() == Some("earlier-decline")
        })
        .filter_map(|(_, d)| d.get("tool").as_str().map(str::to_string))
        .collect();
    assert!(
        earlier_decline_tools.contains(&"project_create_file".to_string()),
        "trailing call d4 must still emit tool.denied(earlier-decline), got {earlier_decline_tools:?}"
    );
}
