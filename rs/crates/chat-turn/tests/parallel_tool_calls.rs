//! Integration tests for bounded parallel execution of independent read-only tool calls
//! in `chat_turn::native::run`. Synthetic tools and fixtures only.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chat_turn::egress::Egress;
use chat_turn::host::{
    Answer, EditTarget, EngineRequest, GateRefusal, Host, Ran, Read, Scrub, Skill, Target, ToolRun,
};
use chat_turn::js;
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::parallel::{Batch, ParallelConfig, ParallelOutcome};
use chat_turn::prepared::{Prepared, Skills};
use chat_turn::record::TurnRecord;
use futures_util::FutureExt;
use js_json::{wtf16, JValue};
use tokio::sync::Notify;

const FIXTURE: &str = include_str!("fixtures/node-turns.v1.json");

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

#[derive(Clone)]
enum ToolAction {
    SleepOk {
        delay: Duration,
        text: String,
    },
    SleepThrow {
        delay: Duration,
        error: String,
    },
    SleepFail {
        delay: Duration,
        text: String,
    },
    SleepPanic {
        delay: Duration,
        message: String,
    },
    WaitFor {
        release: Arc<Notify>,
        text: String,
    },
    HangUntilCancel {
        entered: Arc<AtomicUsize>,
        all_entered: Arc<Notify>,
        target: usize,
    },
}

#[derive(Debug, Clone)]
struct ExecRecord {
    name: String,
    started_at: Instant,
    ended_at: Instant,
    active_on_enter: usize,
}

struct DropCounter {
    dropped: Arc<AtomicUsize>,
    armed: bool,
}

impl DropCounter {
    fn new(dropped: Arc<AtomicUsize>) -> Self {
        Self {
            dropped,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for DropCounter {
    fn drop(&mut self) {
        if self.armed {
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

struct ParallelTestHost {
    replies: Mutex<VecDeque<Vec<String>>>,
    actions: Mutex<HashMap<(String, String), ToolAction>>,
    policies: Mutex<HashMap<String, String>>,
    approval_decision: Mutex<String>,
    events: Mutex<Vec<JValue>>,
    requests: Mutex<Vec<JValue>>,
    approvals_asked: Mutex<Vec<String>>,
    records: Mutex<Vec<ExecRecord>>,
    completion_order: Mutex<Vec<String>>,
    active_now: AtomicUsize,
    peak_active: AtomicUsize,
    approval_active_during_wait: AtomicUsize,
    dropped_in_flight: Arc<AtomicUsize>,
    completed_after_hang: AtomicUsize,
    aborted_exchanges: Mutex<Vec<String>>,
    block_after_completed: Mutex<Option<(usize, String)>>,
    completed_count: AtomicUsize,
    left: AtomicBool,
    cancel_notify: Notify,
    confirms: AtomicUsize,
    /// `confirm_call` number (from 1) that says no.
    refuse_confirm: Option<usize>,
    /// Once this many calls are confirmed, the next skill check finds a revocation (`true`) or
    /// cannot be made (`false`).
    skills_change_after_confirm: Option<(usize, bool)>,
    /// `cancelled()` never resolves (the trait's default), so only `left()` says the client went.
    never_signals: bool,
    skill_checks: AtomicUsize,
    clock_base: Instant,
    uuids: AtomicUsize,
    /// The names of the calls of each `batch_planned`, in order.
    planned: Mutex<Vec<Vec<String>>>,
    /// The client goes while a card is open; the card is answered all the same (#2936).
    leaves_at_the_card: bool,
    /// What a write would change, one for each time it is asked (then nothing to show).
    targets: Mutex<VecDeque<Target>>,
    /// The turn is stopped during this `write_target` (from 1).
    stopped_at_target: Option<usize>,
    target_checks: AtomicUsize,
    revokes: AtomicUsize,
}

impl ParallelTestHost {
    fn new(replies: Vec<Vec<String>>, actions: HashMap<(String, String), ToolAction>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            actions: Mutex::new(actions),
            policies: Mutex::new(HashMap::new()),
            approval_decision: Mutex::new("deny".to_owned()),
            events: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            approvals_asked: Mutex::new(Vec::new()),
            records: Mutex::new(Vec::new()),
            completion_order: Mutex::new(Vec::new()),
            active_now: AtomicUsize::new(0),
            peak_active: AtomicUsize::new(0),
            approval_active_during_wait: AtomicUsize::new(0),
            dropped_in_flight: Arc::new(AtomicUsize::new(0)),
            completed_after_hang: AtomicUsize::new(0),
            aborted_exchanges: Mutex::new(Vec::new()),
            block_after_completed: Mutex::new(None),
            completed_count: AtomicUsize::new(0),
            left: AtomicBool::new(false),
            cancel_notify: Notify::new(),
            confirms: AtomicUsize::new(0),
            refuse_confirm: None,
            skills_change_after_confirm: None,
            never_signals: false,
            skill_checks: AtomicUsize::new(0),
            clock_base: Instant::now(),
            uuids: AtomicUsize::new(0),
            planned: Mutex::new(Vec::new()),
            leaves_at_the_card: false,
            targets: Mutex::new(VecDeque::new()),
            stopped_at_target: None,
            target_checks: AtomicUsize::new(0),
            revokes: AtomicUsize::new(0),
        }
    }

    fn with_policy(self, tool: &str, policy: &str) -> Self {
        self.policies
            .lock()
            .unwrap()
            .insert(tool.to_owned(), policy.to_owned());
        self
    }

    fn with_approval_decision(self, decision: &str) -> Self {
        *self.approval_decision.lock().unwrap() = decision.to_owned();
        self
    }

    fn cancel_run(&self) {
        self.left.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
    }

    fn peak_active(&self) -> usize {
        self.peak_active.load(Ordering::SeqCst)
    }

    fn records(&self) -> Vec<ExecRecord> {
        self.records.lock().unwrap().clone()
    }

    fn events(&self) -> Vec<JValue> {
        self.events.lock().unwrap().clone()
    }

    fn requests(&self) -> Vec<JValue> {
        self.requests.lock().unwrap().clone()
    }

    fn completion_order(&self) -> Vec<String> {
        self.completion_order.lock().unwrap().clone()
    }

    fn approvals_asked(&self) -> Vec<String> {
        self.approvals_asked.lock().unwrap().clone()
    }

    fn aborted_exchanges(&self) -> Vec<String> {
        self.aborted_exchanges.lock().unwrap().clone()
    }

    fn block_tool_after_completed(self, after_n: usize, tool: &str) -> Self {
        *self.block_after_completed.lock().unwrap() = Some((after_n, tool.to_owned()));
        self
    }
}

impl Host for ParallelTestHost {
    type Body = MockBody;

    fn emit(&self, event: &JValue) {
        self.events.lock().unwrap().push(event.clone());
    }

    fn left(&self) -> bool {
        self.left.load(Ordering::SeqCst)
    }

    fn batch_planned(&self, runs: &[ToolRun]) {
        self.planned
            .lock()
            .unwrap()
            .push(runs.iter().map(|r| r.name.clone()).collect());
    }

    async fn cancelled(&self) {
        // Registered before the check, so a `cancel_run` between the two is not lost.
        let notified = self.cancel_notify.notified();
        if self.never_signals {
            std::future::pending::<()>().await;
        }
        if self.left() {
            return;
        }
        notified.await;
    }

    fn abort_in_flight_tools(&self, exchange_key: &str) {
        self.aborted_exchanges
            .lock()
            .unwrap()
            .push(exchange_key.to_owned());
    }

    fn now_ms(&self) -> f64 {
        self.clock_base.elapsed().as_secs_f64() * 1000.0
    }

    async fn lease(&self, _model: &str) -> Result<Option<Vec<(String, String)>>, GateRefusal> {
        Ok(None)
    }

    fn release_lease(&self) {}

    async fn health(&self) -> Option<JValue> {
        Some(js::obj([
            ("manager", js::s("llamacpp")),
            ("version", JValue::Null),
            (
                "all_models_loaded",
                JValue::Arr(vec![js::obj([
                    ("model_name", js::s("synth-model")),
                    ("loaded", JValue::Bool(true)),
                    ("backend_alive", JValue::Bool(true)),
                    ("recipe_options", js::obj([("ctx_size", js::n(32768.0))])),
                ])]),
            ),
        ]))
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
            .unwrap_or_else(|| sse_answer_lines("done"));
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

    async fn engine_busy(&self) -> bool {
        false
    }

    fn read_state(&self, _id: &str) -> JValue {
        JValue::Null
    }

    fn save_state(&self, _id: &str, _state: &JValue) -> Result<(), String> {
        Ok(())
    }

    fn mark_tools_unsupported(&self, _model: &str) {}

    async fn chat_used_diary(&self, _chat: &str) -> bool {
        false
    }
    fn title_save(&self, _list: Option<&str>, _chat: &str, _title: &str, _source: &str) {}

    fn record_usage(&self, _model: &str, _usage: &JValue) {}

    async fn title_auto_named(&self, _list: Option<&str>, _chat: &str, _first: &str) -> bool {
        false
    }

    fn user_id(&self) -> String {
        "synth-user".to_owned()
    }

    fn uuid(&self) -> String {
        let n = self.uuids.fetch_add(1, Ordering::SeqCst) + 1;
        format!("synth-uuid-{n}")
    }

    fn tool_policy(&self, name: &str, write: bool) -> String {
        if let Some(p) = self.policies.lock().unwrap().get(name) {
            return p.clone();
        }
        if write {
            "ask".to_owned()
        } else {
            "allow".to_owned()
        }
    }

    fn audit(&self, _event: &str, _details: &JValue) {}

    async fn write_target(&self, _name: &str, _args: &str, _chat_key: Option<&str>) -> Target {
        let n = self.target_checks.fetch_add(1, Ordering::SeqCst) + 1;
        if self.stopped_at_target == Some(n) {
            self.left.store(true, Ordering::SeqCst);
        }
        let next = self.targets.lock().unwrap().pop_front();
        next.unwrap_or(Target::None)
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
        Ok(js::obj([("user", js::s("synth-user"))]))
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

    async fn open_approval(&self, request: &JValue) -> bool {
        let id = request.get("id").as_str().unwrap_or("").to_owned();
        self.approvals_asked.lock().unwrap().push(id);
        true
    }

    async fn await_approval(&self, _request: &JValue) -> String {
        if self.leaves_at_the_card {
            self.cancel_run();
        }
        let active = self.active_now.load(Ordering::SeqCst);
        self.approval_active_during_wait
            .fetch_max(active, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(40)).await;
        self.approval_decision.lock().unwrap().clone()
    }

    async fn revoke_grant(&self, _chat_id: Option<&str>) {
        self.revokes.fetch_add(1, Ordering::SeqCst);
    }

    async fn confirm_call(&self) -> bool {
        let n = self.confirms.fetch_add(1, Ordering::SeqCst) + 1;
        self.refuse_confirm != Some(n)
    }

    async fn execute_tool(&self, run: &ToolRun) -> Ran {
        let active = self.active_now.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_active.fetch_max(active, Ordering::SeqCst);
        let started_at = Instant::now();

        let action = self
            .actions
            .lock()
            .unwrap()
            .get(&(run.name.clone(), run.args.clone()))
            .cloned()
            .unwrap_or(ToolAction::SleepOk {
                delay: Duration::from_millis(10),
                text: format!("ok:{}:{}", run.name, run.args),
            });

        let mut drop_guard = DropCounter::new(Arc::clone(&self.dropped_in_flight));

        let result = match action {
            ToolAction::SleepOk { delay, text } => {
                tokio::time::sleep(delay).await;
                self.completion_order
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}", run.name, run.args));
                Ran::Done {
                    text,
                    failed: false,
                    not_run: false,
                }
            }
            ToolAction::SleepThrow { delay, error } => {
                tokio::time::sleep(delay).await;
                self.completion_order
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}", run.name, run.args));
                Ran::Threw(error)
            }
            ToolAction::SleepFail { delay, text } => {
                tokio::time::sleep(delay).await;
                self.completion_order
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}", run.name, run.args));
                Ran::Done {
                    text,
                    failed: true,
                    not_run: false,
                }
            }
            ToolAction::SleepPanic { delay, message } => {
                tokio::time::sleep(delay).await;
                drop_guard.disarm();
                self.active_now.fetch_sub(1, Ordering::SeqCst);
                panic!("{message}");
            }
            ToolAction::WaitFor { release, text } => {
                release.notified().await;
                Ran::Done {
                    text,
                    failed: false,
                    not_run: false,
                }
            }
            ToolAction::HangUntilCancel {
                entered,
                all_entered,
                target,
            } => {
                let n = entered.fetch_add(1, Ordering::SeqCst) + 1;
                if n >= target {
                    all_entered.notify_one();
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
                self.completed_after_hang.fetch_add(1, Ordering::SeqCst);
                Ran::Done {
                    text: "unexpected-completion".to_owned(),
                    failed: false,
                    not_run: false,
                }
            }
        };

        drop_guard.disarm();
        let ended_at = Instant::now();
        self.active_now.fetch_sub(1, Ordering::SeqCst);
        self.records.lock().unwrap().push(ExecRecord {
            name: run.name.clone(),
            started_at,
            ended_at,
            active_on_enter: active,
        });
        let done = self.completed_count.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some((threshold, tool)) = self.block_after_completed.lock().unwrap().clone() {
            if done >= threshold {
                self.policies
                    .lock()
                    .unwrap()
                    .insert(tool, "block".to_owned());
            }
        }
        result
    }

    async fn skills_revoked(
        &self,
        _project_id: &str,
        loaded: &[Skill],
    ) -> Option<Vec<(String, String)>> {
        self.skill_checks.fetch_add(1, Ordering::SeqCst);
        match self.skills_change_after_confirm {
            Some((after, revoke)) if self.confirms.load(Ordering::SeqCst) >= after => {
                revoke.then(|| {
                    loaded
                        .iter()
                        .map(|skill| (skill.file.clone(), skill.name.clone()))
                        .collect()
                })
            }
            _ => Some(Vec::new()),
        }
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
}

fn helpers() -> Helpers<'static> {
    Helpers {
        clean_search_args: &|n, a| chat_turn::helpers::clean_search_args(n, a).into_owned(),
        announces_tool_action: &chat_turn::helpers::announces_tool_action,
        announced_note: chat_turn::helpers::ANNOUNCED_NOTE,
        reduce_tool_result: &|text, cap| chat_turn::reduce::reduce_tool_result(text, cap).text,
        source_links: &chat_turn::helpers::source_links,
        fallback_text: &|s| chat_turn::helpers::fallback_text(s),
        final_answer_note: chat_turn::helpers::FINAL_ANSWER_NOTE,
        tool_result_cap: 120_000,
    }
}

fn prepared_with_tools(tools: &[&str], writes: &[&str]) -> Prepared {
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases") else {
        panic!("cases array");
    };
    let plain = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .unwrap();
    let mut p = Prepared::read(plain.get("handoff").get("prepared")).unwrap();
    p.model = "synth-model".to_owned();
    p.model_lease = false;
    p.manager_enabled = true;
    p.title.enabled = false;
    p.context_id = Some("synth-parallel-chat".to_owned());
    p.messages = vec![
        js::obj([
            ("role", js::s("system")),
            ("content", js::s("Synthetic test")),
        ]),
        js::obj([
            ("role", js::s("user")),
            ("content", js::s("Run synthetic tools")),
        ]),
    ];
    p.tools = tools
        .iter()
        .map(|name| {
            js::obj([
                ("type", js::s("function")),
                (
                    "function",
                    js::obj([
                        ("name", js::s(*name)),
                        ("description", js::s("Synthetic tool")),
                        ("parameters", js::obj([("type", js::s("object"))])),
                    ]),
                ),
            ])
        })
        .collect();
    p.routes = tools
        .iter()
        .map(|name| ((*name).to_owned(), "local".to_owned()))
        .collect();
    p.writes = writes.iter().map(|w| (*w).to_owned()).collect();
    p.public.clear();
    p.edit_tools.clear();
    p.once_tools.clear();
    p.automatic_only_writes.clear();
    p
}

fn sse_tool_calls_lines(calls: &[(&str, &str, &str)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (idx, (id, name, args)) in calls.iter().enumerate() {
        let args_json = serde_json::to_string(args).unwrap();
        lines.push(format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":{idx},\"id\":\"{id}\",\"type\":\"function\",\"function\":{{\"name\":\"{name}\",\"arguments\":{args_json}}}}}]}}}}]}}\n\n"
        ));
    }
    lines.push(
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n".to_owned(),
    );
    lines.push("data: [DONE]\n\n".to_owned());
    lines
}

fn sse_answer_lines(text: &str) -> Vec<String> {
    let text_json = serde_json::to_string(text).unwrap();
    vec![
        format!("data: {{\"choices\":[{{\"delta\":{{\"content\":{text_json}}}}}]}}\n\n"),
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n".to_owned(),
        "data: [DONE]\n\n".to_owned(),
    ]
}

fn tool_messages_from_second_request(host: &ParallelTestHost) -> Vec<(String, String)> {
    let reqs = host.requests();
    assert!(
        reqs.len() >= 2,
        "expected at least 2 engine requests, got {}",
        reqs.len()
    );
    let JValue::Arr(msgs) = reqs[1].get("messages") else {
        panic!("messages array missing");
    };
    msgs.iter()
        .filter(|m| m.get("role").as_str() == Some("tool"))
        .map(|m| {
            (
                m.get("tool_call_id").as_str().unwrap_or("").to_owned(),
                m.get("content").as_str().unwrap_or("").to_owned(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn independent_read_only_calls_execute_concurrently() {
    let delay = Duration::from_millis(160);
    let calls = [
        ("call-1", "drive_read_file", r#"{"id":"f1"}"#),
        ("call-2", "project_read_file", r#"{"path":"a.md"}"#),
        ("call-3", "web_search", r#"{"query":"q1"}"#),
        ("call-4", "wikipedia_search", r#"{"query":"q2"}"#),
    ];
    let mut actions = HashMap::new();
    for (id, name, args) in &calls {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay,
                text: format!("result-{id}"),
            },
        );
    }

    let host = ParallelTestHost::new(
        vec![
            sse_tool_calls_lines(&calls),
            sse_answer_lines("All four reads done."),
        ],
        actions,
    );
    let prepared = prepared_with_tools(
        &[
            "drive_read_file",
            "project_read_file",
            "web_search",
            "wikipedia_search",
        ],
        &[],
    );
    let process = Process::default();

    let started = Instant::now();
    let ended = native::run(&host, &process, &helpers(), &prepared).await;
    let elapsed = started.elapsed();

    assert_eq!(ended, Ended::Done);
    // 4 calls x 160ms = 640ms serial; concurrently with semaphore=4 it should finish near ~160ms.
    assert!(
        elapsed < Duration::from_millis(420),
        "expected concurrent wall time (~160ms), got {elapsed:?}"
    );
    assert_eq!(
        host.peak_active(),
        4,
        "expected all 4 independent read-only calls in flight together"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bounded_concurrency_respects_semaphore_limit() {
    let delay = Duration::from_millis(120);
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"0"}"#),
        ("c1", "drive_read_file", r#"{"id":"1"}"#),
        ("c2", "drive_read_file", r#"{"id":"2"}"#),
        ("c3", "drive_read_file", r#"{"id":"3"}"#),
        ("c4", "drive_read_file", r#"{"id":"4"}"#),
        ("c5", "drive_read_file", r#"{"id":"5"}"#),
    ];
    let mut actions = HashMap::new();
    for (id, name, args) in &calls {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay,
                text: format!("res-{id}"),
            },
        );
    }

    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        actions,
    );
    let prepared = prepared_with_tools(&["drive_read_file"], &[]);
    let process = Process::default(); // default semaphore = 4

    let started = Instant::now();
    let ended = native::run(&host, &process, &helpers(), &prepared).await;
    let elapsed = started.elapsed();

    assert_eq!(ended, Ended::Done);
    assert_eq!(host.peak_active(), 4, "semaphore must cap concurrency at 4");
    // 2 waves of 120ms = ~240ms (vs 720ms serial).
    assert!(
        elapsed < Duration::from_millis(520),
        "expected 2 bounded waves (~240ms), got {elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn result_order_is_stable_by_tool_call_id() {
    let calls = [
        ("call-slowest", "drive_read_file", r#"{"id":"1"}"#),
        ("call-medium", "project_read_file", r#"{"path":"2"}"#),
        ("call-fast", "web_search", r#"{"query":"3"}"#),
        ("call-fastest", "wikipedia_search", r#"{"query":"4"}"#),
    ];
    let delays = [210u64, 140, 70, 15];
    let mut actions = HashMap::new();
    for ((id, name, args), ms) in calls.iter().zip(delays.iter()) {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay: Duration::from_millis(*ms),
                text: format!("payload-for-{id}"),
            },
        );
    }

    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Ordered.")],
        actions,
    );
    let prepared = prepared_with_tools(
        &[
            "drive_read_file",
            "project_read_file",
            "web_search",
            "wikipedia_search",
        ],
        &[],
    );
    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(ended, Ended::Done);

    // Confirm completion genuinely happened out of order (fastest finished before slowest).
    let comp = host.completion_order();
    assert_eq!(comp.len(), 4);
    assert!(
        comp[0].starts_with("wikipedia_search:"),
        "fastest call should finish first, got {comp:?}"
    );
    assert!(
        comp[3].starts_with("drive_read_file:"),
        "slowest call should finish last, got {comp:?}"
    );

    // Next prefill messages MUST match exact original tool_call_id order.
    let tool_msgs = tool_messages_from_second_request(&host);
    let ids: Vec<&str> = tool_msgs.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["call-slowest", "call-medium", "call-fast", "call-fastest"]
    );
    for (id, content) in &tool_msgs {
        assert!(
            content.contains(&format!("payload-for-{id}")),
            "message for {id} had wrong content: {content}"
        );
    }

    // Emitted tool_result events MUST also preserve deterministic original order.
    let evs = host.events();
    let tr_names: Vec<&str> = evs
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .map(|e| e.get("name").as_str().unwrap_or(""))
        .collect();
    let tr_indices: Vec<f64> = evs
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .filter_map(|e| match e.get("index") {
            JValue::Num(n) => Some(*n),
            _ => None,
        })
        .collect();
    assert_eq!(tr_indices, vec![0.0, 1.0, 2.0, 3.0]);
    assert_eq!(
        tr_names,
        vec![
            "drive_read_file",
            "project_read_file",
            "web_search",
            "wikipedia_search"
        ]
    );
}

/// noevia#4772: two calls of one tool, the second done first: each result still goes to its own call, for the model
/// (by the call's id) and for the page (by its index).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_calls_of_one_tool_each_keep_their_own_result() {
    let calls = [
        ("call-first", "drive_read_file", r#"{"fileId":"a"}"#),
        ("call-second", "drive_read_file", r#"{"fileId":"b"}"#),
    ];
    let mut actions = HashMap::new();
    for ((id, name, args), ms) in calls.iter().zip([300u64, 1]) {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay: Duration::from_millis(ms),
                text: format!("payload-for-{id}"),
            },
        );
    }
    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Read both.")],
        actions,
    );
    let prepared = prepared_with_tools(&["drive_read_file"], &[]);
    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(ended, Ended::Done);
    let done = host.completion_order();
    assert!(
        done.len() == 2 && done[0].contains(r#""b""#),
        "the second call finished first: {done:?}"
    );

    let told: Vec<String> = tool_messages_from_second_request(&host)
        .iter()
        .map(|(id, content)| format!("{id}: {}", content.contains(&format!("payload-for-{id}"))))
        .collect();
    assert_eq!(told, ["call-first: true", "call-second: true"]);
    let shown: Vec<(f64, String)> = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .map(|e| {
            (
                e.get("index").as_num().unwrap_or(-1.0),
                e.get("text").as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (0.0, "payload-for-call-first".to_owned()),
            (1.0, "payload-for-call-second".to_owned())
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mutating_and_unknown_calls_run_serialized_with_barriers() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"r1"}"#),
        ("c1", "project_search", r#"{"query":"r2"}"#),
        ("c2", "drive_create_file", r#"{"name":"w1"}"#),
        ("c3", "custom_unknown_tool", r#"{"x":1}"#),
        ("c4", "web_search", r#"{"query":"r3"}"#),
        ("c5", "wikipedia_search", r#"{"query":"r4"}"#),
    ];
    let delay = Duration::from_millis(80);
    let mut actions = HashMap::new();
    for (id, name, args) in &calls {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay,
                text: format!("out-{id}"),
            },
        );
    }

    // Allow write/unknown policy so they execute (testing serialization barriers).
    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        actions,
    )
    .with_policy("drive_create_file", "allow")
    .with_policy("custom_unknown_tool", "allow");

    let prepared = prepared_with_tools(
        &[
            "drive_read_file",
            "project_search",
            "drive_create_file",
            "custom_unknown_tool",
            "web_search",
            "wikipedia_search",
        ],
        &["drive_create_file"],
    );

    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(ended, Ended::Done);

    let recs = host.records();
    assert_eq!(recs.len(), 6);
    let find = |name: &str| recs.iter().find(|r| r.name == name).unwrap();
    let r1 = find("drive_read_file");
    let r2 = find("project_search");
    let w1 = find("drive_create_file");
    let unk = find("custom_unknown_tool");
    let r3 = find("web_search");
    let r4 = find("wikipedia_search");

    // Pre-barrier reads overlap.
    assert!(
        r1.started_at < r2.ended_at && r2.started_at < r1.ended_at,
        "r1 and r2 should overlap"
    );
    // Write runs strictly after both pre-barrier reads and alone.
    assert!(
        w1.started_at >= r1.ended_at && w1.started_at >= r2.ended_at,
        "write must wait for earlier reads"
    );
    assert_eq!(w1.active_on_enter, 1, "write must execute serialized");
    // Unknown tool defaults to sequential: starts strictly after write, runs alone.
    assert!(
        unk.started_at >= w1.ended_at,
        "unknown tool must run after write"
    );
    assert_eq!(
        unk.active_on_enter, 1,
        "unknown tool must execute serialized"
    );
    // Post-barrier reads start only after unknown tool ends, and overlap each other.
    assert!(
        r3.started_at >= unk.ended_at && r4.started_at >= unk.ended_at,
        "later reads must wait for barrier"
    );
    assert!(
        r3.started_at < r4.ended_at && r4.started_at < r3.ended_at,
        "r3 and r4 should overlap"
    );

    let tool_msgs = tool_messages_from_second_request(&host);
    let ids: Vec<&str> = tool_msgs.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, vec!["c0", "c1", "c2", "c3", "c4", "c5"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_gated_call_never_runs_concurrently_or_without_approval() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"1"}"#),
        ("c1", "project_read_file", r#"{"path":"gated.md"}"#),
        ("c2", "web_search", r#"{"query":"after"}"#),
    ];
    let mut actions = HashMap::new();
    for (id, name, args) in &calls {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay: Duration::from_millis(50),
                text: format!("res-{id}"),
            },
        );
    }

    // Subcase 1: declined approval -> gated tool is NEVER executed.
    let host_deny = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Declined.")],
        actions.clone(),
    )
    .with_policy("project_read_file", "ask")
    .with_approval_decision("deny");

    let prepared =
        prepared_with_tools(&["drive_read_file", "project_read_file", "web_search"], &[]);
    let ended = native::run(&host_deny, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(ended, Ended::Done);

    assert_eq!(
        host_deny.approvals_asked().len(),
        1,
        "approval card must be opened"
    );
    assert_eq!(
        host_deny.approval_active_during_wait.load(Ordering::SeqCst),
        0,
        "no sibling tool may be in flight while waiting on approval"
    );
    assert!(
        !host_deny
            .records()
            .iter()
            .any(|r| r.name == "project_read_file"),
        "declined call must never execute"
    );
    assert!(
        host_deny.events().iter().any(|e| {
            e.get("type").as_str() == Some("tool_pending")
                && e.get("name").as_str() == Some("project_read_file")
        }),
        "tool_pending event must be emitted for approval-gated call"
    );

    // Subcase 2: approved -> gated tool runs only after approval, serialized (active == 1).
    let host_allow = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Approved.")],
        actions,
    )
    .with_policy("project_read_file", "ask")
    .with_approval_decision("approve");

    let ended2 = native::run(&host_allow, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(ended2, Ended::Done);
    assert_eq!(host_allow.approvals_asked().len(), 1);
    assert_eq!(
        host_allow
            .approval_active_during_wait
            .load(Ordering::SeqCst),
        0,
        "approval wait must never overlap with sibling tool execution"
    );
    let gated_rec = host_allow
        .records()
        .into_iter()
        .find(|r| r.name == "project_read_file")
        .expect("approved call must execute");
    assert_eq!(
        gated_rec.active_on_enter, 1,
        "approval-gated call must run serialized"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn error_and_timeout_isolation_preserves_siblings() {
    let calls = [
        ("c-ok-1", "drive_read_file", r#"{"id":"ok1"}"#),
        ("c-throw", "project_read_file", r#"{"path":"boom"}"#),
        ("c-timeout", "web_search", r#"{"query":"hang"}"#),
        ("c-fail", "wikipedia_search", r#"{"query":"fail"}"#),
        ("c-ok-2", "storage_read_file", r#"{"path":"ok2"}"#),
    ];
    let mut actions = HashMap::new();
    actions.insert(
        ("drive_read_file".to_owned(), r#"{"id":"ok1"}"#.to_owned()),
        ToolAction::SleepOk {
            delay: Duration::from_millis(30),
            text: "sibling-ok-1".to_owned(),
        },
    );
    actions.insert(
        (
            "project_read_file".to_owned(),
            r#"{"path":"boom"}"#.to_owned(),
        ),
        ToolAction::SleepThrow {
            delay: Duration::from_millis(20),
            error: "synthetic transport boom".to_owned(),
        },
    );
    actions.insert(
        ("web_search".to_owned(), r#"{"query":"hang"}"#.to_owned()),
        ToolAction::SleepOk {
            delay: Duration::from_secs(5),
            text: "too-late".to_owned(),
        },
    );
    actions.insert(
        (
            "wikipedia_search".to_owned(),
            r#"{"query":"fail"}"#.to_owned(),
        ),
        ToolAction::SleepFail {
            delay: Duration::from_millis(40),
            text: "ERROR: synthetic tool reported failure".to_owned(),
        },
    );
    actions.insert(
        (
            "storage_read_file".to_owned(),
            r#"{"path":"ok2"}"#.to_owned(),
        ),
        ToolAction::SleepOk {
            delay: Duration::from_millis(50),
            text: "sibling-ok-2".to_owned(),
        },
    );

    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Recovered.")],
        actions,
    );
    let prepared = prepared_with_tools(
        &[
            "drive_read_file",
            "project_read_file",
            "web_search",
            "wikipedia_search",
            "storage_read_file",
        ],
        &[],
    );
    let process = Process::default().with_parallel(ParallelConfig {
        max_concurrency: 4,
        call_timeout: Some(Duration::from_millis(140)),
    });

    let started = Instant::now();
    let ended = native::run(&host, &process, &helpers(), &prepared).await;
    let elapsed = started.elapsed();

    assert_eq!(ended, Ended::Done);
    assert!(
        elapsed < Duration::from_millis(600),
        "per-call timeout must bound slow call without waiting 5s, got {elapsed:?}"
    );

    let tool_msgs = tool_messages_from_second_request(&host);
    let ids: Vec<&str> = tool_msgs.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["c-ok-1", "c-throw", "c-timeout", "c-fail", "c-ok-2"]
    );
    assert!(
        tool_msgs[0].1.contains("sibling-ok-1"),
        "ok-1 got: {}",
        tool_msgs[0].1
    );
    assert!(
        tool_msgs[1].1.contains("ERROR") && tool_msgs[1].1.contains("synthetic transport boom"),
        "throw got: {}",
        tool_msgs[1].1
    );
    assert!(
        tool_msgs[2].1.contains("ERROR") && tool_msgs[2].1.contains("timed out"),
        "timeout got: {}",
        tool_msgs[2].1
    );
    assert!(
        tool_msgs[3].1.contains("synthetic tool reported failure"),
        "fail got: {}",
        tool_msgs[3].1
    );
    assert!(
        tool_msgs[4].1.contains("sibling-ok-2"),
        "ok-2 got: {}",
        tool_msgs[4].1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_cancellation_cancels_all_in_flight_calls() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"0"}"#),
        ("c1", "project_read_file", r#"{"path":"1"}"#),
        ("c2", "web_search", r#"{"query":"2"}"#),
        ("c3", "wikipedia_search", r#"{"query":"3"}"#),
    ];
    let entered = Arc::new(AtomicUsize::new(0));
    let all_entered = Arc::new(Notify::new());
    let mut actions = HashMap::new();
    for (_, name, args) in &calls {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::HangUntilCancel {
                entered: Arc::clone(&entered),
                all_entered: Arc::clone(&all_entered),
                target: 4,
            },
        );
    }

    let host = Arc::new(ParallelTestHost::new(
        vec![
            sse_tool_calls_lines(&calls),
            sse_answer_lines("Never reached."),
        ],
        actions,
    ));
    let prepared = prepared_with_tools(
        &[
            "drive_read_file",
            "project_read_file",
            "web_search",
            "wikipedia_search",
        ],
        &[],
    );
    let process = Process::default();

    let host_for_cancel = Arc::clone(&host);
    let cancel_task = tokio::spawn(async move {
        all_entered.notified().await;
        host_for_cancel.cancel_run();
    });

    let started = Instant::now();
    let ended = native::run(host.as_ref(), &process, &helpers(), &prepared).await;
    let elapsed = started.elapsed();
    cancel_task.await.unwrap();

    assert_eq!(
        ended,
        Ended::Left,
        "cancelled run must end with Ended::Left"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "cancellation must abort in-flight calls promptly, took {elapsed:?}"
    );
    assert_eq!(
        host.dropped_in_flight.load(Ordering::SeqCst),
        4,
        "all 4 in-flight tool futures must be dropped on cancellation"
    );
    assert_eq!(
        host.completed_after_hang.load(Ordering::SeqCst),
        0,
        "no cancelled tool may complete"
    );
    assert!(
        !host.aborted_exchanges().is_empty(),
        "cancellation must call host.abort_in_flight_tools before dropping in-flight calls"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn policy_block_mid_batch_refuses_later_chunk() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"0"}"#),
        ("c1", "drive_read_file", r#"{"id":"1"}"#),
        ("c2", "drive_read_file", r#"{"id":"2"}"#),
        ("c3", "drive_read_file", r#"{"id":"3"}"#),
        ("c4", "drive_read_file", r#"{"id":"4"}"#),
        ("c5", "drive_read_file", r#"{"id":"5"}"#),
    ];
    let mut actions = HashMap::new();
    for (id, name, args) in &calls {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay: Duration::from_millis(60),
                text: format!("ok-{id}"),
            },
        );
    }

    // Flip drive_read_file to "block" once chunk 1 (4 calls) completes.
    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        actions,
    )
    .block_tool_after_completed(4, "drive_read_file");

    let prepared = prepared_with_tools(&["drive_read_file"], &[]);
    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(ended, Ended::Done);

    // Only chunk 1 (calls 0..4) may have executed; chunk 2 (calls 4..6) MUST be refused.
    assert_eq!(
        host.records().len(),
        4,
        "calls 5-6 must be refused after policy flips to block between chunks"
    );
    let tool_msgs = tool_messages_from_second_request(&host);
    let ids: Vec<&str> = tool_msgs.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, vec!["c0", "c1", "c2", "c3", "c4", "c5"]);
    for (idx, (_, content)) in tool_msgs.iter().enumerate().take(4) {
        assert!(content.contains(&format!("ok-c{idx}")));
    }
    for (idx, (_, content)) in tool_msgs.iter().enumerate().skip(4) {
        assert!(
            content.contains("blocked"),
            "call {idx} must be refused as blocked, got: {content}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_rate_limited_provider_calls_cap_at_one_while_cross_provider_stays_parallel() {
    let calls = [
        ("c0", "web_search", r#"{"query":"q1"}"#),
        ("c1", "web_search", r#"{"query":"q2"}"#),
        ("c2", "drive_read_file", r#"{"id":"f1"}"#),
        ("c3", "project_read_file", r#"{"path":"p1"}"#),
    ];
    let delay = Duration::from_millis(120);
    let mut actions = HashMap::new();
    for (id, name, args) in &calls {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay,
                text: format!("res-{id}"),
            },
        );
    }

    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        actions,
    );
    let prepared =
        prepared_with_tools(&["web_search", "drive_read_file", "project_read_file"], &[]);
    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(ended, Ended::Done);

    let recs = host.records();
    let web_recs: Vec<&ExecRecord> = recs.iter().filter(|r| r.name == "web_search").collect();
    assert_eq!(web_recs.len(), 2);
    // The two web_search calls to the same provider MUST NOT overlap (concurrency capped at 1).
    let (first_w, second_w) = if web_recs[0].started_at <= web_recs[1].started_at {
        (web_recs[0], web_recs[1])
    } else {
        (web_recs[1], web_recs[0])
    };
    assert!(
        second_w.started_at >= first_w.ended_at,
        "same rate-limited web provider calls must not overlap"
    );
    // Cross-provider parallelism MUST still run web_search + drive_read_file + project_read_file together.
    assert!(
        host.peak_active() >= 3,
        "cross-provider reads should still run concurrently, peak_active={}",
        host.peak_active()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn panic_in_one_call_is_isolated_to_that_call() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"ok0"}"#),
        ("c1", "project_read_file", r#"{"path":"panic"}"#),
        ("c2", "wikipedia_search", r#"{"query":"ok2"}"#),
    ];
    let mut actions = HashMap::new();
    actions.insert(
        ("drive_read_file".to_owned(), r#"{"id":"ok0"}"#.to_owned()),
        ToolAction::SleepOk {
            delay: Duration::from_millis(40),
            text: "ok-sibling-0".to_owned(),
        },
    );
    actions.insert(
        (
            "project_read_file".to_owned(),
            r#"{"path":"panic"}"#.to_owned(),
        ),
        ToolAction::SleepPanic {
            delay: Duration::from_millis(20),
            message: "synthetic panic boom".to_owned(),
        },
    );
    actions.insert(
        (
            "wikipedia_search".to_owned(),
            r#"{"query":"ok2"}"#.to_owned(),
        ),
        ToolAction::SleepOk {
            delay: Duration::from_millis(50),
            text: "ok-sibling-2".to_owned(),
        },
    );

    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Survived.")],
        actions,
    );
    let prepared = prepared_with_tools(
        &["drive_read_file", "project_read_file", "wikipedia_search"],
        &[],
    );
    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(
        ended,
        Ended::Done,
        "single-call panic must not kill the turn"
    );

    let tool_msgs = tool_messages_from_second_request(&host);
    let ids: Vec<&str> = tool_msgs.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, vec!["c0", "c1", "c2"]);
    assert!(tool_msgs[0].1.contains("ok-sibling-0"));
    assert!(
        tool_msgs[1].1.contains("ERROR") && tool_msgs[1].1.contains("synthetic panic boom"),
        "panicking call must produce isolated error, got: {}",
        tool_msgs[1].1
    );
    assert!(tool_msgs[2].1.contains("ok-sibling-2"));
}

/// Privacy/Diary rules are per call, not per batch: on an ungranted cloud route a Diary read in the middle of a batch
/// is refused and never executed, while the public reads around it still run and results keep the model's order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diary_call_in_the_middle_of_a_batch_is_refused_by_the_privacy_gate() {
    let calls = [
        ("c0", "wikipedia_search", r#"{"query":"q0"}"#),
        ("c1", "diary_read_today", r#"{}"#),
        ("c2", "get_current_time", r#"{"tz":"UTC"}"#),
        ("c3", "project_search", r#"{"query":"q3"}"#),
    ];
    let mut actions = HashMap::new();
    for (id, name, args) in &calls {
        actions.insert(
            ((*name).to_owned(), (*args).to_owned()),
            ToolAction::SleepOk {
                delay: Duration::from_millis(40),
                text: format!("ok-{id}"),
            },
        );
    }
    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        actions,
    );
    let names = [
        "wikipedia_search",
        "diary_read_today",
        "get_current_time",
        "project_search",
    ];
    let mut prepared = prepared_with_tools(&names, &[]);
    let frame = chat_egress::Frame {
        route_cloud: true,
        hybrid_ungranted: true,
        private_tools: vec!["diary_read_today".to_owned()],
        ..Default::default()
    };
    let boxes = [chat_egress::CatalogueBox {
        id: "core",
        tools: names.to_vec(),
    }];
    let gate = Egress {
        turn: chat_egress::TurnEgress::build(&frame, true, &boxes).unwrap(),
        provider: chat_egress::Provider::default(),
        storage: None,
    };
    prepared.egress = Some(frame);

    let ended = native::run_gated(
        &host,
        &Process::default(),
        &helpers(),
        &prepared,
        Some(&gate),
    )
    .await;
    assert_eq!(ended, Ended::Done);

    let ran: Vec<String> = host.records().iter().map(|r| r.name.clone()).collect();
    assert!(
        !ran.iter().any(|n| n == "diary_read_today"),
        "a Diary read refused by the privacy gate must never execute, ran: {ran:?}"
    );
    assert_eq!(ran.len(), 3, "the public reads still run: {ran:?}");
    // Results reach the client in the model's order, with the refusal in the Diary call's place.
    let results: Vec<(String, String)> = host
        .events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .map(|e| {
            (
                e.get("name").as_str().unwrap_or("").to_owned(),
                e.get("text").as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    let order: Vec<&str> = results.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(order, names);
    assert!(results[0].1.contains("ok-c0"), "got: {}", results[0].1);
    assert!(
        !results[1].1.contains("ok-c1"),
        "the refused call carries the refusal, got: {}",
        results[1].1
    );
    // The Diary refusal also trips the cloud hold, as on the serial path: nothing more is sent.
    assert_eq!(host.requests().len(), 1);
}

fn direct_run(slot: usize) -> ToolRun {
    ToolRun {
        project_id: None,
        name: "drive_read_file".to_owned(),
        args: format!(r#"{{"id":"{slot}"}}"#),
        allowed: vec!["drive_read_file".to_owned()],
        routes: Vec::new(),
        chat_key: None,
        exchange_key: "qa-batch".to_owned(),
        edit_target: None,
        grant: None,
    }
}

async fn drain<H: Host>(batch: &mut Batch<'_, H>) -> Vec<(usize, ParallelOutcome)> {
    let mut out = Vec::new();
    while let Some(result) = batch.next().await {
        out.push(result);
    }
    out
}

/// noevia#4166: a batch tells its host every call it holds, once, in order, before any of them starts, and again for no later call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_plans_all_its_calls_with_the_host_once_before_any_starts() {
    let host = ParallelTestHost::new(Vec::new(), HashMap::new());
    let runs: Vec<ToolRun> = ["web_search", "drive_read_file", "diary_read_today"]
        .iter()
        .enumerate()
        .map(|(slot, name)| ToolRun {
            name: (*name).to_owned(),
            allowed: vec![(*name).to_owned()],
            ..direct_run(slot)
        })
        .collect();
    let mut batch = Batch::new(&host, runs, ParallelConfig::default());
    assert!(host.records().is_empty(), "nothing has started yet");
    assert_eq!(
        *host.planned.lock().unwrap(),
        vec![vec![
            "web_search".to_owned(),
            "drive_read_file".to_owned(),
            "diary_read_today".to_owned()
        ]]
    );
    drain(&mut batch).await;
    assert_eq!(host.planned.lock().unwrap().len(), 1, "once, not per call");
}

/// The executor bounds itself: a caller handing it more calls than the cap never has more in flight.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_itself_bounds_concurrency_and_keeps_the_tool_deadline() {
    let host = ParallelTestHost::new(Vec::new(), HashMap::new());
    let config = ParallelConfig {
        max_concurrency: 2,
        ..ParallelConfig::default()
    };
    assert_eq!(config.call_timeout, Some(Duration::from_secs(15 * 60)));

    let mut batch = Batch::new(&host, (0..6).map(direct_run).collect(), config);
    let results = drain(&mut batch).await;
    assert!(!batch.cancelled());

    assert_eq!(host.peak_active(), 2);
    let order: Vec<usize> = results.iter().map(|(idx, _)| *idx).collect();
    assert_eq!(order, vec![0, 1, 2, 3, 4, 5]);
}

/// `cancelled()` alone ends the batch, even before the host reports the client as gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_stops_on_cancelled_before_left_turns_true() {
    let actions = (0..2)
        .map(|slot| {
            (
                ("drive_read_file".to_owned(), direct_run(slot).args),
                ToolAction::SleepOk {
                    delay: Duration::from_millis(400),
                    text: "late".to_owned(),
                },
            )
        })
        .collect();
    let host = ParallelTestHost::new(Vec::new(), actions);
    let mut batch = Batch::new(
        &host,
        (0..2).map(direct_run).collect(),
        ParallelConfig::default(),
    );
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(60)).await;
        host.cancel_notify.notify_waiters();
    };

    let (results, ()) = tokio::join!(drain(&mut batch), cancel);

    assert!(
        results.is_empty(),
        "nothing had finished, so nothing is committed"
    );
    assert!(batch.cancelled());
    assert!(!host.left());
    assert_eq!(host.aborted_exchanges(), vec!["qa-batch".to_owned()]);
}

/// The `(tool call index, text)` of every tool result sent to the client, in the order sent.
fn tool_results(host: &ParallelTestHost) -> Vec<(i64, String)> {
    host.events()
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .map(|e| {
            let index = match e.get("index") {
                JValue::Num(n) => *n as i64,
                _ => -1,
            };
            (index, e.get("text").as_str().unwrap_or("").to_owned())
        })
        .collect()
}

/// What core saves of a reply stopped here, from the events it was sent.
fn saved_partial(host: &ParallelTestHost) -> String {
    let mut record = TurnRecord::at(0);
    for event in host.events() {
        record.observe(&event);
    }
    let entry = record.stopped_entry().expect("a stopped reply is saved");
    js::stringify(&entry)
}

/// How the saved reply lists a drive read that was still running at Stop.
fn stopped_call(slot: usize) -> String {
    format!(r#""args":"{{\"id\":\"{slot}\"}}","status":"stopped""#)
}

/// Four drive reads of which `hanging` never answers; the run is stopped once `ready` holds.
async fn stop_with_one_hanging(
    hanging: usize,
    ready: impl Fn(&ParallelTestHost) -> bool,
) -> ParallelTestHost {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"0"}"#),
        ("c1", "drive_read_file", r#"{"id":"1"}"#),
        ("c2", "drive_read_file", r#"{"id":"2"}"#),
        ("c3", "drive_read_file", r#"{"id":"3"}"#),
    ];
    let actions = calls
        .iter()
        .enumerate()
        .map(|(slot, (_, name, args))| {
            let action = if slot == hanging {
                ToolAction::HangUntilCancel {
                    entered: Arc::new(AtomicUsize::new(0)),
                    all_entered: Arc::new(Notify::new()),
                    target: 1,
                }
            } else {
                ToolAction::SleepOk {
                    delay: Duration::from_millis(10),
                    text: format!("kept-{slot}"),
                }
            };
            (((*name).to_owned(), (*args).to_owned()), action)
        })
        .collect();
    let host = ParallelTestHost::new(vec![sse_tool_calls_lines(&calls)], actions);
    let prepared = prepared_with_tools(&["drive_read_file"], &[]);
    let process = Process::default();
    let helpers = helpers();

    let stop = async {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready(&host) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let reached = ready(&host);
        host.cancel_run();
        reached
    };
    let (_, reached) = tokio::join!(native::run(&host, &process, &helpers, &prepared), stop);

    assert!(reached, "events at Stop: {:?}", tool_results(&host));
    assert_eq!(host.aborted_exchanges().len(), 1);
    assert_eq!(host.dropped_in_flight.load(Ordering::SeqCst), 1);
    assert_eq!(host.requests().len(), 1);
    host
}

/// A slow call does not hold back the results before it, and Stop keeps them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_keeps_the_results_already_committed_ahead_of_a_hanging_call() {
    let host = stop_with_one_hanging(3, |host| tool_results(host).len() == 3).await;

    let results = tool_results(&host);
    assert_eq!(
        results.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    let saved = saved_partial(&host);
    for slot in 0..3 {
        assert!(saved.contains(&format!("kept-{slot}")), "got: {saved}");
    }
    assert!(saved.contains(&stopped_call(3)), "got: {saved}");
}

/// Results finished behind a hanging call wait for their turn, and Stop commits them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_commits_the_results_that_finished_behind_a_hanging_call() {
    let host = stop_with_one_hanging(0, |host| {
        let finished = host.records().len() == 3;
        assert!(tool_results(host).is_empty() || host.left());
        finished
    })
    .await;

    let results = tool_results(&host);
    assert_eq!(
        results.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let saved = saved_partial(&host);
    for slot in 1..4 {
        assert!(saved.contains(&format!("kept-{slot}")), "got: {saved}");
    }
    assert!(saved.contains(&stopped_call(0)), "got: {saved}");
}

/// A second call to one web provider is gated when it is about to run, not while it waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_call_to_the_same_provider_reads_its_policy_when_it_runs() {
    let calls = [
        ("c0", "web_search", r#"{"query":"a"}"#),
        ("c1", "web_search", r#"{"query":"b"}"#),
    ];
    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        HashMap::new(),
    )
    .block_tool_after_completed(1, "web_search");
    let prepared = prepared_with_tools(&["web_search"], &[]);

    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;

    assert_eq!(ended, Ended::Done);
    assert_eq!(
        host.records().len(),
        1,
        "the blocked second search never runs"
    );
    assert_eq!(tool_results(&host).len(), 2);
}

/// The call that ends a batch is gated again: its policy was read before the batch ran.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_policy_read_before_a_batch_is_not_reused_after_it() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"a"}"#),
        ("c1", "drive_read_file", r#"{"id":"b"}"#),
        ("c2", "wikipedia_search", r#"{"query":"q"}"#),
    ];
    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        HashMap::new(),
    )
    .with_policy("wikipedia_search", "ask")
    .block_tool_after_completed(2, "wikipedia_search");
    let prepared = prepared_with_tools(&["drive_read_file", "wikipedia_search"], &[]);

    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;

    assert_eq!(ended, Ended::Done);
    assert!(
        host.approvals_asked().is_empty(),
        "the tool is blocked by now, so no card is shown"
    );
    assert_eq!(host.records().len(), 2);
    assert_eq!(tool_results(&host).len(), 3);
}

/// `prepared` as a project turn with one skill loaded.
fn with_a_skill(mut prepared: Prepared) -> Prepared {
    let skill = || Skill {
        file: "skills/synth.md".to_owned(),
        hash: "synth-hash".to_owned(),
        name: "synth-skill".to_owned(),
    };
    prepared.project_id = Some("synth-project".to_owned());
    prepared.skills = Some(Skills {
        loaded: vec![skill()],
        enabled: vec![skill()],
        revoked_in_history: Vec::new(),
        image_warning: String::new(),
        coverage_warning: String::new(),
    });
    prepared
}

/// Four drive reads in a project turn that has one skill loaded.
async fn four_reads_with_a_skill(set: impl FnOnce(&mut ParallelTestHost)) -> ParallelTestHost {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"0"}"#),
        ("c1", "drive_read_file", r#"{"id":"1"}"#),
        ("c2", "drive_read_file", r#"{"id":"2"}"#),
        ("c3", "drive_read_file", r#"{"id":"3"}"#),
    ];
    let mut host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        HashMap::new(),
    );
    set(&mut host);
    let prepared = with_a_skill(prepared_with_tools(&["drive_read_file"], &[]));
    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
    // A revoked or uncheckable skill ends the reply with its notice, as on the serial path.
    assert_eq!(ended, Ended::Error);
    host
}

fn ran_ids(host: &ParallelTestHost) -> usize {
    host.records().len()
}

/// A skill revoked while a batch is being gated refuses the calls not yet gated.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_skill_revoked_inside_a_batch_refuses_the_next_call() {
    let host =
        four_reads_with_a_skill(|host| host.skills_change_after_confirm = Some((2, true))).await;

    assert_eq!(
        ran_ids(&host),
        2,
        "only the calls gated before the revocation run"
    );
    let results = tool_results(&host);
    assert!(results.len() >= 3, "got: {results:?}");
    assert!(results[0].1.starts_with("ok:"), "got: {results:?}");
    assert!(results[1].1.starts_with("ok:"), "got: {results:?}");
    assert!(!results[2].1.starts_with("ok:"), "got: {results:?}");
}

/// A skill check that fails still sends every result of the calls that ran.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_skill_check_sends_every_result_of_the_batch_before_ending() {
    let host =
        four_reads_with_a_skill(|host| host.skills_change_after_confirm = Some((2, false))).await;

    assert_eq!(ran_ids(&host), 2);
    let results = tool_results(&host);
    assert_eq!(
        results.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
        vec![0, 1, 2],
        "both executed results and the refusal, got: {results:?}"
    );
}

/// A call the host no longer confirms is not run, inside a batch as on the serial path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unconfirmed_call_inside_a_batch_does_not_run() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"0"}"#),
        ("c1", "drive_read_file", r#"{"id":"1"}"#),
        ("c2", "drive_read_file", r#"{"id":"2"}"#),
    ];
    let mut host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        HashMap::new(),
    );
    host.refuse_confirm = Some(3);
    let prepared = prepared_with_tools(&["drive_read_file"], &[]);

    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;

    assert_eq!(ended, Ended::Done);
    assert_eq!(host.records().len(), 2);
    let results = tool_results(&host);
    assert_eq!(results.len(), 3);
    assert!(
        results[2].1.contains("so it was not run"),
        "got: {results:?}"
    );
}

/// A call refused inside a batch charges the client's result budget in its own turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_call_takes_the_client_budget_in_call_order() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"0"}"#),
        ("c1", "drive_read_file", r#"{"id":"1"}"#),
        ("c2", "drive_read_file", r#"{"id":"2"}"#),
        ("c3", "drive_read_file", r#"{"id":"3"}"#),
        ("c4", "drive_read_file", r#"{"id":"4"}"#),
        ("c5", "wikipedia_search", r#"{"query":"q"}"#),
    ];
    let mut sent = Vec::new();
    for max_concurrency in [1, 4] {
        let actions = calls[..5]
            .iter()
            .enumerate()
            .map(|(slot, (_, name, args))| {
                // Four results use 12000 of the 16000; the fifth wants all that is left.
                let size = if slot < 4 { 3000 } else { 6000 };
                (
                    ((*name).to_owned(), (*args).to_owned()),
                    ToolAction::SleepOk {
                        delay: Duration::from_millis(5),
                        text: "x".repeat(size),
                    },
                )
            })
            .collect();
        let host = ParallelTestHost::new(
            vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
            actions,
        )
        .with_policy("wikipedia_search", "block");
        let prepared = prepared_with_tools(&["drive_read_file", "wikipedia_search"], &[]);
        let process = Process::default().with_parallel(ParallelConfig {
            max_concurrency,
            ..ParallelConfig::default()
        });
        let ended = native::run(&host, &process, &helpers(), &prepared).await;
        assert_eq!(ended, Ended::Done);
        sent.push(tool_results(&host));
    }

    assert_eq!(sent[0].len(), 6);
    assert_eq!(sent[1], sent[0], "a batch sends what the serial path sends");
}

/// A call that has already answered when the run is cancelled is kept, even before the batch has
/// looked at it.
#[tokio::test]
async fn a_batch_keeps_answers_that_arrive_with_the_cancel() {
    let release = Arc::new(Notify::new());
    let actions = (0..2)
        .map(|slot| {
            (
                ("drive_read_file".to_owned(), direct_run(slot).args),
                ToolAction::WaitFor {
                    release: Arc::clone(&release),
                    text: format!("answer-{slot}"),
                },
            )
        })
        .collect();
    let host = ParallelTestHost::new(Vec::new(), actions);
    let mut batch = Batch::new(
        &host,
        (0..2).map(direct_run).collect(),
        ParallelConfig::default(),
    );
    assert!(batch.next().now_or_never().is_none(), "both are in flight");

    release.notify_waiters();
    host.cancel_run();
    let results = drain(&mut batch).await;

    assert_eq!(
        results.iter().map(|(slot, _)| *slot).collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert!(batch.cancelled());
    assert!(
        host.aborted_exchanges().is_empty(),
        "nothing was left to abort"
    );
}

/// A batch handed two calls to one web provider runs them one at a time.
#[tokio::test]
async fn a_batch_itself_runs_one_call_per_web_provider() {
    let host = ParallelTestHost::new(Vec::new(), HashMap::new());
    let runs = (0..2)
        .map(|slot| ToolRun {
            name: "web_search".to_owned(),
            ..direct_run(slot)
        })
        .collect();
    let mut batch = Batch::new(&host, runs, ParallelConfig::default());

    let results = drain(&mut batch).await;

    assert_eq!(results.len(), 2);
    assert_eq!(host.peak_active(), 1);
}

/// A host that only reports through `left()` still ends the batch.
#[tokio::test]
async fn a_batch_ends_when_the_client_left_without_a_cancel_signal() {
    let actions = (0..2)
        .map(|slot| {
            (
                ("drive_read_file".to_owned(), direct_run(slot).args),
                ToolAction::WaitFor {
                    release: Arc::new(Notify::new()),
                    text: "never".to_owned(),
                },
            )
        })
        .collect();
    let mut host = ParallelTestHost::new(Vec::new(), actions);
    host.never_signals = true;
    let mut batch = Batch::new(
        &host,
        (0..2).map(direct_run).collect(),
        ParallelConfig::default(),
    );
    assert!(batch.next().now_or_never().is_none(), "both are in flight");

    host.left.store(true, Ordering::SeqCst);
    let results = tokio::time::timeout(Duration::from_secs(2), drain(&mut batch))
        .await
        .expect("the batch ends");

    assert!(results.is_empty());
    assert!(batch.cancelled());
    assert_eq!(host.aborted_exchanges(), vec!["qa-batch".to_owned()]);
}

/// An allowed call in a batch is skill checked by `after_answer` alone: on entry and just before the
/// call, with no third check ahead of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batched_call_is_skill_checked_twice_not_three_times() {
    let two = skill_checks_for(2).await;
    let four = skill_checks_for(4).await;
    assert_eq!(four - two, 4, "two checks for each of the two extra calls");
}

async fn skill_checks_for(reads: usize) -> usize {
    let args: Vec<String> = (0..reads).map(|i| format!(r#"{{"id":"{i}"}}"#)).collect();
    let calls: Vec<(&str, &str, &str)> = args
        .iter()
        .map(|a| ("call", "drive_read_file", a.as_str()))
        .collect();
    let host = ParallelTestHost::new(
        vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
        HashMap::new(),
    );
    let prepared = with_a_skill(prepared_with_tools(&["drive_read_file"], &[]));
    let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
    assert_eq!(ended, Ended::Done);
    assert_eq!(host.records().len(), reads);
    host.skill_checks.load(Ordering::SeqCst)
}

/// A call that is both blocked and under a revoked skill reads the same from a batch as serially.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revoked_skill_outranks_a_block_inside_a_batch() {
    let calls = [
        ("c0", "drive_read_file", r#"{"id":"0"}"#),
        ("c1", "wikipedia_search", r#"{"query":"q"}"#),
    ];
    let mut sent = Vec::new();
    for max_concurrency in [1, 4] {
        let mut host = ParallelTestHost::new(
            vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
            HashMap::new(),
        )
        .with_policy("wikipedia_search", "block");
        host.skills_change_after_confirm = Some((1, true));
        let prepared = with_a_skill(prepared_with_tools(
            &["drive_read_file", "wikipedia_search"],
            &[],
        ));
        let process = Process::default().with_parallel(ParallelConfig {
            max_concurrency,
            ..ParallelConfig::default()
        });
        native::run(&host, &process, &helpers(), &prepared).await;
        sent.push(tool_results(&host));
    }

    assert_eq!(sent[1], sent[0]);
    assert_eq!(sent[0].len(), 2);
    assert!(sent[0][1].1.contains("synth-skill"), "got: {:?}", sent[0]);
}

/// #2968: the client left while the card was open. Declined, or not answered in time, the reply ends saying so, with or
/// without `declineEndsReply`: no second model round, and nothing runs.
#[tokio::test]
async fn a_card_answered_after_the_client_left_ends_the_reply_with_what_happened_2968() {
    let calls = [("c1", "project_read_file", r#"{"name":"qa.md"}"#)];
    for (decision, reason) in [
        ("deny", "declined"),
        ("timeout", "unanswered"),
        ("withdrawn", "withdrawn"),
    ] {
        let mut host = ParallelTestHost::new(vec![sse_tool_calls_lines(&calls)], HashMap::new())
            .with_policy("project_read_file", "ask")
            .with_approval_decision(decision);
        host.leaves_at_the_card = true;
        let prepared = prepared_with_tools(&["project_read_file"], &[]);
        let ended = native::run(&host, &Process::default(), &helpers(), &prepared).await;
        assert_eq!(ended, Ended::Left, "{decision}");
        assert_eq!(
            host.requests().len(),
            1,
            "{decision}: no second model round"
        );
        assert!(host.records().is_empty(), "{decision}: nothing ran");
        let events = host.events();
        let paused = events
            .iter()
            .find(|e| e.get("type").as_str() == Some("paused"))
            .unwrap_or_else(|| panic!("{decision}: no paused event"));
        assert_eq!(paused.get("reason").as_str(), Some(reason));
        assert_eq!(
            js::stringify(paused.get("declined")),
            r#"["project_read_file"]"#
        );
        assert!(events
            .iter()
            .any(|e| e.get("type").as_str() == Some("tool_result")
                && e.get("declined") == &JValue::Bool(true)));
    }
}

/// After his yes the write's target is looked up again. The reply says what really happened: the target is another one,
/// it could not be looked up, or the reply was stopped meanwhile. In each case nothing runs and the grant is taken back.
#[tokio::test]
async fn a_write_that_does_not_run_after_a_yes_says_why() {
    let found = |name: &str| Target::Found {
        target: name.to_owned(),
        kind: Some("drive".to_owned()),
    };
    let lost = || Target::Refused("The file this would change could not be looked up".to_owned());
    let calls = [("c1", "drive_trash_file", r#"{"fileId":"qa-1"}"#)];
    for (again, stopped, says) in [
        (
            found("QA file two"),
            None,
            "ERROR: the write target changed after approval; the tool was not run. Ask again.",
        ),
        (
            lost(),
            None,
            "ERROR: The file this would change could not be looked up. drive_trash_file was not run and nothing was changed. Ask again if it is still wanted.",
        ),
        (
            lost(),
            Some(2),
            "ERROR: the reply was stopped before drive_trash_file could run, so it was not run. Nothing was changed.",
        ),
        // Stopped, and the target is another one all the same: the check of the target is not skipped.
        (
            found("QA file two"),
            Some(2),
            "ERROR: the write target changed after approval; the tool was not run. Ask again.",
        ),
    ] {
        let mut host = ParallelTestHost::new(
            vec![sse_tool_calls_lines(&calls), sse_answer_lines("Done.")],
            HashMap::new(),
        )
        .with_approval_decision("approve");
        host.targets = Mutex::new(VecDeque::from([found("QA file one"), again]));
        host.stopped_at_target = stopped;
        host.never_signals = true;
        let prepared = prepared_with_tools(&["drive_trash_file"], &["drive_trash_file"]);
        native::run(&host, &Process::default(), &helpers(), &prepared).await;
        assert_eq!(host.approvals_asked().len(), 1, "{says}");
        assert_eq!(host.target_checks.load(Ordering::SeqCst), 2, "{says}");
        assert!(host.records().is_empty(), "{says}: nothing ran");
        assert_eq!(host.revokes.load(Ordering::SeqCst), 1, "{says}");
        let results: Vec<String> = tool_results(&host).into_iter().map(|r| r.1).collect();
        assert_eq!(results, [says]);
    }
}
