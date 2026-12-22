//! #4031:
//! - Shared model-id parity for nativeThinking (`qwen[3-9]` only; `qwen25-7b`, `qwen32-72b`,
//!   `qwen15-4b`, `hf/qwen35-9b-q4` stay Hint).
//! - Short coding prompt thinking-budget and mirrored vs unmirrored dual-field reasoning accounting.
//! - Final per-request capability text sync across template tool rejection (proactive & reactive),
//!   prefetch drops (final_pass & dropSearchTools), and `more_tools` widening.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use chat_turn::cap::{remaining_cap, Cap, Cut, Step};
use chat_turn::effort::{mode_for, Mode, Provider, Rejected};
use chat_turn::host::{
    Answer, EditTarget, EngineRequest, GateRefusal, Host, Ran, Read, Scrub, Skill, Target, ToolRun,
};
use chat_turn::identity::{
    self, bound_tools_from_schemas, Runtime, ServedBy, NO_CODE_EXEC_LINE, NO_TOOLS_LINE,
};
use chat_turn::js;
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::prepared::{Prepared, Widen};
use chat_turn::round::{Exchange, Round};
use context_fit::thinking;
use context_fit::CompactionCheckpoint;
use js_json::{wtf16, JValue};

const NATIVE_MODELS_FIXTURE: &str =
    include_str!("../../../../core/tests/fixtures/native-thinking-models-4031.v1.json");
const TURNS_FIXTURE: &str = include_str!("fixtures/node-turns.v1.json");

fn sse_delta(delta: &str) -> Vec<u8> {
    format!("data: {{\"choices\":[{{\"delta\":{delta}}}]}}\n\n").into_bytes()
}

fn tool_schema(name: &str) -> JValue {
    js::obj([
        ("type", js::s("function")),
        (
            "function",
            js::obj([
                ("name", js::s(name)),
                ("description", js::s("synthetic tool")),
                ("parameters", js::obj([("type", js::s("object"))])),
            ]),
        ),
    ])
}

#[test]
fn shared_native_thinking_model_table_matches_node_4031() {
    let doc = wtf16::parse(NATIVE_MODELS_FIXTURE).expect("valid JSON");
    let JValue::Arr(cases) = doc.get("cases") else {
        panic!("cases must be an array");
    };
    assert!(cases.len() >= 15);
    let provider = Provider {
        id: "default".into(),
        local_engine: true,
        capabilities: JValue::Undefined,
    };
    let rejected = Rejected::default();
    for case in cases {
        let model = case.get("model").as_str().unwrap();
        let want_native = case.get("native").as_bool().unwrap();
        let want_mode = if want_native { Mode::Real } else { Mode::Hint };
        assert_eq!(
            mode_for(&provider, model, "low", &rejected),
            want_mode,
            "model {model} expected {want_mode:?}"
        );
    }
}

#[test]
fn short_coding_prompt_197_token_reply_does_not_exhaust_default_thinking_budget_4031() {
    let budget = thinking::output_budget(262_144);
    assert_eq!(budget, 8192);
    let cap_tokens = thinking::thinking_cap("default", budget);
    assert_eq!(cap_tokens, 2048);

    let mut cap = Cap::new(cap_tokens);
    let short_thought =
        "Split s on '.', validate 3 non-negative integer parts, raise ValueError otherwise. "
            .repeat(8);
    assert!(short_thought.len() < 1000);
    assert!(matches!(
        cap.step(Some(&sse_delta(&format!(
            "{{\"reasoning_content\":\"{short_thought}\"}}"
        )))),
        Step::Pass(_)
    ));
    let answer = "def parse_semver(s): parts = s.split('.'); return tuple(int(p) for p in parts)";
    assert!(matches!(
        cap.step(Some(&sse_delta(&format!("{{\"content\":\"{answer}\"}}")))),
        Step::Pass(_)
    ));
    assert!(matches!(cap.step(Some(b"data: [DONE]\n\n")), Step::Pass(_)));
    assert!(matches!(cap.step(None), Step::End));
    assert!(!cap.forced());
}

#[test]
fn mirrored_and_unmirrored_dual_field_reasoning_frames_4031() {
    // 1. Mirrored (reasoning_content == reasoning) counts ONCE.
    let mut ex = Exchange::new("synthetic-35b", 0.0, true);
    let mut round = Round::default();
    let mut out = Vec::new();
    let text = "a".repeat(800);
    let mirrored = format!(
        "{{\"choices\":[{{\"delta\":{{\"reasoning_content\":\"{text}\",\"reasoning\":\"{text}\"}}}}]}}"
    );
    ex.frame(
        &mut round,
        &mirrored,
        10.0,
        &|_, a| a.to_owned(),
        &|_, _| "err".to_owned(),
        &mut out,
    );
    assert_eq!(
        round.budget_reasoning_chars, 800,
        "mirrored dual-field SSE frame must count once, not 1600"
    );
    assert_eq!(
        remaining_cap(Some(2048), round.budget_reasoning_chars),
        Some(1848)
    );

    // 2. Unmirrored (reasoning_content != reasoning) counts BOTH fields in Round AND Cap.
    let mut round2 = Round::default();
    let mut out2 = Vec::new();
    let part_a = "a".repeat(400);
    let part_b = "b".repeat(400);
    let unmirrored = format!(
        "{{\"choices\":[{{\"delta\":{{\"reasoning_content\":\"{part_a}\",\"reasoning\":\"{part_b}\"}}}}]}}"
    );
    ex.frame(
        &mut round2,
        &unmirrored,
        10.0,
        &|_, a| a.to_owned(),
        &|_, _| "err".to_owned(),
        &mut out2,
    );
    assert_eq!(
        round2.budget_reasoning_chars, 800,
        "unmirrored dual-field SSE frame must count both distinct fields (400 + 400 = 800)"
    );
    assert_eq!(
        remaining_cap(Some(2048), round2.budget_reasoning_chars),
        Some(1848)
    );

    // 3. Cap::step also counts both distinct fields on an unmirrored frame: 700 + 700 = 1400 > 1280 (cap 512).
    let mut cap = Cap::new(512);
    let p1 = "x".repeat(700);
    let p2 = "y".repeat(700);
    assert!(matches!(
        cap.step(Some(&sse_delta(&format!(
            "{{\"reasoning_content\":\"{p1}\",\"reasoning\":\"{p2}\"}}"
        )))),
        Step::Cut { cut: Cut::Cap, .. }
    ));

    // While a mirrored 700 + 700 frame counts as 700 <= 1280 and passes.
    let mut cap_mirrored = Cap::new(512);
    assert!(matches!(
        cap_mirrored.step(Some(&sse_delta(&format!(
            "{{\"reasoning_content\":\"{p1}\",\"reasoning\":\"{p1}\"}}"
        )))),
        Step::Pass(_)
    ));
}

#[test]
fn real_budget_overrun_triggers_cap_cut_4031() {
    let mut cap = Cap::new(512);
    let long_thought = "x".repeat(1300);
    assert!(matches!(
        cap.step(Some(&sse_delta(&format!(
            "{{\"reasoning_content\":\"{long_thought}\"}}"
        )))),
        Step::Cut { cut: Cut::Cap, .. }
    ));
    assert!(cap.forced());
}

// ── Item 3: Final per-request capability sync tests in Rust chat-turn ──────────────────────────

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

struct MockReply {
    status: u16,
    chunks: Vec<String>,
    error_text: Option<String>,
}

impl MockReply {
    fn sse(chunks: Vec<String>) -> Self {
        Self {
            status: 200,
            chunks,
            error_text: None,
        }
    }

    fn err(status: u16, text: &str) -> Self {
        Self {
            status,
            chunks: Vec::new(),
            error_text: Some(text.to_owned()),
        }
    }
}

struct SyncHost {
    replies: Mutex<VecDeque<MockReply>>,
    requests: Mutex<Vec<JValue>>,
    allow_tools: bool,
    answer_from_prefetch: bool,
    clock: Mutex<f64>,
    uuids: Mutex<u64>,
}

impl SyncHost {
    fn new(replies: Vec<MockReply>, allow_tools: bool, answer_from_prefetch: bool) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
            allow_tools,
            answer_from_prefetch,
            clock: Mutex::new(1_794_571_200_000.0),
            uuids: Mutex::new(0),
        }
    }

    fn requests(&self) -> Vec<JValue> {
        self.requests.lock().unwrap().clone()
    }
}

impl Host for SyncHost {
    type Body = MockBody;

    fn emit(&self, _event: &JValue) {}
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
        self.allow_tools
    }
    fn answer_from_prefetch(&self) -> bool {
        self.answer_from_prefetch
    }
    async fn request(&self, request: &EngineRequest) -> Result<Answer<Self::Body>, String> {
        let parsed = wtf16::parse(&request.body).unwrap_or(JValue::Null);
        self.requests.lock().unwrap().push(parsed);
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected engine request");
        let chunks = if let Some(err) = reply.error_text {
            vec![err.into_bytes()]
        } else {
            reply.chunks.into_iter().map(String::into_bytes).collect()
        };
        Ok(Answer {
            status: reply.status,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: MockBody {
                chunks: chunks.into(),
            },
        })
    }
    async fn read(&self, body: &mut Self::Body, _idle_ms: Option<u64>) -> Read {
        match body.chunks.pop_front() {
            Some(c) => Read::Chunk(c),
            None => Read::End,
        }
    }
    async fn text(&self, mut body: Self::Body, _cap: usize) -> (String, bool) {
        let mut out = Vec::new();
        while let Some(c) = body.chunks.pop_front() {
            out.extend_from_slice(&c);
        }
        (String::from_utf8_lossy(&out).into_owned(), false)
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
            text: "Synthetic search result: https://example.invalid/info — concise answer."
                .to_owned(),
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

fn prepared_with_identity(tools: Vec<JValue>) -> Prepared {
    let fixture = wtf16::parse(TURNS_FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases") else {
        panic!("cases array");
    };
    let plain = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .unwrap();
    let mut p = Prepared::read(plain.get("handoff").get("prepared")).unwrap();
    p.model = "synthetic-35b".to_owned();
    p.effort = "default".to_owned();
    p.provider.local_engine = true;
    p.template_gate = true;
    p.model_lease = false;
    p.manager_enabled = false;
    p.title.enabled = false;
    let bound = bound_tools_from_schemas(&tools);
    let sys = identity::part(&Runtime {
        model: Some(&p.model),
        served_by: ServedBy::Local { machine: None },
        tools_offered: !tools.is_empty(),
        bound_tools: &bound,
    });
    p.messages = vec![
        js::obj([("role", js::s("system")), ("content", js::s(sys))]),
        js::obj([("role", js::s("user")), ("content", js::s("Help me."))]),
    ];
    p.routes = tools
        .iter()
        .filter_map(|t| {
            let n = t.get("function").get("name").as_str()?.to_owned();
            Some((n, "core".to_owned()))
        })
        .collect();
    p.tools = tools;
    p
}

fn system_text_of(req: &JValue) -> String {
    let JValue::Arr(msgs) = req.get("messages") else {
        return String::new();
    };
    msgs.iter()
        .filter(|m| m.get("role").as_str() == Some("system"))
        .filter_map(|m| m.get("content").as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn rust_final_tools_sync_on_template_rejection_proactive_and_reactive_4031() {
    // 1. Proactive template rejection (template_allows_tools == false).
    let p = prepared_with_identity(vec![tool_schema("get_current_time")]);
    let host = SyncHost::new(
        vec![MockReply::sse(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"No tools.\"}}]}\n\n".to_owned(),
            "data: [DONE]\n\n".to_owned(),
        ])],
        false,
        false,
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(reqs.len(), 1);
    assert!(matches!(reqs[0].get("tools"), JValue::Undefined));
    let sys = system_text_of(&reqs[0]);
    assert!(
        sys.contains(NO_TOOLS_LINE),
        "proactive drop must switch to NO_TOOLS_LINE: {sys}"
    );
    assert!(
        !sys.contains("Tools bound for this turn:"),
        "must not claim dropped tools: {sys}"
    );

    // 2. Reactive 400 tools_refused retry.
    let p2 = prepared_with_identity(vec![tool_schema("get_current_time")]);
    let host2 = SyncHost::new(
        vec![
            MockReply::err(400, "chat template does not support tools"),
            MockReply::sse(vec![
                "data: {\"choices\":[{\"delta\":{\"content\":\"Retried without tools.\"}}]}\n\n"
                    .to_owned(),
                "data: [DONE]\n\n".to_owned(),
            ]),
        ],
        true,
        false,
    );
    let ended2 = block_on(native::run(&host2, &Process::default(), &helpers(), &p2));
    assert_eq!(ended2, Ended::Done);
    let reqs2 = host2.requests();
    assert_eq!(reqs2.len(), 2);
    assert!(system_text_of(&reqs2[0]).contains("Tools bound for this turn: get_current_time."));
    let retry_sys = system_text_of(&reqs2[1]);
    assert!(matches!(reqs2[1].get("tools"), JValue::Undefined));
    assert!(
        retry_sys.contains(NO_TOOLS_LINE),
        "reactive retry must switch to NO_TOOLS_LINE: {retry_sys}"
    );
    assert!(
        !retry_sys.contains("Tools bound for this turn:"),
        "reactive retry must clear stale bound list: {retry_sys}"
    );
}

#[test]
fn rust_final_tools_sync_on_prefetch_drops_final_pass_and_search_retain_4031() {
    // 1. Read-only search prefetch -> final_pass drops ALL tools.
    let mut p = prepared_with_identity(vec![
        tool_schema("web_search"),
        tool_schema("get_current_time"),
    ]);
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("query", js::s("synthetic news"))]));
    let host = SyncHost::new(
        vec![MockReply::sse(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"Answered from prefetch.\"}}]}\n\n"
                .to_owned(),
            "data: [DONE]\n\n".to_owned(),
        ])],
        true,
        true,
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(reqs.len(), 1);
    assert!(matches!(reqs[0].get("tools"), JValue::Undefined));
    let sys = system_text_of(&reqs[0]);
    assert!(
        sys.contains(NO_TOOLS_LINE),
        "prefetch final_pass must switch to NO_TOOLS_LINE: {sys}"
    );
    assert!(!sys.contains("Tools bound for this turn:"), "{sys}");

    // 2. Search + write prefetch -> drops web_search, keeps write tool.
    let mut p2 = prepared_with_identity(vec![
        tool_schema("web_search"),
        tool_schema("drive_create_file"),
    ]);
    p2.writes = vec!["drive_create_file".to_owned()];
    p2.gate_tool = Some("web_search".to_owned());
    p2.gate_prefetch = Some(js::obj([("query", js::s("synthetic news"))]));
    let host2 = SyncHost::new(
        vec![MockReply::sse(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"Done.\"}}]}\n\n".to_owned(),
            "data: [DONE]\n\n".to_owned(),
        ])],
        true,
        true,
    );
    let ended2 = block_on(native::run(&host2, &Process::default(), &helpers(), &p2));
    assert_eq!(ended2, Ended::Done);
    let reqs2 = host2.requests();
    assert_eq!(reqs2.len(), 1);
    let sys2 = system_text_of(&reqs2[0]);
    assert!(
        sys2.contains("Tools bound for this turn: drive_create_file."),
        "prefetch search drop must list only retained tools: {sys2}"
    );
    assert!(
        !sys2.contains("web_search"),
        "dropped search tool must not remain in manifest: {sys2}"
    );
    assert!(sys2.contains(NO_CODE_EXEC_LINE), "{sys2}");
}

#[test]
fn rust_final_tools_sync_on_more_tools_widening_4031() {
    let mut p = prepared_with_identity(vec![
        tool_schema("get_current_time"),
        tool_schema("more_tools"),
    ]);
    let widened_tools = vec![
        tool_schema("get_current_time"),
        tool_schema("run_python_code"),
    ];
    p.widen = Some(Widen {
        tools: widened_tools,
        routes: vec![
            ("get_current_time".to_owned(), "core".to_owned()),
            ("run_python_code".to_owned(), "mcp-py".to_owned()),
        ],
        asked: vec![
            ("get_current_time".to_owned(), false, false),
            ("run_python_code".to_owned(), true, false),
        ],
        writes: vec!["run_python_code".to_owned()],
        public: Vec::new(),
        edit_tools: Vec::new(),
        once_tools: Vec::new(),
    });
    let host = SyncHost::new(
        vec![
            MockReply::sse(vec![
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"more_tools\",\"arguments\":\"{}\"}}]}}]}\n\n".to_owned(),
                "data: [DONE]\n\n".to_owned(),
            ]),
            MockReply::sse(vec![
                "data: {\"choices\":[{\"delta\":{\"content\":\"Widened.\"}}]}\n\n".to_owned(),
                "data: [DONE]\n\n".to_owned(),
            ]),
        ],
        true,
        false,
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(reqs.len(), 2);

    // Round 0: narrowed to get_current_time (+ more_tools omitted) -> NO_CODE_EXEC_LINE present.
    let sys0 = system_text_of(&reqs[0]);
    assert!(
        sys0.contains("Tools bound for this turn: get_current_time."),
        "{sys0}"
    );
    assert!(sys0.contains(NO_CODE_EXEC_LINE), "{sys0}");
    assert!(!sys0.contains("run_python_code"), "{sys0}");

    // Round 1: widened to [get_current_time, run_python_code] -> manifest updated, NO_CODE_EXEC_LINE omitted!
    let sys1 = system_text_of(&reqs[1]);
    assert!(
        sys1.contains("Tools bound for this turn: get_current_time, run_python_code."),
        "round 1 after more_tools must list widened tools: {sys1}"
    );
    assert!(
        !sys1.contains(NO_CODE_EXEC_LINE),
        "widened execution tool must drop NO_CODE_EXEC_LINE: {sys1}"
    );
}

#[test]
fn rust_final_pass_empty_stream_fallback_omits_tools_and_syncs_capability_4031() {
    // Prefetch with no write tools sets final_pass = true.
    // Round 0 streams an empty SSE reply (`data: [DONE]`), triggering non-streaming fallback.
    // Fallback request MUST NOT re-attach tools and MUST preserve NO_TOOLS_LINE.
    let mut p = prepared_with_identity(vec![
        tool_schema("web_search"),
        tool_schema("get_current_time"),
    ]);
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("query", js::s("synthetic news"))]));
    let host = SyncHost::new(
        vec![
            // Streamed round 0: empty (saw_anything = false, finish_reason_length = false).
            MockReply::sse(vec!["data: [DONE]\n\n".to_owned()]),
            // Non-streaming fallback response.
            MockReply::sse(vec![
                "{\"choices\":[{\"message\":{\"content\":\"Fallback answer.\"}}]}".to_owned(),
            ]),
        ],
        true,
        true,
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(
        reqs.len(),
        2,
        "expected streamed round 0 + non-streaming fallback"
    );
    // Request 0 (streamed final_pass): no tools + NO_TOOLS_LINE.
    assert_eq!(reqs[0].get("stream"), &JValue::Bool(true));
    assert!(matches!(reqs[0].get("tools"), JValue::Undefined));
    let sys0 = system_text_of(&reqs[0]);
    assert!(sys0.contains(NO_TOOLS_LINE), "{sys0}");
    assert!(!sys0.contains("Tools bound for this turn:"), "{sys0}");

    // Request 1 (non-streaming fallback on final_pass): MUST keep tools omitted + NO_TOOLS_LINE.
    assert_eq!(reqs[1].get("stream"), &JValue::Bool(false));
    assert!(
        matches!(reqs[1].get("tools"), JValue::Undefined),
        "final_pass empty-stream fallback must not re-attach tools: {:?}",
        reqs[1].get("tools")
    );
    let sys1 = system_text_of(&reqs[1]);
    assert!(
        sys1.contains(NO_TOOLS_LINE),
        "final_pass fallback must keep NO_TOOLS_LINE: {sys1}"
    );
    assert!(
        !sys1.contains("Tools bound for this turn:"),
        "final_pass fallback must not claim bound tools: {sys1}"
    );
}
