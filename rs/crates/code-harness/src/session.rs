//! core code-harness.cjs `createSession`: the per-task state and the four handlers an ACP agent
//! calls back into. Every action the agent reports is classified (code-actions) and either
//! allowed, refused outright, or put in front of a person with its full arguments; "Allow for this
//! task" stands only for the same action class, never for a delete or a push, and dies with the
//! task; every file the agent reads or writes through noevia is checked against the task's
//! worktree again at the moment of the read or write ([`crate::files`]); and everything is
//! recorded in the task's journal through [`Host::event`].
//!
//! The session's state is behind one lock that is never held while a person is being asked:
//! Node runs these handlers concurrently, and a permission waiting for an answer must not hold up
//! the agent's session updates.
//!
//! A [`Host`]'s `event`, `log`, `contains`, `root` and `now` may be called with the session's lock
//! held and must not call back into the session; its `ask_approval` is called without it; the
//! `Ended` hooks it registers and its `halt` only signal (the halt runs on a thread of its own).
//!
//! Strings are in the [`js_json::wtf16`] form; output batching and every cut count UTF-16 units
//! and UTF-8 bytes exactly as Node does (a surrogate pair split across two message chunks is
//! joined, a lone surrogate written as U+FFFD).

use crate::changes::changes_of;
use crate::files;
use crate::tool_schemas::{reject_outcome, ExecutorGuard, GuardHooks, GuardOptions};
use crate::{meta, Thrown};
use code_actions::host as actions;
use code_actions::policy::{self, Base, Known, Mode, Outcome};
use code_actions::Action;
use js_json::{wtf16, JValue};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What a job event keeps of a tool's text (code-harness.cjs `MAX_TEXT`).
pub const MAX_TEXT: usize = 4000;
/// One source file, not a database the agent found (`MAX_FILE_BYTES`).
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const OUTPUT_BATCH_BYTES: usize = 1024;
const MAX_EARLY_FLUSHES: u32 = 30;
const MAX_ASSISTANT_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_ASSISTANT_OUTPUT_EVENTS: u32 = 64;
const MAX_CODE_PLAN_ENTRIES: usize = 20;
const MAX_CODE_PLAN_ENTRY_BYTES: usize = 200;
const MAX_KNOWN_CALLS: usize = 200;
const MAX_EXITS: usize = 200;
const OUTSIDE: &str = "Outside this task\u{2019}s workspace";
/// How long the guard's halt waits so the refusal that reached the limit reaches the agent first.
const HALT_AFTER: std::time::Duration = std::time::Duration::from_millis(100);

/// A handler's refusal, as the ACP layer answers it: `code` -32602 (with `data`) is the agent's
/// own fault, anything else is internal.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub code: Option<f64>,
    pub message: String,
    pub data: Option<JValue>,
}

impl Refusal {
    fn invalid(message: &str) -> Refusal {
        Refusal {
            code: Some(-32602.0),
            message: message.to_string(),
            data: None,
        }
    }
    fn thrown(t: Thrown) -> Refusal {
        let message = match t {
            Thrown::Error { message, .. } => message,
            Thrown::Value(v) => js_json::to_js_string(&v).unwrap_or_default(),
        };
        Refusal {
            code: None,
            message,
            data: None,
        }
    }
}

/// The task has ended (cancelled, failed, stopped by the guard): every approval it still has
/// waiting is refused as `aborted`, not left to time out.
#[derive(Default)]
pub struct Ended {
    ended: AtomicBool,
    hooks: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
}

impl Ended {
    pub fn is_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }
    /// Runs `hook` when the task ends (at once if it has).
    pub fn on_end(&self, hook: Box<dyn Fn() + Send + Sync>) {
        if self.is_ended() {
            hook();
            return;
        }
        if let Ok(mut h) = self.hooks.lock() {
            h.push(hook);
        }
        if self.is_ended() {
            let hooks: Vec<_> = self
                .hooks
                .lock()
                .map(|mut h| std::mem::take(&mut *h))
                .unwrap_or_default();
            for hook in hooks {
                hook();
            }
        }
    }
    pub(crate) fn end(&self) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        let hooks: Vec<_> = self
            .hooks
            .lock()
            .map(|mut h| std::mem::take(&mut *h))
            .unwrap_or_default();
        for hook in hooks {
            hook();
        }
    }
}

/// What the session needs from the task around it (code-harness.cjs's `ctx`, `workspaces`,
/// `askApproval`, `log`, `now` and the guard's halt).
pub trait Host: Send + Sync {
    /// `ctx.event(type, data)`: appends to the task's journal; a failure is what it threw.
    fn event(&self, kind: &str, data: JValue) -> Result<(), String>;
    /// `askApproval(request, { signal })`: a person's answer (`approve`, `approve_all`, `deny`,
    /// `timeout`); `aborted` once `ended` ends.
    fn ask_approval(&self, request: &JValue, ended: &Arc<Ended>) -> String;
    /// [`Host::ask_approval`] for a task that can be put to sleep: `Err(card id)` when nobody
    /// answered for so long that the program is not to be held any longer. The question still waits.
    fn ask_or_sleep(&self, request: &JValue, ended: &Arc<Ended>) -> Result<String, String> {
        Ok(self.ask_approval(request, ended))
    }
    /// `workspaces.contains(taskId, path)`: `None` when the task holds no workspace.
    fn contains(&self, path: &JValue) -> Option<bool>;
    /// `workspaces.get(taskId)?.path`.
    fn root(&self) -> Option<String>;
    /// The server log (`log(entry)`).
    fn log(&self, entry: JValue);
    fn now(&self) -> f64;
    /// The guard stopped the task: stop the agent (Node: `halt.abort()` on the next tick).
    fn halt(&self);
    /// The person's Always / Ask / Never profile (#4089), read at each decision. A host with no
    /// profile to give leaves the harness as it was: reading allowed, everything else asked.
    fn policy(&self) -> Known {
        Known::Profile(policy::Profile::default())
    }
}

/// The task the session belongs to.
#[derive(Debug, Clone)]
pub struct Task {
    pub task_id: String,
    pub capabilities: Vec<String>,
    pub domains: Vec<String>,
    pub harness: String,
    pub model: JValue,
    pub workspace_path: String,
    /// The Executor guard (features.executorGuard), decided when the task started.
    pub guarded: bool,
}

struct Hooks {
    host: Arc<dyn Host>,
    ended: Arc<Ended>,
    task: Arc<Task>,
}

fn record_entry(host: &dyn Host, task: &Task, entry: Vec<(String, JValue)>) {
    let mut out = vec![
        ("at".to_string(), JValue::Num(host.now())),
        ("taskId".to_string(), JValue::Str(task.task_id.clone())),
        ("harness".to_string(), JValue::Str(task.harness.clone())),
        ("model".to_string(), task.model.clone()),
    ];
    for (k, v) in entry {
        wtf16::set(&mut out, &k, v);
    }
    host.log(JValue::Obj(out));
}

impl GuardHooks for Hooks {
    fn event(&mut self, kind: &str, data: &JValue) -> Result<(), Thrown> {
        self.host.event(kind, data.clone()).map_err(Thrown::error)
    }
    fn log(&mut self, entry: &JValue) -> Result<(), Thrown> {
        let items = match entry {
            JValue::Obj(items) => items.clone(),
            _ => Vec::new(),
        };
        record_entry(&*self.host, &self.task, items);
        Ok(())
    }
    fn on_blocked(&mut self) -> Result<(), Thrown> {
        // Pending approvals are refused now; the agent is stopped next (Node: on the next tick), so
        // the refusal that reached the limit is still delivered to it first. The halt runs on its
        // own thread: this hook runs under the session's lock, and stopping the agent may wait for
        // a thread that is waiting for that lock.
        self.ended.end();
        let host = self.host.clone();
        // A moment first, as Node's `setImmediate` comes after the refusal is written back.
        if std::thread::Builder::new()
            .name("code-harness halt".into())
            .spawn(move || {
                std::thread::sleep(HALT_AFTER);
                host.halt();
            })
            .is_err()
        {
            self.host.halt();
        }
        Ok(())
    }
}

#[derive(Default)]
struct Counts {
    tools: u64,
    approvals: u64,
    allowed: u64,
    refused: u64,
    denied: u64,
}

struct State {
    blanket: HashMap<String, &'static str>,
    counts: Counts,
    exits: Vec<JValue>,
    names: HashMap<String, JValue>,
    /// `Map` toolCallId -> the call as announced so far, in insertion order (keys are the id's
    /// JSON text, so `1` and `"1"` stay apart as in a JS Map).
    calls: Vec<(String, JValue)>,
    reported_usage: JValue,
    reported_context: JValue,
    message_chunks: u64,
    output_bytes: usize,
    output_buffer: String,
    output_buffer_bytes: usize,
    output_truncated: bool,
    pending_high: Option<char>,
    truncation_recorded: bool,
    output_events: u32,
    early_flushes: u32,
    break_after_tool: bool,
    last_stage: Option<String>,
    last_stage_at: f64,
    pending_stage: Option<String>,
    guard: Option<ExecutorGuard<Hooks>>,
    unnamed: u64,
    /// Tool calls the person's settings already refused through a permission request (#4089).
    refused: Vec<String>,
    /// The first call the harness ran in a category the person set to Never without asking: the
    /// category and what the person is told. The task is stopped for it.
    policy_stop: Option<(&'static str, String)>,
    /// The one action a person allowed while the task slept (see [`exactly`]), until it is asked again.
    allowed_once: Option<JValue>,
    /// The question the task was put to sleep with.
    asleep: Option<Asleep>,
}

/// A question the program no longer waits for.
#[derive(Debug, Clone)]
pub struct Asleep {
    /// The card's id.
    pub id: String,
    pub request: JValue,
    /// What the person allowed for the whole task so far.
    pub standing: Vec<String>,
    /// Whether "Allow for this task" may stand for this action.
    pub can_stand: bool,
    /// What the task did so far, for [`Session::carry`].
    pub so_far: JValue,
}

/// What must be the same for an action to be the one that was allowed: everything the person was
/// shown of it. The title too: for a call without a command it alone says which tool it is.
pub fn exactly(request: &JValue) -> JValue {
    let same = [
        "action",
        "title",
        "kind",
        "command",
        "paths",
        "arguments",
        "diff",
        "changes",
        "changesTotal",
    ];
    JValue::obj(same.map(|k| (k, ordered(request.get(k)))))
}

/// The same value whatever order its keys were written in: one side comes back from the journal.
fn ordered(v: &JValue) -> JValue {
    match v {
        JValue::Arr(items) => JValue::Arr(items.iter().map(ordered).collect()),
        JValue::Obj(items) => {
            let mut out: Vec<(String, JValue)> = items
                .iter()
                .filter(|(_, x)| *x != JValue::Undefined)
                .map(|(k, x)| (k.clone(), ordered(x)))
                .collect();
            out.sort_by(|a, b| a.0.cmp(&b.0));
            JValue::Obj(out)
        }
        JValue::Undefined => JValue::Null,
        other => other.clone(),
    }
}

/// One task's session.
pub struct Session {
    host: Arc<dyn Host>,
    task: Arc<Task>,
    ended: Arc<Ended>,
    state: Mutex<State>,
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

/// `x || fallback` for JS values.
fn or(v: &JValue, fallback: JValue) -> JValue {
    if v.truthy() {
        v.clone()
    } else {
        fallback
    }
}

/// `x ?? fallback`.
fn nullish_or(v: &JValue, fallback: JValue) -> JValue {
    if v.is_nullish() {
        fallback
    } else {
        v.clone()
    }
}

/// A JS `Map` key: a primitive by value (`1` and `"1"` apart); an object or array is never equal
/// to another one, so it is no key at all.
fn key_of(id: &JValue) -> Option<String> {
    match id {
        JValue::Obj(_) | JValue::Arr(_) => None,
        other => wtf16::stringify(other),
    }
}

/// UTF-8 bytes of one character as Node writes it (a lone surrogate is U+FFFD, 3 bytes).
fn char_bytes(c: char) -> usize {
    if wtf16::lone_unit(c).is_some() {
        3
    } else {
        c.len_utf8()
    }
}

/// `typeof text === 'string' ? text.slice(0, MAX_TEXT) : null`.
fn clip(text: &JValue) -> JValue {
    match text {
        JValue::Str(t) => JValue::Str(wtf16::slice(t, MAX_TEXT)),
        _ => JValue::Null,
    }
}

/// code-plan.cjs `clipUtf8`: whole characters up to `max` bytes, a lone surrogate as U+FFFD.
fn clip_utf8(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut bytes = 0;
    for c in text.chars() {
        let c = if wtf16::lone_unit(c).is_some() {
            '\u{FFFD}'
        } else {
            c
        };
        if bytes + c.len_utf8() > max {
            break;
        }
        bytes += c.len_utf8();
        out.push(c);
    }
    out
}

/// code-plan.cjs `boundCodePlan`: `{ subQuestions, truncated }`.
fn bound_code_plan(entries: &[JValue], truncated: bool) -> (JValue, bool) {
    let mut truncated = truncated || entries.len() > MAX_CODE_PLAN_ENTRIES;
    let questions = entries
        .iter()
        .take(MAX_CODE_PLAN_ENTRIES)
        .map(|entry| {
            let original = if entry.is_nullish() {
                String::new()
            } else {
                js_json::to_js_string(entry).unwrap_or_default()
            };
            let text = clip_utf8(&original, MAX_CODE_PLAN_ENTRY_BYTES);
            if text != original {
                truncated = true;
            }
            JValue::Str(text)
        })
        .collect();
    (JValue::Arr(questions), truncated)
}

/// JS `Number(v)` for a read's `line`/`limit`.
fn js_number(v: &JValue) -> f64 {
    match v {
        JValue::Num(n) => *n,
        JValue::Null => 0.0,
        JValue::Bool(b) => f64::from(u8::from(*b)),
        JValue::Str(t) => crate::js::string_to_number(t),
        // `Number([x])` is `Number(String([x]))`.
        JValue::Arr(_) => crate::js::string_to_number(&crate::js::to_string_plain(v)),
        JValue::Undefined | JValue::Obj(_) => f64::NAN,
    }
}

/// JS `Array.prototype.slice(start, end)` index for a length.
fn slice_index(i: f64, len: usize) -> usize {
    let len_f = len as f64;
    let i = if i.is_nan() { 0.0 } else { i.trunc() };
    let i = if i < 0.0 {
        (len_f + i).max(0.0)
    } else {
        i.min(len_f)
    };
    i as usize
}

impl Session {
    pub fn new(host: Arc<dyn Host>, task: Task) -> Session {
        let task = Arc::new(task);
        let ended = Arc::new(Ended::default());
        let guard = task.guarded.then(|| {
            ExecutorGuard::new(
                Hooks {
                    host: host.clone(),
                    ended: ended.clone(),
                    task: task.clone(),
                },
                GuardOptions {
                    max_bytes: MAX_FILE_BYTES as f64,
                    ..GuardOptions::default()
                },
            )
        });
        Session {
            host,
            task,
            ended,
            state: Mutex::new(State {
                blanket: HashMap::new(),
                counts: Counts::default(),
                exits: Vec::new(),
                names: HashMap::new(),
                calls: Vec::new(),
                reported_usage: JValue::Null,
                reported_context: JValue::Null,
                message_chunks: 0,
                output_bytes: 0,
                output_buffer: String::new(),
                output_buffer_bytes: 0,
                output_truncated: false,
                pending_high: None,
                truncation_recorded: false,
                output_events: 0,
                early_flushes: 0,
                break_after_tool: false,
                last_stage: None,
                last_stage_at: f64::NEG_INFINITY,
                pending_stage: None,
                guard,
                unnamed: 0,
                refused: Vec::new(),
                policy_stop: None,
                allowed_once: None,
                asleep: None,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The task's end: what it still has waiting is refused as `aborted`.
    pub fn end(&self) {
        self.ended.end();
    }

    pub fn ended(&self) -> &Arc<Ended> {
        &self.ended
    }

    /// What a person allowed before this session: kinds of action for the whole task, and one exact
    /// action once. Every check that comes before a question still comes before these.
    pub fn grant(&self, standing: &[String], once: Option<JValue>) {
        let mut st = self.lock();
        for action in standing.iter().filter(|a| can_stand(a)) {
            st.blanket.insert(action.clone(), "allow");
        }
        st.allowed_once = once;
    }

    /// Counts on from what the task did before it slept, so that its result and its review speak of all
    /// of it.
    pub fn carry(&self, so_far: &JValue) {
        let count = |k: &str| match so_far.get(k).as_num() {
            Some(n) if n >= 0.0 => n as u64,
            _ => 0,
        };
        let mut st = self.lock();
        st.counts.tools += count("tools");
        st.counts.approvals += count("approvals");
        st.counts.allowed += count("allowed");
        st.counts.refused += count("refused");
        st.counts.denied += count("denied");
        if let JValue::Arr(exits) = so_far.get("exits") {
            st.exits = exits.iter().take(MAX_EXITS).cloned().collect();
        }
    }

    /// The question the task was put to sleep with, if it was.
    pub fn asleep(&self) -> Option<Asleep> {
        self.lock().asleep.clone()
    }

    /// Stops the program and keeps its question. Another question asked beside it is refused; the
    /// program asks it again when the task goes on.
    fn sleep(&self, asleep: Asleep) {
        {
            let mut st = self.lock();
            if st.asleep.is_some() {
                return;
            }
            st.asleep = Some(asleep);
        }
        self.record(vec![("event", s("code.asleep"))]);
        self.ended.end();
        // On its own thread: stopping the program may wait for the thread that asks here.
        let host = self.host.clone();
        if std::thread::Builder::new()
            .name("code-harness sleep".into())
            .spawn(move || host.halt())
            .is_err()
        {
            self.host.halt();
        }
    }

    /// Whether the guard stopped the task, and the error the task then ends with.
    pub fn blocked(&self) -> Option<crate::tool_schemas::BlockedError> {
        let st = self.lock();
        if let Some(blocked) = st.guard.as_ref().and_then(ExecutorGuard::blocked_error) {
            return Some(blocked);
        }
        st.policy_stop.as_ref().map(|(category, reason)| {
            let message =
                format!("{reason} The agent did it without asking, so the task was stopped; what it already did may have taken effect, and anything it read may have reached the model.");
            crate::tool_schemas::BlockedError {
                public_message: message.clone(),
                message,
                code: "blocked",
                result: JValue::obj([
                    ("blocked", JValue::Bool(true)),
                    ("reason", s("code_policy")),
                    ("category", s(category)),
                ]),
            }
        })
    }

    fn record(&self, entry: Vec<(&str, JValue)>) {
        record_entry(
            &*self.host,
            &self.task,
            entry.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        );
    }

    fn event(&self, kind: &str, data: JValue) -> Result<(), Refusal> {
        self.host.event(kind, data).map_err(|message| Refusal {
            code: None,
            message,
            data: None,
        })
    }

    fn containment(&self, classified: &JValue) -> JValue {
        let JValue::Arr(paths) = classified.get("paths") else {
            return JValue::Null;
        };
        if paths.is_empty() {
            return JValue::Null;
        }
        let verdicts: Vec<Option<bool>> = paths.iter().map(|p| self.host.contains(p)).collect();
        if verdicts.contains(&Some(false)) {
            JValue::Bool(false)
        } else if verdicts.iter().all(|v| *v == Some(true)) {
            JValue::Bool(true)
        } else {
            JValue::Null
        }
    }

    /// Whether every file a call names is confirmed inside the workspace (#4089). A file is named
    /// by the ACP `locations` and by the input's own path fields (`path`, `filePath`,
    /// `file_path`, `absolute_path`, ...), and a glob's fixed root counts too. `Some(true)` only
    /// when all are confirmed inside; one confirmed outside is `Some(false)`; anything nobody could
    /// place is `None`. A search that names nothing runs in the workspace (every harness searches
    /// its working directory by default); a read that names nothing is not confirmed.
    fn placement(&self, call: &JValue, classified: &JValue) -> Option<bool> {
        let paths = named_paths(call, classified);
        if paths.is_empty() {
            let searches = call.get("kind").as_str() == Some("search")
                || own_tool(&self.task.harness, call, classified) == Some(Own::Read);
            return searches.then_some(true);
        }
        let verdicts: Vec<Option<bool>> = paths.iter().map(|p| self.host.contains(p)).collect();
        if verdicts.contains(&Some(false)) {
            Some(false)
        } else if verdicts.iter().all(|v| *v == Some(true)) {
            Some(true)
        } else {
            None
        }
    }

    fn reject(options: &JValue, reason: &JValue) -> Result<JValue, Refusal> {
        reject_outcome(&actions::pick_option(options, "reject_once"), reason)
            .map_err(Refusal::thrown)
    }

    /// `session/request_permission`: the selected outcome.
    pub fn request_permission(&self, params: &JValue) -> Result<JValue, Refusal> {
        let stated = match params.get("toolCall") {
            JValue::Undefined => JValue::Obj(Vec::new()),
            v => v.clone(),
        };
        let options = match params.get("options") {
            JValue::Undefined => JValue::Arr(Vec::new()),
            v => v.clone(),
        };
        let mut st = self.lock();
        let announced = if stated.truthy() && stated.get("toolCallId").truthy() {
            key_of(stated.get("toolCallId")).and_then(|key| {
                st.calls
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.clone())
            })
        } else {
            None
        };
        let tool_call = match (&announced, &stated) {
            (Some(a), JValue::Obj(fields)) => {
                let mut merged = match a {
                    JValue::Obj(items) => items.clone(),
                    _ => Vec::new(),
                };
                for (k, v) in fields {
                    if !v.is_nullish() {
                        wtf16::set(&mut merged, k, v.clone());
                    }
                }
                JValue::Obj(merged)
            }
            (Some(a), _) => a.clone(),
            (None, _) => stated.clone(),
        };
        if let Some(guard) = st.guard.as_mut() {
            let action = actions::classify(&tool_call).get("action").clone();
            match guard.permission(&tool_call, &action) {
                Ok(Some(malformed)) => {
                    st.counts.approvals += 1;
                    st.counts.denied += 1;
                    drop(st);
                    return Self::reject(&options, &malformed);
                }
                Ok(None) => {}
                Err(t) => return Err(Refusal::thrown(t)),
            }
        }
        let mut classified = actions::classify(&tool_call);
        // The announcement explains the call; it cannot excuse it.
        if announced.is_some() && classified.get("approval").as_str() == Some("never") {
            let own = actions::classify(&stated);
            if *own.get("unverified") == JValue::Bool(true) {
                classified = own;
            } else if own.get("approval").as_str() != Some("never") {
                let standable = *classified.get("standable") != JValue::Bool(false)
                    && *own.get("standable") != JValue::Bool(false);
                if let JValue::Obj(items) = &mut classified {
                    wtf16::set(items, "approval", own.get("approval").clone());
                    wtf16::set(items, "standable", JValue::Bool(standable));
                }
            }
        }
        st.counts.approvals += 1;
        let in_workspace = self.containment(&classified);
        let capabilities = JValue::Arr(self.task.capabilities.iter().map(|c| s(c)).collect());
        let domains = JValue::Arr(self.task.domains.iter().map(|d| s(d)).collect());
        let verdict = actions::decide(&classified, &capabilities, &domains, in_workspace.as_bool());
        let action = classified.get("action").clone();
        let placed = self.placement(&tool_call, &classified);
        let (decision, reason, by_settings) =
            self.apply_policy(&tool_call, &classified, &verdict, placed);
        match Some(decision) {
            Some("deny") => {
                st.counts.denied += 1;
                if let Some(key) = key_of(tool_call.get("toolCallId")) {
                    if st.refused.len() < MAX_KNOWN_CALLS {
                        st.refused.push(key);
                    }
                }
                drop(st);
                self.record(vec![
                    ("event", s("code.refused")),
                    ("action", action.clone()),
                    ("reason", reason.clone()),
                ]);
                self.event(
                    "approval.decided",
                    JValue::obj([
                        ("decision", s("denied")),
                        ("action", action),
                        ("reason", reason.clone()),
                        ("automatic", JValue::Bool(true)),
                    ]),
                )?;
                return Self::reject(&options, &reason);
            }
            Some("allow") => {
                st.counts.allowed += 1;
                drop(st);
                if by_settings {
                    self.record(vec![
                        ("event", s("code.policy")),
                        ("action", action),
                        (
                            "decision",
                            s("allowed by the person\u{2019}s Always setting"),
                        ),
                    ]);
                }
                return Ok(actions::pick_option(&options, "allow_once"));
            }
            _ => {}
        }
        let no_standing = *classified.get("standable") == JValue::Bool(false)
            || *verdict.get("standable") == JValue::Bool(false);
        let action_key = js_json::to_js_string(&action).unwrap_or_default();
        if !no_standing {
            match st.blanket.get(&action_key).copied() {
                Some("allow") => {
                    st.counts.allowed += 1;
                    return Ok(actions::pick_option(&options, "allow_once"));
                }
                Some(_) => {
                    st.counts.refused += 1;
                    drop(st);
                    return Self::reject(
                        &options,
                        &s("The person refused this kind of action for this task."),
                    );
                }
                None => {}
            }
        }
        drop(st);
        if tool_call == JValue::Null {
            // Node reads `toolCall.title` here and throws.
            return Err(Refusal {
                code: None,
                message: "Cannot read properties of null (reading 'title')".into(),
                data: None,
            });
        }
        let (changes, changes_total) = changes_of(&tool_call);
        let request = JValue::obj([
            ("taskId", s(&self.task.task_id)),
            ("action", action.clone()),
            ("title", or(tool_call.get("title"), s(""))),
            ("kind", or(tool_call.get("kind"), s(""))),
            ("command", classified.get("command").clone()),
            ("paths", classified.get("paths").clone()),
            ("reason", reason),
            (
                "arguments",
                nullish_or(tool_call.get("rawInput"), JValue::Null),
            ),
            ("diff", diff_of(&tool_call)),
            ("changes", changes),
            ("changesTotal", changes_total),
        ]);
        {
            // Allowed while the task slept: this action, once, and only if it is the very same.
            let mut st = self.lock();
            if st.allowed_once.as_ref() == Some(&exactly(&request)) {
                st.allowed_once = None;
                st.counts.allowed += 1;
                return Ok(actions::pick_option(&options, "allow_once"));
            }
        }
        self.event("approval.requested", request.clone())?;
        let answer = if self.ended.is_ended() {
            "aborted".to_string()
        } else {
            match self.host.ask_or_sleep(&request, &self.ended) {
                Ok(answer) => answer,
                Err(id) => {
                    let mut so_far = self.summary();
                    let st = self.lock();
                    let standing = st.blanket.keys().cloned().collect();
                    if let JValue::Obj(items) = &mut so_far {
                        items.push(("exits".into(), JValue::Arr(st.exits.clone())));
                    }
                    drop(st);
                    let can_stand = can_stand(&action_key) && !no_standing;
                    self.sleep(Asleep {
                        id,
                        request,
                        standing,
                        can_stand,
                        so_far,
                    });
                    return Self::reject(
                        &options,
                        &s("The task waits for the person\u{2019}s answer, so the action was not run."),
                    );
                }
            }
        };
        self.event(
            "approval.decided",
            JValue::obj([("decision", s(&answer)), ("action", action.clone())]),
        )?;
        self.record(vec![
            ("event", s("code.decided")),
            ("action", action.clone()),
            ("decision", s(&answer)),
        ]);
        let mut st = self.lock();
        if answer == "approve" || answer == "approve_all" {
            if answer == "approve_all" && can_stand(&action_key) && !no_standing {
                st.blanket.insert(action_key, "allow");
            }
            st.counts.allowed += 1;
            return Ok(actions::pick_option(&options, "allow_once"));
        }
        st.counts.refused += 1;
        drop(st);
        let why = match answer.as_str() {
            "timeout" => "Nobody answered the approval request in time, so the action was not run.",
            "aborted" => "The task was stopped before this action was approved, so it was not run.",
            _ => "The person declined this action.",
        };
        Self::reject(&options, &s(why))
    }

    /// The decision once the person's profile has had its say (#4089): `(decision, reason, by
    /// settings)`, the decision being `deny`, `ask` or `allow`. A denial stays a denial; a Never
    /// refuses; an Always settles only a plain call in a category that can be Always; a profile
    /// that cannot be read leaves nothing allowed that the harness did not already allow, and
    /// asks about it. The rules are `code_actions::policy::apply`.
    fn apply_policy(
        &self,
        tool_call: &JValue,
        classified: &JValue,
        verdict: &JValue,
        placed: Option<bool>,
    ) -> (&'static str, JValue, bool) {
        let reason = verdict.get("reason").clone();
        let base = match verdict.get("decision").as_str() {
            Some("deny") => return ("deny", reason, false),
            Some("allow") => Base::Allow,
            _ => Base::Ask,
        };
        let categories = categories_of(&self.task.harness, tool_call, classified, placed);
        let classes = classes_of(classified);
        let flag = |name: &str, otherwise: bool| match classified.get(name) {
            JValue::Bool(b) => *b,
            _ => otherwise,
        };
        let standable = flag("standable", true)
            && *verdict.get("standable") != JValue::Bool(false)
            && !classes
                .iter()
                .any(|c| matches!(c, Action::Delete | Action::GitPush));
        let call = policy::Call {
            categories: &categories,
            readable: flag("readable", false),
            simple: flag("simple", false),
            standable,
        };
        match policy::apply(base, &call, &self.host.policy()) {
            Outcome::Deny(why) => ("deny", s(&why), true),
            Outcome::Allow => ("allow", reason, base == Base::Ask),
            Outcome::Ask if base == Base::Allow => {
                ("ask", s("Your Code settings ask first for this."), true)
            }
            Outcome::Ask => ("ask", reason, false),
        }
    }

    /// The backstop (#4089): a call that ran in a category the person set to Never and that no
    /// permission request refused. Harnesses read, search and call their own tools without
    /// asking, so the profile cannot rely on being asked; the config pinned for the task denies
    /// what each harness lets it deny, and this stops the task at the first call that still got
    /// through.
    ///
    /// It looks only at a call that has ended. A harness reports a tool as running before it
    /// checks its own permission (opencode 1.18.31 sends `in_progress`, and only then asks or
    /// refuses), so a running call is not yet one that got through. A call that `completed` ran. A
    /// call that `failed` is the harness's own refusal when its config denies the category
    /// ([`code_harness_config::config_denies`]); for any other pair it may have run and failed
    /// after its effect (a connected tool's error, a command that ends `; false`), so it counts
    /// too. The price is that the call has already run when the task is stopped.
    fn never_hit(&self, st: &State, update: &JValue) -> Option<(&'static str, String)> {
        let status = update.get("status").as_str();
        if st.policy_stop.is_some() || !matches!(status, Some("completed" | "failed")) {
            return None;
        }
        let Known::Profile(profile) = self.host.policy() else {
            return None;
        };
        if key_of(update.get("toolCallId")).is_some_and(|k| st.refused.contains(&k)) {
            return None;
        }
        let call = merged_call(st, update);
        let classified = actions::classify(&call);
        let placed = self.placement(&call, &classified);
        categories_of(&self.task.harness, &call, &classified, placed)
            .into_iter()
            .filter(|c| profile.mode(c) == Mode::Never)
            .find(|c| {
                status == Some("completed")
                    || !code_harness_config::config_denies(&self.task.harness, c)
            })
            .map(|c| (c, policy::never_reason(c)))
    }

    /// Ends what is waiting and stops the agent, as the executor guard does (the halt runs on its
    /// own thread: the session's lock may be held by the caller, and stopping may wait on it).
    fn stop_for_policy(&self, category: &str, reason: &str) {
        self.record(vec![
            ("event", s("code.refused")),
            ("category", s(category)),
            ("reason", s(reason)),
            ("stopped", JValue::Bool(true)),
        ]);
        let _ = self.event(
            "approval.decided",
            JValue::obj([
                ("decision", s("denied")),
                ("action", s(category)),
                ("reason", s(reason)),
                ("automatic", JValue::Bool(true)),
            ]),
        );
        self.ended.end();
        let host = self.host.clone();
        if std::thread::Builder::new()
            .name("code-harness halt".into())
            .spawn(move || {
                std::thread::sleep(HALT_AFTER);
                host.halt();
            })
            .is_err()
        {
            self.host.halt();
        }
    }

    /// A file call the person's settings say never to (#4089): refused as the agent's own fault.
    fn never_by_settings(&self, category: &str) -> Result<(), Refusal> {
        if let Known::Profile(profile) = self.host.policy() {
            if profile.mode(category) == Mode::Never {
                let why = policy::never_reason(category);
                self.record(vec![("event", s("code.refused")), ("reason", s(&why))]);
                return Err(Refusal::invalid(&why));
            }
        }
        Ok(())
    }

    /// noevia's file API for the agent, inside the worktree or not at all: the path contains()
    /// judged, resolved against the worktree.
    fn inside(&self, target: &JValue) -> Result<String, Refusal> {
        let refuse = || {
            self.record(vec![
                ("event", s("code.refused")),
                ("reason", s("path outside the workspace")),
            ]);
            Refusal::invalid(OUTSIDE)
        };
        if self.host.contains(target) != Some(true) {
            return Err(refuse());
        }
        let Some(root) = self.host.root().filter(|r| !r.is_empty()) else {
            return Err(refuse());
        };
        // A lone surrogate in a name is U+FFFD on disk, as Node's UTF-8 encoding writes it.
        let target = files::utf8_of(target.as_str().unwrap_or(""));
        let target = target.as_str();
        Ok(if target.starts_with('/') {
            normalize(target)
        } else {
            normalize(&format!("{root}/{target}"))
        })
    }

    fn guard_fs(&self, write: bool, params: &JValue) -> Result<(), Refusal> {
        let mut st = self.lock();
        let Some(guard) = st.guard.as_mut() else {
            return Ok(());
        };
        let checked = if write {
            guard.write_text_file(params)
        } else {
            guard.read_text_file(params)
        };
        match checked {
            Ok(None) => Ok(()),
            Ok(Some(e)) => Err(Refusal {
                code: Some(f64::from(e.code)),
                message: e.message,
                data: Some(e.data),
            }),
            Err(t) => Err(Refusal::thrown(t)),
        }
    }

    /// `fs/read_text_file`: `{ content }`, optionally a line window.
    pub fn read_text_file(&self, params: &JValue) -> Result<JValue, Refusal> {
        self.guard_fs(false, params)?;
        self.never_by_settings("read_workspace")?;
        let target = self.inside(params.get("path"))?;
        let root = self.host.root();
        let content =
            files::read(&target, MAX_FILE_BYTES, root.as_deref()).map_err(file_refusal)?;
        let line = nullish_or(params.get("line"), JValue::Null);
        let limit = nullish_or(params.get("limit"), JValue::Null);
        if crate::js::conversion_throws(&line)
            || (limit.truthy() && crate::js::conversion_throws(&limit))
        {
            // Node's `Number()` throws here, so the read fails.
            return Err(Refusal {
                code: None,
                message: "Cannot convert object to primitive value".into(),
                data: None,
            });
        }
        if line == JValue::Null && limit == JValue::Null {
            return Ok(JValue::obj([("content", JValue::Str(content))]));
        }
        let all: Vec<&str> = content.split('\n').collect();
        let n = js_number(&line);
        let from = ((if n.is_nan() || n == 0.0 { 1.0 } else { n }) - 1.0).max(0.0);
        let start = slice_index(from, all.len());
        let end = if limit.truthy() {
            slice_index(from + js_number(&limit), all.len())
        } else {
            all.len()
        };
        let window = all.get(start..end.max(start)).unwrap_or(&[]).join("\n");
        Ok(JValue::obj([("content", JValue::Str(window))]))
    }

    /// `fs/write_text_file`: checked again at write time, recorded as `tool.completed`.
    pub fn write_text_file(&self, params: &JValue) -> Result<JValue, Refusal> {
        self.guard_fs(true, params)?;
        self.never_by_settings("edit_workspace")?;
        let content = params.get("content");
        let text = if content.is_nullish() {
            String::new()
        } else {
            js_json::to_js_string(content).unwrap_or_default()
        };
        let bytes: usize = text.chars().map(char_bytes).sum();
        if bytes as u64 > MAX_FILE_BYTES {
            return Err(Refusal::invalid("File too large"));
        }
        let target = self.inside(params.get("path"))?;
        let root = self.host.root();
        files::write(&target, &text, root.as_deref()).map_err(file_refusal)?;
        self.event(
            "tool.completed",
            JValue::obj([
                ("name", s("write_file")),
                ("path", params.get("path").clone()),
                ("bytes", JValue::Num(bytes as f64)),
            ]),
        )?;
        Ok(JValue::Null)
    }

    /// `session/update`. A failure (the journal refusing) ends the update where Node's throw did.
    pub fn session_update(&self, update: &JValue) -> Result<(), Refusal> {
        let kind = or(update.get("sessionUpdate"), update.get("type").clone());
        let mut st = self.lock();
        match kind.as_str() {
            Some("tool_call") => {
                if (!st.output_buffer.is_empty() || st.pending_high.is_some())
                    && st.early_flushes < MAX_EARLY_FLUSHES
                {
                    self.append_output(&mut st, "", true)?;
                    self.emit_output(&mut st)?;
                    st.early_flushes += 1;
                }
                if st.output_bytes > 0 {
                    st.break_after_tool = true;
                }
                st.counts.tools += 1;
                known(&mut st, update);
                if let Some(hit) = self.never_hit(&st, update) {
                    return self.stopped(st, hit);
                }
                let classified = actions::classify(update);
                let name = or(update.get("title"), or(update.get("kind"), s("tool")));
                if update.get("toolCallId").truthy() {
                    if let Some(key) = key_of(update.get("toolCallId")) {
                        st.names.insert(key, name.clone());
                    }
                }
                drop(st);
                self.event(
                    "tool.started",
                    JValue::obj([
                        ("id", update.get("toolCallId").clone()),
                        ("name", name),
                        ("action", classified.get("action").clone()),
                        ("kind", or(update.get("kind"), JValue::Null)),
                    ]),
                )?;
            }
            Some("tool_call_update") => {
                if st.output_bytes > 0 {
                    st.break_after_tool = true;
                }
                let status = update.get("status").as_str();
                let done = matches!(status, Some("completed" | "failed"));
                let id = update.get("toolCallId");
                if let Some(hit) = self.never_hit(&st, update) {
                    return self.stopped(st, hit);
                }
                let mut size = None;
                if done {
                    if let Some(key) = key_of(id) {
                        // The diff may have come with the call or with an update before its end.
                        let call = st.calls.iter().find(|(k, _)| *k == key).map(|(_, c)| c);
                        size = (status == Some("completed"))
                            .then(|| crate::diff_size::of_call(update, call))
                            .flatten();
                        st.calls.retain(|(k, _)| *k != key);
                    }
                } else {
                    known(&mut st, update);
                }
                if done {
                    let exit = meta::read_exit_code(update);
                    if exit != JValue::Null && st.exits.len() < MAX_EXITS {
                        let name = key_of(id)
                            .and_then(|k| st.names.get(&k).cloned())
                            .filter(JValue::truthy)
                            .unwrap_or(JValue::Null);
                        st.exits.push(JValue::obj([
                            ("id", nullish_or(id, JValue::Null)),
                            ("name", name),
                            ("exitCode", exit.clone()),
                        ]));
                    }
                    drop(st);
                    let mut data = vec![
                        ("id", id.clone()),
                        ("failed", JValue::Bool(status == Some("failed"))),
                        ("exitCode", exit),
                        ("content", summarize_content(update.get("content"))),
                    ];
                    if let Some(size) = size {
                        data.push(("files", JValue::Num(size.files as f64)));
                        if let Some(lines) = size.lines {
                            data.push(("lines", JValue::Num(lines as f64)));
                        }
                    }
                    self.event("tool.completed", JValue::obj(data))?;
                }
            }
            Some("plan") => {
                drop(st);
                let entries: Vec<JValue> = match update.get("entries") {
                    JValue::Arr(e) => e.clone(),
                    _ => Vec::new(),
                };
                let contents: Vec<JValue> = entries
                    .iter()
                    .take(MAX_CODE_PLAN_ENTRIES)
                    .map(|e| nullish_or(e.get("content"), s("")))
                    .collect();
                let (questions, truncated) =
                    bound_code_plan(&contents, entries.len() > MAX_CODE_PLAN_ENTRIES);
                self.event(
                    "plan.proposed",
                    JValue::obj([
                        ("question", JValue::Null),
                        ("subQuestions", questions),
                        ("truncated", JValue::Bool(truncated)),
                    ]),
                )?;
            }
            Some("usage_update") => {
                let reported = [update, update.get("usage"), update.get("_meta")]
                    .into_iter()
                    .map(meta::read_usage)
                    .find(JValue::truthy);
                if let Some(r) = reported {
                    st.reported_usage = r;
                }
                let window = meta::read_context(update);
                if window.truthy() {
                    st.reported_context = window;
                }
            }
            Some(k @ ("agent_message_chunk" | "agent_thought_chunk")) => {
                let thought = k == "agent_thought_chunk";
                if !thought {
                    st.message_chunks += 1;
                    let content = update.get("content");
                    if content.get("type").as_str() == Some("text") {
                        if let Some(text) = content.get("text").as_str().filter(|t| !t.is_empty()) {
                            if st.break_after_tool {
                                self.append_output(&mut st, "\n\n", false)?;
                            }
                            st.break_after_tool = false;
                            let text = text.to_string();
                            self.append_output(&mut st, &text, false)?;
                        }
                    }
                }
                // Thoughts are progress, not stored reasoning.
                self.set_stage(&mut st, if thought { "thinking" } else { "writing" })?;
            }
            _ => {}
        }
        Ok(())
    }

    fn stopped(
        &self,
        mut st: std::sync::MutexGuard<'_, State>,
        hit: (&'static str, String),
    ) -> Result<(), Refusal> {
        let (category, reason) = hit;
        st.policy_stop = Some((category, reason.clone()));
        drop(st);
        self.stop_for_policy(category, &reason);
        Ok(())
    }

    fn emit_output(&self, st: &mut State) -> Result<(), Refusal> {
        if st.output_buffer.is_empty() && (!st.output_truncated || st.truncation_recorded) {
            return Ok(());
        }
        if st.output_events >= MAX_ASSISTANT_OUTPUT_EVENTS {
            return Err(Refusal {
                code: None,
                message: "Assistant output event limit reached".into(),
                data: None,
            });
        }
        let data = JValue::obj([
            ("text", JValue::Str(st.output_buffer.clone())),
            (
                "truncated",
                JValue::Bool(st.output_truncated && !st.truncation_recorded),
            ),
        ]);
        self.event("assistant.output", data)?;
        st.output_events += 1;
        st.output_buffer.clear();
        st.output_buffer_bytes = 0;
        if st.output_truncated {
            st.truncation_recorded = true;
        }
        Ok(())
    }

    fn append_output(&self, st: &mut State, text: &str, last: bool) -> Result<(), Refusal> {
        if st.output_truncated {
            return Ok(());
        }
        let mut source: Vec<char> = Vec::new();
        let mut rest = text.chars().peekable();
        if let Some(high) = st.pending_high.take() {
            // A JS string joins a high surrogate and the low one after it into one character.
            let joined = rest.peek().copied().and_then(|c| {
                let low = wtf16::lone_unit(c).filter(|u| (0xDC00..=0xDFFF).contains(u))?;
                let hi = wtf16::lone_unit(high)?;
                char::from_u32(
                    0x10000 + ((u32::from(hi) - 0xD800) << 10) + (u32::from(low) - 0xDC00),
                )
            });
            match joined {
                Some(c) => {
                    rest.next();
                    source.push(c);
                }
                None => source.push(high),
            }
        }
        source.extend(rest);
        if !last {
            if let Some(&c) = source.last() {
                if wtf16::lone_unit(c).is_some_and(|u| (0xD800..=0xDBFF).contains(&u)) {
                    st.pending_high = Some(c);
                    source.pop();
                }
            }
        }
        for c in source {
            let c = if wtf16::lone_unit(c).is_some() {
                '\u{FFFD}'
            } else {
                c
            };
            let bytes = c.len_utf8();
            if st.output_bytes + bytes > MAX_ASSISTANT_OUTPUT_BYTES {
                st.output_truncated = true;
                self.emit_output(st)?;
                break;
            }
            if st.output_buffer_bytes + bytes > OUTPUT_BATCH_BYTES {
                self.emit_output(st)?;
            }
            st.output_buffer.push(c);
            st.output_buffer_bytes += bytes;
            st.output_bytes += bytes;
            if st.output_buffer_bytes == OUTPUT_BATCH_BYTES {
                self.emit_output(st)?;
            }
        }
        Ok(())
    }

    fn set_stage(&self, st: &mut State, stage: &str) -> Result<(), Refusal> {
        if st.last_stage.as_deref() == Some(stage) {
            st.pending_stage = None;
            return Ok(());
        }
        let at = self.host.now();
        if at - st.last_stage_at < 500.0 {
            st.pending_stage = Some(stage.to_string());
            return Ok(());
        }
        self.event("progress", JValue::obj([("stage", s(stage))]))?;
        st.last_stage = Some(stage.to_string());
        st.last_stage_at = at;
        st.pending_stage = None;
        Ok(())
    }

    /// `flushOutput`: what is buffered goes out, and a stage that was held back.
    pub fn flush_output(&self) -> Result<(), Refusal> {
        let mut st = self.lock();
        self.append_output(&mut st, "", true)?;
        self.emit_output(&mut st)?;
        if let Some(stage) = st.pending_stage.clone() {
            if st.last_stage.as_deref() != Some(stage.as_str()) {
                // Cleared only once it went out, as in Node: a failed append leaves it held back.
                self.event("progress", JValue::obj([("stage", s(&stage))]))?;
            }
        }
        st.pending_stage = None;
        Ok(())
    }

    /// `{ tools, approvals, allowed, refused, denied, workspace, violations? }`.
    pub fn summary(&self) -> JValue {
        let st = self.lock();
        let c = &st.counts;
        let mut out = vec![
            ("tools".to_string(), JValue::Num(c.tools as f64)),
            ("approvals".to_string(), JValue::Num(c.approvals as f64)),
            ("allowed".to_string(), JValue::Num(c.allowed as f64)),
            ("refused".to_string(), JValue::Num(c.refused as f64)),
            ("denied".to_string(), JValue::Num(c.denied as f64)),
            ("workspace".to_string(), s(&self.task.workspace_path)),
        ];
        if let Some(g) = &st.guard {
            out.push(("violations".into(), JValue::Num(g.violations() as f64)));
        }
        JValue::Obj(out)
    }

    /// What the run can say about itself: code-meta.cjs `summarize` over what the harness streamed.
    pub fn meta(&self, agent: &JValue, usage: &JValue) -> JValue {
        let st = self.lock();
        meta::summarize(&JValue::obj([
            ("agent", or(agent, JValue::Obj(Vec::new()))),
            ("usage", or(&st.reported_usage, usage.clone())),
            ("context", st.reported_context.clone()),
            ("exits", JValue::Arr(st.exits.clone())),
            ("messageChunks", JValue::Num(st.message_chunks as f64)),
        ]))
    }
}

fn file_refusal(e: files::FileRefusal) -> Refusal {
    Refusal {
        code: e.code.map(|c| c as f64),
        message: e.message,
        data: None,
    }
}

/// `path.resolve` of an absolute path.
fn normalize(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

fn class_of(name: &str) -> Option<Action> {
    let units: Vec<u16> = name.encode_utf16().collect();
    Action::from_units(&units)
}

/// The action classes a classified call holds (its `actions`, or its one `action`).
fn classes_of(classified: &JValue) -> Vec<Action> {
    let mut classes: Vec<Action> = match classified.get("actions") {
        JValue::Arr(all) => all
            .iter()
            .filter_map(|c| c.as_str().and_then(class_of))
            .collect(),
        _ => Vec::new(),
    };
    if classes.is_empty() {
        classes.extend(classified.get("action").as_str().and_then(class_of));
    }
    classes
}

/// What a call is, by the name the harness gave it (#4089).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Own {
    /// A tool of a connected account (an MCP tool), by the harness's own marker: `mcp_tools`.
    Connected,
    /// One of the agent's own network tools: `network`.
    Web,
    /// One of the agent's own tools that reads files (a directory listing, a search) the harness
    /// reports as kind `other`: a read of what it names.
    Read,
    /// One of the agent's own bookkeeping tools (a to-do list, a sub-task, a skill, a language
    /// server): none of the seven categories.
    Plain,
    /// One of DeepSeek's own file-changing tools (`write`, `edit`, `str_replace_editor`), which it
    /// reports as kind `other`: `edit_workspace`, and whatever its action class says too.
    Edit,
    /// A call of kind `other` nobody can tell: it fails closed and counts as all seven categories
    /// at once (a read, an edit, a command, a network call, a connected tool, ...), so a Never on
    /// any of them stops it without a card and an Ask asks (#4220).
    Unknown,
}

/// DeepSeek's own file-changing tools, which it announces as kind `other`, titled by the tool name,
/// with no path described (`@deepseek-ai/dsh-tool-fs` and `dsh-tool-str-replace-editor` 0.1.7-alpha.2):
/// `edit_workspace`. Only for that harness: another harness that sends one of these names as kind
/// `other` is not known to mean the same thing, so there the name stays [`Own::Unknown`], which counts
/// as every category (#4220).
const DEEPSEEK_EDIT: [&str; 3] = ["write", "edit", "str_replace_editor"];

/// Tools that change files on every harness that has them (none is a shell or a connected tool), so
/// a kind-`other` call with one of these names is `edit_workspace`: a Never on editing stops it, and the
/// backstop finds it too.
const EDIT_ANYWHERE: [&str; 3] = ["apply_patch", "multiedit", "patch"];

/// The agent's own tools that report as kind `other`, by the names the pinned harnesses give them
/// (lower-cased): OpenCode's `todowrite`, `task`, `skill`, `lsp`, `invalid`, ...; Claude Code's
/// `TodoWrite`, `Task`, `ExitPlanMode`, ...; Qwen Code's `agent`, `todo_write`, `save_memory`,
/// `cron_*`, `task_*`, ... (`_meta.toolName`); DeepSeek's `todo_write`, `get_goal`.
const OWN_PLAIN: [&str; 48] = [
    "todowrite",
    "todoread",
    "todo_write",
    "todo_read",
    "task",
    "agent",
    "skill",
    "lsp",
    "invalid",
    "batch",
    "question",
    "ask_user_question",
    "plan_enter",
    "plan_exit",
    "exitplanmode",
    "exit_plan_mode",
    "enter_plan_mode",
    "get_goal",
    "set_goal",
    "save_memory",
    "memory",
    "killshell",
    "bashoutput",
    "slashcommand",
    "cron_create",
    "cron_list",
    "cron_delete",
    "loop_wakeup",
    "create_sub_session",
    "list_agents",
    "task_stop",
    "task_create",
    "task_update",
    "task_list",
    "team_create",
    "team_delete",
    "team_plan_approval",
    "request_shutdown",
    "send_message",
    "structured_output",
    "tool_search",
    "wait_threads",
    "speak_to_user",
    "record_artifact",
    "record_source",
    "artifact",
    "report_findings",
    "update_goal",
];

/// The agent's own network tools that report as kind `other`.
const OWN_WEB: [&str; 7] = [
    "webfetch",
    "websearch",
    "codesearch",
    "web_fetch",
    "web_search",
    "google_web_search",
    "image_gen",
];

/// The agent's own file-reading tools that report as kind `other` (OpenCode's `list`, which it
/// never asks about; the rest for a harness that does not give them a read kind).
const OWN_READ: [&str; 11] = [
    "list",
    "ls",
    "list_directory",
    "glob",
    "grep",
    "grep_search",
    "find",
    "read",
    "read_file",
    "read_many_files",
    "zoom_image",
];

/// The built-in tools whose names OpenCode spells with an underscore. OpenCode names an MCP tool
/// `<server>_<tool>`, with no marker, so any other listed name with an underscore may be a
/// connected tool that happens to share a built-in's name (`task_list`, `read_file`, `web_fetch`):
/// for OpenCode those names are not trusted as built-ins.
const OPENCODE_UNDERSCORED: [&str; 3] = ["plan_enter", "plan_exit", "apply_patch"];

/// The kinds the ACP defines. A call whose kind is missing or none of these is told apart like a
/// call of kind `other`.
const ACP_KINDS: [&str; 9] = [
    "read",
    "edit",
    "delete",
    "move",
    "search",
    "execute",
    "think",
    "fetch",
    "switch_mode",
];

/// The name a harness gave the tool a call is of, and whether the harness itself said it: Qwen
/// Code's `_meta.toolName`, Claude Code's `_meta.claudeCode.toolName` (both filled from the
/// harness's own tool registry, which the model cannot write), else the title the call was
/// announced with (OpenCode titles a bash call by its command, which the model writes).
fn tool_name(call: &JValue) -> (String, bool) {
    let meta = call.get("_meta");
    let from_meta = [meta.get("toolName"), meta.get("claudeCode").get("toolName")]
        .iter()
        .filter_map(|v| v.as_str())
        .map(str::trim)
        .find(|n| !n.is_empty())
        .map(str::to_lowercase);
    match from_meta {
        Some(name) => (name, true),
        None => (
            call.get("title")
                .as_str()
                .map(str::trim)
                .unwrap_or("")
                .to_lowercase(),
            false,
        ),
    }
}

/// What a call is by the name of its tool. A connected account's tool is told by the harness's
/// own marker (`mcp__<server>__<tool>` for Claude Code and Qwen Code, `mcp_...`, or OpenCode's
/// `context7_*`), trusted when the harness said the name (`_meta`) and, for a name read from a
/// title, only for a call of kind `other`, `read` or `search`: a title can be a command the model
/// wrote (`mcp_=1 curl ...`), so a call of any other kind keeps its own classification. Otherwise
/// only a call whose kind is `other`, missing or unrecognised is looked at: the agent's own tools
/// by list (for OpenCode, an underscored name only when it really is a built-in), and any other
/// name is [`Own::Unknown`] (a call that has no name and describes no command too). A call that
/// describes a command and has an unlisted name is left to its action class.
fn own_tool(harness: &str, call: &JValue, classified: &JValue) -> Option<Own> {
    let (name, from_meta) = tool_name(call);
    let kind = call.get("kind").as_str().unwrap_or("");
    let plain_kind = matches!(kind, "other" | "read" | "search");
    if (name.starts_with("mcp_") || name.starts_with("context7_")) && (from_meta || plain_kind) {
        return Some(Own::Connected);
    }
    if ACP_KINDS.contains(&kind) {
        return None;
    }
    let has_command = !classified.get("command").as_str().is_none_or(str::is_empty);
    let shadowed = harness == "opencode"
        && name.contains('_')
        && !OPENCODE_UNDERSCORED.contains(&name.as_str());
    if shadowed {
        Some(Own::Unknown)
    } else if (harness == "deepseek" && DEEPSEEK_EDIT.contains(&name.as_str()))
        || EDIT_ANYWHERE.contains(&name.as_str())
    {
        Some(Own::Edit)
    } else if OWN_PLAIN.contains(&name.as_str()) {
        Some(Own::Plain)
    } else if OWN_WEB.contains(&name.as_str()) {
        Some(Own::Web)
    } else if OWN_READ.contains(&name.as_str()) {
        Some(Own::Read)
    } else if name.is_empty() && has_command {
        None
    } else {
        Some(Own::Unknown)
    }
}

/// Every Code category: what a call nobody can tell counts as.
const ALL_CATEGORIES: [&str; 7] = [
    "read_workspace",
    "edit_workspace",
    "shell",
    "network",
    "read_outside_workspace",
    "mcp_tools",
    "os_actions",
];

/// The Code categories a call falls under (#4089):
/// - a read is `read_outside_workspace` unless every file it names is confirmed inside the
///   workspace (`placed`): a path nobody could place counts as outside, and so does a read that
///   names none (see [`Session::placement`] for what names a file);
/// - by the name of the tool ([`own_tool`]): a connected account's tool is `mcp_tools` (a harness's own `other`-kind
///   connected tool with a `command` field is not a shell command; any other kind adds what it is
///   too), one of the agent's own
///   network tools is `network`, its own file-reading tools are reads, its own file-changing tools
///   are `edit_workspace`, its own bookkeeping tools are nothing, and a call of kind `other` nobody
///   can tell is all seven categories at once;
/// - ACP kind `think` (#4227): `code-actions` maps `think` to `Action::None` (`approval: "never"`,
///   "Read-only."), so `category_for` returns `None`; it is placed in `read_workspace` (the one
///   category whose default is `Always`, so normal thinking stays allowed with no card, while
///   setting reading or every category to `Never` refuses it with no card and stops it in the
///   backstop).
fn categories_of(
    harness: &str,
    tool_call: &JValue,
    classified: &JValue,
    placed: Option<bool>,
) -> Vec<&'static str> {
    let outside = placed != Some(true);
    let mut categories: Vec<&'static str> = Vec::new();
    match own_tool(harness, tool_call, classified) {
        // Connected adds to what the call is otherwise (a read the harness sent as `read` is a read
        // too); only a call of kind `other` is nothing but a connected tool.
        Some(Own::Connected) => {
            categories.push("mcp_tools");
            if tool_call.get("kind").as_str() == Some("other") {
                return categories;
            }
        }
        Some(Own::Web) => return vec!["network"],
        Some(Own::Plain) => return Vec::new(),
        Some(Own::Read) => {
            return vec![policy::category_for(Action::Read, outside).unwrap_or("read_workspace")]
        }
        // An edit is `edit_workspace`. Kind `other` is classed as a command by default, which a file
        // edit is not; it keeps its action classes only when it really carries a command.
        Some(Own::Edit) => {
            categories.push("edit_workspace");
            if classified.get("command").as_str().is_none_or(str::is_empty) {
                return categories;
            }
        }
        // Fail closed (#4220): nobody can say what the call does, so it counts as everything.
        Some(Own::Unknown) => categories.extend(ALL_CATEGORIES),
        None => {}
    }
    for class in classes_of(classified) {
        if let Some(category) = policy::category_for(class, outside) {
            if !categories.contains(&category) {
                categories.push(category);
            }
        }
    }
    // #4227: `think` maps to `Action::None` (`category_for` -> `None`), leaving `categories` empty;
    // put it under `read_workspace` so Never refuses it (and default Always allows it with no card).
    if tool_call.get("kind").as_str() == Some("think") && !categories.contains(&"read_workspace") {
        categories.push("read_workspace");
    }
    categories
}

/// The input fields a harness puts a file in.
const PATH_FIELDS: [&str; 9] = [
    "path",
    "file_path",
    "filePath",
    "filepath",
    "absolute_path",
    "absolutePath",
    "directory",
    "dir",
    "root",
];

/// The fixed directory a glob starts in: what precedes its first wildcard, up to the last `/`.
/// What a glob library can expand to somewhere outside counts as `/`: `~`, a `..` segment anywhere,
/// and a brace alternative that starts with `/`, `~` or `..` (`{/etc,src}/*`). A relative pattern is
/// the workspace's.
fn glob_root(pattern: &str) -> Option<String> {
    let escapes =
        |part: &str| part.starts_with('/') || part.starts_with('~') || part.starts_with("..");
    if pattern.starts_with('~') || pattern.split('/').any(|part| part == "..") {
        return Some("/".into());
    }
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        let inner = rest.get(open + 1..).unwrap_or("");
        let close = inner.find('}').unwrap_or(inner.len());
        if inner.get(..close).unwrap_or("").split(',').any(escapes) {
            return Some("/".into());
        }
        rest = inner.get(close..).unwrap_or("");
    }
    if !pattern.starts_with('/') {
        return None;
    }
    let fixed = pattern
        .find(['*', '?', '[', '{'])
        .map_or(pattern, |i| pattern.get(..i).unwrap_or(""));
    let root = match fixed.rfind('/') {
        Some(0) | None => "/",
        Some(i) => fixed.get(..i).unwrap_or("/"),
    };
    Some(root.to_owned())
}

/// Every file a call names: its ACP `locations` (already in `classified`), the path fields of its
/// input, and the root of a glob (`glob`, and a `pattern` of a tool that is not a grep).
fn named_paths(call: &JValue, classified: &JValue) -> Vec<JValue> {
    let mut paths: Vec<JValue> = match classified.get("paths") {
        JValue::Arr(p) => p.clone(),
        _ => Vec::new(),
    };
    let mut add = |text: &str| {
        let value = JValue::Str(text.to_owned());
        if !text.is_empty() && !paths.contains(&value) {
            paths.push(value);
        }
    };
    let raw = call.get("rawInput");
    if let JValue::Obj(fields) = raw {
        for (key, value) in fields {
            match (value, key.as_str()) {
                (JValue::Str(text), k) if PATH_FIELDS.contains(&k) => add(text),
                (JValue::Arr(items), "paths") => {
                    for item in items {
                        if let Some(text) = item.as_str() {
                            add(text);
                        }
                    }
                }
                _ => {}
            }
        }
        let title = call.get("title").as_str().unwrap_or("").to_lowercase();
        let grep = title.contains("grep") || title.contains("search");
        for key in ["glob", "pattern"] {
            if key == "pattern" && grep {
                continue;
            }
            if let Some(root) = raw.get(key).as_str().and_then(glob_root) {
                add(&root);
            }
        }
    }
    paths
}

/// The announced call with this update's own fields laid over it.
fn merged_call(st: &State, update: &JValue) -> JValue {
    let stored = key_of(update.get("toolCallId")).and_then(|key| {
        st.calls
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
    });
    let mut merged = match stored {
        Some(JValue::Obj(items)) => items,
        _ => Vec::new(),
    };
    if let JValue::Obj(fields) = update {
        for (k, v) in fields {
            // A harness names a finished call after its result (`median.js`): the name it gave the
            // tool when it announced it stays.
            let named = k == "title" && merged.iter().any(|(m, t)| m == "title" && t.truthy());
            if !v.is_nullish() && k != "sessionUpdate" && !named {
                wtf16::set(&mut merged, k, v.clone());
            }
        }
    }
    JValue::Obj(merged)
}

/// The announced call, merged by id; bounded; the request's own fields win later.
fn known(st: &mut State, update: &JValue) {
    let id = update.get("toolCallId");
    if !id.truthy() {
        return;
    }
    // An object or array id is a Map key of its own that nothing can ever name again: it takes a
    // place (and can push the oldest announcement out) but is never found.
    let key = key_of(id).unwrap_or_else(|| {
        st.unnamed += 1;
        format!("\u{0}object {}", st.unnamed)
    });
    let fields: Vec<(String, JValue)> = match update {
        JValue::Obj(items) => items
            .iter()
            .filter(|(k, v)| !v.is_nullish() && k != "sessionUpdate")
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let at = st.calls.iter().position(|(k, _)| *k == key);
    if at.is_none() && st.calls.len() >= MAX_KNOWN_CALLS && !st.calls.is_empty() {
        st.calls.remove(0);
    }
    match st.calls.iter_mut().find(|(k, _)| *k == key) {
        Some((_, v)) => {
            let mut merged = match v {
                JValue::Obj(items) => items.clone(),
                _ => Vec::new(),
            };
            for (k, val) in fields {
                wtf16::set(&mut merged, &k, val);
            }
            *v = JValue::Obj(merged);
        }
        None => {
            let mut merged = Vec::new();
            for (k, val) in fields {
                wtf16::set(&mut merged, &k, val);
            }
            st.calls.push((key, JValue::Obj(merged)));
        }
    }
}

/// Delete and git push never get a standing approval.
fn can_stand(action: &str) -> bool {
    action != "delete" && action != "git_push"
}

/// The first change only, its texts cut without a word: what older pages and journals read.
/// [`changes_of`] has all of them.
fn diff_of(tool_call: &JValue) -> JValue {
    let JValue::Arr(blocks) = tool_call.get("content") else {
        return JValue::Null;
    };
    blocks
        .iter()
        .find(|b| b.truthy() && b.get("type").as_str() == Some("diff") && b.get("path").truthy())
        .map_or(JValue::Null, |b| {
            JValue::obj([
                ("path", b.get("path").clone()),
                ("oldText", clip(b.get("oldText"))),
                ("newText", clip(b.get("newText"))),
            ])
        })
}

fn summarize_content(content: &JValue) -> JValue {
    let JValue::Arr(blocks) = content else {
        return JValue::Null;
    };
    let texts: Vec<String> = blocks
        .iter()
        .filter_map(|b| {
            b.truthy()
                .then(|| b.get("text").as_str().map(str::to_string))
                .flatten()
        })
        .filter(|t| !t.is_empty())
        .collect();
    let joined = clip(&JValue::Str(texts.join("\n")));
    or(&joined, JValue::Null)
}
