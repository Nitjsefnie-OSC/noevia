//! render_ui in a turn: the card is checked, shown once, kept with the reply and answered to the model, and it reaches
//! nothing else (no tool row, no run, no approval).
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

    /// Notes whatever it is asked to, unless the line says otherwise.
    async fn note_suggestion(&self, project: &str, chat: &str, line: &str) -> Option<(String, String)> {
        assert!(!project.is_empty() && !chat.is_empty());
        (!line.contains("password")).then(|| ("ms_1".to_owned(), line.trim().to_owned()))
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

const GOOD: &str = r#"{"v":1,"nodes":[{"type":"choices","id":"c","mode":"single","options":[{"id":"a","label":"Tea"},{"id":"b","label":"Coffee"}]}]}"#;
const FLOW: &str = r#"{"v":1,"nodes":[{"type":"diagram","nodes":[{"id":"a","label":"Shop"},{"id":"b","label":"Door"}],"edges":[{"from":"a","to":"b"}]}]}"#;
const BAD: &str = r#"{"v":1,"nodes":[{"type":"approval","id":"c","text":"CANARY-7f3a"}]}"#;

fn done() -> String {
    "data: [DONE]\n\n".to_owned()
}

fn turn(genui: bool, replies: Vec<Vec<String>>) -> ScriptHost {
    let mut p = prepared_with_search("qa-model", "medium");
    p.genui = genui;
    p.public = vec!["tavily_search".to_owned()];
    if genui {
        p.tools.push(genui_spec::tool_definition());
    }
    let host = ScriptHost::new(replies);
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert!(matches!(ended, Ended::Done));
    host
}

fn of<'a>(events: &'a [JValue], kind: &str) -> Vec<&'a JValue> {
    events
        .iter()
        .filter(|e| e.get("type").as_str() == Some(kind))
        .collect()
}

/// What the model was told by each tool result of request `n`.
fn told(host: &ScriptHost, n: usize) -> Vec<String> {
    match host.requests()[n].get("messages") {
        JValue::Arr(m) => m
            .iter()
            .filter(|m| m.get("role").as_str() == Some("tool"))
            .map(|m| m.get("content").as_str().unwrap_or_default().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

fn offers(host: &ScriptHost, n: usize) -> bool {
    js::stringify(host.requests()[n].get("tools")).contains("render_ui")
}

fn answer(text: &str) -> Vec<String> {
    vec![sse_delta("content", text), done()]
}

#[test]
fn a_good_card_is_shown_once_and_kept_with_the_reply() {
    let host = turn(
        true,
        vec![
            vec![sse_tool_call("c1", "render_ui", GOOD), done()],
            answer("Pick one."),
        ],
    );
    let events = host.events();
    let cards = of(&events, "ui");
    assert_eq!(cards.len(), 1);
    let card = cards[0];
    assert_eq!(card.get("uiId").as_str(), Some("ui_qa-uuid-2"));
    assert_eq!(card.get("fallback").as_str(), Some("1. Tea\n2. Coffee"));
    assert_eq!(js::stringify(card.get("spec")), GOOD);
    assert_eq!(card.get("untrusted"), &JValue::Undefined);
    assert!(
        of(&events, "tool").is_empty() && of(&events, "tool_result").is_empty(),
        "the card is the visible result"
    );
    let at = |kind: &str| {
        events
            .iter()
            .position(|e| e.get("type").as_str() == Some(kind))
    };
    assert!(at("ui") < at("done"));
    assert!(
        told(&host, 1)[0].starts_with("Shown to the person (ui_qa-uuid-2)."),
        "{:?}",
        told(&host, 1)
    );

    let mut record = chat_turn::record::TurnRecord::new(|| 0);
    events.iter().for_each(|e| record.observe(e));
    for entry in [
        record.assistant_entry().unwrap(),
        record.partial_entry().unwrap(),
    ] {
        assert_eq!(entry.get("ui").get("uiId").as_str(), Some("ui_qa-uuid-2"));
        assert_eq!(js::stringify(entry.get("ui").get("spec")), GOOD);
        assert_eq!(entry.get("ui").get("type"), &JValue::Undefined);
    }
}

#[test]
fn a_reply_that_is_only_a_card_is_kept() {
    let mut record = chat_turn::record::TurnRecord::new(|| 0);
    let ev = js::obj([
        ("type", js::s("ui")),
        ("v", js::n(1.0)),
        ("uiId", js::s("ui_x")),
        ("fallback", js::s("1. Tea")),
    ]);
    record.observe(&ev);
    let entry = record.assistant_entry().unwrap();
    assert_eq!(entry.get("ui").get("fallback").as_str(), Some("1. Tea"));
    assert!(record.partial_entry().is_some());
}

#[test]
fn a_refused_card_names_the_rule_only_and_the_second_ends_the_offer() {
    let host = turn(
        true,
        vec![
            vec![sse_tool_call("c1", "render_ui", BAD), done()],
            vec![sse_tool_call("c2", "render_ui", BAD), done()],
            answer("In words, then."),
        ],
    );
    assert!(of(&host.events(), "ui").is_empty());
    assert_eq!(told(&host, 1), ["ERROR: render_ui rejected: unknown_component at spec.nodes[0].type. Fix it once, or answer in text."]);
    assert!(told(&host, 2)[1].contains("not available for the rest of this reply"));
    assert!(offers(&host, 0) && offers(&host, 1) && !offers(&host, 2));
    assert!(
        !host
            .events()
            .iter()
            .any(|e| js::stringify(e).contains("CANARY")),
        "no refused text reaches the client"
    );
}

#[test]
fn a_later_card_replaces_the_one_before_and_other_tools_still_run_beside_it() {
    let mut both = sse_tool_call("c1", "render_ui", GOOD);
    both.push_str(
        &sse_tool_call("c2", "tavily_search", r#"{"query":"tea"}"#)
            .replace(r#""index":0"#, r#""index":1"#),
    );
    both.push_str(&sse_tool_call("c3", "render_ui", FLOW).replace(r#""index":0"#, r#""index":2"#));
    let host = turn(true, vec![vec![both, done()], answer("Done.")]);
    let events = host.events();
    let cards = of(&events, "ui");
    assert_eq!(cards.len(), 2);
    assert_ne!(cards[0].get("uiId"), cards[1].get("uiId"));
    let mut record = chat_turn::record::TurnRecord::new(|| 0);
    events.iter().for_each(|e| record.observe(e));
    let kept = record.assistant_entry().unwrap();
    assert_eq!(
        js::stringify(kept.get("ui").get("spec")),
        FLOW,
        "the reply keeps the last card only"
    );
    assert!(of(&events, "tool")
        .iter()
        .all(|e| e.get("name").as_str() == Some("tavily_search")));
    assert_eq!(of(&events, "tool_result").len(), 1);
    let told = told(&host, 1);
    assert_eq!(told.len(), 3);
    assert!(told[1].contains("SQLite"), "{told:?}");
    assert!(
        told[0].contains("another render_ui call replaces this one"),
        "{told:?}"
    );
    assert!(
        told[2].starts_with("Shown to the person. It asks nothing"),
        "{told:?}"
    );
}

#[test]
fn a_reply_shows_three_cards_at_most() {
    let calls = (0..4)
        .map(|i| {
            sse_tool_call(&format!("c{i}"), "render_ui", GOOD)
                .replace(r#""index":0"#, &format!(r#""index":{i}"#))
        })
        .collect::<String>();
    let host = turn(true, vec![vec![calls, done()], answer("Done.")]);
    assert_eq!(of(&host.events(), "ui").len(), 3);
    assert!(told(&host, 1)[3].starts_with("ERROR: no more cards in this reply."));
}

#[test]
fn a_card_after_outside_content_is_marked() {
    let host = turn(
        true,
        vec![
            vec![
                sse_tool_call("c1", "tavily_search", r#"{"query":"tea"}"#),
                done(),
            ],
            vec![sse_tool_call("c2", "render_ui", GOOD), done()],
            answer("Pick one."),
        ],
    );
    assert_eq!(
        of(&host.events(), "ui")[0].get("untrusted"),
        &JValue::Bool(true)
    );
}

#[test]
fn with_the_switch_off_the_name_is_an_unknown_tool() {
    let host = turn(
        false,
        vec![
            vec![sse_tool_call("c1", "render_ui", GOOD), done()],
            answer("Text."),
        ],
    );
    assert!(of(&host.events(), "ui").is_empty());
    assert!(!offers(&host, 0));
    let told = told(&host, 1);
    assert_eq!(told.len(), 1);
    assert!(!told[0].contains("Shown to the person"), "{told:?}");
}

#[test]
fn after_two_refusals_even_a_good_card_is_not_shown() {
    let host = turn(
        true,
        vec![
            vec![sse_tool_call("c1", "render_ui", BAD), done()],
            vec![sse_tool_call("c2", "render_ui", BAD), done()],
            vec![sse_tool_call("c3", "render_ui", GOOD), done()],
            answer("In words, then."),
        ],
    );
    assert!(of(&host.events(), "ui").is_empty());
    assert!(told(&host, 3)[2].contains("not available for the rest of this reply"));
}

#[test]
fn a_name_that_streams_in_pieces_leaves_no_row() {
    let first = sse_tool_call("c1", "render_", "");
    let rest = "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"ui\",\"arguments\":".to_owned()
        + &js::stringify(&js::s(GOOD))
        + "}}]}}]}\n\n";
    let host = turn(true, vec![vec![first, rest, done()], answer("Pick one.")]);
    let events = host.events();
    assert_eq!(of(&events, "ui").len(), 1, "{events:?}");
    assert!(of(&events, "tool").is_empty(), "{events:?}");
}

// ── suggest_project_fact ──

const FACT: &str = r#"{"fact":"Cooks for four, one of them without fish."}"#;

fn suggesting(on: bool, replies: Vec<Vec<String>>) -> ScriptHost {
    let mut p = prepared_with_search("qa-model", "medium");
    p.suggest = on;
    p.project_id = Some("p1".to_owned());
    p.title.chat_id = "c1".to_owned();
    if on {
        p.tools.push(native::suggest_fact_tool());
    }
    let host = ScriptHost::new(replies);
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert!(matches!(ended, Ended::Done));
    host
}

fn suggest(args: &str) -> Vec<String> {
    vec![sse_tool_call("c1", "suggest_project_fact", args), done()]
}

#[test]
fn a_suggestion_comes_after_the_whole_reply_and_leaves_no_row() {
    let host = suggesting(true, vec![suggest(FACT), answer("Here is a plan.")]);
    let events = host.events();
    let shown = of(&events, "suggestion");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].get("id").as_str(), Some("ms_1"));
    assert_eq!(
        shown[0].get("line").as_str(),
        Some("Cooks for four, one of them without fish.")
    );
    assert!(of(&events, "tool").is_empty() && of(&events, "tool_result").is_empty());
    let last: Vec<_> = events.iter().rev().take(2).map(|e| e.get("type").as_str()).collect();
    assert_eq!(last, [Some("done"), Some("suggestion")]);
    let told = told(&host, 1);
    assert!(told[0].contains("decides alone") && !told[0].contains("fish"), "{told:?}");
}

#[test]
fn one_in_a_reply_and_none_that_cannot_be_noted() {
    let second = r#"{"fact":"Another."}"#;
    let host = suggesting(true, vec![suggest(FACT), suggest(second), answer("Done.")]);
    let events = host.events();
    let shown = of(&events, "suggestion");
    assert_eq!(shown.len(), 1);
    assert!(shown[0].get("line").as_str().unwrap().starts_with("Cooks"));
    for args in [r#"{"fact":"my password is x"}"#, r#"{"fact":7}"#, "{}", "not json"] {
        let host = suggesting(true, vec![suggest(args), answer("Done.")]);
        assert!(of(&host.events(), "suggestion").is_empty(), "{args}");
        assert!(!told(&host, 1)[0].contains("password"), "{args}");
    }
}

/// Before the tool or after it: what a tool brings is foreign.
#[test]
fn a_reply_another_tool_had_a_part_in_suggests_nothing() {
    let search = || vec![sse_tool_call("c9", "tavily_search", r#"{"query":"soup"}"#), done()];
    for replies in [
        vec![search(), suggest(FACT), answer("Done.")],
        vec![suggest(FACT), search(), answer("Done.")],
    ] {
        let host = suggesting(true, replies);
        assert!(of(&host.events(), "suggestion").is_empty());
    }
}

#[test]
fn with_the_suggestions_off_the_name_is_an_unknown_tool() {
    let host = suggesting(false, vec![suggest(FACT), answer("Done.")]);
    assert!(of(&host.events(), "suggestion").is_empty());
    assert!(!told(&host, 1)[0].contains("decides alone"));
}
