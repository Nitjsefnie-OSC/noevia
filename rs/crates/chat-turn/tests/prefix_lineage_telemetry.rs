//! End-to-end native turn integration tests for opt-in content-addressed prefix-lineage
//! fingerprinting & self-verifying prefix-stability telemetry (`NOEVIA_PREFIX_LINEAGE_LOG=1`).
//!
//! Synthetic tools and fixtures only — zero private data, zero real Diary paths.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    raw_text: String,
}

impl MockBody {
    fn sse(lines: Vec<String>) -> Self {
        Self {
            chunks: lines.into_iter().map(String::into_bytes).collect(),
            raw_text: String::new(),
        }
    }

    fn text(body: impl Into<String>) -> Self {
        Self {
            chunks: VecDeque::new(),
            raw_text: body.into(),
        }
    }
}

struct MockReply {
    status: u16,
    body: MockBody,
}

impl MockReply {
    fn sse(lines: Vec<String>) -> Self {
        Self {
            status: 200,
            body: MockBody::sse(lines),
        }
    }

    fn status_text(status: u16, text: impl Into<String>) -> Self {
        Self {
            status,
            body: MockBody::text(text),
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

fn sse_reasoning_only(reasoning: &str) -> Vec<String> {
    let chunk = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            (
                "delta",
                js::obj([("reasoning_content", js::s(reasoning.to_string()))]),
            ),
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

struct TelemetryHost {
    prefix_lineage_log: AtomicBool,
    stable_tool_schema: bool,
    chat_used_diary_flag: bool,
    diary_chats: Vec<String>,
    chat_used_diary_calls: AtomicUsize,
    tool_policy_value: String,
    fail_tools: bool,
    round_time_note_text: Option<String>,
    replies: Mutex<VecDeque<MockReply>>,
    requests: Mutex<Vec<JValue>>,
    events: Mutex<Vec<JValue>>,
    stage_logs: Mutex<Vec<String>>,
    uuids: AtomicUsize,
}

impl TelemetryHost {
    fn new(prefix_lineage_log: bool, replies: Vec<Vec<String>>) -> Self {
        Self::with_replies(
            prefix_lineage_log,
            replies.into_iter().map(MockReply::sse).collect(),
        )
    }

    fn with_replies(prefix_lineage_log: bool, replies: Vec<MockReply>) -> Self {
        Self {
            prefix_lineage_log: AtomicBool::new(prefix_lineage_log),
            stable_tool_schema: false,
            chat_used_diary_flag: false,
            diary_chats: Vec::new(),
            chat_used_diary_calls: AtomicUsize::new(0),
            tool_policy_value: "allow".to_string(),
            fail_tools: false,
            round_time_note_text: None,
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            stage_logs: Mutex::new(Vec::new()),
            uuids: AtomicUsize::new(1),
        }
    }

    fn with_stable_tool_schema(mut self, enabled: bool) -> Self {
        self.stable_tool_schema = enabled;
        self
    }

    fn with_chat_used_diary(mut self, used: bool) -> Self {
        self.chat_used_diary_flag = used;
        self
    }

    fn with_diary_chat_id(mut self, id: &str) -> Self {
        self.diary_chats.push(id.to_string());
        self
    }

    fn with_tool_policy(mut self, policy: &str) -> Self {
        self.tool_policy_value = policy.to_string();
        self
    }

    fn with_fail_tools(mut self, fail: bool) -> Self {
        self.fail_tools = fail;
        self
    }

    fn with_round_time_note(mut self, note: &str) -> Self {
        self.round_time_note_text = Some(note.to_string());
        self
    }

    fn lineage_logs(&self) -> Vec<String> {
        self.stage_logs
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.starts_with("[prefix-lineage]"))
            .cloned()
            .collect()
    }

    fn requests(&self) -> Vec<JValue> {
        self.requests.lock().unwrap().clone()
    }

    fn events(&self) -> Vec<JValue> {
        self.events.lock().unwrap().clone()
    }
}

impl Host for TelemetryHost {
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

    fn round_time_note(&self, _zone: Option<&str>) -> Option<String> {
        self.round_time_note_text.clone()
    }

    async fn request(&self, req: &EngineRequest) -> Result<Answer<Self::Body>, String> {
        let parsed = wtf16::parse(&req.body).expect("valid request json");
        self.requests.lock().unwrap().push(parsed);
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| MockReply::sse(sse_answer("Final answer.")));
        Ok(Answer {
            status: reply.status,
            headers: Vec::new(),
            body: reply.body,
        })
    }

    async fn read(&self, body: &mut Self::Body, _idle_ms: Option<u64>) -> Read {
        match body.chunks.pop_front() {
            Some(bytes) => Read::Chunk(bytes),
            None => Read::End,
        }
    }

    async fn text(&self, body: Self::Body, _cap: usize) -> (String, bool) {
        (body.raw_text, false)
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

    async fn chat_used_diary(&self, chat: &str) -> bool {
        self.chat_used_diary_calls.fetch_add(1, Ordering::SeqCst);
        self.chat_used_diary_flag || self.diary_chats.iter().any(|c| c == chat)
    }

    fn title_save(&self, _l: Option<&str>, _c: &str, _t: &str, _f: &str) {}

    fn record_usage(&self, _model: &str, _reported: &JValue) {}

    fn user_id(&self) -> String {
        "qa-user".to_string()
    }

    fn uuid(&self) -> String {
        format!("u{}", self.uuids.fetch_add(1, Ordering::Relaxed))
    }

    fn tool_policy(&self, _name: &str, _write: bool) -> String {
        self.tool_policy_value.clone()
    }

    fn stable_tool_schema(&self) -> bool {
        self.stable_tool_schema
    }

    fn prefix_lineage_log(&self) -> bool {
        self.prefix_lineage_log.load(Ordering::SeqCst)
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

    fn audit(&self, _event: &str, _details: &JValue) {}

    async fn execute_tool(&self, run: &ToolRun) -> Ran {
        if self.fail_tools {
            Ran::Done {
                text: format!("ERROR: {} failed", run.name),
                failed: true,
                not_run: false,
            }
        } else {
            Ran::Done {
                text: format!("result for {}", run.name),
                failed: false,
                not_run: false,
            }
        }
    }

    async fn skills_revoked(&self, _p: &str, _l: &[Skill]) -> Option<Vec<(String, String)>> {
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

    async fn skills_scrub(&self, _p: &str, _c: Option<&str>, _m: &[JValue]) -> Option<Scrub> {
        Some(Scrub::default())
    }

    fn prefill_sample(&self, _m: &str, _p: f64, _f: f64) {}

    fn mtp_evidence(&self, _m: &str, _d: f64, _a: f64) {}

    fn gate_record(&self, _e: &str, _t: &str) {}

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
        fallback_text: &|_| "Fallback.".to_string(),
        final_answer_note: "Now give your final answer.",
        tool_result_cap: 16_000,
    }
}

fn tool_schema(name: &str, description: &str) -> JValue {
    js::obj([
        ("type", js::s("function")),
        (
            "function",
            js::obj([
                ("name", js::s(name)),
                ("description", js::s(description)),
                (
                    "parameters",
                    js::obj([
                        ("type", js::s("object")),
                        (
                            "properties",
                            js::obj([("q", js::obj([("type", js::s("string"))]))]),
                        ),
                    ]),
                ),
            ]),
        ),
    ])
}

fn base_prepared(tools: Vec<JValue>) -> Prepared {
    let raw = r#"{"type":"prepared","v":1,"startedAt":1000,"model":"qa-model","effort":"default",
"provider":{"id":"qa-provider","label":"QA","localEngine":true,"capabilities":null},
"upstreamUrl":"http://127.0.0.1:9/v1/chat/completions","limitScope":"qa",
"messages":[
  {"role":"system","content":"You are a QA assistant. CANARY_SYS_PROMPT_SECRET"},
  {"role":"user","content":"Check status. CANARY_USER_SECRET"}
],
"tools":[],"routes":[],"writes":[],"public":[],"automaticOnlyWrites":[],
"managerEnabled":false,"modelLease":false,
"chat":{"id":"qa-chat-1","key":"qa-key-1","grantScope":"chat","grantHolder":null,"recentWrites":[],
"title":{"chatId":"qa-chat-1","firstMessage":"Check status","enabled":false}},
"turn":{"message":"Check status. CANARY_USER_SECRET","spaceId":"general","streamIdleMs":0}}"#;
    let mut p = Prepared::read(&wtf16::parse(raw).unwrap()).unwrap();
    p.tools = tools;
    p
}

#[test]
fn off_by_default_emits_zero_lineage_logs_and_preserves_exact_bit_parity() {
    let replies = vec![
        sse_tool_calls(&[("c1", "web_search", r#"{"q":"alpha"}"#)]),
        sse_answer("Done!"),
    ];
    let tools = vec![tool_schema("web_search", "Search CANARY_TOOL_SECRET")];
    let p = base_prepared(tools);

    let host_off = TelemetryHost::new(false, replies.clone());
    let proc_off = Process::default();
    let ended_off = block_on(native::run(&host_off, &proc_off, &helpers(), &p));
    assert_eq!(ended_off, Ended::Done);
    assert!(
        host_off.lineage_logs().is_empty(),
        "must emit zero [prefix-lineage] lines when OFF"
    );
    assert_eq!(
        host_off.chat_used_diary_calls.load(Ordering::SeqCst),
        0,
        "must not even query chat_used_diary when OFF"
    );

    let host_on = TelemetryHost::new(true, replies);
    let proc_on = Process::default();
    let ended_on = block_on(native::run(&host_on, &proc_on, &helpers(), &p));
    assert_eq!(ended_on, Ended::Done);
    assert_eq!(host_on.lineage_logs().len(), 2);

    // Pure observational telemetry: outgoing request payloads and emitted events must match 100%.
    assert_eq!(host_off.requests(), host_on.requests());
    assert_eq!(host_off.events(), host_on.events());
}

#[test]
fn multi_round_append_only_turn_reports_zero_busts_and_never_leaks_canaries() {
    let replies = vec![
        sse_tool_calls(&[("c1", "web_search", r#"{"q":"step1"}"#)]),
        sse_tool_calls(&[("c2", "web_search", r#"{"q":"step2"}"#)]),
        sse_answer("All done."),
    ];
    let tools = vec![tool_schema("web_search", "Search CANARY_TOOL_SECRET")];
    let p = base_prepared(tools);

    let host = TelemetryHost::new(true, replies);
    let proc = Process::default();
    let ended = block_on(native::run(&host, &proc, &helpers(), &p));
    assert_eq!(ended, Ended::Done);

    let logs = host.lineage_logs();
    assert_eq!(logs.len(), 3, "expected 3 round observations: {logs:?}");
    assert!(
        logs[0].starts_with("[prefix-lineage] round=0 msgs=2 shared=0 prev_msgs=0 ")
            && logs[0].ends_with(" bust=none"),
        "{}",
        logs[0]
    );
    assert!(
        logs[1].starts_with("[prefix-lineage] round=1 msgs=4 shared=2 prev_msgs=2 ")
            && logs[1].ends_with(" bust=none"),
        "{}",
        logs[1]
    );
    assert!(
        logs[2].starts_with("[prefix-lineage] round=2 msgs=6 shared=4 prev_msgs=4 ")
            && logs[2].ends_with(" bust=none"),
        "{}",
        logs[2]
    );

    for line in &logs {
        for canary in [
            "CANARY_SYS_PROMPT_SECRET",
            "CANARY_USER_SECRET",
            "CANARY_TOOL_SECRET",
            "web_search",
            "step1",
        ] {
            assert!(!line.contains(canary), "leaked {canary} in {line}");
        }
    }
}

#[test]
fn detects_final_pass_tools_drop_when_stable_tool_schema_off_vs_clean_when_on() {
    // 3 tool rounds -> 4th round enters final_pass (max tool_rounds = 3).
    // With stable_tool_schema=false, round 3 drops `tools` -> bust=tools!
    // With stable_tool_schema=true, round 3 keeps `tools` (tool_choice="none") -> bust=none!
    let make_replies = || {
        vec![
            sse_tool_calls(&[("c1", "web_search", r#"{"q":"1"}"#)]),
            sse_tool_calls(&[("c2", "web_search", r#"{"q":"2"}"#)]),
            sse_tool_calls(&[("c3", "web_search", r#"{"q":"3"}"#)]),
            sse_answer("Final answer after 3 tool rounds."),
        ]
    };
    let tools = vec![tool_schema("web_search", "Search")];
    let p = base_prepared(tools);

    let host_legacy = TelemetryHost::new(true, make_replies()).with_stable_tool_schema(false);
    assert_eq!(
        block_on(native::run(
            &host_legacy,
            &Process::default(),
            &helpers(),
            &p
        )),
        Ended::Done
    );
    let legacy_logs = host_legacy.lineage_logs();
    assert_eq!(legacy_logs.len(), 4, "{legacy_logs:?}");
    assert!(legacy_logs[0].ends_with(" bust=none"), "{}", legacy_logs[0]);
    assert!(legacy_logs[1].ends_with(" bust=none"), "{}", legacy_logs[1]);
    assert!(legacy_logs[2].ends_with(" bust=none"), "{}", legacy_logs[2]);
    assert!(
        legacy_logs[3].ends_with(" bust=tools"),
        "expected bust=tools on final_pass tools drop: {}",
        legacy_logs[3]
    );

    let host_stable = TelemetryHost::new(true, make_replies()).with_stable_tool_schema(true);
    assert_eq!(
        block_on(native::run(
            &host_stable,
            &Process::default(),
            &helpers(),
            &p
        )),
        Ended::Done
    );
    let stable_logs = host_stable.lineage_logs();
    assert_eq!(stable_logs.len(), 4, "{stable_logs:?}");
    for line in &stable_logs {
        assert!(
            line.ends_with(" bust=none"),
            "expected zero busts with stable_tool_schema=true: {line}"
        );
    }
}

#[test]
fn detects_round_time_note_history_drift_on_subsequent_round() {
    let replies = vec![
        sse_tool_calls(&[("c1", "web_search", r#"{"q":"1"}"#)]),
        sse_tool_calls(&[("c2", "web_search", r#"{"q":"2"}"#)]),
        sse_answer("Done."),
    ];
    let tools = vec![tool_schema("web_search", "Search")];
    let p = base_prepared(tools);

    let host = TelemetryHost::new(true, replies).with_round_time_note("Time now: 12:00.");
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    let logs = host.lineage_logs();
    assert_eq!(logs.len(), 3, "{logs:?}");
    // Round 1 appends time note to the newly added message[3]; messages[0..2] still match -> none.
    assert!(logs[1].ends_with(" bust=none"), "{}", logs[1]);
    // Round 2 drops the ephemeral time note from message[3] -> history bust at shared=3!
    assert!(
        logs[2].contains("shared=3 prev_msgs=4") && logs[2].ends_with(" bust=history"),
        "expected history drift at index 3: {}",
        logs[2]
    );
}

#[test]
fn diary_turns_emit_zero_prefix_lineage_logs_across_all_isolation_gates() {
    let tools = vec![
        tool_schema("web_search", "Search"),
        tool_schema("diary_read_today", "Read diary"),
    ];

    // 1. diary_journal present
    let mut p = base_prepared(tools.clone());
    p.diary_journal = Some("journal-handle-1".to_string());
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(host.lineage_logs().is_empty(), "diary_journal leaked logs");

    // 2. Diary space_id (including mixed case / invisible prefix)
    for space in ["diary", "Diary-notes", "\u{200B}DIARY"] {
        let mut p = base_prepared(tools.clone());
        p.space_id = Some(space.to_string());
        let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
        assert_eq!(
            block_on(native::run(&host, &Process::default(), &helpers(), &p)),
            Ended::Done
        );
        assert!(
            host.lineage_logs().is_empty(),
            "diary space {space:?} leaked logs"
        );
    }

    // 3. Diary project_id
    for proj in ["cowork-diary-extras", "cowork-chat-context-diary-99"] {
        let mut p = base_prepared(tools.clone());
        p.project_id = Some(proj.to_string());
        let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
        assert_eq!(
            block_on(native::run(&host, &Process::default(), &helpers(), &p)),
            Ended::Done
        );
        assert!(
            host.lineage_logs().is_empty(),
            "diary project {proj:?} leaked logs"
        );
    }

    // 4. Diary chat_id / chat_key
    let mut p = base_prepared(tools.clone());
    p.chat_id = Some("diary-2026-12-28".to_string());
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(host.lineage_logs().is_empty(), "diary chat_id leaked logs");

    let mut p = base_prepared(tools.clone());
    p.chat_key = Some("diary_key_1".to_string());
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(host.lineage_logs().is_empty(), "diary chat_key leaked logs");

    // 5. host.chat_used_diary(...) == true
    let p = base_prepared(tools.clone());
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]).with_chat_used_diary(true);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(
        host.lineage_logs().is_empty(),
        "chat_used_diary=true leaked logs"
    );

    // 6. Mid-turn Diary tool invocation disarms tracker immediately before Round 1
    let p = base_prepared(tools);
    let replies = vec![
        sse_tool_calls(&[("d1", "diary_read_today", "{}")]),
        sse_answer("Checked."),
    ];
    let host = TelemetryHost::new(true, replies);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    let logs = host.lineage_logs();
    // Round 0 ran before any Diary tool was called; Round 1 (which carries the Diary tool result)
    // MUST emit ZERO lineage logs!
    assert_eq!(
        logs.len(),
        1,
        "Round 1 after diary_read_today must emit zero lineage logs: {logs:?}"
    );
    assert!(logs[0].contains("round=0 "), "{}", logs[0]);

    // 7. Pre-existing Diary tool call in initial messages disables telemetry from Round 0
    let mut p_hist = base_prepared(vec![tool_schema("web_search", "Search")]);
    p_hist.messages.push(js::obj([
        ("role", js::s("assistant")),
        ("content", JValue::Null),
        (
            "tool_calls",
            JValue::Arr(vec![js::obj([
                ("id", js::s("d0")),
                ("type", js::s("function")),
                (
                    "function",
                    js::obj([
                        ("name", js::s("mcp__noevia_diary__read")),
                        ("arguments", js::s("{}")),
                    ]),
                ),
            ])]),
        ),
    ]));
    let host_hist = TelemetryHost::new(true, vec![sse_answer("ok")]);
    assert_eq!(
        block_on(native::run(
            &host_hist,
            &Process::default(),
            &helpers(),
            &p_hist
        )),
        Ended::Done
    );
    assert!(
        host_hist.lineage_logs().is_empty(),
        "pre-existing Diary tool in messages leaked logs"
    );
}

#[test]
fn novie_turns_are_never_altered_or_blocked_by_prefix_lineage_telemetry() {
    let replies = vec![
        sse_tool_calls(&[("c1", "web_search", r#"{"q":"novie"}"#)]),
        sse_answer("Novie reply."),
    ];
    let tools = vec![tool_schema("web_search", "Search")];
    let mut p = base_prepared(tools);
    p.novie_exempt = true;
    p.space_id = Some("novie".to_string());

    let host_off = TelemetryHost::new(false, replies.clone());
    let host_on = TelemetryHost::new(true, replies);
    assert_eq!(
        block_on(native::run(&host_off, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert_eq!(
        block_on(native::run(&host_on, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert_eq!(host_off.requests(), host_on.requests());
    assert_eq!(host_off.events(), host_on.events());
    assert_eq!(host_on.lineage_logs().len(), 2);
}

#[test]
fn f1_diary_gate_tool_list_id_context_id_prefetch_and_alt_shapes_fail_closed() {
    let tools = vec![
        tool_schema("web_search", "Search"),
        tool_schema("diary_read_today", "Read diary"),
    ];

    // 1. p.gate_tool = Some("diary_read_today") in required mode (no prefetch)
    let mut p = base_prepared(tools.clone());
    p.gate_tool = Some("diary_read_today".to_string());
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(
        host.lineage_logs().is_empty(),
        "gate_tool=diary_read_today leaked logs"
    );

    // 2. p.gate_tool = Some("diary_read_today") with prefetch blocked by policy (early return)
    let mut p = base_prepared(tools.clone());
    p.gate_tool = Some("diary_read_today".to_string());
    p.gate_prefetch = Some(js::obj([("q", js::s("today"))]));
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]).with_tool_policy("block");
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(
        host.lineage_logs().is_empty(),
        "blocked diary prefetch leaked logs"
    );

    // 3. p.gate_tool = Some("diary_read_today") with failing prefetch execution (early return)
    let mut p = base_prepared(tools.clone());
    p.gate_tool = Some("diary_read_today".to_string());
    p.gate_prefetch = Some(js::obj([("q", js::s("today"))]));
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]).with_fail_tools(true);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(
        host.lineage_logs().is_empty(),
        "failed diary prefetch leaked logs"
    );

    // 4. p.title.list_id naming a Diary project while p.project_id is None
    let mut p = base_prepared(tools.clone());
    p.project_id = None;
    p.title.list_id = Some("cowork-diary-extras".to_string());
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(
        host.lineage_logs().is_empty(),
        "title.list_id=cowork-diary-extras leaked logs"
    );

    // 5. p.context_id naming a Diary context directly
    let mut p = base_prepared(tools.clone());
    p.context_id = Some("diary-ctx-1".to_string());
    let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(
        host.lineage_logs().is_empty(),
        "context_id=diary-ctx-1 leaked logs"
    );

    // 6. p.context_id checked via host.chat_used_diary when chat_id/chat_key/title.chat_id absent
    let mut p = base_prepared(tools.clone());
    p.chat_id = None;
    p.chat_key = None;
    p.title.chat_id = String::new();
    p.context_id = Some("ctx-tainted-99".to_string());
    let host =
        TelemetryHost::new(true, vec![sse_answer("ok")]).with_diary_chat_id("ctx-tainted-99");
    assert_eq!(
        block_on(native::run(&host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert!(
        host.lineage_logs().is_empty(),
        "chat_used_diary(context_id)=true leaked logs"
    );

    // 7. Alternate Diary tool shapes in pre-compaction p.messages (function_call, tool_use)
    for extra_msg in [
        js::obj([
            ("role", js::s("assistant")),
            (
                "function_call",
                js::obj([
                    ("name", js::s("diary_read_today")),
                    ("arguments", js::s("{}")),
                ]),
            ),
        ]),
        js::obj([
            ("role", js::s("assistant")),
            (
                "content",
                JValue::Arr(vec![js::obj([
                    ("type", js::s("tool_use")),
                    ("id", js::s("tu1")),
                    ("name", js::s("diary_read_month")),
                    ("input", JValue::Obj(Vec::new())),
                ])]),
            ),
        ]),
    ] {
        let mut p = base_prepared(tools.clone());
        p.messages.push(extra_msg);
        let host = TelemetryHost::new(true, vec![sse_answer("ok")]);
        assert_eq!(
            block_on(native::run(&host, &Process::default(), &helpers(), &p)),
            Ended::Done
        );
        assert!(
            host.lineage_logs().is_empty(),
            "alternate diary tool shape leaked logs"
        );
    }
}

#[test]
fn f2_effort_hint_and_real_to_hint_refusal_retry_observe_actual_wire_requests() {
    let tools = vec![tool_schema("web_search", "Search")];

    // 1. Mode::Hint prepends HINT_HIGH as messages[0]; telemetry must hash actual wire messages (3).
    let mut p_hint = base_prepared(tools.clone());
    p_hint.effort = "high".to_string();
    let host_hint = TelemetryHost::new(true, vec![sse_answer("High effort answer.")]);
    assert_eq!(
        block_on(native::run(
            &host_hint,
            &Process::default(),
            &helpers(),
            &p_hint
        )),
        Ended::Done
    );
    let hint_reqs = host_hint.requests();
    assert_eq!(hint_reqs.len(), 1);
    let wire_msgs = match hint_reqs[0].get("messages") {
        JValue::Arr(m) => m.as_slice(),
        _ => panic!("expected messages array"),
    };
    assert_eq!(wire_msgs.len(), 3, "Mode::Hint must prepend HINT_HIGH");
    let wire_tools = match hint_reqs[0].get("tools") {
        JValue::Arr(t) => t.as_slice(),
        _ => &[],
    };
    let expected_report = chat_turn::prefix_lineage::PrefixLineageTracker::new()
        .observe_request(wire_msgs, wire_tools);
    let hint_logs = host_hint.lineage_logs();
    assert_eq!(hint_logs, vec![expected_report.format_log_line()]);
    assert!(hint_logs[0].contains("msgs=3 "), "{}", hint_logs[0]);

    // 2. Mode::Real -> Mode::Hint refusal retry: HTTP 400 refusing reasoning_effort switches to
    //    Mode::Hint and prepends HINT_HIGH at messages[0] -> must emit round=1 bust=system!
    let mut p_real = base_prepared(tools);
    p_real.effort = "high".to_string();
    p_real.provider.capabilities = js::obj([("reasoningEffortParam", JValue::Bool(true))]);

    let make_replies = || {
        vec![
            MockReply::status_text(
                400,
                r#"{"error":"unsupported parameter: reasoning_effort"}"#,
            ),
            MockReply::sse(sse_answer("Retried with hint.")),
        ]
    };

    let host_off = TelemetryHost::with_replies(false, make_replies());
    assert_eq!(
        block_on(native::run(
            &host_off,
            &Process::default(),
            &helpers(),
            &p_real
        )),
        Ended::Done
    );

    let host_on = TelemetryHost::with_replies(true, make_replies());
    assert_eq!(
        block_on(native::run(
            &host_on,
            &Process::default(),
            &helpers(),
            &p_real
        )),
        Ended::Done
    );

    assert_eq!(host_off.requests(), host_on.requests());
    assert_eq!(host_off.events(), host_on.events());
    let logs = host_on.lineage_logs();
    assert_eq!(
        logs.len(),
        2,
        "must observe both Mode::Real and Mode::Hint retry: {logs:?}"
    );
    assert!(
        logs[0].starts_with("[prefix-lineage] round=0 msgs=2 shared=0 prev_msgs=0 ")
            && logs[0].ends_with(" bust=none"),
        "{}",
        logs[0]
    );
    assert!(
        logs[1].starts_with("[prefix-lineage] round=1 msgs=3 shared=0 prev_msgs=2 ")
            && logs[1].ends_with(" bust=system"),
        "expected Mode::Real->Mode::Hint retry to report bust=system: {}",
        logs[1]
    );
}

#[test]
fn f2_mid_stream_forced_answer_and_empty_stream_fallback_are_observed_without_mutation() {
    let tools = vec![tool_schema("web_search", "Search")];

    // 1. Mid-stream thinking-cap cut -> forced_answer_body strips tools and updates messages.
    let mut p_cap = base_prepared(tools.clone());
    p_cap.effort = "low".to_string();
    let long_reasoning = "thinking step ".repeat(400);
    let make_cap_replies = || {
        vec![
            MockReply::sse(sse_reasoning_only(&long_reasoning)),
            MockReply::sse(sse_answer("Forced concise answer.")),
        ]
    };

    let host_cap_off = TelemetryHost::with_replies(false, make_cap_replies());
    assert_eq!(
        block_on(native::run(
            &host_cap_off,
            &Process::default(),
            &helpers(),
            &p_cap
        )),
        Ended::Done
    );
    let host_cap_on = TelemetryHost::with_replies(true, make_cap_replies());
    assert_eq!(
        block_on(native::run(
            &host_cap_on,
            &Process::default(),
            &helpers(),
            &p_cap
        )),
        Ended::Done
    );

    assert_eq!(host_cap_off.requests(), host_cap_on.requests());
    assert_eq!(host_cap_off.events(), host_cap_on.events());
    assert_eq!(
        host_cap_on.requests().len(),
        2,
        "expected round 0 + forced_answer_body wire requests"
    );
    let cap_logs = host_cap_on.lineage_logs();
    assert_eq!(
        cap_logs.len(),
        2,
        "must observe both round 0 and mid-stream forced_answer_body: {cap_logs:?}"
    );
    assert!(cap_logs[0].ends_with(" bust=none"), "{}", cap_logs[0]);
    assert!(
        cap_logs[1].ends_with(" bust=tools") || cap_logs[1].ends_with(" bust=multiple"),
        "forced_answer_body strips tools and updates user prompt: {}",
        cap_logs[1]
    );

    // 2. Empty stream triggers non-streaming fallback() -> both wire requests observed cleanly.
    let p_fb = base_prepared(tools);
    let fallback_json = js::stringify(&js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            (
                "message",
                js::obj([
                    ("role", js::s("assistant")),
                    ("content", js::s("Fallback non-streaming answer.")),
                ]),
            ),
            ("finish_reason", js::s("stop")),
        ])]),
    )]));
    let make_fb_replies = || {
        vec![
            MockReply::sse(vec!["data: [DONE]\n\n".to_string()]),
            MockReply::status_text(200, fallback_json.clone()),
        ]
    };

    let host_fb_off = TelemetryHost::with_replies(false, make_fb_replies());
    assert_eq!(
        block_on(native::run(
            &host_fb_off,
            &Process::default(),
            &helpers(),
            &p_fb
        )),
        Ended::Done
    );
    let host_fb_on = TelemetryHost::with_replies(true, make_fb_replies());
    assert_eq!(
        block_on(native::run(
            &host_fb_on,
            &Process::default(),
            &helpers(),
            &p_fb
        )),
        Ended::Done
    );

    assert_eq!(host_fb_off.requests(), host_fb_on.requests());
    assert_eq!(host_fb_off.events(), host_fb_on.events());
    assert_eq!(host_fb_on.requests().len(), 2);
    let fb_logs = host_fb_on.lineage_logs();
    assert_eq!(
        fb_logs.len(),
        2,
        "must observe both empty round 0 and fallback() wire request: {fb_logs:?}"
    );
    assert!(fb_logs[0].contains("round=0 "), "{}", fb_logs[0]);
    assert!(fb_logs[1].contains("round=1 "), "{}", fb_logs[1]);
}
