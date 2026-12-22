//! #4031 Bug A & Bug B:
//! - Qwen3.x and Qwen4+ models on the local engine receive `chat_template_kwargs.enable_thinking`
//!   directly on `low` effort instead of falling back to a text hint.
//! - An empty reply ending with `finish_reason: "length"` skips the futile non-streaming retry and
//!   emits an honest user-facing explanation alongside `LENGTH_WARNING`.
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
use chat_turn::native::text::{LENGTH_EMPTY_LOW_NOTE, LENGTH_EMPTY_NOTE};
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::prepared::Prepared;
use chat_turn::round::LENGTH_WARNING;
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
    full: Option<String>,
}

enum Reply {
    Stream(Vec<String>),
    Json(String),
}

struct ScriptHost {
    replies: Mutex<VecDeque<Reply>>,
    events: Mutex<Vec<JValue>>,
    requests: Mutex<Vec<JValue>>,
    clock: Mutex<f64>,
    uuids: Mutex<u64>,
}

impl ScriptHost {
    fn new(replies: Vec<Reply>) -> Self {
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
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected engine request");
        match reply {
            Reply::Stream(lines) => Ok(Answer {
                status: 200,
                headers: vec![("content-type".into(), "text/event-stream".into())],
                body: MockBody {
                    chunks: lines.into_iter().map(String::into_bytes).collect(),
                    full: None,
                },
            }),
            Reply::Json(body) => Ok(Answer {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body: MockBody {
                    chunks: VecDeque::new(),
                    full: Some(body),
                },
            }),
        }
    }

    async fn read(&self, body: &mut Self::Body, _idle_ms: Option<u64>) -> Read {
        match body.chunks.pop_front() {
            Some(c) => Read::Chunk(c),
            None => Read::End,
        }
    }

    async fn text(&self, body: Self::Body, _cap: usize) -> (String, bool) {
        (body.full.unwrap_or_default(), false)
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

fn prepared_for(model: &str, effort: &str) -> Prepared {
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
    p.tools.clear();
    p.routes.clear();
    p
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

#[test]
fn qwen4_and_qwen3_8_low_effort_disables_thinking_and_empty_length_stop_explains_itself() {
    for model in [
        "Qwen4-35B-A3B-Q8_0",
        "Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS",
    ] {
        let stream = vec![sse_finish("length"), "data: [DONE]\n\n".to_owned()];
        let host = ScriptHost::new(vec![Reply::Stream(stream)]);
        let p = prepared_for(model, "low");
        let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
        assert_eq!(ended, Ended::Done);

        let reqs = host.requests();
        assert_eq!(
            reqs.len(),
            1,
            "{model}: must not issue futile fallback retry"
        );
        assert_eq!(
            reqs[0].get("chat_template_kwargs").get("enable_thinking"),
            &JValue::Bool(false),
            "{model}: low effort must send enable_thinking: false"
        );

        let events = host.events();
        assert!(
            events.iter().any(|e| {
                e.get("type").as_str() == Some("warning")
                    && e.get("text").as_str() == Some(LENGTH_WARNING)
            }),
            "{model}: missing LENGTH_WARNING"
        );
        assert!(
            events.iter().any(|e| {
                e.get("type").as_str() == Some("delta")
                    && e.get("text").as_str() == Some(LENGTH_EMPTY_LOW_NOTE)
            }),
            "{model}: low effort must emit LENGTH_EMPTY_LOW_NOTE without suggesting Low thinking"
        );
        assert!(
            !events.iter().any(|e| {
                e.get("type").as_str() == Some("delta")
                    && e.get("text")
                        .as_str()
                        .is_some_and(|t| t.contains("Try Low thinking"))
            }),
            "{model}: low effort must not tell the user to try Low thinking"
        );
    }
}

#[test]
fn default_effort_empty_length_stop_suggests_low_thinking() {
    let stream = vec![sse_finish("length"), "data: [DONE]\n\n".to_owned()];
    let host = ScriptHost::new(vec![Reply::Stream(stream)]);
    let p = prepared_for("Qwen4-35B-A3B-Q8_0", "default");
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    let events = host.events();
    assert!(
        events.iter().any(|e| {
            e.get("type").as_str() == Some("delta")
                && e.get("text").as_str() == Some(LENGTH_EMPTY_NOTE)
        }),
        "default effort must emit LENGTH_EMPTY_NOTE"
    );
}

#[test]
fn non_streaming_fallback_empty_length_stop_emits_honest_note() {
    let empty_stream = vec!["data: [DONE]\n\n".to_owned()];
    let fallback_json =
        r#"{"choices":[{"message":{"role":"assistant","content":""},"finish_reason":"length"}]}"#
            .to_owned();
    let host = ScriptHost::new(vec![
        Reply::Stream(empty_stream),
        Reply::Json(fallback_json),
    ]);
    let p = prepared_for("Qwen4-35B-A3B-Q8_0", "default");
    let ended = block_on(native::run(&host, &Process::default(), &helpers(), &p));
    assert_eq!(ended, Ended::Done);
    assert_eq!(host.requests().len(), 2, "empty stream triggers fallback");
    let events = host.events();
    assert!(
        events.iter().any(|e| {
            e.get("type").as_str() == Some("delta")
                && e.get("text").as_str() == Some(LENGTH_EMPTY_NOTE)
        }),
        "fallback empty length stop must emit LENGTH_EMPTY_NOTE: {events:?}"
    );
}
