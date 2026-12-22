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
use chat_turn::native::text::{
    PLAIN_FINAL_ANSWER_NOTE, REPETITION_REASONING_WARNING, REPETITION_STOP_WARNING,
};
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

    async fn chat_used_diary(&self, _chat: &str) -> bool {
        false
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
    let row = "Alice,12,north\nBob,18,south\nCarol,25,east\n"; // 42 chars -> raw CSV structured bar trips at 391 copies (~16.4 KB)
    let mut stream = vec![sse_content("CSV summary:\n")];
    for _ in 0..460 {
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
        host.read_count() < 420,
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
    // #4160: feeding the emitted SSE stream into TurnRecord keeps the trimmed reply alongside
    // `error: true` and the "stopped repeating" `failure` note (matching Node assistantEntry()),
    // while `partial_entry()` stays `None` so it is never saved as a normal interrupted partial.
    let mut rec = TurnRecord::at(1_794_571_200_000);
    for ev in &events {
        rec.observe(ev);
    }
    let entry = rec
        .assistant_entry()
        .expect("repetition-cut turn must keep trimmed entry with error + failure note (#4160)");
    let saved_content = entry.get("content").as_str().unwrap_or("");
    assert!(
        saved_content.starts_with("CSV summary:\n"),
        "saved trimmed entry must preserve prefix: {saved_content:?}"
    );
    assert!(
        saved_content.len() < 160,
        "saved entry must be trimmed, not full loop: len={}",
        saved_content.len()
    );
    assert_eq!(entry.get("error"), &JValue::Bool(true));
    assert_eq!(
        entry.get("failure").as_str(),
        Some(chat_turn::native::text::REPETITION_STOP_WARNING)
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
        let total_frames = (4096 / phrase.chars().count()) + 150;
        let mut stream = vec![sse_content("Answer:\n")];
        for _ in 0..total_frames {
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
            host.read_count() < total_frames,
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
    for _ in 0..450 {
        stream.push(sse_content(row));
    }
    stream.push(sse_finish("stop"));
    stream.push("data: [DONE]\n\n".to_owned());

    let host = ScriptHost::new(vec![stream]);
    let mut p = prepared_for("Qwen4-35B-A3B-Q8_0");
    p.message = "Repeat those 3 CSV rows 130 times verbatim.".to_owned();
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
    for _ in 0..450 {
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
    // Multi-frame forced answer with a brief non-looping reasoning delta + 6 content frames:
    // if rep_reasoning.reset() / rep_content.reset() were removed before the forced answer,
    // rep_reasoning.tripped would stay true and kill the forced answer on its first delta (#4145).
    let forced_answer = vec![
        sse_reasoning("Summarizing now.\n"),
        sse_content("Total "),
        sse_content("rows: "),
        sse_content("3 "),
        sse_content("(sum "),
        sse_content("= 55"),
        sse_content(")."),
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
    let all_deltas: String = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert_eq!(all_deltas, "Total rows: 3 (sum = 55).");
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
    // #4146: no tool exchange ran before the round-0 forced answer, so the markup retry note must
    // NOT claim tool results exist or request citations.
    let reqs = host.requests();
    assert_eq!(reqs.len(), 3);
    let JValue::Arr(messages) = reqs[2].get("messages") else {
        panic!("messages array");
    };
    let last_user = messages.last().unwrap().get("content").as_str().unwrap();
    let last_lower = last_user.to_ascii_lowercase();
    assert!(
        last_user.contains(PLAIN_FINAL_ANSWER_NOTE),
        "round-0 forced-answer markup retry must use PLAIN_FINAL_ANSWER_NOTE: {last_user:?}"
    );
    assert!(
        !last_lower.contains("tool results") && !last_lower.contains("cite"),
        "round-0 forced-answer markup retry must not mention tool results or citations: {last_user:?}"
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
    for _ in 0..460 {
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
    for _ in 0..460 {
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

/// #4145: if the forced answer ITSELF loops in reasoning, the guard must stop immediately as an
/// error after EXACTLY 2 requests (never issuing a 3rd forced-answer request; kills `!forced_used` mutant).
#[test]
fn reasoning_loop_inside_forced_answer_stops_after_exactly_two_requests_4145() {
    let thought = "Wait, let me re-read the 3 CSV rows carefully.\n";
    let looping_round: Vec<String> = (0..30).map(|_| sse_reasoning(thought)).collect();
    let looping_forced: Vec<String> = (0..30).map(|_| sse_reasoning(thought)).collect();
    // Provide a 3rd dummy response so dropping `!forced_used` would visibly fire a 3rd request.
    let unreachable_third = vec![
        sse_content("Should never be reached."),
        sse_finish("stop"),
        "data: [DONE]\n\n".to_owned(),
    ];

    let host = ScriptHost::new(vec![looping_round, looping_forced, unreachable_third]);
    let p = prepared_for("Qwen4-35B-A3B-Q8_0");
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(
        ended,
        Ended::Error,
        "a reasoning loop inside the forced answer must terminate with Ended::Error"
    );
    assert_eq!(
        host.requests().len(),
        2,
        "must stop after exactly 2 requests (initial + single forced answer), never loop forced answers"
    );
    let events = host.events();
    assert!(events.iter().any(|e| {
        e.get("type").as_str() == Some("warning")
            && e.get("text").as_str() == Some(REPETITION_REASONING_WARNING)
    }));
    assert!(events.iter().any(is_repetition_error));
}

/// #4145: every legitimate repeated-output case measured in #4145 must stream completely untouched
/// with zero warnings or errors on a local model, even without the word "times" in the user prompt.
#[test]
fn legitimate_4145_repeated_answer_cases_pass_untouched() {
    let html_row = format!("<tr>{}</tr>\n", "<td>cell</td>".repeat(8));
    let html_grid = format!("<table>\n{}</table>\n", html_row.repeat(8));

    let json_obj = "  {\"id\": 0, \"status\": \"pending\", \"active\": false},\n";
    let json_40 = format!("[\n{}]\n", json_obj.repeat(40));

    let csv_row = "default,0,pending,false\n";
    let csv_100 = format!("name,count,status,active\n{}", csv_row.repeat(100));

    let na_row = "| N/A | N/A | N/A | N/A |\n";
    let na_table_40 = format!(
        "| A | B | C | D |\n|---|---|---|---|\n{}",
        na_row.repeat(40)
    );

    let punishment_100 = "I will not talk in class.\n".repeat(100);

    let cases: [(&str, &str, String); 5] = [
        (
            "8x8 HTML grid",
            "Generate an 8x8 HTML table grid.",
            html_grid,
        ),
        (
            "40 JSON objects",
            "Generate 40 default JSON objects.",
            json_40,
        ),
        ("100 CSV rows", "Generate 100 default CSV rows.", csv_100),
        (
            "40 | N/A | table rows",
            "Generate a 40-row placeholder table.",
            na_table_40,
        ),
        (
            "100 punishment lines without 'times'",
            "Write a hundred lines of 'I will not talk in class.'",
            punishment_100,
        ),
    ];

    for (label, prompt, body) in cases {
        let chars: Vec<char> = body.chars().collect();
        let mut stream: Vec<String> = chars
            .chunks(16)
            .map(|c| sse_content(&c.iter().collect::<String>()))
            .collect();
        stream.push(sse_finish("stop"));
        stream.push("data: [DONE]\n\n".to_owned());

        let host = ScriptHost::new(vec![stream]);
        let mut p = prepared_for("Qwen4-35B-A3B-Q8_0");
        p.message = prompt.to_owned();
        let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
        assert_eq!(ended, Ended::Done, "case {label} must finish cleanly");
        assert!(
            !host
                .events()
                .iter()
                .any(|e| matches!(e.get("type").as_str(), Some("warning") | Some("error"))),
            "case {label} must emit zero warnings or errors"
        );
        let streamed: String = host
            .events()
            .iter()
            .filter(|e| e.get("type").as_str() == Some("delta"))
            .filter_map(|e| e.get("text").as_str())
            .collect();
        assert_eq!(streamed, body, "case {label} output must arrive untouched");
    }
}

/// #4145: a ~600-char repeated prose paragraph loop must trip in both answer text and reasoning.
#[test]
fn long_600_char_paragraph_loop_trips_in_content_and_reasoning_4145() {
    let para = "When evaluating the quarterly budget spreadsheet across all three regional offices, we must reconcile every line item against the audited ledger before computing the final variance and rolling forecast. Each department submits its cost center breakdown on the fifth business day, and the finance controller verifies currency conversions, accrual adjustments, and vendor credit memos against the master chart of accounts so that no duplicate invoice or unrecorded rebate distorts the consolidated operating margin reported to leadership at the close of the fiscal period.\n\n";
    assert!(para.chars().count() >= 550 && para.chars().count() <= 700);

    // 1) In answer text: stops early with Ended::Error.
    let mut content_stream: Vec<String> = (0..12).map(|_| sse_content(para)).collect();
    content_stream.push("data: [DONE]\n\n".to_owned());
    let host = ScriptHost::new(vec![content_stream]);
    let p = prepared_for("Qwen4-35B-A3B-Q8_0");
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Error);
    assert!(host.events().iter().any(is_repetition_error));

    // 2) In reasoning: cuts reasoning and forces a clean answer.
    let reasoning_stream: Vec<String> = (0..12).map(|_| sse_reasoning(para)).collect();
    let forced = vec![
        sse_content("Budget "),
        sse_content("variance "),
        sse_content("is "),
        sse_content("zero."),
        sse_finish("stop"),
        "data: [DONE]\n\n".to_owned(),
    ];
    let host2 = ScriptHost::new(vec![reasoning_stream, forced]);
    let ended2 = block_on(native::run(&host2, &Process::default(), &helpers(), &p));
    assert_eq!(ended2, Ended::Done);
    assert_eq!(host2.requests().len(), 2);
}

/// #4151 LOW2: if a round has already emitted partial content before reasoning starts looping,
/// it must stop immediately with `Ended::Error` after 1 request (never issuing a forced answer
/// that would discard/duplicate already-streamed content; also pins `!round.has_content`).
#[test]
fn partial_content_before_reasoning_loop_stops_without_forced_answer_4151() {
    let thought = "Wait, let me re-read the 3 CSV rows carefully.\n";
    let mut stream = vec![sse_content("Partial answer prefix. ")];
    for _ in 0..30 {
        stream.push(sse_reasoning(thought));
    }
    let unreachable_forced = vec![
        sse_content("Should never be reached."),
        sse_finish("stop"),
        "data: [DONE]\n\n".to_owned(),
    ];

    let host = ScriptHost::new(vec![stream, unreachable_forced]);
    let p = prepared_for("Qwen4-35B-A3B-Q8_0");
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Error);
    assert_eq!(
        host.requests().len(),
        1,
        "partial content before reasoning loop must not issue a forced-answer request"
    );
    assert!(host.events().iter().any(is_repetition_error));
}
