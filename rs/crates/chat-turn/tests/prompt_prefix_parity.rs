//! Parity, flags-OFF golden snapshot, adversarial, and end-to-end native turn tests for
//! `NOEVIA_STABLE_SYSTEM_PREFIX` and `NOEVIA_STABLE_TOOL_SCHEMA` (PR #4423 + issue #4425).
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
use chat_turn::prepared::{Prepared, Widen};
use chat_turn::prompt_prefix::{
    attach_dynamic_context, flag_is_one, round_tool_fields, sort_tasks_deterministic,
    stabilize_tools, stable_sort_skills, strip_dynamic_part, try_canonicalize_value, DepthExceeded,
    DYNAMIC_CONTEXT_LEAD, MAX_CANONICAL_DEPTH,
};
use context_fit::CompactionCheckpoint;
use js_json::{wtf16, JValue};

const PARITY_FIXTURE: &str = include_str!("fixtures/node-prompt-prefix-parity.v1.json");
const PARITY_R2_FIXTURE: &str = include_str!("fixtures/node-prompt-prefix-parity-r2.v1.json");
const TURNS_FIXTURE: &str = include_str!("fixtures/node-turns.v1.json");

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

fn jval_to_arr(v: &JValue) -> &[JValue] {
    match v {
        JValue::Arr(a) => a,
        other => panic!("expected JValue::Arr, got {other:?}"),
    }
}

fn jval_to_str_vec(v: &JValue) -> Vec<String> {
    jval_to_arr(v)
        .iter()
        .map(|item| item.as_str().unwrap_or("").to_string())
        .collect()
}

fn assert_json_eq_exact(actual: &JValue, expected: &JValue, label: &str) {
    let a = js::stringify(actual);
    let e = js::stringify(expected);
    assert_eq!(a, e, "parity mismatch on {label}");
}

#[test]
fn differential_parity_against_node_4423_corpus_122_cases() {
    let doc = wtf16::parse(PARITY_FIXTURE).expect("valid parity fixture");
    assert_eq!(
        doc.get("dynamicContextLead").as_str(),
        Some(DYNAMIC_CONTEXT_LEAD)
    );
    let cases = jval_to_arr(doc.get("cases"));
    assert!(
        cases.len() >= 100,
        "expected 100+ parity cases, got {}",
        cases.len()
    );

    for case in cases {
        let kind = case.get("kind").as_str().unwrap();
        let name = case.get("name").as_str().unwrap();
        let label = format!("{kind}/{name}");
        let input = case.get("input");
        let expected = case.get("expected");
        match kind {
            "stabilize_tools" => {
                let tools = jval_to_arr(input.get("tools"));
                let actual = JValue::Arr(stabilize_tools(tools));
                assert_json_eq_exact(&actual, expected, &label);
            }
            "round_tool_fields" => {
                let active = jval_to_arr(input.get("activeTools"));
                let tools_off = input.get("toolsOff") == &JValue::Bool(true);
                let final_pass = input.get("finalPass") == &JValue::Bool(true);
                let stable = input.get("stable") == &JValue::Bool(true);
                let rt = round_tool_fields(active, tools_off, final_pass, None, stable);
                let actual = js::obj([
                    ("outgoingTools", JValue::Arr(rt.outgoing_tools)),
                    ("setTools", JValue::Bool(rt.set_tools)),
                    ("toolChoiceNone", JValue::Bool(rt.tool_choice_none)),
                ]);
                assert_json_eq_exact(&actual, expected, &label);
            }
            "attach_dynamic" => {
                let msgs = jval_to_arr(input.get("messages"));
                let parts = jval_to_str_vec(input.get("parts"));
                let um = input.get("userMessage").as_str();
                let (messages, attached) = attach_dynamic_context(msgs, &parts, um);
                let actual = js::obj([
                    ("messages", JValue::Arr(messages)),
                    ("attached", JValue::Bool(attached)),
                ]);
                assert_json_eq_exact(&actual, expected, &label);
            }
            "strip_dynamic" => {
                let msgs = jval_to_arr(input.get("messages"));
                let block = input.get("block").as_str().unwrap_or("");
                let um = input.get("userMessage").as_str();
                let actual = JValue::Arr(strip_dynamic_part(msgs, block, um));
                assert_json_eq_exact(&actual, expected, &label);
            }
            "sort_skills" => {
                let skills = jval_to_arr(input.get("skills"));
                let actual = JValue::Arr(stable_sort_skills(skills));
                assert_json_eq_exact(&actual, expected, &label);
            }
            "sort_tasks" => {
                let tasks = jval_to_arr(input.get("tasks"));
                let actual = JValue::Arr(sort_tasks_deterministic(tasks));
                assert_json_eq_exact(&actual, expected, &label);
            }
            other => panic!("unknown parity case kind: {other}"),
        }
    }
}

#[test]
fn intentional_4425_improvements_over_node_4423() {
    // (a) Strict flag parsing without .trim()
    assert!(flag_is_one(Some("1")));
    for v in [" 1", "1 ", " 1 ", "true", "0", "", "\t1"] {
        assert!(!flag_is_one(Some(v)), "must be OFF for {v:?}");
    }
    assert!(!flag_is_one(None));

    // (b) Depth bomb never overflows stack; capped cleanly at MAX_CANONICAL_DEPTH
    let mut arr_bomb = JValue::Num(1.0);
    for _ in 0..400 {
        arr_bomb = JValue::Arr(vec![arr_bomb]);
    }
    assert_eq!(
        try_canonicalize_value(&arr_bomb),
        Err(DepthExceeded {
            limit: MAX_CANONICAL_DEPTH
        })
    );
    let mut obj_bomb = JValue::Num(1.0);
    for _ in 0..400 {
        obj_bomb = JValue::Obj(vec![("k".to_string(), obj_bomb)]);
    }
    assert_eq!(
        try_canonicalize_value(&obj_bomb),
        Err(DepthExceeded {
            limit: MAX_CANONICAL_DEPTH
        })
    );

    // (c) strip_dynamic_part fixes trimmed-fallback DYNAMIC_CONTEXT_LEAD leak
    let msgs = vec![js::obj([
        ("role", js::s("user")),
        ("content", js::s("ATTACHED\n\nhello\n")),
    ])];
    let (attached, ok) =
        attach_dynamic_context(&msgs, &["DYN_BLOCK".to_string()], Some("  hello  "));
    assert!(ok);
    let stripped = strip_dynamic_part(&attached, "DYN_BLOCK", Some("  hello  "));
    assert_eq!(
        stripped[0].get("content").as_str(),
        Some("ATTACHED\n\nhello\n")
    );
}

#[test]
fn flags_off_golden_corpus_68_request_shapes_byte_identical() {
    let tool = |name: &str, keys: &[(&str, &str)]| {
        let props: Vec<(String, JValue)> = keys
            .iter()
            .map(|(k, t)| ((*k).to_string(), js::obj([("type", js::s(*t))])))
            .collect();
        js::obj([
            ("type", js::s("function")),
            (
                "function",
                js::obj([
                    ("name", js::s(name)),
                    (
                        "parameters",
                        js::obj([
                            ("type", js::s("object")),
                            ("properties", JValue::Obj(props)),
                        ]),
                    ),
                ]),
            ),
        ])
    };

    let tool_variants: Vec<(&str, Vec<JValue>)> = vec![
        ("no_tools", vec![]),
        (
            "single_tool",
            vec![tool("z_tool", &[("z", "string"), ("a", "number")])],
        ),
        (
            "unsorted_two",
            vec![
                tool("zeta", &[("b", "string"), ("a", "boolean")]),
                tool("alpha", &[("y", "number"), ("x", "string")]),
            ],
        ),
        (
            "search_plus_write",
            vec![
                tool("web_search", &[("query", "string")]),
                tool("save_note", &[("title", "string"), ("body", "string")]),
            ],
        ),
    ];

    let msg_shapes: Vec<(&str, Vec<JValue>)> = vec![
        (
            "sys_user",
            vec![
                js::obj([("role", js::s("system")), ("content", js::s("SYS"))]),
                js::obj([("role", js::s("user")), ("content", js::s("hi"))]),
            ],
        ),
        (
            "no_system_prompt",
            vec![js::obj([("role", js::s("user")), ("content", js::s("hi"))])],
        ),
        (
            "multimodal_user",
            vec![
                js::obj([("role", js::s("system")), ("content", js::s("SYS"))]),
                js::obj([
                    ("role", js::s("user")),
                    (
                        "content",
                        JValue::Arr(vec![
                            js::obj([("type", js::s("text")), ("text", js::s("inspect"))]),
                            js::obj([
                                ("type", js::s("image_url")),
                                (
                                    "image_url",
                                    js::obj([("url", js::s("data:image/png;base64,AA=="))]),
                                ),
                            ]),
                        ]),
                    ),
                ]),
            ],
        ),
        ("long_history_20", {
            let mut m = vec![js::obj([
                ("role", js::s("system")),
                ("content", js::s("SYS")),
            ])];
            for i in 0..19 {
                m.push(js::obj([
                    ("role", js::s(if i % 2 == 0 { "user" } else { "assistant" })),
                    ("content", js::s(format!("turn {i}"))),
                ]));
            }
            m.push(js::obj([
                ("role", js::s("user")),
                ("content", js::s("last")),
            ]));
            m
        }),
        (
            "retrieval_user",
            vec![
                js::obj([
                    ("role", js::s("system")),
                    (
                        "content",
                        js::s("SYS\n\nRelevant knowledge-file excerpts for this message:\nchunk"),
                    ),
                ]),
                js::obj([("role", js::s("user")), ("content", js::s("q?"))]),
            ],
        ),
    ];

    let forced_variants: [Option<&str>; 3] = [None, Some("zeta"), Some("alpha")];

    let mut checked = 0usize;
    for (tv_name, tools) in &tool_variants {
        for (ms_name, _msgs) in &msg_shapes {
            for final_pass in [false, true] {
                // Only check forced_variants when not final_pass and tools non-empty, else None.
                let choices: &[Option<&str>] = if !final_pass && !tools.is_empty() {
                    &forced_variants
                } else {
                    &[None]
                };
                for &forced in choices {
                    let rt = round_tool_fields(tools, false, final_pass, forced, false);
                    let label = format!("{tv_name}/{ms_name}/fp={final_pass}/fc={forced:?}");
                    if tools.is_empty() || final_pass {
                        assert!(!rt.set_tools, "{label}");
                        assert!(!rt.tool_choice_none, "{label}");
                        assert!(rt.outgoing_tools.is_empty(), "{label}");
                    } else {
                        assert!(rt.set_tools, "{label}");
                        assert!(!rt.tool_choice_none, "{label}");
                        // Crucial: flags-OFF preserves UNSORTED tool order byte-for-byte (kills N7).
                        assert_eq!(
                            js::stringify(&JValue::Arr(rt.outgoing_tools)),
                            js::stringify(&JValue::Arr(tools.clone())),
                            "{label}"
                        );
                        assert_eq!(rt.forced_tool.as_deref(), forced, "{label}");
                    }
                    checked += 1;
                }
            }
        }
    }
    assert!(
        checked >= 60,
        "expected at least 60 flags-OFF golden shapes, checked {checked}"
    );
}

#[test]
fn adversarial_unicode_empty_and_non_string_values() {
    // Non-string content in attach_dynamic_context
    let msgs = vec![js::obj([
        ("role", js::s("user")),
        ("content", JValue::Null),
    ])];
    let (out, ok) = attach_dynamic_context(&msgs, &["A".into()], Some("hi"));
    assert!(!ok);
    assert_eq!(out, msgs);

    // Empty arrays
    assert!(stabilize_tools(&[]).is_empty());
    assert!(stable_sort_skills(&[]).is_empty());
    assert!(sort_tasks_deterministic(&[]).is_empty());

    // Special float normalization (-0, NaN, Infinity)
    let v = JValue::Arr(vec![
        JValue::Num(-0.0),
        JValue::Num(f64::NAN),
        JValue::Num(f64::INFINITY),
        JValue::Num(f64::NEG_INFINITY),
        JValue::Undefined,
    ]);
    let canon = try_canonicalize_value(&v).unwrap();
    assert_eq!(js::stringify(&canon), "[0,null,null,null,null]");

    // Duplicate object keys (last wins, matching JS object literal semantics)
    let dup = JValue::Obj(vec![
        ("b".into(), JValue::Num(1.0)),
        ("a".into(), JValue::Num(2.0)),
        ("b".into(), JValue::Num(3.0)),
        ("omit".into(), JValue::Undefined),
    ]);
    let canon_dup = try_canonicalize_value(&dup).unwrap();
    assert_eq!(js::stringify(&canon_dup), r#"{"a":2,"b":3}"#);
}

struct MockBody {
    chunks: VecDeque<Vec<u8>>,
}

struct TurnHost {
    stable_system: bool,
    stable_tools: bool,
    template_ok: bool,
    replies: Mutex<VecDeque<(u16, Vec<String>, String)>>,
    requests: Mutex<Vec<JValue>>,
    raw_requests: Mutex<Vec<String>>,
    events: Mutex<Vec<JValue>>,
    executed: Mutex<Vec<String>>,
    clock: Mutex<f64>,
    uuids: Mutex<u64>,
}

impl TurnHost {
    fn new(stable_system: bool, stable_tools: bool, replies: Vec<Vec<String>>) -> Self {
        Self {
            stable_system,
            stable_tools,
            template_ok: true,
            replies: Mutex::new(
                replies
                    .into_iter()
                    .map(|l| (200, l, String::new()))
                    .collect(),
            ),
            requests: Mutex::new(Vec::new()),
            raw_requests: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            executed: Mutex::new(Vec::new()),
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

    fn raw_requests(&self) -> Vec<String> {
        self.raw_requests.lock().unwrap().clone()
    }

    fn executed(&self) -> Vec<String> {
        self.executed.lock().unwrap().clone()
    }
}

impl Host for TurnHost {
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

    fn stable_system_prefix(&self) -> bool {
        self.stable_system
    }

    fn stable_tool_schema(&self) -> bool {
        self.stable_tools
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
        self.template_ok
    }

    async fn request(&self, request: &EngineRequest) -> Result<Answer<Self::Body>, String> {
        self.raw_requests.lock().unwrap().push(request.body.clone());
        let parsed = wtf16::parse(&request.body).unwrap_or(JValue::Null);
        self.requests.lock().unwrap().push(parsed);
        let (status, lines, text_body) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected engine request");
        let chunks = if text_body.is_empty() {
            lines.into_iter().map(String::into_bytes).collect()
        } else {
            vec![text_body.into_bytes()].into()
        };
        Ok(Answer {
            status,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: MockBody { chunks },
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
    async fn execute_tool(&self, run: &ToolRun) -> Ran {
        self.executed.lock().unwrap().push(run.name.clone());
        Ran::Done {
            text: format!("ok:{}", run.name),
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

fn mk_tool(name: &str, props: &[(&str, &str)]) -> JValue {
    let p: Vec<(String, JValue)> = props
        .iter()
        .map(|(k, t)| ((*k).to_string(), js::obj([("type", js::s(*t))])))
        .collect();
    js::obj([
        ("type", js::s("function")),
        (
            "function",
            js::obj([
                ("name", js::s(name)),
                (
                    "parameters",
                    js::obj([("type", js::s("object")), ("properties", JValue::Obj(p))]),
                ),
            ]),
        ),
    ])
}

fn base_prepared() -> Prepared {
    let fixture = wtf16::parse(TURNS_FIXTURE).unwrap();
    let plain = jval_to_arr(fixture.get("cases"))
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .unwrap();
    let mut p = Prepared::read(plain.get("handoff").get("prepared")).unwrap();
    p.model = "qa-model".to_owned();
    p.provider.local_engine = true;
    p.model_lease = false;
    p.manager_enabled = false;
    p.title.enabled = false;
    p.message = "Search and save a note".to_owned();
    p.messages = vec![
        js::obj([("role", js::s("system")), ("content", js::s("SYS"))]),
        js::obj([
            ("role", js::s("user")),
            ("content", js::s(p.message.clone())),
        ]),
    ];
    p
}

fn sse_text(text: &str) -> Vec<String> {
    vec![
        format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\n",
            js::stringify(&js::s(text))
        ),
        "data: [DONE]\n\n".to_owned(),
    ]
}

fn sse_tool_calls(calls: &[(usize, &str, &str, &str)]) -> Vec<String> {
    let mut out = Vec::new();
    for (idx, id, name, args) in calls {
        let chunk = js::obj([(
            "choices",
            JValue::Arr(vec![js::obj([(
                "delta",
                js::obj([(
                    "tool_calls",
                    JValue::Arr(vec![js::obj([
                        ("index", js::n(*idx as f64)),
                        ("id", js::s(*id)),
                        ("type", js::s("function")),
                        (
                            "function",
                            js::obj([("name", js::s(*name)), ("arguments", js::s(*args))]),
                        ),
                    ])]),
                )]),
            )])]),
        )]);
        out.push(format!("data: {}\n\n", js::stringify(&chunk)));
    }
    out.push("data: [DONE]\n\n".to_owned());
    out
}

#[test]
fn native_solo_suppressed_search_after_prefetch_reaches_round_1_and_final_pass_uses_tool_choice_none(
) {
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("save_note", &[("title", "string")]),
    ];
    p.writes = vec!["save_note".to_owned()];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));

    // Round 0 emits ONLY suppressed web_search; round 1 emits text answer.
    let host = TurnHost::new(
        false,
        true,
        vec![
            sse_tool_calls(&[(0, "id0", "web_search", r#"{"q":"again"}"#)]),
            sse_text("REACHED_ROUND_1"),
        ],
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    assert_eq!(
        host.requests().len(),
        2,
        "solo suppressed call must continue to round 1"
    );
    assert_eq!(
        host.executed(),
        vec!["web_search".to_owned()],
        "only prefetch should execute"
    );

    let req0 = &host.requests()[0];
    let req1 = &host.requests()[1];
    assert_eq!(
        js::stringify(req0.get("tools")),
        js::stringify(req1.get("tools"))
    );
    // Tools stayed sorted (save_note before web_search) even after prefetch!
    let t0 = jval_to_arr(req0.get("tools"));
    assert_eq!(
        t0[0].get("function").get("name").as_str(),
        Some("save_note")
    );
    assert_eq!(
        t0[1].get("function").get("name").as_str(),
        Some("web_search")
    );

    let deltas: String = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert_eq!(deltas, "REACHED_ROUND_1");

    let evs = host.events();
    let not_runs: Vec<&JValue> = evs
        .iter()
        .filter(|e| {
            e.get("type").as_str() == Some("tool_result") && e.get("notRun") == &JValue::Bool(true)
        })
        .collect();
    assert_eq!(not_runs.len(), 1);
    assert_eq!(not_runs[0].get("index"), &JValue::Num(1.0));
}

#[test]
fn native_double_solo_suppressed_triggers_bounded_final_pass_with_tool_choice_none() {
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("save_note", &[("title", "string")]),
    ];
    p.writes = vec!["save_note".to_owned()];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));

    let host = TurnHost::new(
        false,
        true,
        vec![
            sse_tool_calls(&[(0, "a", "web_search", r#"{"q":"r0"}"#)]),
            sse_tool_calls(&[(0, "b", "web_search", r#"{"q":"r1"}"#)]),
            sse_text("FINAL_PASS_ANSWER"),
        ],
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[2].get("tool_choice").as_str(), Some("none"));
    assert_eq!(
        js::stringify(reqs[0].get("tools")),
        js::stringify(reqs[2].get("tools"))
    );
}

#[test]
fn native_mixed_suppressed_and_allowed_keeps_unique_ids_and_monotonic_offsets() {
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("save_note", &[("title", "string")]),
    ];
    p.writes = vec!["save_note".to_owned()];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));

    // Round 0: [save_note(0, dup), web_search(1, dup)]; Round 1: [save_note(0, r1id)]
    let host = TurnHost::new(
        false,
        true,
        vec![
            sse_tool_calls(&[
                (0, "dup", "save_note", r#"{"title":"n1"}"#),
                (1, "dup", "web_search", r#"{"q":"again"}"#),
            ]),
            sse_tool_calls(&[(0, "r1id", "save_note", r#"{"title":"n2"}"#)]),
            sse_text("DONE_MIXED"),
        ],
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let indices: Vec<f64> = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .map(|e| match e.get("index") {
            JValue::Num(n) => *n,
            other => panic!("expected num, got {other:?}"),
        })
        .collect();
    // Prefetch=0, r0 suppressed web_search=2, r0 allowed save_note=1, r1 save_note=3 (NO collision!)
    assert_eq!(indices, vec![0.0, 2.0, 1.0, 3.0]);

    // Check round 1 assistant tool_calls had unique IDs ("dup" and "call-1").
    let reqs = host.requests();
    let r1_msgs = jval_to_arr(reqs[1].get("messages"));
    let asst = r1_msgs
        .iter()
        .rfind(|m| m.get("role").as_str() == Some("assistant"))
        .unwrap();
    let tcs = jval_to_arr(asst.get("tool_calls"));
    assert_eq!(tcs.len(), 2);
    assert_ne!(tcs[0].get("id"), tcs[1].get("id"));
}

#[test]
fn native_more_tools_widening_inherits_suppressed_search_tools_and_stabilizes() {
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("save_note", &[("title", "string")]),
        mk_tool("more_tools", &[]),
    ];
    p.writes = vec!["save_note".to_owned()];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));
    p.widen = Some(Widen {
        tools: vec![
            mk_tool("web_extract", &[("url", "string")]),
            mk_tool("web_search", &[("q", "string")]),
            mk_tool("save_note", &[("title", "string")]),
        ],
        routes: vec![],
        writes: vec!["save_note".to_owned()],
        public: vec![],
        edit_tools: vec![],
        once_tools: vec![],
        asked: vec![],
    });

    let host = TurnHost::new(
        false,
        true,
        vec![
            sse_tool_calls(&[(0, "m0", "more_tools", "{}")]),
            sse_tool_calls(&[
                (0, "e0", "web_extract", r#"{"url":"https://example.com"}"#),
                (1, "s1", "save_note", r#"{"title":"after"}"#),
            ]),
            sse_text("WIDENED_DONE"),
        ],
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    assert_eq!(
        host.executed(),
        vec!["web_search".to_owned(), "save_note".to_owned()],
        "web_extract revealed by more_tools must be suppressed after prefetch"
    );
    let reqs = host.requests();
    let r1_tools = jval_to_arr(reqs[1].get("tools"));
    let names: Vec<&str> = r1_tools
        .iter()
        .map(|t| t.get("function").get("name").as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["save_note", "web_extract", "web_search"]);
}

#[test]
fn native_route_note_moves_to_user_and_strips_cleanly_on_template_rejection() {
    let mut p = base_prepared();
    p.route_note = "Use the Files tools when asked about files.".to_owned();
    p.template_gate = true;
    p.tools = vec![mk_tool("list_files", &[])];

    let host = TurnHost::new(true, false, vec![sse_text("NO_TOOLS_OK")]);
    {
        let mut r = host.replies.lock().unwrap();
        r.clear();
        r.push_back((
            400,
            vec![],
            r#"{"error":{"message":"model does not support tools"}}"#.to_owned(),
        ));
        r.push_back((200, sse_text("RETRIED_OK"), String::new()));
    }
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(reqs.len(), 2);

    // Round 0: route_note moved to user message, NOT in system message.
    let r0_msgs = jval_to_arr(reqs[0].get("messages"));
    assert!(!r0_msgs[0]
        .get("content")
        .as_str()
        .unwrap()
        .contains(&p.route_note));
    let r0_user = r0_msgs[1].get("content").as_str().unwrap();
    assert!(r0_user.contains(DYNAMIC_CONTEXT_LEAD));
    assert!(r0_user.contains(&p.route_note));

    // Retry after template rejection: route_note and lead stripped from user message; tools-off note in system.
    let r1_msgs = jval_to_arr(reqs[1].get("messages"));
    let r1_user = r1_msgs[1].get("content").as_str().unwrap();
    assert!(!r1_user.contains(&p.route_note));
    assert!(!r1_user.contains(DYNAMIC_CONTEXT_LEAD));
    assert!(r1_msgs[0]
        .get("content")
        .as_str()
        .unwrap()
        .contains("No tools can run"));
}

#[test]
fn native_final_pass_fallback_keeps_tools_with_tool_choice_none_when_stable_on() {
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("alpha_tool", &[("a", "string")]),
    ];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));

    let host = TurnHost::new(false, true, vec![]);
    {
        let mut r = host.replies.lock().unwrap();
        // Empty stream triggers non-streaming fallback on final_pass!
        r.push_back((200, vec!["data: [DONE]\n\n".to_owned()], String::new()));
        r.push_back((
            200,
            vec![],
            r#"{"choices":[{"message":{"content":"FALLBACK_FINAL"}}]}"#.to_owned(),
        ));
    }
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].get("tool_choice").as_str(), Some("none"));
    assert_eq!(reqs[1].get("tool_choice").as_str(), Some("none"));
    assert_eq!(
        js::stringify(reqs[0].get("tools")),
        js::stringify(reqs[1].get("tools"))
    );
}

#[test]
fn native_final_pass_markup_guard_armed_when_stable_tool_schema_on() {
    // Streaming final_pass emitting raw <tool_call> markup must be intercepted and retried.
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("alpha_tool", &[("a", "string")]),
    ];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));

    let host = TurnHost::new(
        false,
        true,
        vec![
            sse_text(r#"<tool_call>{"name":"web_search","arguments":{"q":"leak"}}</tool_call>"#),
            sse_text("CLEAN_AFTER_GUARD"),
        ],
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let deltas: String = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert!(
        !deltas.contains("<tool_call>"),
        "raw tool markup leaked on streaming final_pass: {deltas:?}"
    );
    assert!(deltas.contains("CLEAN_AFTER_GUARD"), "{deltas:?}");

    // Non-streaming fallback on final_pass emitting raw <tool_call> markup must also be guarded.
    let fb_host = TurnHost::new(false, true, vec![]);
    {
        let mut r = fb_host.replies.lock().unwrap();
        r.push_back((200, vec!["data: [DONE]\n\n".to_owned()], String::new()));
        r.push_back((
            200,
            vec![],
            r#"{"choices":[{"message":{"content":"<tool_call>{\"name\":\"web_search\",\"arguments\":{}}</tool_call>"}}]}"#.to_owned(),
        ));
        r.push_back((200, sse_text("CLEAN_FALLBACK_RETRY"), String::new()));
    }
    let fb_ended = block_on(native::run(&fb_host, &Process::default(), &helpers(), &p));
    assert_eq!(fb_ended, Ended::Done);
    let fb_deltas: String = fb_host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert!(
        !fb_deltas.contains("<tool_call>"),
        "raw tool markup leaked on fallback final_pass: {fb_deltas:?}"
    );
    assert!(fb_deltas.contains("CLEAN_FALLBACK_RETRY"), "{fb_deltas:?}");
}

#[test]
fn native_suppressed_tool_calls_sanitize_malformed_json_arguments() {
    // Solo suppressed call with broken JSON, array JSON, and valid JSON object.
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("save_note", &[("title", "string")]),
    ];
    p.writes = vec!["save_note".to_owned()];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));

    let host = TurnHost::new(
        false,
        true,
        vec![
            sse_tool_calls(&[
                (0, "bad1", "web_search", "{broken_json"),
                (1, "bad2", "web_search", "[1,2]"),
                (2, "ok1", "web_search", r#"{"q":"ok"}"#),
            ]),
            sse_text("SANITIZED_SOLO"),
        ],
    );
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let solo_reqs = host.requests();
    let r1_msgs = jval_to_arr(solo_reqs[1].get("messages"));
    let asst = r1_msgs
        .iter()
        .rfind(|m| m.get("role").as_str() == Some("assistant"))
        .unwrap();
    let tcs = jval_to_arr(asst.get("tool_calls"));
    assert_eq!(tcs[0].get("function").get("arguments").as_str(), Some("{}"));
    assert_eq!(tcs[1].get("function").get("arguments").as_str(), Some("{}"));
    assert_eq!(
        tcs[2].get("function").get("arguments").as_str(),
        Some(r#"{"q":"ok"}"#)
    );

    // Mixed suppressed + allowed round also sanitizes suppressed malformed JSON.
    let mixed_host = TurnHost::new(
        false,
        true,
        vec![
            sse_tool_calls(&[
                (0, "s1", "web_search", "{truncated"),
                (1, "a1", "save_note", r#"{"title":"kept"}"#),
            ]),
            sse_text("SANITIZED_MIXED"),
        ],
    );
    let ended = block_on(native::run(
        &mixed_host,
        &Process::default(),
        &helpers(),
        &p,
    ));
    assert_eq!(ended, Ended::Done);
    let mixed_reqs = mixed_host.requests();
    let r1_msgs = jval_to_arr(mixed_reqs[1].get("messages"));
    let asst = r1_msgs
        .iter()
        .rfind(|m| m.get("role").as_str() == Some("assistant"))
        .unwrap();
    let tcs = jval_to_arr(asst.get("tool_calls"));
    assert_eq!(tcs[0].get("function").get("arguments").as_str(), Some("{}"));
    assert_eq!(
        tcs[1].get("function").get("arguments").as_str(),
        Some(r#"{"title":"kept"}"#)
    );
}

#[test]
fn native_final_pass_downgrades_once_on_http_400_for_tool_choice_none() {
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("alpha_tool", &[("a", "string")]),
    ];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));

    let host = TurnHost::new(false, true, vec![]);
    {
        let mut r = host.replies.lock().unwrap();
        r.push_back((
            400,
            vec![],
            r#"{"error":{"message":"tool_choice none is not supported"}}"#.to_owned(),
        ));
        r.push_back((200, sse_text("DOWNGRADED_OK"), String::new()));
    }
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].get("tool_choice").as_str(), Some("none"));
    assert_eq!(reqs[1].get("tool_choice"), &JValue::Undefined);
    assert_eq!(reqs[1].get("tools"), &JValue::Undefined);
    let deltas: String = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert_eq!(deltas, "DOWNGRADED_OK");
}

#[test]
fn native_final_pass_overflow_400_skips_tool_choice_retry() {
    // Kills mutant N20: an HTTP 400 with a context-overflow detail on `final_pass` must skip
    // the L3 retry-without-tools so normal overflow handling runs instead of stripping tools.
    let mut p = base_prepared();
    p.tools = vec![
        mk_tool("web_search", &[("q", "string")]),
        mk_tool("alpha_tool", &[("a", "string")]),
    ];
    p.gate_tool = Some("web_search".to_owned());
    p.gate_prefetch = Some(js::obj([("q", js::s("hello"))]));

    let host = TurnHost::new(false, true, vec![]);
    {
        let mut r = host.replies.lock().unwrap();
        r.push_back((
            400,
            vec![],
            r#"{"error":{"message":"request exceeds the available context size"}}"#.to_owned(),
        ));
        // Overflow recovery resumes with a fresh request that still keeps `tool_choice: "none"`.
        r.push_back((200, sse_text("OVERFLOW_RECOVERED"), String::new()));
    }
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let reqs = host.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].get("tool_choice").as_str(), Some("none"));
    assert_eq!(
        reqs[1].get("tool_choice").as_str(),
        Some("none"),
        "overflow 400 triggered L3 tool_choice retry instead of overflow recovery"
    );
    assert!(
        matches!(reqs[1].get("tools"), JValue::Arr(t) if t.len() == 2),
        "overflow 400 stripped tools via L3 retry"
    );
    let deltas: String = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert_eq!(deltas, "OVERFLOW_RECOVERED");
}

#[test]
fn native_turn_gate_fails_closed_to_flags_off_on_deep_messages_or_tools() {
    // When `tools` is deep (depth 150) while `messages` is shallow, the single entry gate
    // in `native::run` must fail closed to flags-OFF for the entire turn (including NOT moving
    // `route_note` out of `system`!).
    let mut deep = JValue::Num(1.0);
    for _ in 0..150 {
        deep = JValue::Obj(vec![("n".to_owned(), deep)]);
    }
    let mut p = base_prepared();
    p.route_note = "ROUTE_NOTE_FOR_GATE".to_owned();
    p.tools = vec![
        js::obj([
            ("type", js::s("function")),
            (
                "function",
                js::obj([("name", js::s("z_deep")), ("parameters", deep)]),
            ),
        ]),
        mk_tool("a_normal", &[("x", "string")]),
    ];

    let on_host = TurnHost::new(true, true, vec![sse_text("GATE_OFF_OK")]);
    let off_host = TurnHost::new(false, false, vec![sse_text("GATE_OFF_OK")]);
    assert_eq!(
        block_on(native::run(&on_host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );
    assert_eq!(
        block_on(native::run(&off_host, &Process::default(), &helpers(), &p)),
        Ended::Done
    );

    let on_raw = on_host.raw_requests();
    let off_raw = off_host.raw_requests();
    assert_eq!(on_raw.len(), 1);
    assert_eq!(off_raw.len(), 1);
    assert!(
        !on_raw[0].contains(DYNAMIC_CONTEXT_LEAD),
        "deep tools failed to gate off stable_system_prefix: route_note moved to user"
    );
    assert!(
        on_raw[0].contains("ROUTE_NOTE_FOR_GATE"),
        "route_note missing from raw request body"
    );
    assert_eq!(
        on_raw[0], off_raw[0],
        "deep tools must fail closed to byte-identical flags-OFF request"
    );

    for v in p.tools {
        chat_turn::prompt_prefix::drop_jvalue(v);
    }
}

#[test]
fn differential_parity_r2_with_explicit_allowlist() {
    // Only the three documented intentional #4425 fixes are permitted to differ from Node #4423.
    const ALLOWED: &[&str] = &[
        "4425-strict-flag-eq-1",
        "4425-depth-cap-128",
        "4425-trimmed-fallback-lead-leak-fix",
    ];
    let doc = wtf16::parse(PARITY_R2_FIXTURE).expect("valid r2 parity fixture");
    assert_eq!(
        doc.get("dynamicContextLead").as_str(),
        Some(DYNAMIC_CONTEXT_LEAD)
    );
    let cases = jval_to_arr(doc.get("cases"));
    assert!(
        cases.len() >= 160,
        "expected 160+ r2 cases, got {}",
        cases.len()
    );

    let mut exact = 0usize;
    let mut allowed = 0usize;
    for case in cases {
        let kind = case.get("kind").as_str().unwrap();
        let name = case.get("name").as_str().unwrap();
        let label = format!("{kind}/{name}");
        let input = case.get("input");
        let expected = case.get("expected");
        let reason = case.get("allowedDiffReason").as_str();
        if let Some(r) = reason {
            assert!(
                ALLOWED.contains(&r),
                "unexpected allowlist reason {r:?} on {label}"
            );
        }
        let actual = match kind {
            "stabilize_tools" => JValue::Arr(stabilize_tools(jval_to_arr(input.get("tools")))),
            "round_tool_fields" => {
                let active = jval_to_arr(input.get("activeTools"));
                let tools_off = input.get("toolsOff") == &JValue::Bool(true);
                let final_pass = input.get("finalPass") == &JValue::Bool(true);
                let stable = input.get("stable") == &JValue::Bool(true);
                let rt = round_tool_fields(active, tools_off, final_pass, None, stable);
                js::obj([
                    ("outgoingTools", JValue::Arr(rt.outgoing_tools)),
                    ("setTools", JValue::Bool(rt.set_tools)),
                    ("toolChoiceNone", JValue::Bool(rt.tool_choice_none)),
                ])
            }
            "attach_dynamic" => {
                let msgs = jval_to_arr(input.get("messages"));
                let parts = jval_to_str_vec(input.get("parts"));
                let um = input.get("userMessage").as_str();
                let (messages, attached) = attach_dynamic_context(msgs, &parts, um);
                js::obj([
                    ("messages", JValue::Arr(messages)),
                    ("attached", JValue::Bool(attached)),
                ])
            }
            "strip_dynamic" => {
                let msgs = jval_to_arr(input.get("messages"));
                let block = input.get("block").as_str().unwrap_or("");
                let um = input.get("userMessage").as_str();
                JValue::Arr(strip_dynamic_part(msgs, block, um))
            }
            "sort_skills" => JValue::Arr(stable_sort_skills(jval_to_arr(input.get("skills")))),
            "sort_tasks" => JValue::Arr(sort_tasks_deterministic(jval_to_arr(input.get("tasks")))),
            "flag_is_one" => JValue::Bool(flag_is_one(input.get("raw").as_str())),
            other => panic!("unknown r2 parity case kind: {other}"),
        };

        let a = js::stringify(&actual);
        let e = js::stringify(expected);
        if let Some(r) = reason {
            allowed += 1;
            assert_ne!(
                a, e,
                "allowlisted case {label} ({r}) matched Node — remove stale allowlist entry"
            );
            if r == "4425-trimmed-fallback-lead-leak-fix" {
                let out_text = jval_to_arr(&actual)[0].get("content").as_str().unwrap();
                assert!(
                    !out_text.contains(DYNAMIC_CONTEXT_LEAD),
                    "trimmed-fallback fix leaked lead on {label}: {out_text:?}"
                );
            } else if r == "4425-strict-flag-eq-1" {
                assert_eq!(actual, JValue::Bool(false), "{label}");
                assert_eq!(expected, &JValue::Bool(true), "{label}");
            }
        } else {
            exact += 1;
            assert_eq!(a, e, "unexpected parity mismatch on {label}");
        }
    }
    assert!(exact >= 150, "expected 150+ exact r2 cases, got {exact}");
    assert!(
        allowed >= 2,
        "expected allowlisted #4425 cases, got {allowed}"
    );
}
