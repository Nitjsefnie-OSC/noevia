//! #4031 / #4102: end-to-end native turn repetition-guard tests (real loops + near-miss non-loops).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use chat_turn::host::{
    Answer, EditTarget, EngineRequest, GateRefusal, Host, Ran, Read, Scrub, Skill, Target, ToolRun,
};
use chat_turn::js;
use chat_turn::native::text::{REPETITION_REASONING_WARNING, REPETITION_STOP_WARNING};
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::prepared::Prepared;
use chat_turn::record::TurnRecord;
use context_fit::CompactionCheckpoint;
use js_json::{wtf16, JValue};

const FIXTURE: &str = include_str!("fixtures/node-turns.v1.json");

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

struct ScriptHost {
    replies: Mutex<VecDeque<Vec<String>>>,
    events: Mutex<Vec<JValue>>,
    requests: Mutex<Vec<JValue>>,
    reads: Mutex<usize>,
    tool_execs: Mutex<usize>,
    title_calls: Mutex<usize>,
    clock: Mutex<f64>,
    uuids: Mutex<u64>,
}

impl ScriptHost {
    fn new(replies: Vec<Vec<String>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            events: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            reads: Mutex::new(0),
            tool_execs: Mutex::new(0),
            title_calls: Mutex::new(0),
            clock: Mutex::new(1_794_571_200_000.0),
            uuids: Mutex::new(0),
        }
    }

    fn events(&self) -> Vec<JValue> {
        self.events.lock().unwrap().clone()
    }

    fn requests(&self) -> Vec<JValue> {
        self.requests.lock().unwrap().clone()
    }

    fn read_count(&self) -> usize {
        *self.reads.lock().unwrap()
    }

    fn tool_execs(&self) -> usize {
        *self.tool_execs.lock().unwrap()
    }

    fn title_calls(&self) -> usize {
        *self.title_calls.lock().unwrap()
    }
}

impl Host for ScriptHost {
    type Body = MockBody;

    fn emit(&self, event: &JValue) {
        self.events.lock().unwrap().push(event.clone());
    }

    fn left(&self) -> bool {
        false
    }

    fn now_ms(&self) -> f64 {
        let mut c = self.clock.lock().unwrap();
        *c += 1.0;
        *c
    }

    async fn lease(&self, _model: &str) -> Result<Option<Vec<(String, String)>>, GateRefusal> {
        Ok(None)
    }

    fn release_lease(&self) {}

    async fn health(&self) -> Option<JValue> {
        None
    }

    async fn load(&self, _model: &str) -> bool {
        true
    }

    async fn template_allows_tools(&self, _model: &str) -> bool {
        true
    }

    async fn request(&self, request: &EngineRequest) -> Result<Answer<Self::Body>, String> {
        let parsed = wtf16::parse(&request.body).unwrap_or(JValue::Null);
        self.requests.lock().unwrap().push(parsed);
        let lines = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected engine request");
        Ok(Answer {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: MockBody {
                chunks: lines.into_iter().map(String::into_bytes).collect(),
            },
        })
    }

    async fn read(&self, body: &mut Self::Body, _idle_ms: Option<u64>) -> Read {
        *self.reads.lock().unwrap() += 1;
        match body.chunks.pop_front() {
            Some(c) => Read::Chunk(c),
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
        *self.title_calls.lock().unwrap() += 1;
        true
    }

    fn title_save(&self, _l: Option<&str>, _c: &str, _t: &str, _f: &str) {
        *self.title_calls.lock().unwrap() += 1;
    }

    fn record_usage(&self, _m: &str, _r: &JValue) {}

    fn user_id(&self) -> String {
        "qa-user".to_owned()
    }

    fn uuid(&self) -> String {
        let mut n = self.uuids.lock().unwrap();
        *n += 1;
        format!("qa-uuid-{}", *n)
    }

    fn tool_policy(&self, _n: &str, _w: bool) -> String {
        "allow".to_owned()
    }

    async fn write_target(&self, _n: &str, _a: &str, _k: Option<&str>) -> Target {
        Target::None
    }

    async fn edit_target(&self, _p: Option<&str>, _n: &str, _a: &str) -> EditTarget {
        EditTarget::Failed
    }

    async fn permission_binding(
        &self,
        _c: Option<&str>,
        _s: &str,
        _h: &JValue,
    ) -> Result<JValue, ()> {
        Ok(JValue::Null)
    }

    async fn chat_wide_approved(
        &self,
        _c: Option<&str>,
        _s: &str,
        _b: &JValue,
        _k: &str,
    ) -> Option<String> {
        None
    }

    async fn open_approval(&self, _r: &JValue) -> bool {
        false
    }

    async fn await_approval(&self, _r: &JValue) -> String {
        "deny".to_owned()
    }

    async fn revoke_grant(&self, _c: Option<&str>) {}
    fn audit(&self, _e: &str, _d: &JValue) {}

    async fn execute_tool(&self, _run: &ToolRun) -> Ran {
        *self.tool_execs.lock().unwrap() += 1;
        Ran::Done {
            text: "ok".to_owned(),
            failed: false,
            not_run: false,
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
        "continue".to_owned()
    }

    async fn condense(
        &self,
        _k: &str,
        _m: &str,
        _t: &str,
        _r: &str,
        _mod: &str,
    ) -> Option<(String, JValue)> {
        None
    }

    async fn reasoner_trace(&self, _t: &JValue, _c: f64, _ms: f64) {}

    async fn save_compaction_checkpoint(
        &self,
        _id: &str,
        _cp: &CompactionCheckpoint,
    ) -> Result<(), String> {
        Ok(())
    }
}

fn helpers() -> Helpers<'static> {
    Helpers {
        clean_search_args: &|_name, args| args.to_owned(),
        announces_tool_action: &|_| false,
        announced_note: "",
        reduce_tool_result: &|text, _max| text.to_owned(),
        source_links: &|_| Vec::new(),
        fallback_text: &|_| "fallback".to_owned(),
        final_answer_note: "Write the final answer.",
        tool_result_cap: 120_000,
    }
}

fn prepared_for(model: &str) -> Prepared {
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases") else {
        panic!("cases array");
    };
    let plain = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .unwrap();
    let mut p = Prepared::read(plain.get("handoff").get("prepared")).unwrap();
    p.model = model.to_owned();
    p.effort = "default".to_owned();
    p.provider.local_engine = true;
    p.model_lease = false;
    p.manager_enabled = false;
    p.title.enabled = false;
    p.tools.clear();
    p.routes.clear();
    p
}

fn sse_content(text: &str) -> String {
    let chunk = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([(
            "delta",
            js::obj([("content", js::s(text))]),
        )])]),
    )]);
    format!("data: {}\n\n", js::stringify(&chunk))
}

fn sse_reasoning(text: &str) -> String {
    let chunk = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([(
            "delta",
            js::obj([("reasoning_content", js::s(text))]),
        )])]),
    )]);
    format!("data: {}\n\n", js::stringify(&chunk))
}

fn sse_finish(reason: &str) -> String {
    let chunk = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            ("delta", js::obj(Vec::<(String, JValue)>::new())),
            ("finish_reason", js::s(reason)),
        ])]),
    )]);
    format!("data: {}\n\n", js::stringify(&chunk))
}

fn sse_tool_call(id: &str, name: &str, args: &str) -> String {
    let chunk = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([(
            "delta",
            js::obj([(
                "tool_calls",
                JValue::Arr(vec![js::obj([
                    ("index", js::n(0.0)),
                    ("id", js::s(id)),
                    ("type", js::s("function")),
                    (
                        "function",
                        js::obj([("name", js::s(name)), ("arguments", js::s(args))]),
                    ),
                ])]),
            )]),
        )])]),
    )]);
    format!("data: {}\n\n", js::stringify(&chunk))
}

fn is_repetition_error(e: &JValue) -> bool {
    e.get("type").as_str() == Some("error")
        && e.get("code").as_str() == Some("repetition_loop")
        && e.get("text").as_str() == Some(REPETITION_STOP_WARNING)
}

#[test]
fn content_repetition_loop_stops_early_as_error_skips_title_and_trims_record() {
    let row = "Alice,12,north\nBob,18,south\nCarol,25,east\n"; // 42 chars -> trips at 19 copies (798 chars)
    let mut stream = vec![sse_content("CSV summary:\n")];
    for _ in 0..40 {
        stream.push(sse_content(row));
    }
    stream.push("data: [DONE]\n\n".to_owned());

    let host = ScriptHost::new(vec![stream]);
    let mut p = prepared_for("Qwen4-35B-A3B-Q8_0");
    // Even with auto-title enabled, a cut loop must NOT generate/save a title.
    p.title.enabled = true;
    p.title.chat_id = "qa-chat-rep".to_owned();
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Error);
    assert!(
        host.read_count() < 25,
        "must stop the looping stream early, got {} reads",
        host.read_count()
    );
    assert_eq!(
        host.title_calls(),
        0,
        "a repetition-cut turn must not trigger title generation"
    );
    let events = host.events();
    assert!(events.iter().any(is_repetition_error));
    assert!(
        !events
            .iter()
            .any(|e| e.get("type").as_str() == Some("done")),
        "a repetition-cut turn must not emit a terminal done event"
    );
    // Feeding the emitted SSE stream into TurnRecord marks it failed so detached/Diary turns
    // never save a cut loop as a complete or partial transcript entry.
    let mut rec = TurnRecord::at(1_794_571_200_000);
    for ev in &events {
        rec.observe(ev);
    }
    assert!(
        rec.assistant_entry().is_none(),
        "failed repetition-cut turn with no applied writes must not save an assistant entry"
    );
    assert!(
        rec.partial_entry().is_none(),
        "failed repetition-cut turn must not save a partial entry"
    );
    // And verify the trimming helper collapses the streamed loop back to the legitimate prefix.
    let streamed: String = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    let trimmed = chat_turn::repetition::trim_repeated_tail(&streamed);
    assert!(
        trimmed.starts_with("CSV summary:\n"),
        "legitimate prefix must be preserved: {trimmed:?}"
    );
    assert!(
        trimmed.matches(row).count() <= 2,
        "repeated tail must be trimmed, got {} copies in {trimmed:?}",
        trimmed.matches(row).count()
    );
}

#[test]
fn short_two_to_five_char_repetition_loops_stop_early() {
    for phrase in ["yes, ", "ok! ", "ab"] {
        let mut stream = vec![sse_content("Answer:\n")];
        for _ in 0..500 {
            stream.push(sse_content(phrase));
        }
        stream.push("data: [DONE]\n\n".to_owned());

        let host = ScriptHost::new(vec![stream]);
        let p = prepared_for("Qwen4-35B-A3B-Q8_0");
        let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
        assert_eq!(
            ended,
            Ended::Error,
            "short loop {:?} must terminate with Ended::Error",
            phrase
        );
        assert!(
            host.read_count() < 450,
            "short loop {:?} must stop before exhausting stream, got {} reads",
            phrase,
            host.read_count()
        );
        assert!(host.events().iter().any(is_repetition_error));
    }
}

#[test]
fn user_requested_repetition_is_not_cut() {
    let row = "Alice,12,north\nBob,18,south\nCarol,25,east\n";
    let mut stream = Vec::new();
    for _ in 0..40 {
        stream.push(sse_content(row));
    }
    stream.push(sse_finish("stop"));
    stream.push("data: [DONE]\n\n".to_owned());

    let host = ScriptHost::new(vec![stream]);
    let mut p = prepared_for("Qwen4-35B-A3B-Q8_0");
    p.message = "Repeat those 3 CSV rows 40 times verbatim.".to_owned();
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    assert!(
        !host.events().iter().any(is_repetition_error),
        "user-requested repetition must not be cut by the content guard"
    );
}

#[test]
fn cloud_provider_skips_repetition_guard_by_default() {
    let row = "Alice,12,north\nBob,18,south\nCarol,25,east\n";
    let mut stream = Vec::new();
    for _ in 0..30 {
        stream.push(sse_content(row));
    }
    stream.push(sse_finish("stop"));
    stream.push("data: [DONE]\n\n".to_owned());

    let host = ScriptHost::new(vec![stream]);
    let mut p = prepared_for("claude-sonnet-4-6");
    p.provider.local_engine = false;
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    assert!(
        !host.events().iter().any(is_repetition_error),
        "cloud providers should not trip local repetition guard by default"
    );
}

#[test]
fn reasoning_repetition_loop_forces_clean_answer() {
    let thought = "Wait, let me re-read the 3 CSV rows carefully.\n"; // 47 chars -> trips at 17 copies (799 chars)
    let mut looping_reasoning = Vec::new();
    for _ in 0..30 {
        looping_reasoning.push(sse_reasoning(thought));
    }
    let forced_answer = vec![
        sse_content("Total rows: 3 (sum = 55)."),
        sse_finish("stop"),
        "data: [DONE]\n\n".to_owned(),
    ];

    let host = ScriptHost::new(vec![looping_reasoning, forced_answer]);
    let p = prepared_for("Qwen4-35B-A3B-Q8_0");
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);

    let reqs = host.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[1].get("chat_template_kwargs").get("enable_thinking"),
        &JValue::Bool(false)
    );
    let events = host.events();
    assert!(events.iter().any(|e| {
        e.get("type").as_str() == Some("warning")
            && e.get("text").as_str() == Some(REPETITION_REASONING_WARNING)
    }));
    assert!(events.iter().any(|e| {
        e.get("type").as_str() == Some("delta")
            && e.get("text").as_str() == Some("Total rows: 3 (sum = 55).")
    }));
}

#[test]
fn reasoning_repetition_forced_answer_arms_markup_guard_when_tools_stripped() {
    let thought = "Wait, let me re-read the 3 CSV rows carefully.\n";
    let mut looping_reasoning = Vec::new();
    for _ in 0..30 {
        looping_reasoning.push(sse_reasoning(thought));
    }
    // forced_answer_body strips tools; if the model emits raw <tool_call> markup,
    // the armed markup guard must block it from leaking into streamed delta events.
    let forced_with_markup = vec![
        sse_content("Sure! <tool_call>\n{\"name\":\"tavily_search\",\"arguments\":{\"query\":\"x\"}}\n</tool_call>"),
        sse_finish("stop"),
        "data: [DONE]\n\n".to_owned(),
    ];
    let clean_retry = vec![
        sse_content("Here is the direct answer without tool markup."),
        sse_finish("stop"),
        "data: [DONE]\n\n".to_owned(),
    ];

    let host = ScriptHost::new(vec![looping_reasoning, forced_with_markup, clean_retry]);
    let mut p = prepared_for("Qwen4-35B-A3B-Q8_0");
    p.tools = vec![js::obj([
        ("type", js::s("function")),
        (
            "function",
            js::obj([
                ("name", js::s("tavily_search")),
                ("description", js::s("Web search")),
            ]),
        ),
    ])];
    p.routes = vec![("tavily_search".to_owned(), "tavily".to_owned())];

    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let all_deltas: String = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert!(
        !all_deltas.contains("<tool_call>"),
        "raw tool_call markup must not leak on forced_answer_body after reasoning loop: {all_deltas:?}"
    );
}

#[test]
fn repetition_stop_never_executes_streamed_tool_calls_or_starts_another_round() {
    let row = "Alice,12,north\nBob,18,south\nCarol,25,east\n";
    let mut stream = vec![sse_tool_call(
        "tc-1",
        "tavily_search",
        r#"{"query":"sqlite"}"#,
    )];
    for _ in 0..30 {
        stream.push(sse_content(row));
    }
    stream.push("data: [DONE]\n\n".to_owned());

    let host = ScriptHost::new(vec![stream]);
    let mut p = prepared_for("Qwen4-35B-A3B-Q8_0");
    p.tools = vec![js::obj([
        ("type", js::s("function")),
        (
            "function",
            js::obj([
                ("name", js::s("tavily_search")),
                ("description", js::s("Web search")),
            ]),
        ),
    ])];
    p.routes = vec![("tavily_search".to_owned(), "tavily".to_owned())];

    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Error);
    assert_eq!(
        host.tool_execs(),
        0,
        "streamed tool calls must never execute after StreamEnd::Repetition"
    );
    assert_eq!(
        host.requests().len(),
        1,
        "no retry or final-answer round may run after StreamEnd::Repetition"
    );
    let events = host.events();
    let tr_pos = events
        .iter()
        .position(|e| {
            e.get("type").as_str() == Some("tool_result")
                && e.get("name").as_str() == Some("tavily_search")
                && e.get("notRun") == &JValue::Bool(true)
        })
        .expect("streamed tool call must be settled as notRun:true");
    let err_pos = events
        .iter()
        .position(is_repetition_error)
        .expect("must emit terminal repetition_loop error");
    assert!(
        tr_pos < err_pos,
        "tool_result notRun:true must precede terminal error event"
    );
    assert_eq!(
        err_pos,
        events.len() - 1,
        "nothing may follow the terminal error event"
    );
}

#[test]
fn coalesced_single_chunk_sse_frames_still_trip_repetition_guard() {
    let row = "Alice,12,north\nBob,18,south\nCarol,25,east\n";
    let mut coalesced = String::new();
    for _ in 0..30 {
        coalesced.push_str(&sse_content(row));
    }
    coalesced.push_str("data: [DONE]\n\n");

    let host = ScriptHost::new(vec![vec![coalesced]]);
    let p = prepared_for("Qwen4-35B-A3B-Q8_0");
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Error);
    assert!(
        host.events().iter().any(is_repetition_error),
        "coalesced multi-frame TCP chunk must count parsed SSE frames and still trip"
    );
}

#[test]
fn legitimate_repetition_streams_without_warning_or_error() {
    let body = format!(
        "{}\n{}\n[{}]\n{}\n",
        "assert_eq!(resp.status(), StatusCode::OK);\n".repeat(4),
        "| None ".repeat(12),
        "null, ".repeat(12),
        "Hello world!\n".repeat(20),
    );
    let chars: Vec<char> = body.chars().collect();
    let mut stream: Vec<String> = chars
        .chunks(6)
        .map(|c| sse_content(&c.iter().collect::<String>()))
        .collect();
    stream.push(sse_finish("stop"));
    stream.push("data: [DONE]\n\n".to_owned());

    let host = ScriptHost::new(vec![stream]);
    let p = prepared_for("Qwen4-35B-A3B-Q8_0");
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    assert!(
        !host
            .events()
            .iter()
            .any(|e| { matches!(e.get("type").as_str(), Some("warning") | Some("error")) }),
        "legitimate repetition must emit zero warnings or errors"
    );
}
