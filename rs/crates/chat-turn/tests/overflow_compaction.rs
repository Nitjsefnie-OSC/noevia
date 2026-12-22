//! End-to-end native turn overflow compaction tests (owner rule 2026-12-13):
//! 1. Synthetic long session crossing T mid-tool-call inside reserve R:
//!    finishes the current step inside R without truncation/errors, then runs the save hook
//!    strictly BEFORE compacting to <= 0.5*T in deterministic prefix order.
//! 2. Reserve R runs out proactively before the next tool step:
//!    checkpoints strictly BEFORE compacting, compacts deterministically, resumes the same step.
//! 3. Upstream engine returns HTTP 400 ContextFull mid-step:
//!    checkpoints strictly BEFORE compacting, compacts deterministically, resumes the same step
//!    with zero context-full errors reaching the user.
//! 4. Runtime limit resolves hard_ctx from `/models` `status.args` (`--ctx-size`) and falls back
//!    safely to 8192 when unknown (no model names in code).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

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

use chat_turn::host::{
    Answer, EditTarget, EngineRequest, GateRefusal, Host, Ran, Read, Scrub, Skill, Target, ToolRun,
};
use chat_turn::js;
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::prepared::Prepared;
use context_fit::{
    CompactionCheckpoint, CompactionPolicy, HEADER_ACTIVE_GOAL, HEADER_OPEN_DECISIONS,
    HEADER_SUMMARY, HEADER_TOOL_STATE,
};
use js_json::{wtf16, JValue};

const FIXTURE: &str = include_str!("fixtures/node-turns.v1.json");

struct MockBody {
    chunks: VecDeque<Vec<u8>>,
    full: Option<String>,
}

impl MockBody {
    fn sse(lines: &[String]) -> Self {
        let mut chunks = VecDeque::new();
        for l in lines {
            chunks.push_back(l.as_bytes().to_vec());
        }
        Self { chunks, full: None }
    }

    fn json(text: String) -> Self {
        Self {
            chunks: VecDeque::new(),
            full: Some(text),
        }
    }
}

enum ScriptedReply {
    Stream(Vec<String>),
    Json(String),
    HttpError(u16, String),
}

struct OverflowHost {
    health: JValue,
    replies: Mutex<VecDeque<ScriptedReply>>,
    tool_outputs: Mutex<HashMap<String, String>>,
    events: Mutex<Vec<JValue>>,
    requests: Mutex<Vec<JValue>>,
    states: Mutex<HashMap<String, JValue>>,
    checkpoints: Mutex<Vec<(String, CompactionCheckpoint)>>,
    timeline: Mutex<Vec<String>>,
    clock: Mutex<f64>,
    uuids: Mutex<u64>,
}

impl OverflowHost {
    fn new(
        health: JValue,
        replies: Vec<ScriptedReply>,
        tool_outputs: HashMap<String, String>,
    ) -> Self {
        Self {
            health,
            replies: Mutex::new(replies.into()),
            tool_outputs: Mutex::new(tool_outputs),
            events: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            states: Mutex::new(HashMap::new()),
            checkpoints: Mutex::new(Vec::new()),
            timeline: Mutex::new(Vec::new()),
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

    fn timeline(&self) -> Vec<String> {
        self.timeline.lock().unwrap().clone()
    }

    fn checkpoints(&self) -> Vec<(String, CompactionCheckpoint)> {
        self.checkpoints.lock().unwrap().clone()
    }
}

impl Host for OverflowHost {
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
        Some(self.health.clone())
    }

    async fn load(&self, _model: &str) -> bool {
        true
    }

    async fn template_allows_tools(&self, _model: &str) -> bool {
        true
    }

    async fn request(&self, request: &EngineRequest) -> Result<Answer<Self::Body>, String> {
        let parsed = wtf16::parse(&request.body).unwrap_or(JValue::Null);
        let is_summary = parsed.get("stream") == &JValue::Bool(false);
        self.requests.lock().unwrap().push(parsed);
        self.timeline.lock().unwrap().push(
            if is_summary {
                "engine:summary"
            } else {
                "engine:round"
            }
            .to_owned(),
        );

        let reply = if is_summary {
            let mut q = self.replies.lock().unwrap();
            if matches!(q.front(), Some(ScriptedReply::Json(_))) {
                q.pop_front().unwrap()
            } else {
                summary_reply("Batched synthetic summary of earlier turns.")
            }
        } else {
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected extra engine request")
        };
        match reply {
            ScriptedReply::Stream(lines) => Ok(Answer {
                status: 200,
                headers: vec![("content-type".into(), "text/event-stream".into())],
                body: MockBody::sse(&lines),
            }),
            ScriptedReply::Json(body) => Ok(Answer {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body: MockBody::json(body),
            }),
            ScriptedReply::HttpError(status, body) => Ok(Answer {
                status,
                headers: vec![("content-type".into(), "application/json".into())],
                body: MockBody::json(body),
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

    fn read_state(&self, id: &str) -> JValue {
        self.states
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_else(|| JValue::Obj(Vec::new()))
    }

    fn save_state(&self, id: &str, state: &JValue) -> Result<(), String> {
        self.states
            .lock()
            .unwrap()
            .insert(id.to_owned(), state.clone());
        Ok(())
    }

    fn mark_tools_unsupported(&self, _model: &str) {}

    async fn engine_busy(&self) -> bool {
        false
    }

    async fn title_auto_named(
        &self,
        _list: Option<&str>,
        _chat: &str,
        _first_message: &str,
    ) -> bool {
        false
    }

    async fn chat_used_diary(&self, _chat: &str) -> bool {
        false
    }
    fn title_save(&self, _list: Option<&str>, _chat: &str, _title: &str, _first_message: &str) {}

    fn record_usage(&self, _model: &str, _reported: &JValue) {}

    fn user_id(&self) -> String {
        "synthetic-user".to_owned()
    }

    fn uuid(&self) -> String {
        let mut n = self.uuids.lock().unwrap();
        *n += 1;
        format!("synth-uuid-{}", *n)
    }

    fn tool_policy(&self, _name: &str, _write: bool) -> String {
        "allow".to_owned()
    }

    async fn write_target(&self, _name: &str, _args: &str, _chat_key: Option<&str>) -> Target {
        Target::None
    }

    async fn edit_target(&self, _project_id: Option<&str>, _name: &str, _args: &str) -> EditTarget {
        EditTarget::Failed
    }

    async fn permission_binding(
        &self,
        _chat_id: Option<&str>,
        _scope: &str,
        _holder: &JValue,
    ) -> Result<JValue, ()> {
        Ok(JValue::Null)
    }

    async fn chat_wide_approved(
        &self,
        _chat_id: Option<&str>,
        _scope: &str,
        _binding: &JValue,
        _exchange_key: &str,
    ) -> Option<String> {
        None
    }

    async fn open_approval(&self, _request: &JValue) -> bool {
        false
    }

    async fn await_approval(&self, _request: &JValue) -> String {
        "deny".to_owned()
    }

    async fn revoke_grant(&self, _chat_id: Option<&str>) {}

    fn audit(&self, _event: &str, _details: &JValue) {}

    async fn execute_tool(&self, run: &ToolRun) -> Ran {
        self.timeline
            .lock()
            .unwrap()
            .push(format!("tool:{}", run.name));
        let text = self
            .tool_outputs
            .lock()
            .unwrap()
            .get(&run.name)
            .cloned()
            .unwrap_or_else(|| "ok".to_owned());
        Ran::Done {
            text,
            failed: false,
            not_run: false,
        }
    }

    async fn skills_revoked(
        &self,
        _project_id: &str,
        _loaded: &[Skill],
    ) -> Option<Vec<(String, String)>> {
        Some(Vec::new())
    }

    async fn skills_read(
        &self,
        _project_id: &str,
        _chat_id: Option<&str>,
        _candidates: &[Skill],
        _args: &str,
        _result: &str,
    ) -> Option<Vec<Skill>> {
        Some(Vec::new())
    }

    async fn skills_scrub(
        &self,
        _project_id: &str,
        _chat_id: Option<&str>,
        _messages: &[JValue],
    ) -> Option<Scrub> {
        Some(Scrub::default())
    }

    fn prefill_sample(&self, _model: &str, _prompt: f64, _first_token_ms: f64) {}

    fn mtp_evidence(&self, _model: &str, _drafted: f64, _accepted: f64) {}

    fn gate_record(&self, _event: &str, _tool: &str) {}

    async fn supervise(
        &self,
        _round: i32,
        _outputs: &[JValue],
        _goal: &str,
        _wrote: bool,
    ) -> String {
        "continue".to_owned()
    }

    async fn condense(
        &self,
        _kind: &str,
        _message: &str,
        _tool: &str,
        _result_text: &str,
        _model: &str,
    ) -> Option<(String, JValue)> {
        None
    }

    async fn reasoner_trace(&self, _trace: &JValue, _answer_chars: f64, _answer_ms: f64) {}

    async fn save_compaction_checkpoint(
        &self,
        context_id: &str,
        checkpoint: &CompactionCheckpoint,
    ) -> Result<(), String> {
        self.timeline
            .lock()
            .unwrap()
            .push(format!("checkpoint:{}", checkpoint.reason));
        self.checkpoints
            .lock()
            .unwrap()
            .push((context_id.to_owned(), checkpoint.clone()));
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

fn base_prepared(messages: Vec<JValue>, with_tool: bool) -> Prepared {
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases") else {
        panic!("cases array");
    };
    let plain = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .unwrap();
    let mut p = Prepared::read(plain.get("handoff").get("prepared")).unwrap();
    p.model = "synth-preset".to_owned();
    p.model_lease = false;
    p.manager_enabled = true;
    p.title.enabled = false;
    p.context_id = Some("synth-chat-1".to_owned());
    p.messages = messages;
    if with_tool {
        p.tools = vec![js::obj([
            ("type", js::s("function")),
            (
                "function",
                js::obj([
                    ("name", js::s("read_report")),
                    ("description", js::s("Read synthetic report")),
                    ("parameters", js::obj([("type", js::s("object"))])),
                ]),
            ),
        ])];
        p.routes = vec![("read_report".to_owned(), "local".to_owned())];
    } else {
        p.tools.clear();
        p.routes.clear();
    }
    p
}

fn health_with_ctx(ctx_size: u64) -> JValue {
    js::obj([
        ("manager", js::s("llamacpp")),
        ("version", JValue::Null),
        (
            "all_models_loaded",
            JValue::Arr(vec![js::obj([
                ("model_name", js::s("synth-preset")),
                ("loaded", JValue::Bool(true)),
                ("backend_alive", JValue::Bool(true)),
                (
                    "recipe_options",
                    js::obj([("ctx_size", js::n(ctx_size as f64))]),
                ),
            ])]),
        ),
    ])
}

fn sse_tool_call(id: &str, name: &str, args: &str) -> ScriptedReply {
    let args_json = serde_json::to_string(args).unwrap();
    ScriptedReply::Stream(vec![
        format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"{id}\",\"type\":\"function\",\"function\":{{\"name\":\"{name}\",\"arguments\":{args_json}}}}}]}}}}]}}\n\n"
        ),
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n".to_owned(),
        "data: [DONE]\n\n".to_owned(),
    ])
}

fn sse_answer(text: &str) -> ScriptedReply {
    let text_json = serde_json::to_string(text).unwrap();
    ScriptedReply::Stream(vec![
        format!("data: {{\"choices\":[{{\"delta\":{{\"content\":{text_json}}}}}]}}\n\n"),
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n".to_owned(),
        "data: [DONE]\n\n".to_owned(),
    ])
}

fn summary_reply(text: &str) -> ScriptedReply {
    let body = serde_json::json!({
        "choices": [{
            "finish_reason": "stop",
            "message": { "role": "assistant", "content": text }
        }]
    })
    .to_string();
    ScriptedReply::Json(body)
}

fn msg(role: &str, content: &str) -> JValue {
    js::obj([("role", js::s(role)), ("content", js::s(content))])
}

#[test]
fn mid_tool_call_crossing_t_finishes_inside_reserve_then_saves_and_compacts() {
    block_on(async {
        // 128K preset: hard_ctx = 131_072, R = 32_768, T = 98_304, target = 49_152, hard_ceiling = 118_784.
        let hard_ctx = 131_072u64;
        let policy = CompactionPolicy::for_hard_ctx(hard_ctx);
        assert_eq!(policy.threshold, 98_304);
        assert_eq!(policy.target, 49_152);

        // Build a long session starting around ~86K tokens (below T = 98_304).
        let mut messages = vec![msg(
            "system",
            "System prompt verbatim.\nProject goal: Complete synthetic mid-tool overflow check.",
        )];
        for i in 0..20 {
            messages.push(msg(
                "user",
                &format!(
                    "Turn {i}:\nOpen decision: verify checkpoint {i}.\n{}",
                    "u".repeat(6_200)
                ),
            ));
            messages.push(msg(
                "assistant",
                &format!("Reply {i}: {}", "a".repeat(6_200)),
            ));
        }
        messages.push(msg("user", "Fetch the full report and summarize findings."));

        // Tool result (~16K tokens -> ~48K bytes) pushes total to ~102K:
        // crossed T (98_304), still comfortably inside reserve R (<= hard_ceiling 118_784)!
        let tool_marker_tail = "TAIL_MARKER_UNTRUNCATED_END_991";
        let tool_payload = format!("{}{}", "report-line ".repeat(4_000), tool_marker_tail);
        let mut tools = HashMap::new();
        tools.insert("read_report".to_owned(), tool_payload);

        let host = OverflowHost::new(
            health_with_ctx(hard_ctx),
            vec![
                // Round 0: model calls tool.
                sse_tool_call("call-mid-1", "read_report", r#"{"id":"rep-1"}"#),
                // Round 1: model finishes step inside reserve R BEFORE compaction!
                sse_answer("Step finished cleanly inside reserve R."),
                // Post-step compaction summary call (runs AFTER step finished and AFTER save hook!).
                summary_reply("Compacted summary of earlier synthetic turns."),
            ],
            tools,
        );

        let prepared = base_prepared(messages, true);
        let process = Process::default();
        let ended = native::run(&host, &process, &helpers(), &prepared).await;
        assert_eq!(ended, Ended::Done);

        // Zero error events and zero truncation warnings.
        let events = host.events();
        assert!(
            !events
                .iter()
                .any(|e| e.get("type").as_str() == Some("error")),
            "no error event allowed: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| e.get("type").as_str() == Some("warning")
                    && e.get("text")
                        .as_str()
                        .is_some_and(|t| t.contains("shortened"))),
            "no truncation warning allowed: {events:?}"
        );

        // Exact execution order: round 0 -> tool -> round 1 (finish inside R!) -> checkpoint -> summary batch(es)!
        let timeline = host.timeline();
        assert!(timeline.len() >= 5, "timeline too short: {timeline:?}");
        assert_eq!(
            &timeline[..4],
            &[
                "engine:round",
                "tool:read_report",
                "engine:round",
                "checkpoint:post_step_overflow",
            ]
        );
        assert!(
            timeline[4..].iter().all(|e| e == "engine:summary"),
            "only summary batch calls may follow post-step checkpoint: {timeline:?}"
        );

        // Round 1 received the full, untruncated tool result inside reserve R.
        let reqs = host.requests();
        let round1_str = js::stringify(&reqs[1]);
        assert!(
            round1_str.contains(tool_marker_tail),
            "round 1 must see the complete tool output inside reserve R without truncation"
        );

        // Post-step compaction persisted checkpoint, compacted summary, and reduced meter <= 0.5*T.
        let checkpoints = host.checkpoints();
        assert_eq!(checkpoints.len(), 1);
        assert_eq!(checkpoints[0].1.reason, "post_step_overflow");
        assert_eq!(
            checkpoints[0].1.preserved.active_goal.as_deref(),
            Some("Complete synthetic mid-tool overflow check.")
        );

        let saved = host.read_state("synth-chat-1");
        let used_after = saved.get("meter").get("used").as_num().unwrap() as u64;
        assert!(
            used_after <= policy.target,
            "post-step compacted used ({used_after}) must be <= 0.5*T ({})",
            policy.target
        );
        let saved_summary = saved.get("summary").as_str().unwrap();
        let p_goal = saved_summary.find(HEADER_ACTIVE_GOAL).unwrap();
        let p_dec = saved_summary.find(HEADER_OPEN_DECISIONS).unwrap();
        let p_tool = saved_summary.find(HEADER_TOOL_STATE).unwrap();
        let p_sum = saved_summary.find(HEADER_SUMMARY).unwrap();
        assert!(p_goal < p_dec && p_dec < p_tool && p_tool < p_sum);
    });
}

#[test]
fn reserve_exhausted_proactively_checkpoints_compacts_and_resumes_same_step() {
    block_on(async {
        // 32K preset: T = 19_660, hard_ceiling = 22_937.
        let hard_ctx = 32_768u64;
        let mut messages = vec![msg(
            "system",
            "System prompt verbatim.\nActive goal: Complete reserve-exhausted recovery.",
        )];
        for i in 0..10 {
            messages.push(msg(
                "user",
                &format!(
                    "Turn {i}:\nOpen decision: preserve step {i}.\n{}",
                    "p".repeat(2_000)
                ),
            ));
            messages.push(msg(
                "assistant",
                &format!("Done {i}: {}", "q".repeat(2_000)),
            ));
        }
        messages.push(msg("user", "Read the oversized synthetic report."));

        // Tool result (~12K tokens -> ~36K bytes) pushes total to ~26K > hard_ceiling (22_937)!
        let mut tools = HashMap::new();
        tools.insert("read_report".to_owned(), "big-data ".repeat(4_000));

        let host = OverflowHost::new(
            health_with_ctx(hard_ctx),
            vec![
                sse_tool_call("call-ex-1", "read_report", r#"{"id":"huge"}"#),
                // R ran out before round 1 -> checkpoint -> compact (summary call) -> resume round 1!
                summary_reply("Summary before resuming step."),
                sse_answer("Resumed step completed without error."),
            ],
            tools,
        );

        let prepared = base_prepared(messages, true);
        let process = Process::default();
        let ended = native::run(&host, &process, &helpers(), &prepared).await;
        assert_eq!(ended, Ended::Done);

        // Strictly: round 0 -> tool -> checkpoint -> summary batch(es) -> resumed round 1.
        let tl = host.timeline();
        assert!(tl.len() >= 5, "timeline too short: {tl:?}");
        assert_eq!(
            &tl[..3],
            &[
                "engine:round",
                "tool:read_report",
                "checkpoint:reserve_exhausted",
            ]
        );
        assert_eq!(tl.last().map(String::as_str), Some("engine:round"));
        assert!(
            tl[3..tl.len() - 1].iter().all(|e| e == "engine:summary"),
            "summaries must sit strictly between checkpoint and resumed round: {tl:?}"
        );
        assert!(!host
            .events()
            .iter()
            .any(|e| e.get("type").as_str() == Some("error")));

        // Resumed round 1 (the last engine request) carries deterministic prefix order.
        let reqs = host.requests();
        let JValue::Arr(resumed_msgs) = reqs.last().unwrap().get("messages") else {
            panic!("messages array");
        };
        assert_eq!(resumed_msgs[0].get("role").as_str(), Some("system"));
        let prefix = resumed_msgs[1].get("content").as_str().unwrap();
        let g = prefix.find(HEADER_ACTIVE_GOAL).unwrap();
        let d = prefix.find(HEADER_OPEN_DECISIONS).unwrap();
        let t = prefix.find(HEADER_TOOL_STATE).unwrap();
        let s = prefix.find(HEADER_SUMMARY).unwrap();
        assert!(g < d && d < t && t < s);
    });
}

#[test]
fn upstream_context_full_error_checkpoints_compacts_and_resumes_same_step() {
    block_on(async {
        // Even if estimator thought the request fit, an upstream HTTP 400 ContextFull
        // must trigger Checkpoint -> Compact -> Resume the same step, never surfacing an error.
        let hard_ctx = 32_768u64;
        let mut messages = vec![msg(
            "system",
            "System prompt verbatim.\nActive goal: Recover from upstream context full.",
        )];
        for i in 0..8 {
            messages.push(msg("user", &format!("History {i}: {}", "m".repeat(1_500))));
            messages.push(msg(
                "assistant",
                &format!("Reply {i}: {}", "n".repeat(1_500)),
            ));
        }
        messages.push(msg("user", "Run step that hits upstream context full."));

        let host = OverflowHost::new(
            health_with_ctx(hard_ctx),
            vec![
                // First attempt at round 0 hits upstream ContextFull!
                ScriptedReply::HttpError(
                    400,
                    r#"{"error":{"message":"This request exceeds the available context size"}}"#
                        .to_owned(),
                ),
                // Automatic Checkpoint -> Compact summary call.
                summary_reply("Emergency compacted summary."),
                // Resumed round 0 succeeds!
                sse_answer("Recovered cleanly after upstream context full."),
            ],
            HashMap::new(),
        );

        let prepared = base_prepared(messages, false);
        let process = Process::default();
        let ended = native::run(&host, &process, &helpers(), &prepared).await;
        assert_eq!(ended, Ended::Done);

        assert_eq!(
            host.timeline(),
            vec![
                "engine:round",
                "checkpoint:reserve_exhausted_upstream",
                "engine:summary",
                "engine:round",
            ]
        );
        assert!(
            !host
                .events()
                .iter()
                .any(|e| e.get("type").as_str() == Some("error")),
            "upstream context_full must not surface an error to the user"
        );
        assert!(host.events().iter().any(|e| {
            e.get("type").as_str() == Some("delta")
                && e.get("text").as_str() == Some("Recovered cleanly after upstream context full.")
        }));
    });
}

#[test]
fn runtime_limit_reads_ctx_size_from_models_args_and_falls_back_when_unknown() {
    block_on(async {
        // 1. No recipe_options.ctx_size, but status.args carries --ctx-size 262144 -> T = 229_376.
        let health_args = js::obj([
            ("manager", js::s("llamacpp")),
            ("version", JValue::Null),
            (
                "all_models_loaded",
                JValue::Arr(vec![js::obj([
                    ("model_name", js::s("synth-preset")),
                    ("loaded", JValue::Bool(true)),
                    ("backend_alive", JValue::Bool(true)),
                    ("recipe_options", JValue::Obj(Vec::new())),
                    (
                        "status",
                        js::obj([(
                            "args",
                            JValue::Arr(vec![js::s("--ctx-size"), js::s("262144")]),
                        )]),
                    ),
                ])]),
            ),
        ]);
        let host = OverflowHost::new(
            health_args,
            vec![sse_answer("Answered on 262K preset.")],
            HashMap::new(),
        );
        let prepared = base_prepared(vec![msg("system", "Sys"), msg("user", "Hello")], false);
        let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
        assert_eq!(ended, Ended::Done);
        let ctx_ev = host
            .events()
            .into_iter()
            .find(|e| e.get("type").as_str() == Some("context"))
            .unwrap();
        assert_eq!(ctx_ev.get("limit").as_num(), Some(262_144.0));
        assert_eq!(ctx_ev.get("threshold").as_num(), Some(229_376.0));

        // 2. Unknown ctx -> safe fallback 8192 -> T = 4_915.
        let health_unknown = js::obj([
            ("manager", js::s("llamacpp")),
            ("version", JValue::Null),
            (
                "all_models_loaded",
                JValue::Arr(vec![js::obj([
                    ("model_name", js::s("synth-preset")),
                    ("loaded", JValue::Bool(true)),
                    ("backend_alive", JValue::Bool(true)),
                    ("recipe_options", JValue::Obj(Vec::new())),
                ])]),
            ),
        ]);
        let host2 = OverflowHost::new(
            health_unknown,
            vec![sse_answer("Answered on fallback.")],
            HashMap::new(),
        );
        let ended2 = native::run(&host2, &Process::default(), &helpers(), &prepared).await;
        assert_eq!(ended2, Ended::Done);
        let ctx_ev2 = host2
            .events()
            .into_iter()
            .find(|e| e.get("type").as_str() == Some("context"))
            .unwrap();
        assert_eq!(ctx_ev2.get("limit").as_num(), Some(8_192.0));
        assert_eq!(ctx_ev2.get("threshold").as_num(), Some(4_915.0));
    });
}

#[test]
fn both_overflow_recoveries_failing_emits_clear_user_notice() {
    block_on(async {
        let hard_ctx = 32_768u64;
        let mut messages = vec![msg(
            "system",
            "System prompt verbatim.
Active goal: finish C3 test.",
        )];
        for i in 0..10 {
            messages.push(msg("user", &format!("step {i}: {}", "alpha ".repeat(180))));
            messages.push(msg(
                "assistant",
                &format!("reply {i}: {}", "beta ".repeat(180)),
            ));
        }
        messages.push(msg("user", "Run step that overflows repeatedly."));
        let host = OverflowHost::new(
            health_with_ctx(hard_ctx),
            vec![
                ScriptedReply::HttpError(
                    400,
                    r#"{"error":{"message":"This request exceeds the available context size"}}"#
                        .to_owned(),
                ),
                summary_reply("Summary after first overflow."),
                ScriptedReply::HttpError(
                    400,
                    r#"{"error":{"message":"This request exceeds the available context size"}}"#
                        .to_owned(),
                ),
                summary_reply("Summary after second overflow."),
                ScriptedReply::HttpError(
                    400,
                    r#"{"error":{"message":"This request exceeds the available context size"}}"#
                        .to_owned(),
                ),
            ],
            HashMap::new(),
        );
        let prepared = base_prepared(messages, false);
        let process = Process::default();
        let _ended = native::run(&host, &process, &helpers(), &prepared).await;
        let events = host.events();
        let error_texts: Vec<&str> = events
            .iter()
            .filter(|e| e.get("type").as_str() == Some("error"))
            .filter_map(|e| e.get("text").as_str())
            .collect();
        assert!(
            error_texts
                .iter()
                .any(|t| t.contains("This conversation is too long to continue here.")),
            "expected clear user notice after both overflow recoveries fail, got: {error_texts:?}"
        );
    });
}

/// #3837: `compactOnly: true` is a compaction-only request (it compacts older turns, saves the
/// summary, emits `context` + `done`, and intentionally produces no `delta` answer). The follow-up
/// normal turn on the same chat reuses the saved summary (`covered > 0`) and streams a non-empty
/// assistant reply (`delta` + `done`).
#[test]
fn compact_only_saves_summary_and_subsequent_turn_streams_answer() {
    block_on(async {
        let hard_ctx = 32_768u64;
        let mut history = vec![msg("system", "Synthetic system prompt.")];
        for i in 0..8 {
            history.push(msg(
                "user",
                &format!(
                    "QA synthetic compact message {i}: {}",
                    "lighthouse lamp test note. ".repeat(40)
                ),
            ));
            history.push(msg(
                "assistant",
                &format!("QA synthetic reply {i}: noted. {}", "lamp ok. ".repeat(40)),
            ));
        }
        history.push(msg(
            "user",
            "QA compact seed: reply with the single word SEED.",
        ));
        history.push(msg("assistant", "SEED"));

        // Turn 1: compactOnly = true (same shape as compact-pb19.cjs).
        let mut compact_prepared = base_prepared(history.clone(), false);
        compact_prepared.compact_only = true;
        compact_prepared.message = String::new();
        let compact_host = OverflowHost::new(
            health_with_ctx(hard_ctx),
            vec![summary_reply(
                "Compacted summary of the 14 earlier QA lighthouse messages.",
            )],
            HashMap::new(),
        );
        let process = Process::default();
        let ended = native::run(&compact_host, &process, &helpers(), &compact_prepared).await;
        assert_eq!(ended, Ended::Done);

        let compact_events = compact_host.events();
        let ctx_ev = compact_events
            .iter()
            .find(|e| e.get("type").as_str() == Some("context"))
            .expect("compactOnly must emit a context event");
        assert_eq!(
            ctx_ev.get("covered").as_num(),
            Some(14.0),
            "compactOnly must compact older messages (18 - 4 = 14)"
        );
        assert!(
            ctx_ev.get("compactedAt").as_num().is_some(),
            "compactOnly must set compactedAt"
        );
        assert!(
            compact_events
                .iter()
                .all(|e| e.get("type").as_str() != Some("delta")),
            "compactOnly must not emit assistant delta events"
        );
        assert!(
            compact_events
                .iter()
                .any(|e| e.get("type").as_str() == Some("done")),
            "compactOnly must emit done"
        );

        let saved_state = compact_host.states.lock().unwrap().clone();
        assert!(
            !saved_state.is_empty(),
            "compactOnly must persist chat context state"
        );

        // Turn 2: follow-up normal turn on the same chat after compaction.
        let mut followup_messages = history;
        followup_messages.push(msg(
            "user",
            "QA post-compact: reply with the single word AFTER.",
        ));
        let mut followup_prepared = base_prepared(followup_messages, false);
        followup_prepared.compact_only = false;
        followup_prepared.message = "QA post-compact: reply with the single word AFTER.".to_owned();
        let followup_host = OverflowHost::new(
            health_with_ctx(hard_ctx),
            vec![sse_answer("AFTER")],
            HashMap::new(),
        );
        *followup_host.states.lock().unwrap() = saved_state;
        let ended2 = native::run(&followup_host, &process, &helpers(), &followup_prepared).await;
        assert_eq!(ended2, Ended::Done);

        let followup_events = followup_host.events();
        let ctx_ev2 = followup_events
            .iter()
            .find(|e| e.get("type").as_str() == Some("context"))
            .expect("follow-up turn must emit context event");
        assert_eq!(
            ctx_ev2.get("covered").as_num(),
            Some(14.0),
            "follow-up turn must reuse the persisted compacted summary"
        );
        let deltas: String = followup_events
            .iter()
            .filter(|e| e.get("type").as_str() == Some("delta"))
            .filter_map(|e| e.get("text").as_str())
            .collect();
        assert_eq!(
            deltas, "AFTER",
            "follow-up turn after compaction must stream a non-empty assistant reply"
        );
        assert!(
            followup_events
                .iter()
                .any(|e| e.get("type").as_str() == Some("done")),
            "follow-up turn must emit done"
        );

        // Only 1 upstream request (the assistant answer; no re-summarization) carrying the summary.
        let reqs = followup_host.requests();
        assert_eq!(
            reqs.len(),
            1,
            "expected 1 completion request on follow-up turn"
        );
        let req_text = js_json::wtf16::stringify(&reqs[0]).unwrap();
        assert!(
            req_text.contains("Compacted summary of the 14 earlier QA lighthouse messages."),
            "follow-up upstream request must carry the compacted summary"
        );
    });
}
