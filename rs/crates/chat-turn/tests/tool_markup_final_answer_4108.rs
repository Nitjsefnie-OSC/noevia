//! #4108:
//! - When a tool-offering round hits the thinking cap and `forced_answer_body` strips `tools`,
//!   the markup guard must arm before streaming the forced answer so raw `<tool_call>` markup
//!   never leaks into deltas or saved history.
//! - When a no-tools final pass emits raw `<tool_call>` markup after tool rounds, the single
//!   retry folds prior `assistant(tool_calls)` + `role: "tool"` exchanges into plain user context
//!   so the chat template does not re-render `<tool_call>` syntax right above the prompt.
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
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::prepared::Prepared;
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
    clock: Mutex<f64>,
    uuids: Mutex<u64>,
}

impl ScriptHost {
    fn new(replies: Vec<Vec<String>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            events: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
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
        false
    }

    fn title_save(&self, _l: Option<&str>, _c: &str, _t: &str, _f: &str) {}

    fn record_usage(&self, _model: &str, _reported: &JValue) {}

    fn user_id(&self) -> String {
        "qa-user".to_owned()
    }

    fn uuid(&self) -> String {
        let mut n = self.uuids.lock().unwrap();
        *n += 1;
        format!("qa-uuid-{}", *n)
    }

    fn tool_policy(&self, _name: &str, _write: bool) -> String {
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
        Ran::Done {
            text: "SQLite official site: https://sqlite.org/ — SQLite is an embedded SQL database engine.".to_owned(),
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
        source_links: &chat_turn::helpers::source_links,
        fallback_text: &|sources| chat_turn::helpers::fallback_text(sources),
        final_answer_note: chat_turn::helpers::FINAL_ANSWER_NOTE,
        tool_result_cap: 120_000,
    }
}

fn prepared_with_search(model: &str, effort: &str) -> Prepared {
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
    p.effort = effort.to_owned();
    p.provider.local_engine = true;
    p.model_lease = false;
    p.manager_enabled = false;
    p.title.enabled = false;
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
    p
}

fn sse_delta(field: &str, text: &str) -> String {
    let chunk = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([("delta", js::obj([(field, js::s(text))]))])]),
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

#[test]
fn forced_answer_after_thinking_cap_blocks_raw_tool_call_markup_4108() {
    let p = prepared_with_search("Qwen3.8-Flash-Next-GSQ-RCO-abliterated", "low");
    // Request 1: tool-offering round hits thinking cap (exceeds low cap in reasoning_content).
    // Request 2: forced_answer_body (tools stripped) emits raw <tool_call><function=tavily_search>.
    // Request 3: markup_cut retry emits the clean plain-text final answer.
    let huge_thinking = "Evaluating query carefully. ".repeat(1500);
    let host = ScriptHost::new(vec![
        vec![
            sse_delta("reasoning_content", &huge_thinking),
            "data: [DONE]\n\n".to_owned(),
        ],
        vec![
            sse_delta("content", "<tool_call>\n<function=tavily_search>\n"),
            sse_delta(
                "content",
                "<parameter=query>sqlite</parameter>\n</function>\n</tool_call>",
            ),
            "data: [DONE]\n\n".to_owned(),
        ],
        vec![
            sse_delta(
                "content",
                "SQLite is an embedded SQL database engine (https://sqlite.org/).",
            ),
            "data: [DONE]\n\n".to_owned(),
        ],
    ]);

    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert!(matches!(ended, Ended::Done));

    let deltas: String = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert!(
        !deltas.contains("<tool_call>") && !deltas.contains("<function="),
        "forced answer must never leak raw tool-call markup: {deltas:?}"
    );
    assert!(
        deltas.contains("SQLite is an embedded SQL database engine"),
        "clean retry answer must be emitted: {deltas:?}"
    );
    assert_eq!(
        host.requests().len(),
        3,
        "initial + forced answer + clean retry"
    );
}

#[test]
fn markup_retry_after_tool_rounds_folds_tool_exchanges_4108() {
    let p = prepared_with_search("Qwen3.8-Flash-Next-GSQ-RCO-abliterated", "medium");
    // Round 0: tool call #1 (tavily_search)
    // Round 1: tool call #2 (tavily_search)
    // Round 2: tool call #3 (last tool round -> triggers final_pass)
    // Round 3 (final_pass): emits raw <tool_call><function=tavily_search>
    // Round 4 (markup_cut retry): receives folded messages (no tool_calls / no role:tool) and writes answer.
    let host = ScriptHost::new(vec![
        vec![
            sse_tool_call("c1", "tavily_search", r#"{"query":"sqlite official"}"#),
            "data: [DONE]\n\n".to_owned(),
        ],
        vec![
            sse_tool_call("c2", "tavily_search", r#"{"query":"sqlite summary"}"#),
            "data: [DONE]\n\n".to_owned(),
        ],
        vec![
            sse_tool_call("c3", "tavily_search", r#"{"query":"sqlite home page"}"#),
            "data: [DONE]\n\n".to_owned(),
        ],
        vec![
            sse_delta("content", "<tool_call>\n<function=tavily_search>\n<parameter=query>sqlite</parameter>\n</function>\n</tool_call>"),
            "data: [DONE]\n\n".to_owned(),
        ],
        vec![
            sse_delta("content", "SQLite (https://sqlite.org/) is a self-contained SQL database engine."),
            "data: [DONE]\n\n".to_owned(),
        ],
    ]);

    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert!(matches!(ended, Ended::Done));

    let reqs = host.requests();
    assert_eq!(reqs.len(), 5, "3 tool rounds + final_pass + folded retry");
    let retry_body = &reqs[4];
    assert!(
        matches!(retry_body.get("tools"), JValue::Undefined),
        "retry must not offer tools"
    );
    let JValue::Arr(messages) = retry_body.get("messages") else {
        panic!("messages array");
    };
    assert!(
        messages
            .iter()
            .all(|m| matches!(m.get("tool_calls"), JValue::Undefined)
                && m.get("role").as_str() != Some("tool")),
        "markup_cut retry must fold tool_calls and role:tool out so the template renders no <tool_call>: {messages:?}"
    );
    let last_user = messages.last().unwrap();
    assert_eq!(last_user.get("role").as_str(), Some("user"));
    let text = last_user.get("content").as_str().unwrap();
    assert!(
        text.contains("https://sqlite.org/"),
        "folded tool results must stay available in the retry prompt: {text}"
    );
    assert!(
        text.contains(chat_turn::helpers::FINAL_ANSWER_NOTE),
        "retry prompt must still include FINAL_ANSWER_NOTE: {text}"
    );

    let deltas: String = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert!(
        !deltas.contains("<tool_call>") && !deltas.contains("<function="),
        "no raw tool-call markup may leak: {deltas:?}"
    );
    assert!(
        deltas.contains("SQLite (https://sqlite.org/) is a self-contained SQL database engine."),
        "final answer must reach client: {deltas:?}"
    );
}
