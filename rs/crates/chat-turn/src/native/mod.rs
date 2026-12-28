//! The native continuation of a prepared turn: chat.cjs from the hand-off to the title (lines
//! ~1766-2632), for the turns core hands off (rust-chat-native.cjs `refusal`).
//!
//! In order: the model's lease, the runtime context limit (loading the model when it is not loaded),
//! the context fit with the saved summary ([`context`]); the template's tools check and the route
//! notes; the rounds, each with its budget check and continuation compaction, its request with
//! reasoning effort and thinking cap, its stream with the idle limit and the forced answer after a cut,
//! and the empty stream's fallback ([`stream`]); after each round, Node's decisions in Node's order (the
//! announced-action retry, the final-answer round's calls not run, the tool calls through
//! [`crate::gate`], the decline pause, the final-answer round); the close (`telemetry` complete,
//! `done`) and the title. What a turn keeps when it ends is [`crate::after`]. A project turn's
//! instruction skills ([`crate::skills`]) are checked at each round's start, while a round streams
//! (at most once a second), around each call and at the close; the first round scrubs the history.
//! A revocation ends the reply with one `skill_revoked` error.
//!
//! Named differences from Node, each documented where it is decided:
//! - waiting for the model's lease shows no queue position (the admission latch answers once granted);
//! - a summary or fallback reply that is not JSON reports a fixed sentence, not V8's parse message (both
//!   go through the provider-error classifier);
//! - frames `js_json::wtf16` cannot parse (numbers past f64, nesting past its limit) are skipped, where
//!   `JSON.parse` would read them;
//! - `CONTEXT_LOG` round logs are not written; the step-supervision decision is not asked (a turn with
//!   it on is not handed off);
//! - a non-streaming fallback reply whose tool call names a non-string `function.name` keeps it as its
//!   text; Node keeps the raw value, so its `tool` event carries it and the call is refused as unchecked
//!   (tool-exchange.cjs CHECK_FAULT).

mod context;
mod stream;
pub mod text;

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use chat_template_caps::markup::Guard;
use js_json::JValue;

use crate::cap::remaining_cap;
use crate::effort::Rejected;
use crate::egress::Egress;
use crate::gate::{
    Call, Outcome, ParallelPreflight, PreparedParallel, RecentWrites, RefusedParallel, Tools,
};
use crate::host::Host;
use crate::js;
use crate::parallel::{self, ParallelConfig, ParallelOutcome, Segment};
use crate::prepared::Prepared;
use crate::round::{Exchange, Round, Slot};
use crate::skills::Skills;
use crate::sse::Utf8Stream;
use crate::stages::Stages;
use crate::taint::Taint;
use crate::title::{self, AskFacts, AttemptCounter};
use context::Fit;
use stream::{RepetitionSource, StreamEnd};
pub use text::*;

/// State the executor keeps per process, as Node keeps it per module (see rust-chat-native.cjs).
#[derive(Debug)]
pub struct Process {
    pub rejected: Mutex<Rejected>,
    pub recent_writes: RecentWrites,
    loads: Mutex<HashMap<String, Vec<f64>>>,
    /// The chats preparing context now (chat-context.cjs `busy`).
    preparing: Mutex<HashSet<String>>,
    /// Title requests per chat (#1785).
    titles: Mutex<AttemptCounter>,
    /// Bounded concurrency and per-call timeout configuration for read-only tool batches.
    parallel: ParallelConfig,
}

impl Default for Process {
    fn default() -> Self {
        Process {
            rejected: Mutex::default(),
            recent_writes: RecentWrites::default(),
            loads: Mutex::default(),
            preparing: Mutex::default(),
            titles: Mutex::new(AttemptCounter::new(title::MAX_ATTEMPTS, title::MAX_CHATS)),
            parallel: ParallelConfig::default(),
        }
    }
}

impl Process {
    /// Override the parallel tool-call execution settings for this process.
    #[must_use]
    pub fn with_parallel(mut self, parallel: ParallelConfig) -> Self {
        self.parallel = parallel;
        self
    }

    /// Current parallel tool-call execution settings.
    #[must_use]
    pub fn parallel_config(&self) -> ParallelConfig {
        self.parallel
    }
    /// chat-context.cjs `expectedLoadSeconds`: the median of the last five loads, at least 1 s.
    fn expected_load_seconds(&self, model: &str) -> Option<f64> {
        let loads = self.loads.lock().ok()?;
        let mut list = loads.get(model)?.clone();
        if list.is_empty() {
            return None;
        }
        list.sort_by(f64::total_cmp);
        let mid = list.get(list.len() / 2).copied()?;
        Some((mid / 1000.0).round().max(1.0))
    }

    fn record_load(&self, model: &str, ms: f64) {
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        if let Ok(mut loads) = self.loads.lock() {
            let list = loads.entry(model.to_string()).or_default();
            list.push(ms);
            let excess = list.len().saturating_sub(5);
            list.drain(..excess);
        }
    }
}

/// The helpers of chat.cjs's rounds that live in their own modules.
pub struct Helpers<'a> {
    /// search-query.cjs `cleanSearchArgs`.
    pub clean_search_args: &'a (dyn Fn(&str, &str) -> String + Sync),
    /// announced-action.cjs `announcesToolAction` and `ANNOUNCED_NOTE`.
    pub announces_tool_action: &'a (dyn Fn(&str) -> bool + Sync),
    pub announced_note: &'a str,
    /// tool-result-reduce.cjs `reduceToolResult(result, { maxChars }).text`.
    pub reduce_tool_result: &'a (dyn Fn(&str, usize) -> String + Sync),
    /// final-answer.cjs `sourceLinks`, `fallbackText` and `FINAL_ANSWER_NOTE`.
    pub source_links: &'a (dyn Fn(&str) -> Vec<String> + Sync),
    pub fallback_text: &'a (dyn Fn(&[String]) -> String + Sync),
    pub final_answer_note: &'a str,
    /// The tool result cap for the model's copy (index.cjs TOOL_RESULT_CAP).
    pub tool_result_cap: usize,
}

/// How the turn ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    /// `done` was sent (and the title, when one came).
    Done,
    /// The stream ended on an `error` with nothing after it.
    Error,
    /// The client went away; nothing more is written.
    Left,
}

/// One native turn while it runs.
pub(crate) struct Turn<'a, H: Host> {
    host: &'a H,
    process: &'a Process,
    helpers: &'a Helpers<'a>,
    p: &'a Prepared,
    lease: Vec<(String, String)>,
    exchange: Exchange,
    decoder: Utf8Stream,
    /// chat.cjs `exchangeKey`, drawn before the lease as there.
    exchange_key: String,
    /// The turn's instruction skills (#272, #546).
    skills: &'a Skills,
    /// #3570: the stages' milliseconds, logged as one line when the turn ends.
    stages: Stages,
    /// #844: an external row's or a cloud route's egress gate.
    egress: Option<&'a Egress>,
    /// #948: the current round's answer text through the tool-call check (a round that offers no tools).
    markup: Option<Guard>,
    /// Opt-in `NOEVIA_PREFIX_LINEAGE_LOG=1` observational tracker (`None` when OFF or on any Diary turn).
    pub(crate) prefix_lineage: Option<crate::prefix_lineage::PrefixLineageTracker>,
}

/// What index.cjs writes when a turn's handler throws after the stream began (a state file that cannot
/// be saved mid-turn): the reply ends here, with no `done`.
pub const FAILED_TEXT: &str = "The request could not be completed. Please retry.";

/// Runs the rest of a prepared turn that carries no `egress` facts (the default row, a plain provider row).
pub async fn run<H: Host>(
    host: &H,
    process: &Process,
    helpers: &Helpers<'_>,
    p: &Prepared,
) -> Ended {
    run_gated(host, process, helpers, p, None).await
}

/// Runs the rest of a prepared turn with the egress gate the front built for it (#844 PR-B). The frame's `egress`
/// facts and `egress` must agree: a frame naming egress run without a gate, a gate for a frame that names none, or a
/// gate built from no catalogue (`known_tools` empty) ends the turn with the failure text before anything is asked
/// of the engine (P02, fail closed).
pub async fn run_gated<H: Host>(
    host: &H,
    process: &Process,
    helpers: &Helpers<'_>,
    p: &Prepared,
    egress: Option<&Egress>,
) -> Ended {
    let agreed = match (&p.egress, egress) {
        (None, None) => true,
        (Some(_), Some(e)) => e.turn.ready(),
        _ => false,
    };
    if !agreed {
        host.emit(&event("error", vec![("text", js::s(FAILED_TEXT))]));
        host.release_lease();
        return Ended::Error;
    }
    let skills = Skills::new(p);
    let mut t = Turn {
        host,
        process,
        helpers,
        p,
        lease: Vec::new(),
        exchange: Exchange::new(p.model.clone(), p.started_at, true),
        decoder: Utf8Stream::new(),
        exchange_key: host.uuid(),
        skills: &skills,
        stages: Stages::default(),
        egress,
        markup: None,
        prefix_lineage: None,
    };
    let ended = match t.prepare().await {
        // chat.cjs: a compaction-only turn ends after its meter, with no round and no title.
        Ok(_) if p.compact_only => {
            host.emit(&event("done", vec![("model", js::s(p.model.clone()))]));
            Ended::Done
        }
        Ok(fit) => t.rounds(fit).await,
        Err(ended) => ended,
    };
    if let Some(first) = t.exchange.first_token_ms {
        t.stages.add("first", first);
    }
    if let Some(line) = t.stages.line() {
        host.stage_log(&line);
    }
    host.release_lease();
    ended
}

/// Keep suppressed tool-call arguments syntactically valid JSON objects so strict chat
/// templates never reject the replayed assistant turn.
fn sanitized_suppressed_args(c: &Slot) -> &str {
    if c.too_large || c.args.is_empty() {
        return "{}";
    }
    match js_json::wtf16::parse(&c.args) {
        Ok(JValue::Obj(_)) => c.args.as_str(),
        _ => "{}",
    }
}

/// #3570: a tool whose name says it searches or extracts (the same rule as the "Searching" status).
fn searches_or_extracts(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("search") || name.contains("extract")
}

/// `Math.max(...keys) + 1` of a round's calls.
fn next_offset(calls: &[(f64, Slot)]) -> f64 {
    calls
        .iter()
        .map(|(k, _)| *k)
        .fold(f64::NEG_INFINITY, |a, b| {
            if a.is_nan() || b.is_nan() {
                f64::NAN
            } else {
                a.max(b)
            }
        })
        + 1.0
}

/// Assign unique tool-call IDs across all calls in a round (preserving the first real occurrence,
/// substituting missing, oversized, or duplicate IDs with `call-<i>` / `call-<i>-<k>`).
fn assign_unique_tool_ids(calls: &mut [(f64, Slot)]) {
    let mut used: HashSet<String> = calls
        .iter()
        .filter(|(_, c)| !c.id_made)
        .map(|(_, c)| js::stringify(&c.id))
        .collect();
    let mut seen = HashSet::new();
    for (i, c) in calls.iter_mut() {
        let key = js::stringify(&c.id);
        if !c.id_made && seen.insert(key) {
            continue;
        }
        let base = format!("call-{}", crate::round::number_text(*i));
        let mut id = base.clone();
        let mut k = 2;
        while used.contains(&js::stringify(&js::s(id.clone()))) {
            id = format!("{base}-{k}");
            k += 1;
        }
        used.insert(js::stringify(&js::s(id.clone())));
        c.id = js::s(id);
    }
}

/// step-supervision.cjs `VERIFY`: the note a `verify` answer adds before the next round.
const SUPERVISE_VERIFY: &str = "Check the preceding tool results against the user request before continuing. Identify missing evidence and uncertainty. Do not assume a failed tool succeeded.";

/// What step-supervision.cjs `decide` reads of the round's messages: the last 8 tool and assistant messages, each
/// as `{role, content}` with a text content cut to 1500 UTF-16 units (anything else as '').
fn supervisor_outputs(messages: &[JValue]) -> Vec<JValue> {
    let picked: Vec<&JValue> = messages
        .iter()
        .filter(|m| matches!(m.get("role").as_str(), Some("tool" | "assistant")))
        .collect();
    let skip = picked.len().saturating_sub(8);
    picked
        .into_iter()
        .skip(skip)
        .map(|m| {
            js::obj([
                ("role", m.get("role").clone()),
                (
                    "content",
                    js::s(
                        m.get("content")
                            .as_str()
                            .map_or(String::new(), |c| js::slice(c, 1500)),
                    ),
                ),
            ])
        })
        .collect()
}

/// `new Map([...a, ...b])` as a list of pairs: `a`'s keys in order, then `b`'s new ones; `b`'s values win.
fn map_merge(a: &[(String, String)], b: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = a.to_vec();
    for (k, v) in b {
        match out.iter_mut().find(|(n, _)| n == k) {
            Some(slot) => slot.1 = v.clone(),
            None => out.push((k.clone(), v.clone())),
        }
    }
    out
}

/// The rounds' own state, across rounds.
struct Rounds {
    messages: Vec<JValue>,
    /// chat.cjs `activeTools`: the frame's tools, the widened list once `more_tools` ran.
    tools: Vec<JValue>,
    /// `more_tools` ran in this turn (chat.cjs `widened`).
    widened: bool,
    /// render_ui: cards this reply has shown. It keeps one: each replaces the one before, up to [`CARDS_PER_REPLY`].
    cards_shown: u8,
    /// render_ui: cards refused in this reply; the second one ends the offer.
    cards_refused: u8,
    /// #1456 `roundWrote`: a write was about to run in this round's tools.
    round_wrote: bool,
    /// The tool gate's one retry of a missed required tool was spent (chat.cjs `gateRetried`).
    gate_retried: bool,
    /// #3570: the most rounds that may end in a model-chosen tool call before the answer is asked for.
    tool_rounds: i32,
    /// #3570: the gate's prefetch ran but its result was empty.
    prefetch_empty: bool,
    /// #3570: reasoning (UTF-16 units) the earlier rounds of this reply wrote: the thinking budget they used.
    spent_chars: u64,
    /// The gate's prefetch ran: nothing is forced (chat.cjs `forcedTool = null`).
    prefetched: bool,
    /// #948: the template's tool-call markers, read once a round needs them.
    markers: Option<Vec<String>>,
    /// #948: the one extra round after a call written as text was spent.
    markup_retried: bool,
    /// #948: the answer round after a usable prefetch takes the prefetch's exchange as context.
    fold_prefetch: bool,
    /// Opt-in `NOEVIA_STABLE_SYSTEM_PREFIX=1` for this turn (read strictly once per turn).
    stable_system_prefix: bool,
    /// Opt-in `NOEVIA_STABLE_TOOL_SCHEMA=1` for this turn (read strictly once per turn).
    stable_tool_schema: bool,
    /// Opt-in `NOEVIA_TOOL_LOOP_BREAKER=1` state (read strictly once per turn; `None` when OFF or Novie-exempt).
    tool_loop_breaker: Option<crate::tool_loop::ToolLoopBreaker>,
    /// Set once the tool-call loop breaker triggers in this turn.
    loop_broken: Option<crate::tool_loop::LoopBreak>,
    /// Search/extract tool names kept in the prompt prefix after prefetch when `stable_tool_schema` is ON.
    suppressed_search_tools: HashSet<String>,
    /// #740 chat.cjs `reasonerTrace`: the trace of a packet the reasoner handed on, and when (`handedAt`).
    reasoner_trace: Option<(JValue, f64)>,
    /// chat.cjs `nextToolRoutes`: the widened list's routes, applied when the next round starts.
    next_routes: Option<Vec<(String, String)>>,
    /// `roundMessages !== prepared.messages`: the round-0 `context` event is sent when they differ.
    changed: bool,
    tools_off: bool,
    final_pass: bool,
    announced_retried: bool,
    /// #3567: one retry per reply when the model echoes the user's message word for word.
    echo_retried: bool,
    paused: bool,
    applied: Vec<(String, Option<String>)>,
    gathered: Vec<String>,
    continuation: Option<(f64, usize)>,
    /// Owner rule 2026-12-13 §3a-c: set when the turn crossed `T` mid-task inside reserve `R`;
    /// the current step finishes inside `R`, then Save -> Compact runs at step completion.
    overflow_pending_compaction: bool,
    /// Owner rule 2026-12-13 §3d: bounded count of reserve-exhausted checkpoint -> compact -> resume
    /// recoveries performed in this turn.
    overflow_resumes: u8,
    /// chat.cjs `roundHasContent`, `roundContent`, `roundReasoning`: set by the last round that read a stream.
    last: Round,
}

/// The built-in tool that shows a card. The name is reserved: prepare drops any other tool that has it.
pub const RENDER_UI: &str = "render_ui";
/// Whether `t` is the offered `render_ui`.
fn is_card_tool(t: &JValue) -> bool {
    t.get("function").get("name").as_str() == Some(RENDER_UI)
}

/// A model that sent the wrong card may put it right in the same reply, so a later card takes the place of the one before.
const CARDS_PER_REPLY: u8 = 3;
const CARDS_OVER: &str =
    "ERROR: cards are not available for the rest of this reply; answer in text.";

/// Maximum number of reserve-exhausted upstream `ContextFull` checkpoint -> compact -> resume
/// recoveries per turn, preventing any infinite retry loop.
const MAX_OVERFLOW_RESUMES: u8 = 2;
pub const OVERFLOW_EXHAUSTED_TEXT: &str =
    "This conversation is too long to continue here. Start a new chat; your earlier messages are kept.";

/// True when an upstream status/body signals context or KV-cache exhaustion (covering both
/// `provider_error::Kind::ContextFull` and engine wordings like "exceeds the available context size"
/// or "kv cache is full").
fn is_context_overflow_error(status: u16, detail: &str) -> bool {
    if provider_error::classify(u32::from(status), detail).kind == provider_error::Kind::ContextFull
    {
        return true;
    }
    let lower = detail.to_ascii_lowercase();
    (lower.contains("exceed") && lower.contains("context"))
        || lower.contains("kv cache is full")
        || lower.contains("cache is full")
        || lower.contains("cache-full")
}

impl<H: Host> Turn<'_, H> {
    fn context_event(meter: JValue) -> JValue {
        let mut context = vec![("type".to_string(), js::s("context"))];
        if let JValue::Obj(items) = meter {
            context.extend(items);
        }
        JValue::Obj(context)
    }

    /// The round's budget, its continuation compaction, and the meter saved (and sent).
    /// `Err(true)`: the turn ends at once (no close); `Err(false)`: the round loop ends (the close follows).
    async fn budget(&self, s: &mut Rounds, fit: &Fit, round: i32) -> Result<(), bool> {
        let host = self.host;
        let p = self.p;
        let id = context::context_id(p.context_id.as_deref(), None);
        let tools = JValue::Arr(s.tools.clone());
        let policy = context_fit::CompactionPolicy::for_hard_ctx(fit.limit);
        let mut budget = context_fit::measure(&s.messages, &tools, fit.limit);
        let mut compacted = false;
        if policy.in_reserve_zone(budget.used) {
            // Owner rule 2026-12-13 §3(a): crossed T mid-task while still inside reserve R.
            // Let the current step finish inside R without cutting off, truncating, or erroring;
            // run Save -> Compact to ~0.5*T once the step completes.
            s.overflow_pending_compaction = true;
        } else if policy.reserve_exhausted(budget.used) {
            // Owner rule 2026-12-13 §3(d): reserve R ran out before the step could finish.
            // Checkpoint -> compact to ~0.5*T in deterministic prefix order -> resume the same step.
            #[allow(clippy::cast_possible_truncation)]
            let now_i = host.now_ms() as i64;
            let summarize = |summary: String, older: Vec<JValue>, max_tokens: u64| {
                self.summarize(summary, older, max_tokens)
            };
            let before_compact = |cp: context_fit::CompactionCheckpoint| {
                let id_ref = id.clone();
                async move {
                    let _ = host.save_compaction_checkpoint(&id_ref, &cp).await;
                    Ok(())
                }
            };
            if let Ok(c) = context_fit::compact_overflow(
                &s.messages,
                &tools,
                fit.limit,
                "reserve_exhausted",
                None,
                now_i,
                before_compact,
                summarize,
                &mut |text: &str, status_id: &str| {
                    host.emit(&status(text, status_id, None));
                },
            )
            .await
            {
                s.messages = c.messages;
                s.changed = true;
                s.overflow_pending_compaction = false;
                budget = c.meter;
                compacted = c.compacted;
                if compacted {
                    let now = host.now_ms();
                    let mut m = meter_json(&budget, &p.model, &fit.limit_source, now);
                    s.continuation = Some((now, c.state.covered));
                    js::set(&mut m, "historyCount", js::count(fit.history_count));
                    js::set(&mut m, "compactedAt", js::n(now));
                    js::set(&mut m, "covered", js::count(c.state.covered));
                    host.emit(&Self::context_event(m));
                }
            }
        }
        let mut snapshot = host.read_state(&id);
        if !snapshot.is_object() {
            snapshot = JValue::Obj(Vec::new());
        }
        let mut meter = meter_json(&budget, &p.model, &fit.limit_source, host.now_ms());
        js::set(&mut meter, "historyCount", js::count(fit.history_count));
        let compacted_at = match s.continuation {
            Some((t, _)) => js::n(t),
            None => fit.compacted_at.map_or(JValue::Null, js::n),
        };
        js::set(&mut meter, "compactedAt", compacted_at);
        js::set(
            &mut meter,
            "covered",
            js::count(s.continuation.map_or(fit.covered, |(_, c)| c)),
        );
        js::set(&mut snapshot, "meter", meter.clone());
        if host.save_state(&id, &snapshot).is_err() {
            host.emit(&event("error", vec![("text", js::s(FAILED_TEXT))]));
            return Err(true);
        }
        if !compacted && (round > 0 || s.changed) {
            host.emit(&Self::context_event(meter));
        }
        Ok(())
    }

    /// Owner rule 2026-12-13 §3(d): when the engine signals context exhaustion mid-step,
    /// checkpoint -> compact to ~0.5*T (with tighter ceiling + extractive fallback) -> save state
    /// so the caller resumes the exact same step without emitting a context-full error.
    async fn recover_overflow_and_resume(&self, s: &mut Rounds, fit: &Fit, reason: &str) -> bool {
        let host = self.host;
        let p = self.p;
        if host.left() {
            return false;
        }
        let id = context::context_id(p.context_id.as_deref(), None);
        let tools = JValue::Arr(s.tools.clone());
        let policy = context_fit::CompactionPolicy::for_hard_ctx(fit.limit);
        #[allow(clippy::cast_possible_truncation)]
        let now_i = host.now_ms() as i64;
        let summarize = |summary: String, older: Vec<JValue>, max_tokens: u64| {
            self.summarize(summary, older, max_tokens)
        };
        let before_compact = |cp: context_fit::CompactionCheckpoint| {
            let id_ref = id.clone();
            async move {
                let _ = host.save_compaction_checkpoint(&id_ref, &cp).await;
                Ok(())
            }
        };
        let Ok(c) = context_fit::compact_overflow_with_ceiling(
            &s.messages,
            &tools,
            fit.limit,
            reason,
            None,
            now_i,
            Some(policy.target),
            before_compact,
            summarize,
            &mut |text: &str, status_id: &str| {
                host.emit(&status(text, status_id, None));
            },
        )
        .await
        else {
            return false;
        };
        if !c.compacted && c.messages == s.messages {
            return false;
        }
        let now = host.now_ms();
        s.messages = c.messages;
        s.changed = true;
        s.overflow_pending_compaction = false;
        s.continuation = Some((now, c.state.covered));
        let mut snapshot = host.read_state(&id);
        if !snapshot.is_object() {
            snapshot = JValue::Obj(Vec::new());
        }
        let mut m = meter_json(&c.meter, &p.model, &fit.limit_source, now);
        js::set(&mut m, "historyCount", js::count(fit.history_count));
        js::set(&mut m, "compactedAt", js::n(now));
        js::set(&mut m, "covered", js::count(c.state.covered));
        if let Some(sum) = c.state.summary.as_ref() {
            if c.state.covered > 0 {
                js::set(&mut snapshot, "summary", js::s(sum.clone()));
                js::set(&mut snapshot, "covered", js::count(c.state.covered));
                if let Some(pref) = c.state.prefix.as_ref() {
                    js::set(&mut snapshot, "prefix", js::s(pref.clone()));
                }
                js::set(&mut snapshot, "compactedAt", js::n(now));
            }
        }
        js::set(&mut snapshot, "meter", m.clone());
        let _ = host.save_state(&id, &snapshot);
        host.emit(&Self::context_event(m));
        true
    }

    /// Owner rule 2026-12-13 §3(b)+(c): after a step finishes inside reserve `R`,
    /// run the save/checkpoint hook BEFORE compacting to ~0.5*T in deterministic prefix order,
    /// then persist the compacted summary and meter for subsequent turns.
    async fn run_post_step_compaction(&self, s: &mut Rounds, fit: &Fit) {
        let host = self.host;
        let p = self.p;
        if host.left() {
            return;
        }
        let id = context::context_id(p.context_id.as_deref(), None);
        let tools = JValue::Arr(s.tools.clone());
        let mut post_messages = s.messages.clone();
        if s.last.has_content && js::has_text(&s.last.content) {
            post_messages.push(js::obj([
                ("role", js::s("assistant")),
                ("content", js::s(s.last.content.clone())),
            ]));
        }
        #[allow(clippy::cast_possible_truncation)]
        let now_i = host.now_ms() as i64;
        let summarize = |summary: String, older: Vec<JValue>, max_tokens: u64| {
            self.summarize(summary, older, max_tokens)
        };
        let before_compact = |cp: context_fit::CompactionCheckpoint| {
            let id_ref = id.clone();
            async move {
                let _ = host.save_compaction_checkpoint(&id_ref, &cp).await;
                Ok(())
            }
        };
        let Ok(c) = context_fit::compact_overflow(
            &post_messages,
            &tools,
            fit.limit,
            "post_step_overflow",
            None,
            now_i,
            before_compact,
            summarize,
            &mut |text: &str, status_id: &str| {
                host.emit(&status(text, status_id, None));
            },
        )
        .await
        else {
            return;
        };
        let now = host.now_ms();
        s.messages = c.messages;
        s.overflow_pending_compaction = false;
        let mut snapshot = host.read_state(&id);
        if !snapshot.is_object() {
            snapshot = JValue::Obj(Vec::new());
        }
        if let Some(sum) = c.state.summary.as_ref() {
            if c.state.covered > 0 {
                js::set(&mut snapshot, "summary", js::s(sum.clone()));
                js::set(&mut snapshot, "covered", js::count(c.state.covered));
                if let Some(pref) = c.state.prefix.as_ref() {
                    js::set(&mut snapshot, "prefix", js::s(pref.clone()));
                }
                js::set(&mut snapshot, "compactedAt", js::n(now));
            }
        }
        let mut m = meter_json(&c.meter, &p.model, &fit.limit_source, now);
        let history_count = fit.history_count + usize::from(s.last.has_content);
        js::set(&mut m, "historyCount", js::count(history_count));
        js::set(
            &mut m,
            "compactedAt",
            if c.compacted {
                js::n(now)
            } else {
                JValue::Null
            },
        );
        js::set(&mut m, "covered", js::count(c.state.covered));
        js::set(&mut snapshot, "meter", m.clone());
        let _ = host.save_state(&id, &snapshot);
        host.emit(&Self::context_event(m));
    }

    /// chat.cjs `forceChoice(round)`: the tool gate's required tool, on the first model turn only (and its one
    /// retry), while the tools are offered and include it.
    fn forced(&self, s: &Rounds, round: i32) -> Option<String> {
        let tool = self.p.gate_tool.as_deref()?;
        (!s.prefetched
            && !s.tools_off
            && !s.echo_retried
            && round == 0
            && s.tools
                .iter()
                .any(|t| t.get("function").get("name").as_str() == Some(tool)))
        .then(|| tool.to_string())
    }

    /// The round's request body (chat.cjs 2025), narrowed to the gate's required tool when forced (#3567).
    fn body_for(&self, s: &Rounds, fit: &Fit, round: i32) -> JValue {
        let mut body = self.body(s, fit);
        if !s.final_pass {
            if let Some(tool) = self.forced(s, round) {
                narrow_to_forced(&s.tools, &tool, &mut body);
                if s.stable_tool_schema {
                    if let JValue::Arr(narrowed) = body.get("tools") {
                        let stabilized = crate::prompt_prefix::stabilize_tools(narrowed);
                        js::set(&mut body, "tools", JValue::Arr(stabilized));
                    }
                }
            }
        }
        crate::identity::sync_capability_in_body(&mut body);
        body
    }

    /// The round's request body (chat.cjs 2025).
    fn body(&self, s: &Rounds, fit: &Fit) -> JValue {
        let p = self.p;
        let mut body = js::obj([
            ("model", js::s(p.model.clone())),
            ("max_tokens", num(fit.max_tokens)),
            ("messages", JValue::Arr(s.messages.clone())),
            ("stream", JValue::Bool(true)),
            (
                "stream_options",
                js::obj([("include_usage", JValue::Bool(true))]),
            ),
        ]);
        if let JValue::Obj(params) = &p.sampling {
            for (k, v) in params {
                js::set(&mut body, k, v.clone());
            }
        }
        if p.thinking_off {
            js::set(
                &mut body,
                "chat_template_kwargs",
                js::obj([("enable_thinking", JValue::Bool(false))]),
            );
        }
        apply_loop(p, &mut body);
        let rt = crate::prompt_prefix::round_tool_fields(
            &s.tools,
            s.tools_off,
            s.final_pass,
            None,
            s.stable_tool_schema,
        );
        if rt.set_tools {
            js::set(&mut body, "tools", JValue::Arr(rt.outgoing_tools));
            if rt.tool_choice_none {
                js::set(&mut body, "tool_choice", js::s("none"));
            }
        }
        crate::identity::sync_capability_in_body(&mut body);
        body
    }

    /// #3570: a write or action tool is on offer (the project's writes and edits among the offered tools).
    fn offers_writes(&self, s: &Rounds) -> bool {
        s.tools.iter().any(|t| {
            t.get("function").get("name").as_str().is_some_and(|n| {
                self.p.writes.iter().any(|w| w == n) || self.p.edit_tools.iter().any(|w| w == n)
            })
        })
    }

    /// chat.cjs `requestTools().tools`.
    fn offers_tools(&self, s: &Rounds) -> bool {
        !s.tools_off && !s.tools.is_empty()
    }

    /// Whether a tool that does something is on offer: the card only draws in the reply, so a turn that has nothing else
    /// is answered as one without tools.
    fn offers_actions(&self, s: &Rounds) -> bool {
        self.offers_tools(s) && s.tools.iter().any(|t| !(self.p.genui && is_card_tool(t)))
    }

    /// Enforce the combined depth/node budget across the current turn state (`messages`, `tools`,
    /// and `sampling` incl. `tool_choice`). On any violation, latch BOTH stability flags OFF for
    /// the remainder of the turn so no later round can re-enable stabilization.
    fn enforce_prefix_bounds(&self, s: &mut Rounds) -> bool {
        if !s.stable_system_prefix && !s.stable_tool_schema {
            return false;
        }
        let ok = crate::prompt_prefix::request_within_bounds(&[
            s.messages.as_slice(),
            s.tools.as_slice(),
            std::slice::from_ref(&self.p.sampling),
        ]);
        if !ok {
            s.stable_system_prefix = false;
            s.stable_tool_schema = false;
        }
        ok
    }

    async fn rounds(&mut self, fit: Fit) -> Ended {
        let host = self.host;
        let p = self.p;
        // #3570: everything before the first model step: admission, the route decision, the context.
        self.stages
            .add("prepare", host.now_ms() - self.exchange.started_ms);
        // #3570: one thinking budget for the whole reply; each round asks for what the earlier rounds left.
        let reply_cap = (!p.thinking_off)
            .then(|| context_fit::thinking::thinking_cap(&p.effort, fit.max_tokens));
        // Single fail-closed entry gate: if any part of `messages`, `tools`, `sampling`
        // (which may carry `tool_choice`), or `widen.tools` exceeds `MAX_CANONICAL_DEPTH` or the
        // shared `MAX_REQUEST_NODES` budget, both stability flags fail closed to exact flags-OFF
        // behaviour for this turn.
        let raw_stable_system_prefix = host.stable_system_prefix() && !p.stable_prefix_gated_off;
        let raw_stable_tool_schema = host.stable_tool_schema() && !p.stable_prefix_gated_off;
        let widen_tools = p.widen.as_ref().map_or(&[][..], |w| w.tools.as_slice());
        let prefix_within_bounds = (!raw_stable_system_prefix && !raw_stable_tool_schema)
            || crate::prompt_prefix::request_within_bounds(&[
                fit.messages.as_slice(),
                p.tools.as_slice(),
                std::slice::from_ref(&p.sampling),
                widen_tools,
            ]);
        let stable_system_prefix = raw_stable_system_prefix && prefix_within_bounds;
        let stable_tool_schema = raw_stable_tool_schema && prefix_within_bounds;
        let novie_exempt = host.novie_exempt()
            || p.novie_exempt
            || crate::tool_loop::is_novie_turn_metadata(p.space_id.as_deref(), p.role.as_deref());
        let tool_loop_breaker = (host.tool_loop_breaker() && !novie_exempt)
            .then(crate::tool_loop::ToolLoopBreaker::new);
        self.prefix_lineage = if host.prefix_lineage_log()
            && !crate::prefix_lineage::is_diary_prepared(p)
            && !crate::prefix_lineage::messages_contain_diary_tool(&p.messages)
            && !crate::prefix_lineage::messages_contain_diary_tool(&fit.messages)
        {
            let mut used_diary = false;
            let mut checked: [&str; 4] = ["", "", "", ""];
            let mut n_checked = 0usize;
            for candidate in [
                p.chat_id.as_deref(),
                p.chat_key.as_deref(),
                p.context_id.as_deref(),
                (!p.title.chat_id.is_empty()).then_some(p.title.chat_id.as_str()),
            ]
            .into_iter()
            .flatten()
            {
                if candidate.is_empty()
                    || checked
                        .get(..n_checked)
                        .is_some_and(|seen| seen.contains(&candidate))
                {
                    continue;
                }
                if let Some(slot) = checked.get_mut(n_checked) {
                    *slot = candidate;
                    n_checked += 1;
                }
                if host.chat_used_diary(candidate).await {
                    used_diary = true;
                    break;
                }
            }
            (!used_diary).then(crate::prefix_lineage::PrefixLineageTracker::new)
        } else {
            None
        };
        let initial_tools = if stable_tool_schema {
            crate::prompt_prefix::stabilize_tools(&p.tools)
        } else {
            p.tools.clone()
        };
        let mut s = Rounds {
            messages: fit.messages.clone(),
            tools: initial_tools,
            widened: false,
            cards_shown: 0,
            cards_refused: 0,
            round_wrote: false,
            gate_retried: false,
            spent_chars: 0,
            tool_rounds: 3,
            prefetch_empty: false,
            prefetched: false,
            markers: None,
            markup_retried: false,
            fold_prefetch: false,
            stable_system_prefix,
            stable_tool_schema,
            tool_loop_breaker,
            loop_broken: None,
            suppressed_search_tools: HashSet::new(),
            reasoner_trace: None,
            next_routes: None,
            changed: false,
            tools_off: false,
            final_pass: false,
            announced_retried: false,
            echo_retried: false,
            paused: false,
            applied: Vec::new(),
            gathered: Vec::new(),
            continuation: None,
            overflow_pending_compaction: false,
            overflow_resumes: 0,
            last: Round::new(host.now_ms()),
        };
        if p.template_gate && !p.tools.is_empty() && !host.template_allows_tools(&p.model).await {
            s.tools_off = true;
            host.emit(&event("warning", vec![("text", js::s(TOOLS_OFF_NOTICE))]));
            s.messages = with_system_note(&s.messages, TOOLS_OFF_MODEL_NOTE);
            s.changed = true;
        }
        // #844 chat.cjs `:2176`: an ungranted cloud route whose private tools were taken off is told so.
        let mut turn_notes: Vec<String> = Vec::new();
        if let Some(note) = self.egress.and_then(|e| e.turn.system_note()) {
            turn_notes.push(note.to_string());
        }
        if !s.tools_off && !p.route_note.is_empty() {
            turn_notes.push(p.route_note.clone());
        }
        if !turn_notes.is_empty() {
            if s.stable_system_prefix && !p.compact_only {
                let (placed, attached) = crate::prompt_prefix::attach_dynamic_context(
                    &s.messages,
                    &turn_notes,
                    Some(&p.message),
                );
                if attached {
                    s.messages = placed;
                } else {
                    // Distinguish a legitimate fallback (no trailing user message) from a tripped
                    // bound check; only a tripped bound latches both flags OFF for the turn.
                    let _ = self.enforce_prefix_bounds(&mut s);
                    for note in &turn_notes {
                        s.messages = with_system_note(&s.messages, note);
                    }
                }
            } else {
                for note in &turn_notes {
                    s.messages = with_system_note(&s.messages, note);
                }
            }
            s.changed = true;
        }
        let names = |list: &[String]| list.iter().cloned().collect::<HashSet<String>>();
        // chat.cjs `allowedToolNames`: the offered names before a narrowed list's more_tools (appended after it,
        // last; it never runs as a tool).
        let mut allowed: Vec<String> = p
            .tools
            .iter()
            .filter_map(|t| t.get("function").get("name").as_str().map(str::to_string))
            .collect();
        // render_ui never runs as a tool: it is answered in `run_single_call` and has no route, policy or approval.
        if p.genui {
            allowed.retain(|n| n != RENDER_UI);
        }
        if p.widen.is_some() && allowed.last().map(String::as_str) == Some("more_tools") {
            allowed.pop();
        }
        let mut gate = Tools::new(
            allowed,
            names(&p.writes),
            names(&p.public),
            names(&p.automatic_only_writes),
            p.routes.clone(),
            (
                p.chat_id.clone(),
                p.chat_key.clone(),
                p.grant_scope.clone(),
                p.grant_holder.clone(),
                names(&p.recent_writes),
            ),
            p.project_id.clone(),
            self.exchange_key.clone(),
            p.decline_ends_reply,
            &self.process.recent_writes,
            self.helpers.reduce_tool_result,
            self.helpers.source_links,
            self.helpers.tool_result_cap,
        );
        gate.edit_tools = names(&p.edit_tools);
        gate.once_tools = names(&p.once_tools);
        // #769: the untrusted text this exchange has put in front of the model, for the write check.
        gate.provenance = p.provenance.then(Taint::new);
        gate.skills = Some(self.skills);
        gate.egress = self.egress;
        // Opt-in NOEVIA_WEB_DEDUP_GUARD=1: fresh turn-local web-results-only guard, dropped when
        // this turn finishes. Fail closed on EVERY Diary signal: recovery journal, Diary space,
        // Diary project, Diary chat id, or prior Diary usage on this chat (`host.chat_used_diary`).
        // Short-circuits before calling `host.chat_used_diary` when the flag is OFF so flags-OFF
        // turns make zero extra host calls.
        let enable_web_dedup = if host.web_dedup_guard() && !crate::web_dedup::is_diary_prepared(p)
        {
            let mut diary_used = false;
            let mut checked: Vec<&str> = Vec::with_capacity(3);
            for cid in [
                p.chat_id.as_deref(),
                p.chat_key.as_deref(),
                Some(p.title.chat_id.as_str()),
            ]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            {
                if !checked.contains(&cid) {
                    checked.push(cid);
                    if host.chat_used_diary(cid).await {
                        diary_used = true;
                        break;
                    }
                }
            }
            !diary_used
        } else {
            false
        };
        gate.web_dedup = enable_web_dedup.then(crate::web_dedup::WebDedupGuard::new);
        // The tool gate's prefetch: the decided read runs before the model; when it cannot, the tool is required instead.
        if let (Some(tool), Some(args)) = (p.gate_tool.as_deref(), p.gate_prefetch.as_ref()) {
            if self.prefetch(&mut s, &mut gate, tool, args).await {
                s.prefetched = true;
            } else {
                host.gate_record("prefetch.failed", tool);
            }
            // #3570: the prefetch already ran the search. With a usable result the model answers from it: no
            // tools are offered and no model-chosen search or extract round follows (the round that would
            // write one is the answer). With nothing, or an error, it gets one tool round, then the answer.
            // Only for the gate's search or extract tools: any other read (a file, a calendar) is followed by
            // whatever the person asked next. And a turn that offers a write or action tool keeps its action
            // round: the search and extract tools are taken away, the rest is offered as before.
            if host.answer_from_prefetch() && searches_or_extracts(tool) {
                let writes = self.offers_writes(&s);
                if s.prefetched && !s.prefetch_empty {
                    if writes {
                        let _ = self.enforce_prefix_bounds(&mut s);
                        if s.stable_tool_schema {
                            for t in &s.tools {
                                if let Some(n) = t.get("function").get("name").as_str() {
                                    if searches_or_extracts(n) {
                                        s.suppressed_search_tools.insert(n.to_string());
                                    }
                                }
                            }
                        } else {
                            s.tools.retain(|t| {
                                !t.get("function")
                                    .get("name")
                                    .as_str()
                                    .is_some_and(searches_or_extracts)
                            });
                        }
                        s.tool_rounds = 2;
                    } else {
                        s.final_pass = true;
                        // #948: the answer round offers no tools, so the prefetch is not shown to the model as a
                        // call it made: a template renders that call in its own markup, which invites one more
                        // that no parser reads. The result goes with the person's message instead (after round 0's
                        // skill scrub, which reads the conversation as the prefetch left it).
                        s.fold_prefetch = true;
                    }
                    self.stages.add("rounds.skipped", 3.0);
                } else if !writes {
                    s.tool_rounds = 1;
                    self.stages.add("rounds.skipped", 2.0);
                }
            }
        }
        let mut round: i32 = 0;
        loop {
            // #844: a held tool result never goes on to the cloud model (chat.cjs's loop condition `!cloudHold`).
            // #4108: allow the single #948 markup_cut retry on round 4 when round 3's final_pass emitted raw tool markup.
            let round_limit = if s.final_pass {
                if s.markup_retried {
                    5
                } else {
                    4
                }
            } else {
                3
            };
            if round >= round_limit || host.left() || gate.held().is_some() {
                break;
            }
            // chat.cjs: `new Map([...toolRoutes, ...nextToolRoutes])` (the widened list's routes win from here).
            if let Some(next) = s.next_routes.take() {
                gate.routes = map_merge(&gate.routes, &next);
            }
            s.round_wrote = false;
            // A loaded skill was disabled or changed: no further model round (#272).
            if self.skills.revoked(host).await {
                break;
            }
            // #546: a skill disabled while the turn was prepared is taken out of the earlier turns too.
            if round == 0 {
                match self.skills.scrub(host, &mut s.messages).await {
                    Some((changed, warning)) => {
                        s.changed |= changed;
                        if let Some(w) = warning {
                            host.emit(&event("warning", vec![("text", js::s(w))]));
                        }
                    }
                    None => return self.failed_end(),
                }
                if std::mem::take(&mut s.fold_prefetch) {
                    fold_prefetch(&mut s.messages);
                    s.changed = true;
                }
            }
            match self.budget(&mut s, &fit, round).await {
                Ok(()) => {}
                Err(true) => return Ended::Error,
                Err(false) => break,
            }
            // chat.cjs: the round's messages join the taint store after the meter, before the request.
            if let Some(taint) = gate.provenance.as_mut() {
                taint.ingest(&s.messages);
            }
            // Re-check the combined request budget (`messages` + `tools` + `sampling`) at every
            // round entry so post-round growth can never leave stabilization active over budget.
            let _ = self.enforce_prefix_bounds(&mut s);
            let mut body = self.body_for(&s, &fit, round);
            // #3867: a later round states the time again, at the very end of the request, so everything before it stays
            // byte-identical to the round before.
            if round > 0 {
                if let Some(note) = host.round_time_note(p.time_zone.as_deref()) {
                    append_time_note(&mut body, &note);
                }
            }
            // #3570: this round's share of the reply's thinking budget.
            let cap = remaining_cap(reply_cap, s.spent_chars);
            // chat.cjs takes the round's start before its request (the prefill sample's clock).
            let started = host.now_ms();
            let offered = !s.final_pass && self.offers_tools(&s);
            let unreachable = |e: &str| {
                event(
                    "error",
                    vec![(
                        "text",
                        js::s(format!("{} unreachable: {e}", p.provider_label)),
                    )],
                )
            };
            let mut answer = match self
                .request_round(&body, &p.effort, cap, true, None, self.first_byte_ms())
                .await
            {
                Ok(a) => a,
                Err(e) => {
                    if !host.left() {
                        host.emit(&unreachable(&e));
                        return Ended::Error;
                    }
                    return Ended::Left;
                }
            };
            // #1002: the engine refused the tools for the model's template: once more without them.
            if offered
                && p.template_gate
                && answer.status >= 400
                && answer
                    .detail
                    .as_deref()
                    .is_some_and(|d| tools_refused(answer.status, d))
            {
                s.tools_off = true;
                host.emit(&event("warning", vec![("text", js::s(TOOLS_RETRY_NOTICE))]));
                let _ = self.enforce_prefix_bounds(&mut s);
                let stripped_route = if s.stable_system_prefix {
                    crate::prompt_prefix::strip_dynamic_part(
                        &s.messages,
                        &p.route_note,
                        Some(&p.message),
                    )
                } else {
                    without_system_note(&s.messages, &p.route_note)
                };
                s.messages = with_system_note(&stripped_route, TOOLS_OFF_MODEL_NOTE);
                s.changed = true;
                body = self.body(&s, &fit);
                answer = match self
                    .request_round(&body, &p.effort, cap, true, None, self.first_byte_ms())
                    .await
                {
                    Ok(a) => a,
                    Err(e) => {
                        if !host.left() {
                            host.emit(&unreachable(&e));
                            return Ended::Error;
                        }
                        return Ended::Left;
                    }
                };
                // #1015: remembered only when dropping the tools is what fixed it.
                if (200..300).contains(&answer.status) {
                    host.mark_tools_unsupported(&p.model);
                }
            }
            // If an upstream provider rejects `tool_choice: "none"` on `final_pass` with HTTP 400
            // (not context overflow), retry once without `tools`/`tool_choice` so the turn can
            // finish gracefully instead of returning `Ended::Error` (markup guard stays armed).
            if s.final_pass
                && s.stable_tool_schema
                && answer.status == 400
                && body.get("tool_choice").as_str() == Some("none")
                && !answer
                    .detail
                    .as_deref()
                    .is_some_and(|d| is_context_overflow_error(answer.status, d))
            {
                if crate::prompt_prefix::check_value_bounds(
                    &body,
                    crate::prompt_prefix::MAX_CANONICAL_DEPTH + 4,
                    crate::prompt_prefix::MAX_REQUEST_NODES,
                )
                .is_err()
                {
                    s.stable_system_prefix = false;
                    s.stable_tool_schema = false;
                } else {
                    let mut legacy_body = body.clone();
                    js::remove(&mut legacy_body, "tools");
                    js::remove(&mut legacy_body, "tool_choice");
                    crate::identity::sync_capability_in_body(&mut legacy_body);
                    let retry = match self
                        .request_round(
                            &legacy_body,
                            &p.effort,
                            cap,
                            true,
                            None,
                            self.first_byte_ms(),
                        )
                        .await
                    {
                        Ok(a) => a,
                        Err(e) => {
                            if !host.left() {
                                host.emit(&unreachable(&e));
                                return Ended::Error;
                            }
                            return Ended::Left;
                        }
                    };
                    if (200..300).contains(&retry.status) {
                        body = legacy_body;
                        answer = retry;
                    }
                }
            }
            // #948: a round that offers no tools has no call parser at the engine; once the conversation holds tools
            // or a call, a call the model writes anyway comes back as text and goes through the check.
            self.markup = None;
            if (!offers_any(&body) || s.final_pass)
                && (!p.tools.is_empty() || holds_calls(&s.messages) || s.markup_retried)
            {
                if s.markers.is_none() {
                    s.markers = Some(host.tool_call_markers(&p.model).await);
                }
                self.markup = Some(Guard::new(s.markers.clone().unwrap_or_default()));
            }
            let Some(stream_body) = answer.body.take() else {
                let detail = answer.detail.clone().unwrap_or_default();
                let is_overflow = is_context_overflow_error(answer.status, &detail);
                if is_overflow
                    && s.overflow_resumes < MAX_OVERFLOW_RESUMES
                    && self
                        .recover_overflow_and_resume(&mut s, &fit, "reserve_exhausted_upstream")
                        .await
                {
                    s.overflow_resumes += 1;
                    continue;
                }
                if is_overflow && s.overflow_resumes >= MAX_OVERFLOW_RESUMES {
                    host.emit(&event(
                        "error",
                        vec![("text", js::s(OVERFLOW_EXHAUSTED_TEXT))],
                    ));
                } else {
                    host.emit(
                        &provider_failure(answer.status, &answer.headers, &detail, false)
                            .into_event(),
                    );
                }
                return Ended::Error;
            };
            let mut current = Round::new(started);
            match self
                .read_stream(
                    stream_body,
                    &answer.built,
                    &mut current,
                    &mut s.markers,
                    s.markup_retried,
                )
                .await
            {
                StreamEnd::Done => {}
                // A skills bridge without an answer: the turn ends there (skills.rs).
                StreamEnd::Revoked if self.skills.failed() => return self.failed_end(),
                // Cut off by a revoked skill: what was shown stays, the calls streamed so far are not run.
                StreamEnd::Revoked => {
                    self.settle_markup(&mut current);
                    for (i, slot) in &current.tool_calls {
                        host.emit(&event(
                            "tool_result",
                            vec![
                                ("index", js::n(self.exchange.tool_offset + i)),
                                ("name", js::s(slot.name.clone())),
                                ("text", js::s(self.skills.not_run(&slot.name))),
                            ],
                        ));
                    }
                    s.last = current;
                    break;
                }
                // Cut off by the repetition guard (#4031): trim repeated tail, settle markup, mark any
                // streamed tool calls notRun so they never execute, emit a terminal repetition_loop
                // error (so detached/Diary turns are not saved as complete and no title is generated),
                // and return Ended::Error without running retries/needs_final or close().
                StreamEnd::Repetition(source) => {
                    self.settle_markup(&mut current);
                    let source_tag = match source {
                        RepetitionSource::Content => {
                            current.content =
                                crate::repetition::trim_repeated_content_tail(&current.content);
                            current.has_content = js::has_text(&current.content);
                            "content"
                        }
                        RepetitionSource::Reasoning => "reasoning",
                    };
                    for (i, slot) in &current.tool_calls {
                        host.emit(&event(
                            "tool_result",
                            vec![
                                ("index", js::n(self.exchange.tool_offset + i)),
                                ("name", js::s(slot.name.clone())),
                                (
                                    "text",
                                    js::s(
                                        "Not run: the reply stopped because it started repeating.",
                                    ),
                                ),
                                ("notRun", JValue::Bool(true)),
                            ],
                        ));
                    }
                    let mut fields = vec![
                        ("text", js::s(REPETITION_STOP_WARNING)),
                        ("code", js::s("repetition_loop")),
                        ("repetitionSource", js::s(source_tag)),
                    ];
                    if source == RepetitionSource::Content {
                        fields.push(("trimmedContent", js::s(current.content.clone())));
                    }
                    host.emit(&event("error", fields));
                    return Ended::Error;
                }
                StreamEnd::EndTurn => return Ended::Error,
                StreamEnd::Left => return Ended::Left,
                StreamEnd::Failed(text) => {
                    let is_overflow =
                        text == CONTEXT_FULL_TEXT || is_context_overflow_error(400, &text);
                    if !current.saw_anything
                        && is_overflow
                        && s.overflow_resumes < MAX_OVERFLOW_RESUMES
                        && self
                            .recover_overflow_and_resume(&mut s, &fit, "reserve_exhausted_stream")
                            .await
                    {
                        s.overflow_resumes += 1;
                        continue;
                    }
                    self.settle_markup(&mut current);
                    let notice = if !current.saw_anything
                        && is_overflow
                        && s.overflow_resumes >= MAX_OVERFLOW_RESUMES
                    {
                        OVERFLOW_EXHAUSTED_TEXT.to_owned()
                    } else {
                        text
                    };
                    host.emit(&event("error", vec![("text", js::s(notice))]));
                    return Ended::Error;
                }
            }
            if !current.saw_anything && !current.finish_reason_length {
                // #4031 r3: match chat.cjs:2686 — never re-attach tools on a final_pass fallback.
                // #4108: if an empty forced answer armed self.markup on a round whose fallback
                // re-offers tools, disarm it so fallback is not guarded while tools are active.
                let forced = (!s.final_pass).then(|| self.forced(&s, round)).flatten();
                let _ = self.enforce_prefix_bounds(&mut s);
                let fb_rt = crate::prompt_prefix::round_tool_fields(
                    &s.tools,
                    s.tools_off,
                    s.final_pass,
                    forced.as_deref(),
                    s.stable_tool_schema,
                );
                let fallback_tools = fb_rt.set_tools.then_some(fb_rt.outgoing_tools.as_slice());
                if !s.final_pass && fallback_tools.is_some() {
                    self.markup = None;
                }
                if self
                    .fallback(
                        &body,
                        cap,
                        fallback_tools,
                        fb_rt.tool_choice_none,
                        fb_rt.forced_tool.as_deref(),
                        &mut current,
                    )
                    .await
                {
                    return Ended::Error;
                }
            }
            let markup_cut = self.settle_markup(&mut current);
            // #3570: what this round thought comes off the reply's budget; and where its time went.
            s.spent_chars = s.spent_chars.saturating_add(current.budget_reasoning_chars);
            if let Some(first) = current.first_token_ms {
                self.stages.add(&format!("round{round}.first"), first);
            }
            self.stages
                .add(&format!("round{round}"), host.now_ms() - started);
            // #948: a call written as text is never the answer. Once per reply the answer is asked for again (what
            // was shown before the call becomes narration); a second one leaves the reply to the close's note.
            if markup_cut && !s.markup_retried && !host.left() {
                s.markup_retried = true;
                if js::has_text(&current.content) {
                    host.emit(&event(
                        "preamble",
                        vec![("text", js::s(current.content.clone()))],
                    ));
                }
                // #4146: only mention tool results / citations when a tool exchange or prefetch
                // actually ran; on a round-0 forced answer (thinking cap or reasoning repetition)
                // before any tool ran, ask for a direct plain-text answer instead.
                let had_tool_exchange = s.prefetched
                    || holds_calls(&s.messages)
                    || s.messages
                        .iter()
                        .any(|m| m.get("role").as_str() == Some("tool"));
                // #4108: remove prior assistant(tool_calls) + role:tool messages before retrying
                // the no-tools final pass so the model's chat template does not re-render
                // <tool_call> markup right above the prompt and invite another raw call.
                fold_tool_exchanges(&mut s.messages);
                let retry_note = if had_tool_exchange {
                    self.helpers.final_answer_note
                } else {
                    PLAIN_FINAL_ANSWER_NOTE
                };
                if !ends_with_user_note(&s.messages, retry_note) {
                    with_user_note(&mut s.messages, retry_note);
                }
                s.final_pass = true;
                s.changed = true;
                let mut kept = Round::new(host.now_ms());
                kept.reasoning = current.reasoning.clone();
                s.last = kept;
                round += 1;
                continue;
            }
            // The gate required a tool and the model did not call it (no calls, or only other tools):
            // settle every streamed wrong-tool chip as notRun so wrong tools never execute, retry round 0
            // once (streamed text becomes narration), and record gate.miss if the retry misses too (#3567).
            if let Some(tool) = self.forced(&s, round) {
                let called_required = current
                    .tool_calls
                    .iter()
                    .any(|(_, slot)| slot.name == tool && !slot.too_large);
                if !called_required && current.saw_anything && !host.left() {
                    if !current.tool_calls.is_empty() {
                        for (i, slot) in &current.tool_calls {
                            host.emit(&event(
                                "tool_result",
                                vec![
                                    ("index", js::n(self.exchange.tool_offset + i)),
                                    ("name", js::s(slot.name.clone())),
                                    (
                                        "text",
                                        js::s(format!("Not run: {tool} must be called first.")),
                                    ),
                                    ("notRun", JValue::Bool(true)),
                                ],
                            ));
                        }
                        self.exchange.tool_offset += next_offset(&current.tool_calls);
                        current.tool_calls.clear();
                    }
                    if !s.gate_retried {
                        s.gate_retried = true;
                        host.gate_record("gate.retry", &tool);
                        if js::has_text(&current.content) {
                            host.emit(&event(
                                "preamble",
                                vec![("text", js::s(current.content.clone()))],
                            ));
                        }
                        // chat.cjs clears the round's content (not its reasoning) and runs the round again.
                        let mut kept = Round::new(host.now_ms());
                        kept.reasoning = current.reasoning.clone();
                        s.last = kept;
                        continue;
                    }
                    host.gate_record("gate.miss", &tool);
                }
            }
            // #1552: tools on offer, no call, and the reply ends on announcing one: one more try.
            if self.forced(&s, round).is_none()
                && current.tool_calls.is_empty()
                && current.saw_anything
                && !s.announced_retried
                && round < s.tool_rounds - 1
                && self.offers_actions(&s)
                && !host.left()
                && (self.helpers.announces_tool_action)(&current.content)
            {
                s.announced_retried = true;
                host.emit(&event(
                    "preamble",
                    vec![("text", js::s(current.content.clone()))],
                ));
                s.messages.push(js::obj([
                    ("role", js::s("assistant")),
                    ("content", js::s(current.content.clone())),
                ]));
                s.messages.push(js::obj([
                    ("role", js::s("user")),
                    ("content", js::s(self.helpers.announced_note)),
                ]));
                s.changed = true;
                s.last = Round::new(host.now_ms());
                continue;
            }
            // #1693: the final-answer round offers no tools; a call it writes anyway is not run.
            if s.final_pass && !current.tool_calls.is_empty() {
                for (i, slot) in &current.tool_calls {
                    host.emit(&event(
                        "tool_result",
                        vec![
                            ("index", js::n(self.exchange.tool_offset + i)),
                            ("name", js::s(slot.name.clone())),
                            (
                                "text",
                                js::s("Not run: this step only writes the final answer."),
                            ),
                            ("notRun", JValue::Bool(true)),
                        ],
                    ));
                }
                self.exchange.tool_offset += next_offset(&current.tool_calls);
                current.tool_calls.clear();
            }
            // NOEVIA_STABLE_TOOL_SCHEMA: keep search/extract schemas in the prefix after prefetch,
            // but refuse calls to them with unique IDs and monotonic tool_offset (H2 + M3).
            let mut suppressed_entries: Vec<(f64, Slot)> = Vec::new();
            let mut round_max_index: Option<f64> = None;
            let mut tool_ids_assigned = false;
            if !s.final_pass
                && !s.suppressed_search_tools.is_empty()
                && !current.tool_calls.is_empty()
            {
                let max_all = next_offset(&current.tool_calls) - 1.0;
                round_max_index = Some(max_all);
                assign_unique_tool_ids(&mut current.tool_calls);
                tool_ids_assigned = true;
                let mut kept = Vec::with_capacity(current.tool_calls.len());
                for (i, slot) in current.tool_calls.drain(..) {
                    if s.suppressed_search_tools.contains(&slot.name) {
                        host.emit(&event(
                            "tool_result",
                            vec![
                                ("index", js::n(self.exchange.tool_offset + i)),
                                ("name", js::s(slot.name.clone())),
                                ("text", js::s("Not run: search already ran for this turn.")),
                                ("notRun", JValue::Bool(true)),
                            ],
                        ));
                        suppressed_entries.push((i, slot));
                    } else {
                        kept.push((i, slot));
                    }
                }
                current.tool_calls = kept;
                if current.tool_calls.is_empty() && !suppressed_entries.is_empty() {
                    self.exchange.tool_offset += max_all + 1.0;
                    if host.left() {
                        break;
                    }
                    if let Some(first) = current.first_token_ms {
                        self.stages.add(&format!("round{round}.first"), first);
                    }
                    self.stages
                        .add(&format!("round{round}"), host.now_ms() - started);
                    if js::has_text(&current.content) {
                        host.emit(&event(
                            "preamble",
                            vec![("text", js::s(current.content.clone()))],
                        ));
                    }
                    let refusal_note = "Not run: search already ran for this turn. Answer using the prefetch result or proceed with write tools.";
                    let suppressed_tcs: Vec<JValue> = suppressed_entries
                        .iter()
                        .map(|(_, c)| {
                            let args = sanitized_suppressed_args(c);
                            js::obj([
                                ("id", c.id.clone()),
                                ("type", js::s("function")),
                                (
                                    "function",
                                    js::obj([
                                        ("name", js::s(c.name.clone())),
                                        ("arguments", js::s(args.to_string())),
                                    ]),
                                ),
                            ])
                        })
                        .collect();
                    s.messages.push(js::obj([
                        ("role", js::s("assistant")),
                        ("content", JValue::Null),
                        ("tool_calls", JValue::Arr(suppressed_tcs)),
                    ]));
                    for (_, c) in &suppressed_entries {
                        s.messages.push(js::obj([
                            ("role", js::s("tool")),
                            ("tool_call_id", c.id.clone()),
                            ("content", js::s(refusal_note)),
                        ]));
                    }
                    s.changed = true;
                    current.has_content = false;
                    current.content.clear();
                    current.reasoning.clear();
                    if round >= s.tool_rounds - 1 {
                        s.final_pass = true;
                        s.messages.push(js::obj([
                            ("role", js::s("user")),
                            ("content", js::s(self.helpers.final_answer_note)),
                        ]));
                    }
                    s.last = current;
                    round += 1;
                    continue;
                }
            }
            // #3567: never return a reply that repeats the user's message word for word (seen on
            // Auto after a decision-model timeout). Move the echoed stream into narration, ask once
            // for a direct answer, and if the retry still echoes, replace it with a plain retry notice.
            if current.tool_calls.is_empty()
                && current.saw_anything
                && !host.left()
                && crate::echo::is_user_message_echo(&current.content, &p.message)
            {
                host.emit(&event(
                    "preamble",
                    vec![("text", js::s(current.content.clone()))],
                ));
                if !s.echo_retried {
                    s.echo_retried = true;
                    with_user_note(&mut s.messages, crate::echo::ECHO_RETRY_NOTE);
                    s.changed = true;
                    s.last = Round::new(host.now_ms());
                    continue;
                }
                let note = crate::echo::ECHO_FALLBACK_NOTE.to_string();
                host.emit(&event("delta", vec![("text", js::s(note.clone()))]));
                current.content = note;
                current.has_content = true;
                s.last = current;
                break;
            }
            let calls = current.tool_calls.len();
            if calls > 0 {
                self.run_calls(
                    &mut gate,
                    &mut current,
                    &mut s,
                    &suppressed_entries,
                    tool_ids_assigned,
                )
                .await;
                let offset_step = match round_max_index {
                    Some(prev) => prev.max(next_offset(&current.tool_calls) - 1.0) + 1.0,
                    None => next_offset(&current.tool_calls),
                };
                self.exchange.tool_offset += offset_step;
                if self.skills.failed() && !host.left() {
                    return self.failed_end();
                }
            }
            // The gate names a declined write only when its decline ends the reply (#666, #2968).
            if !gate.declined.is_empty() && !self.skills.is_revoked() {
                s.paused = true;
                self.not_approved("declined", &gate.declined, s.applied.len());
                s.last = current;
                break;
            }
            if !gate.unanswered.is_empty() && !self.skills.is_revoked() {
                s.paused = true;
                self.not_approved("unanswered", &gate.unanswered, s.applied.len());
                s.last = current;
                break;
            }
            if !gate.withdrawn.is_empty() && !self.skills.is_revoked() {
                s.paused = true;
                self.not_approved("withdrawn", &gate.withdrawn, s.applied.len());
                s.last = current;
                break;
            }
            // #779 F2 (#844): a held tool result never goes on to the cloud model: no further round, no final pass.
            if gate.held().is_some() {
                s.last = current;
                break;
            }
            // Opt-in tool-call loop breaker (NOEVIA_TOOL_LOOP_BREAKER=1, never active for Novie):
            // transition immediately to the no-tools final pass with concise guidance instead of burning more rounds.
            if let Some(lb) = s.loop_broken {
                if !s.final_pass && !host.left() && !self.skills.is_revoked() {
                    s.final_pass = true;
                    let note =
                        format!("{}\n\n{}", lb.guidance_note(), self.helpers.final_answer_note);
                    with_user_note(&mut s.messages, &note);
                    s.changed = true;
                    current.has_content = false;
                    current.content.clear();
                    s.last = current;
                    round += 1;
                    continue;
                }
            }
            let needs_final = if calls > 0 {
                round >= s.tool_rounds - 1
            } else {
                round > 0 && !current.has_content
            };
            if !s.final_pass && !host.left() && needs_final {
                s.final_pass = true;
                s.messages.push(js::obj([
                    ("role", js::s("user")),
                    ("content", js::s(self.helpers.final_answer_note)),
                ]));
                current.has_content = false;
                current.content.clear();
                s.last = current;
                round += 1;
                continue;
            }
            s.last = current;
            if s.final_pass || round == s.tool_rounds - 1 || calls == 0 {
                break;
            }
            if p.supervise {
                // A skill revoked in this round's tools: no supervisor call (the close reports it). A client gone:
                // chat.cjs's supervisor answers at once without asking (its signal is aborted), and the loop ends.
                if self.skills.is_revoked() || host.left() {
                    break;
                }
                // chat.cjs superviseNextStep after the round's tools: a check note, or the reply paused. The flag is
                // the cut's (named difference: supervision turned on while the turn runs starts with the next turn).
                let outputs = supervisor_outputs(&s.messages);
                let goal = js::slice(&p.message, 1500);
                match host
                    .supervise(round, &outputs, &goal, s.round_wrote)
                    .await
                    .as_str()
                {
                    "verify" => {
                        s.messages.push(js::obj([
                            ("role", js::s("user")),
                            ("content", js::s(SUPERVISE_VERIFY)),
                        ]));
                        s.changed = true;
                    }
                    "escalate" => {
                        s.paused = true;
                        let n = s.applied.len();
                        let text = if n > 0 {
                            let saved = if n == 1 {
                                "1 change was".to_string()
                            } else {
                                format!("{n} changes were")
                            };
                            format!("{saved} saved. Step checks paused this reply before any further steps.")
                        } else {
                            "Step checks paused this reply before any further steps. Nothing was changed."
                                .to_string()
                        };
                        host.emit(&event(
                            "paused",
                            vec![
                                ("reason", js::s("supervision")),
                                ("applied", js::count(n)),
                                ("text", js::s(text)),
                            ],
                        ));
                        break;
                    }
                    _ => {}
                }
            }
            round += 1;
        }
        if host.left() {
            return Ended::Left;
        }
        if self.skills.failed() {
            return self.failed_end();
        }
        // Any check that saw a loaded skill revoked ends the reply with one error; nothing after it ran.
        if self.skills.is_revoked() {
            host.emit(&event(
                "error",
                vec![
                    ("code", js::s("skill_revoked")),
                    ("text", js::s(self.skills.text())),
                ],
            ));
            return Ended::Error;
        }
        // #844 chat.cjs `:2870`: a held result ends the reply paused (no fallback note, no title).
        if let Some(flag) = gate.held() {
            if !s.paused {
                s.paused = true;
                host.emit(&event(
                    "paused",
                    vec![
                        ("reason", js::s("sensitive-tool-result")),
                        ("flag", js::s(flag)),
                        ("applied", js::count(s.applied.len())),
                        ("text", js::s(crate::egress::HELD_TEXT)),
                    ],
                ));
            }
        }
        if s.overflow_pending_compaction && !host.left() {
            self.run_post_step_compaction(&mut s, &fit).await;
        }
        self.close(&s).await
    }

    /// #948: the round's checked answer text ends: what was held and is no call goes out, and a round that wrote a
    /// call as text keeps only what was shown before it. True when a call was cut.
    fn settle_markup(&mut self, round: &mut Round) -> bool {
        let Some(mut guard) = self.markup.take() else {
            return false;
        };
        let tail = guard.finish();
        if !tail.is_empty() {
            self.host.emit(&event("delta", vec![("text", js::s(tail))]));
        }
        if !guard.cut() {
            return false;
        }
        round.content = guard.shown().to_string();
        round.has_content = js::has_text(&round.content);
        true
    }

    /// The turn ends with index.cjs's failure text (a skills bridge gave no answer, skills.rs).
    fn failed_end(&self) -> Ended {
        self.host
            .emit(&event("error", vec![("text", js::s(FAILED_TEXT))]));
        Ended::Error
    }

    /// #666: the person declined a write (`reason` "declined"), or left and nobody answered its card in time
    /// ("unanswered", #2968), or left where the card could not stay open ("withdrawn"); the reply ends with a fixed note (the client words it). `declined` names the writes either way.
    fn not_approved(&self, reason: &str, names: &[String], applied: usize) {
        let mut unique: Vec<String> = Vec::new();
        for n in names {
            if !unique.contains(n) {
                unique.push(n.clone());
            }
        }
        let names = unique.join(", ");
        let text = if applied > 0 {
            let saved = if applied == 1 {
                "1 change was".to_string()
            } else {
                format!("{applied} changes were")
            };
            if reason == "declined" {
                format!("{saved} saved. You declined {names}, so nothing else was changed.")
            } else if reason == "withdrawn" {
                format!("{saved} saved. The page was closed or reloaded before an answer about {names}, so nothing else was changed.")
            } else {
                format!("{saved} saved. Nobody answered in time about {names}, so nothing else was changed.")
            }
        } else if reason == "declined" {
            format!("No change was made: you declined {names}.")
        } else if reason == "withdrawn" {
            format!("No change was made: the page was closed or reloaded before an answer. Not run: {names}.")
        } else {
            format!("No change was made: nobody answered in time about {names}.")
        };
        self.host.emit(&event(
            "paused",
            vec![
                ("reason", js::s(reason)),
                ("applied", js::count(applied)),
                (
                    "declined",
                    JValue::Arr(unique.into_iter().map(js::s).collect()),
                ),
                ("text", js::s(text)),
            ],
        ));
    }

    /// A round's calls: their arguments and ids settled, the narration kept, then each through the gate.
    async fn run_calls(
        &mut self,
        gate: &mut Tools<'_>,
        round: &mut Round,
        s: &mut Rounds,
        suppressed: &[(f64, Slot)],
        tool_ids_assigned: bool,
    ) {
        let host = self.host;
        for (_, slot) in round.tool_calls.iter_mut() {
            slot.args = if slot.too_large {
                "{}".to_string()
            } else {
                crate::gate::clean_schedule_args(
                    &slot.name,
                    &(self.helpers.clean_search_args)(&slot.name, &slot.args),
                )
                .into_owned()
            };
        }
        // Every call needs a unique id: the first real one stays, missing, oversized or repeated ones are made.
        if !tool_ids_assigned {
            assign_unique_tool_ids(&mut round.tool_calls);
        }
        if js::has_text(&round.content) {
            host.emit(&event(
                "preamble",
                vec![("text", js::s(round.content.clone()))],
            ));
            round.has_content = false;
        }
        let mut all_round_calls: Vec<(f64, &Slot, bool)> = round
            .tool_calls
            .iter()
            .map(|(i, c)| (*i, c, false))
            .chain(suppressed.iter().map(|(i, c)| (*i, c, true)))
            .collect();
        if !suppressed.is_empty() {
            all_round_calls.sort_by(|(a, _, _), (b, _, _)| a.total_cmp(b));
        }
        let calls: Vec<JValue> = all_round_calls
            .iter()
            .map(|(_, c, is_suppressed)| {
                let args = if *is_suppressed {
                    sanitized_suppressed_args(c)
                } else {
                    c.args.as_str()
                };
                js::obj([
                    ("id", c.id.clone()),
                    ("type", js::s("function")),
                    (
                        "function",
                        js::obj([
                            ("name", js::s(c.name.clone())),
                            ("arguments", js::s(args.to_string())),
                        ]),
                    ),
                ])
            })
            .collect();
        s.messages.push(js::obj([
            ("role", js::s("assistant")),
            ("content", JValue::Null),
            ("tool_calls", JValue::Arr(calls)),
        ]));
        if !suppressed.is_empty() {
            let refusal_note = "Not run: search already ran for this turn. Answer using the prefetch result or proceed with write tools.";
            for (_, c) in suppressed {
                s.messages.push(js::obj([
                    ("role", js::s("tool")),
                    ("tool_call_id", c.id.clone()),
                    ("content", js::s(refusal_note)),
                ]));
            }
        }
        s.changed = true;
        let round_calls: Vec<Call> = round
            .tool_calls
            .iter()
            .map(|(i, c)| Call {
                index: *i,
                id: c.id.clone(),
                name: c.name.clone(),
                args: c.args.clone(),
                too_large: c.too_large,
            })
            .collect();
        if round_calls
            .iter()
            .any(|c| crate::web_dedup::is_diary_tool(&c.name))
        {
            gate.disable_web_dedup();
        }
        if round_calls.len() <= 1 {
            if let Some(call) = round_calls.first() {
                self.run_single_call(gate, s, call, None).await;
            }
            return;
        }
        let effective_concurrency = if self.skills.has_pending_read_candidates() {
            1
        } else {
            self.process.parallel.max_concurrency
        };
        let segments = parallel::plan_segments(round_calls.len(), effective_concurrency, |idx| {
            let call = round_calls.get(idx)?;
            if call.name == "more_tools" || (self.p.genui && call.name == RENDER_UI) {
                return None;
            }
            gate.parallel_key(host, call)
        });
        for segment in segments {
            if host.left() || self.skills.failed() {
                break;
            }
            match segment {
                Segment::Sequential(idx) => {
                    if let Some(call) = round_calls.get(idx) {
                        self.run_single_call(gate, s, call, None).await;
                    }
                }
                Segment::Parallel(indices) => {
                    self.run_parallel_segment(gate, s, &round_calls, &indices)
                        .await;
                }
            }
        }
    }

    /// Emit a paired `notRun` tool result and `role: "tool"` message for a call skipped after the
    /// tool-call loop breaker triggered earlier in the same round, preserving strict `tool_call_id`
    /// pairing required by chat templates.
    fn skip_loop_broken_call(&self, s: &mut Rounds, call: &Call, lb: crate::tool_loop::LoopBreak) {
        let note = lb.skipped_tool_note();
        self.host.emit(&event(
            "tool_result",
            vec![
                ("index", js::n(self.exchange.tool_offset + call.index)),
                ("name", js::s(call.name.clone())),
                ("text", js::s(note)),
                ("notRun", JValue::Bool(true)),
            ],
        ));
        s.messages.push(js::obj([
            ("role", js::s("tool")),
            ("tool_call_id", call.id.clone()),
            ("content", js::s(note)),
        ]));
    }

    /// Observe an outgoing wire round request for opt-in prefix-stability telemetry
    /// (`NOEVIA_PREFIX_LINEAGE_LOG=1`). Purely observational and fail-closed on Diary turns.
    pub(crate) fn observe_prefix_lineage(&mut self, wire_body: &JValue) {
        observe_prefix_lineage_slot(self.host, &mut self.prefix_lineage, wire_body);
    }

    /// Record one completed tool call in the per-turn loop breaker (when active and not already broken).
    fn observe_tool_loop(
        &self,
        s: &mut Rounds,
        tool_name: &str,
        args_json: &str,
        outcome_kind: crate::tool_loop::OutcomeKind,
        outcome_text: &str,
        mutating: bool,
    ) {
        if s.loop_broken.is_some() {
            return;
        }
        let Some(breaker) = s.tool_loop_breaker.as_mut() else {
            return;
        };
        if let Some(lb) =
            breaker.record_call(tool_name, args_json, outcome_kind, outcome_text, mutating)
        {
            let total_calls = breaker.total_calls();
            s.loop_broken = Some(lb);
            self.host.stage_log(&lb.safe_log_line(total_calls));
        }
    }

    async fn run_single_call(
        &mut self,
        gate: &mut Tools<'_>,
        s: &mut Rounds,
        call: &Call,
        prechecked_policy: Option<String>,
    ) {
        let host = self.host;
        if host.left() {
            return;
        }
        if let Some(lb) = s.loop_broken {
            self.skip_loop_broken_call(s, call, lb);
            return;
        }
        // Roadmap E: the routed list's more_tools widens to the project's whole selection, once.
        if call.name == "more_tools" && !call.too_large {
            if let Some(widen) = &self.p.widen {
                let was_widened = s.widened;
                let reply = self.more_tools(s, gate, widen);
                // chat.cjs `reply.slice(0, 300)`: the client sees the reply's first 300 units, not charged to
                // the reply's tool-result budget (#844 R5: recorded `egress_cloud_more_tools_widens`). The reply
                // is a static tool list with no user data: no cloud hold, as in Node (`continue` before it).
                host.emit(&event(
                    "tool_result",
                    vec![
                        ("index", js::n(self.exchange.tool_offset + call.index)),
                        ("name", js::s(call.name.clone())),
                        ("text", js::s(crate::client_result::head_units(&reply, 300))),
                    ],
                ));
                s.messages.push(js::obj([
                    ("role", js::s("tool")),
                    ("tool_call_id", call.id.clone()),
                    ("content", js::s(reply.clone())),
                ]));
                if !was_widened {
                    if let Some(breaker) = s.tool_loop_breaker.as_mut() {
                        breaker.bump_state_epoch();
                    }
                } else {
                    self.observe_tool_loop(
                        s,
                        &call.name,
                        &call.args,
                        crate::tool_loop::OutcomeKind::Ok,
                        &reply,
                        false,
                    );
                }
                return;
            }
        }
        if self.p.genui && call.name == RENDER_UI {
            let shown_before = s.cards_shown;
            let reply = self.card(s, call);
            s.messages.push(js::obj([
                ("role", js::s("tool")),
                ("tool_call_id", call.id.clone()),
                ("content", js::s(reply.clone())),
            ]));
            if s.cards_shown > shown_before {
                if let Some(breaker) = s.tool_loop_breaker.as_mut() {
                    breaker.bump_state_epoch();
                }
            } else {
                let kind = crate::tool_loop::classify_outcome(&reply, false);
                self.observe_tool_loop(s, &call.name, &call.args, kind, &reply, false);
            }
            return;
        }
        let tool_started = host.now_ms();
        let outcome = gate
            .call_with_policy(host, call, self.exchange.tool_offset, prechecked_policy)
            .await;
        self.stages
            .add(&format!("tool.{}", call.name), host.now_ms() - tool_started);
        self.apply_outcome(gate, s, &call.name, &call.args, outcome)
            .await;
    }

    async fn run_parallel_segment(
        &mut self,
        gate: &mut Tools<'_>,
        s: &mut Rounds,
        round_calls: &[Call],
        indices: &[usize],
    ) {
        enum Stopper {
            Refused(Box<RefusedParallel>),
            Fallback(usize, Option<String>),
        }

        let host = self.host;
        let chunk_limit = self.process.parallel.max_concurrency.max(1);
        let mut pos = 0;
        while pos < indices.len() {
            if host.left() || self.skills.failed() {
                return;
            }
            if let Some(lb) = s.loop_broken {
                if let Some(rest) = indices.get(pos..) {
                    for &call_idx in rest {
                        if let Some(call) = round_calls.get(call_idx) {
                            self.skip_loop_broken_call(s, call, lb);
                        }
                    }
                }
                return;
            }
            let mut ready: Vec<PreparedParallel> = Vec::new();
            let mut providers: Vec<String> = Vec::new();
            let mut stopper: Option<Stopper> = None;
            while ready.len() < chunk_limit {
                let Some(&call_idx) = indices.get(pos) else {
                    break;
                };
                let Some(call) = round_calls.get(call_idx) else {
                    pos += 1;
                    continue;
                };
                // Calls to one web provider run one at a time, so the chunk ends before the next
                // one: its gates are read when it is about to run, not while it waits.
                let provider = gate.provider_key(&call.name);
                if provider.as_ref().is_some_and(|p| providers.contains(p)) {
                    break;
                }
                pos += 1;
                match gate.preflight_parallel(host, call).await {
                    ParallelPreflight::Ready(prep) => {
                        providers.extend(provider);
                        ready.push(*prep);
                    }
                    ParallelPreflight::Refused(refusal) => {
                        stopper = Some(Stopper::Refused(refusal));
                        break;
                    }
                    ParallelPreflight::FallbackSequential(policy) => {
                        stopper = Some(Stopper::Fallback(call_idx, policy));
                        break;
                    }
                }
            }

            let ran_batch = !ready.is_empty();
            if ran_batch {
                let runs = ready.iter().map(|prep| prep.run.clone()).collect();
                let mut batch = parallel::Batch::new(host, runs, self.process.parallel);
                let mut waiting: Vec<Option<PreparedParallel>> =
                    ready.into_iter().map(Some).collect();
                // Each result is committed as soon as it and the calls before it are in; a Stop
                // commits whatever had finished.
                while let Some((slot, parallel_outcome)) = batch.next().await {
                    let Some(prep) = waiting.get_mut(slot).and_then(Option::take) else {
                        continue;
                    };
                    let elapsed_ms = match &parallel_outcome {
                        ParallelOutcome::Completed { elapsed_ms, .. }
                        | ParallelOutcome::TimedOut { elapsed_ms, .. } => *elapsed_ms,
                        ParallelOutcome::Cancelled => 0.0,
                    };
                    let call_name = prep.call.name.clone();
                    let call_args = prep.call.args.clone();
                    self.stages.add(&format!("tool.{call_name}"), elapsed_ms);
                    let outcome = gate.commit_parallel(
                        host,
                        prep,
                        parallel_outcome,
                        self.exchange.tool_offset,
                    );
                    self.apply_outcome(gate, s, &call_name, &call_args, outcome)
                        .await;
                }
                if batch.cancelled() {
                    return;
                }
            }
            if host.left() {
                return;
            }

            match stopper {
                Some(Stopper::Refused(refusal)) => {
                    if let Some(lb) = s.loop_broken {
                        self.skip_loop_broken_call(s, &refusal.call, lb);
                    } else {
                        let (name, args) = (refusal.call.name.clone(), refusal.call.args.clone());
                        self.stages.add(&format!("tool.{name}"), 0.0);
                        let outcome =
                            gate.commit_refusal(host, *refusal, self.exchange.tool_offset);
                        self.apply_outcome(gate, s, &name, &args, outcome).await;
                    }
                }
                Some(Stopper::Fallback(call_idx, policy)) if !self.skills.failed() => {
                    if let Some(call) = round_calls.get(call_idx) {
                        // A policy read before a batch ran may be old by now.
                        let policy = policy.filter(|_| !ran_batch);
                        self.run_single_call(gate, s, call, policy).await;
                    }
                }
                _ => {}
            }
        }
    }

    async fn apply_outcome(
        &mut self,
        gate: &mut Tools<'_>,
        s: &mut Rounds,
        call_name: &str,
        call_args: &str,
        outcome: Outcome,
    ) {
        let host = self.host;
        s.round_wrote |= outcome.wrote;
        host.emit(&outcome.event);
        s.messages.push(outcome.message);
        // #844 chat.cjs `holdForCloud(tc.name, result)` for every result of the round (the rest still run).
        gate.hold(host, call_name, &outcome.result);
        if let Some(result) = &outcome.read {
            self.skills.note_read(host, call_args, result).await;
        }
        if self.skills.failed() {
            return;
        }
        let applied = outcome.applied.is_some();
        if let Some(a) = outcome.applied {
            s.applied.push(a);
        }
        for link in outcome.links {
            if !s.gathered.contains(&link) {
                s.gathered.push(link);
            }
        }
        if self.prefix_lineage.is_some() && crate::prefix_lineage::is_diary_tool_name(call_name) {
            self.prefix_lineage = None;
        }
        if s.tool_loop_breaker.is_some()
            && !self.skills.is_revoked()
            && gate.declined.is_empty()
            && gate.unanswered.is_empty()
            && gate.withdrawn.is_empty()
            && gate.held().is_none()
        {
            let outcome_kind = crate::tool_loop::classify_outcome(
                &outcome.result,
                outcome.read.is_none() || outcome.call_failed,
            );
            let is_known_write = gate.writes.contains(call_name)
                || gate.edit_tools.contains(call_name)
                || gate.once_tools.contains(call_name)
                || gate.automatic_only_writes.contains(call_name);
            let mutating = crate::tool_loop::is_potentially_mutating(
                call_name,
                is_known_write,
                outcome_kind,
                applied,
            );
            self.observe_tool_loop(
                s,
                call_name,
                call_args,
                outcome_kind,
                &outcome.result,
                mutating,
            );
        }
    }

    /// chat.cjs `prefetchTool`: the gate's read before the first round, its `tool` and `tool_result` events, then the
    /// round's messages with the note and the exchange (the result framed). False when it did not run or failed (the
    /// tool is then required instead); the checks are chat.cjs's (a revoked skill, the page save, a client gone, an
    /// account policy other than allow, then #844's egress gate, unaudited). The framing reasoner's packet comes from
    /// core's condense op (#740). A result the cloud hold flags is not handed on (#844, chat.cjs `:1948`).
    async fn prefetch(
        &mut self,
        s: &mut Rounds,
        gate: &mut Tools<'_>,
        tool: &str,
        args: &JValue,
    ) -> bool {
        if self.prefix_lineage.is_some() && crate::prefix_lineage::is_diary_tool_name(tool) {
            self.prefix_lineage = None;
        }
        let host = self.host;
        if self.skills.revoked(host).await
            || gate.once_tools.contains(tool)
            || gate.writes.contains(tool)
            || host.left()
            // chat.cjs `policyMode(userId, tool)` with isWriteTool(tool): never a write here (refused above, as core
            // never prefetches one).
            || host.tool_policy(tool, false) != "allow"
            // #844 chat.cjs `egressToolRefusal(userId, tool, JSON.stringify(args))`: nothing refused is pre-run.
            || gate.egress_refuses(tool, &js::stringify(args))
        {
            return false;
        }
        // #3494: the gate builds a search query from the whole message; it goes through the cleaner a search the
        // model makes itself goes through, so "... Cite your sources." never reaches the search engine. Any prefetched
        // tool that carries a `query` is cleaned, whatever its name.
        let call = Call {
            index: 0.0,
            id: js::s(format!("gate-{}", host.uuid())),
            name: tool.to_string(),
            args: crate::helpers::clean_prefetch_args(tool, &js::stringify(args)).into_owned(),
            too_large: false,
        };
        let index = self.exchange.tool_offset;
        // #3570 (noevia-web#245): a search takes seconds; say so before it starts. The next status or the first
        // text replaces it in the client.
        if call.name.to_lowercase().contains("search") {
            host.emit(&status("Searching\u{2026}", "searching", None));
        }
        host.emit(&event(
            "tool",
            vec![
                ("index", js::n(index)),
                ("name", js::s(call.name.clone())),
                ("args", js::s(call.args.clone())),
            ],
        ));
        let prefetch_started = host.now_ms();
        let (result, failed) = gate.prefetch(host, &call).await;
        s.prefetch_empty = !js::has_text(&result);
        self.stages
            .add("prefetch", host.now_ms() - prefetch_started);
        let mut result_event = vec![
            ("index", js::n(index)),
            ("name", js::s(call.name.clone())),
            ("text", js::s(gate.client_text(&result))),
        ];
        // #936: a prefetch is never a write (refused above), so it is never applied; a public tool's result is marked
        // public as the model's own call would be, or the client's Sources row never lists a prefetched search.
        if gate.is_public(&call.name, false) {
            result_event.push(("public", JValue::Bool(true)));
        }
        host.emit(&event("tool_result", result_event));
        self.exchange.tool_offset = index + 1.0;
        if crate::web_dedup::is_diary_tool(&call.name) {
            gate.disable_web_dedup();
        }
        let reduced = (self.helpers.reduce_tool_result)(&result, self.helpers.tool_result_cap);
        let is_error = result.starts_with("ERROR")
            && !result.get(5..).is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            });
        if failed || is_error {
            return false;
        }
        // #844: a held pre-run result is not handed to the model (and the round loop never starts).
        if gate.hold(host, &call.name, &result) {
            return false;
        }
        let framed = prompt_framing::framing::frame_untrusted(
            &js::to_units("tool result"),
            &js::to_units(tool),
            &js::to_units(&reduced),
        );
        self.skills.note_read(host, &call.args, &result).await;
        // #740 (framingReasoner): a confirmed search/action frame may hand the answer model the reasoner's task packet
        // instead of the raw result (core's condense op); any skip keeps the framed result exactly as before.
        let mut handed = gate.annotate_web_result(
            host,
            &call.name,
            &result,
            &reduced,
            js::from_units(&framed),
        );
        if let Some(kind) = self.p.reasoner.as_deref() {
            if let Some((rendered, trace)) = host
                .condense(kind, &self.p.message, tool, &reduced, &self.p.model)
                .await
            {
                handed = rendered;
                s.reasoner_trace = Some((trace, host.now_ms()));
            }
        }
        const NOTE: &str = "The following was fetched for you; use it.";
        match s
            .messages
            .iter()
            .position(|m| m.get("role").as_str() == Some("system"))
        {
            Some(at) => {
                if let Some(m) = s.messages.get_mut(at) {
                    if let Some(content) = m.get("content").as_str().map(str::to_string) {
                        js::set(m, "content", js::s(format!("{content}\n\n{NOTE}")));
                    }
                }
            }
            None => s.messages.insert(
                0,
                js::obj([("role", js::s("system")), ("content", js::s(NOTE))]),
            ),
        }
        s.messages.push(js::obj([
            ("role", js::s("assistant")),
            ("content", JValue::Null),
            (
                "tool_calls",
                JValue::Arr(vec![js::obj([
                    ("id", call.id.clone()),
                    ("type", js::s("function")),
                    (
                        "function",
                        js::obj([
                            ("name", js::s(call.name.clone())),
                            ("arguments", js::s(call.args.clone())),
                        ]),
                    ),
                ])]),
            ),
        ]));
        s.messages.push(js::obj([
            ("role", js::s("tool")),
            ("tool_call_id", call.id),
            ("content", js::s(handed)),
        ]));
        if s.tool_loop_breaker.is_some() {
            let outcome_kind = crate::tool_loop::classify_outcome(&result, false);
            let mutating =
                crate::tool_loop::is_potentially_mutating(&call.name, false, outcome_kind, false);
            self.observe_tool_loop(s, &call.name, &call.args, outcome_kind, &result, mutating);
        }
        s.changed = true;
        true
    }

    /// Checks and shows the card of a `render_ui` call, and gives back what the model is told. It reaches nothing else: no
    /// tool gate, approval, grant, audit row or core bridge, and it never counts as a write. A refusal names the rule and
    /// the place, never text from the card. A reply keeps one card, the last good one: the client and the record both take
    /// the newest, and nothing can be answered before the reply is over. After a second refused card the tool is taken away.
    fn card(&self, s: &mut Rounds, call: &Call) -> String {
        if s.cards_shown >= CARDS_PER_REPLY {
            return "ERROR: no more cards in this reply. The person sees the last one; finish your answer in text."
                .to_string();
        }
        // Not offered (any more): refused twice, or the tools were taken from this turn after it was prepared.
        if s.tools_off || !s.tools.iter().any(is_card_tool) {
            return CARDS_OVER.to_string();
        }
        let checked = if call.too_large {
            Err("too_large at spec".to_string())
        } else {
            genui_spec::validate(&call.args)
                .map_err(|r| format!("{} at {}", r.code.as_str(), r.path))
        };
        let spec = match checked {
            Ok(spec) => spec,
            Err(why) => {
                s.cards_refused += 1;
                if s.cards_refused < 2 {
                    return format!(
                        "ERROR: render_ui rejected: {why}. Fix it once, or answer in text."
                    );
                }
                s.tools
                    .retain(|t| t.get("function").get("name").as_str() != Some(RENDER_UI));
                return CARDS_OVER.to_string();
            }
        };
        s.cards_shown += 1;
        // This reply read outside content before the card (a web tool, or a result framed as untrusted): the client says so
        // on the card. A display note, not a gate.
        let untrusted =
            s.messages
                .iter()
                .any(|m| match (m.get("role").as_str(), m.get("tool_calls")) {
                    (Some("tool"), _) => m
                        .get("content")
                        .as_str()
                        .is_some_and(|c| c.contains(crate::taint::OPEN)),
                    (_, JValue::Arr(calls)) => calls.iter().any(|c| {
                        c.get("function")
                            .get("name")
                            .as_str()
                            .is_some_and(|n| self.p.public.iter().any(|p| p == n))
                    }),
                    _ => false,
                });
        let ui_id = format!("ui_{}", self.host.uuid());
        let mut fields = vec![
            ("uiId", js::s(ui_id.clone())),
            ("v", js::n(f64::from(genui_spec::VERSION))),
            ("spec", spec.to_value()),
            ("fallback", js::s(genui_spec::fallback(&spec))),
            ("index", js::n(self.exchange.tool_offset + call.index)),
        ];
        if untrusted {
            fields.push(("untrusted", JValue::Bool(true)));
        }
        self.host.emit(&event("ui", fields));
        const ONE: &str = "This reply shows one card: another render_ui call replaces this one.";
        if spec
            .types()
            .iter()
            .any(|t| matches!(*t, "choices" | "confirm" | "form"))
        {
            format!("Shown to the person ({ui_id}). Their answer will arrive as their next message. Do not assume an answer. {ONE}")
        } else {
            format!("Shown to the person. It asks nothing, so expect no answer to it; do not repeat what it shows. {ONE}")
        }
    }

    /// chat.cjs's `more_tools` answer: the first call widens the offered tools to the project's whole selection
    /// (the frame's `widen`, resolved by core at the cut) and says `tools_scope` "all tools"; a later call is told
    /// they already are. The rest of this round keeps the narrowed routes (a widened name only fills a gap); from
    /// the next round the widened routes win.
    ///
    /// chat.cjs resolves the list at the call, reading the account's policy for each candidate (`blocked`). The
    /// same reads are made here, in core's order, and a tool blocked now is left out. Named differences (the list
    /// is core's from the cut): a tool allowed since the cut, or one the tool cap or the token budget (whose
    /// prefill measurement this turn's first round may move) would then have room for, is not added; a toolbox that
    /// went away since the cut (an MCP server disconnected) is still offered, and a call to it fails at core's
    /// execute bridge. Nothing the account blocks now is offered.
    fn more_tools(
        &self,
        s: &mut Rounds,
        gate: &mut Tools<'_>,
        widen: &crate::prepared::Widen,
    ) -> String {
        if s.widened {
            return "All of this project's tools are already available.".to_string();
        }
        s.widened = true;
        let mut now_blocked = HashSet::new();
        for (name, write, _) in &widen.asked {
            if self.host.tool_policy(name, *write) == "block" {
                now_blocked.insert(name.as_str());
            }
        }
        let name_of = |t: &JValue| {
            t.get("function")
                .get("name")
                .as_str()
                .unwrap_or("")
                .to_string()
        };
        // The card is this server's own, so the project's whole selection does not name it (noevia#4719).
        let card = s
            .tools
            .iter()
            .find(|t| self.p.genui && is_card_tool(t))
            .cloned();
        let raw_tools: Vec<JValue> = widen
            .tools
            .iter()
            .filter(|t| !now_blocked.contains(name_of(t).as_str()))
            .filter(|t| !self.p.genui || !is_card_tool(t))
            .cloned()
            .chain(card)
            .collect();
        let tools = if s.stable_tool_schema {
            if crate::prompt_prefix::request_within_bounds(&[
                s.messages.as_slice(),
                raw_tools.as_slice(),
                std::slice::from_ref(&self.p.sampling),
            ]) {
                crate::prompt_prefix::stabilize_tools(&raw_tools)
            } else {
                // Fail closed for the rest of the turn so the next round cannot re-stabilize
                // `s.tools` alone or emit `tool_choice: "none"` on `final_pass`.
                s.stable_system_prefix = false;
                s.stable_tool_schema = false;
                raw_tools
            }
        } else {
            raw_tools
        };
        let names: Vec<String> = tools
            .iter()
            .map(name_of)
            .filter(|n| !self.p.genui || n != RENDER_UI)
            .collect();
        let routes: Vec<(String, String)> = widen
            .routes
            .iter()
            .filter(|(n, _)| names.contains(n))
            .cloned()
            .collect();
        if !s.suppressed_search_tools.is_empty() {
            for n in &names {
                if searches_or_extracts(n) {
                    s.suppressed_search_tools.insert(n.clone());
                }
            }
        }
        s.tools = tools;
        for n in &names {
            if gate.allowed.insert(n.clone()) {
                gate.allowed_order.push(n.clone());
            }
        }
        gate.writes.extend(widen.writes.iter().cloned());
        gate.public.extend(widen.public.iter().cloned());
        gate.edit_tools.extend(widen.edit_tools.iter().cloned());
        gate.once_tools.extend(widen.once_tools.iter().cloned());
        gate.routes = map_merge(&routes, &gate.routes);
        s.next_routes = Some(routes);
        self.host
            .emit(&event("tools_scope", vec![("text", js::s("all tools"))]));
        format!(
            "More tools are now available: {}. Continue with the task.",
            names.join(", ")
        )
    }

    /// The close: the notes for a reply with no answer, `telemetry` complete, `done`, then the title.
    async fn close(&mut self, s: &Rounds) -> Ended {
        let host = self.host;
        let p = self.p;
        // #1793: an injected whole file the answer quoted is a source too; the list is sent again.
        if s.last.has_content {
            if let Some(list) =
                crate::sources::reattributed(&p.sources, &s.last.content, &p.message)
            {
                host.emit(&event("sources", vec![("sources", JValue::Arr(list))]));
            }
        }
        if !s.paused && !s.last.has_content && s.final_pass {
            host.emit(&event(
                "delta",
                vec![("text", js::s((self.helpers.fallback_text)(&s.gathered)))],
            ));
        } else if !s.paused && !s.last.has_content && js::has_text(&s.last.reasoning) {
            host.emit(&event("delta", vec![("text", js::s(REASONING_ONLY_NOTE))]));
        } else if !s.paused && !s.last.has_content && s.last.finish_reason_length {
            let note = if p.effort == "low" {
                LENGTH_EMPTY_LOW_NOTE
            } else {
                LENGTH_EMPTY_NOTE
            };
            host.emit(&event("delta", vec![("text", js::s(note))]));
        }
        host.emit(&event(
            "telemetry",
            vec![
                ("phase", js::s("complete")),
                ("model", js::s(p.model.clone())),
                ("timeToFirstToken", self.exchange.time_to_first_token()),
            ],
        ));
        // #740: the person's own opt-in trace (core checks it and writes it): packet, answer length, timings only.
        if let Some((trace, handed_at)) = &s.reasoner_trace {
            #[allow(clippy::cast_precision_loss)]
            let chars = js::len(&s.last.content) as f64;
            host.reasoner_trace(trace, chars, (host.now_ms() - handed_at).max(0.0))
                .await;
        }
        host.emit(&event("done", vec![("model", js::s(p.model.clone()))]));
        self.title(s).await;
        Ended::Done
    }

    /// #1785: after a chat's first completed reply, a short title from the model that just answered.
    async fn title(&self, s: &Rounds) {
        let host = self.host;
        let p = self.p;
        let t = &p.title;
        let user = host.user_id();
        let key = title::attempt_key(Some(&user), t.list_id.as_deref(), &t.chat_id);
        let facts = AskFacts {
            store_wired: t.enabled,
            paused: s.paused,
            round_has_content: s.last.has_content,
            reply: &s.last.content,
            chat_id: &t.chat_id,
            compact_only: false,
            diary: false,
            // #844 chat.cjs `offBoxTurn`: an external row's or a cloud route's reply is never titled.
            local: !self.egress.is_some_and(|e| e.turn.off_box()),
            machine: false,
        };
        // chat.cjs's conditions in its order, the store and the engine asked only when the ones before hold.
        if !title::ask_for_title(&facts, || true, || true, || false) {
            return;
        }
        if !(t.first_reply
            || host
                .title_auto_named(t.list_id.as_deref(), &t.chat_id, &t.first_message)
                .await)
        {
            return;
        }
        // Diary: named by the person's own words. The engine is not asked, so the reply is not shown to it either.
        if host.chat_used_diary(&t.chat_id).await {
            let name = title::derived_title(t.first_message.trim());
            if t.first_reply && !name.is_empty() {
                self.named(t, &name);
            }
            return;
        }
        if !self.process.titles.lock().is_ok_and(|a| a.allowed(&key)) {
            return;
        }
        if host.engine_busy().await {
            return;
        }
        // noevia#2591: re-checked with the record under one lock (another turn of this chat may have
        // recorded while the busy check was awaited); Node's check and record have no await between them.
        if !self
            .process
            .titles
            .lock()
            .is_ok_and(|mut a| a.try_record(&key))
        {
            return;
        }
        // chat-title.cjs generateTitle: no request without a url, a model, a message and a reply
        // (noevia#2591: an empty model was sent before). The attempt stays recorded, as in Node.
        if p.upstream_url.is_empty() || !title::can_request(&p.model, &p.message, &s.last.content) {
            return;
        }
        let body = title::title_request_body(&p.model, &p.message, &s.last.content);
        let request = context::engine_request(
            &p.upstream_url,
            self.headers(),
            &body,
            false,
            Some(title::TIMEOUT_MS),
            None,
        );
        let Ok(answer) = host.request(&request).await else {
            return;
        };
        if host.left() || !(200..300).contains(&answer.status) {
            return;
        }
        let (text, capped) = host.text(answer.body, title::REPLY_BYTES_CAP).await;
        if host.left() || capped {
            return;
        }
        if let Some(name) = title::title_from_reply_text(&text) {
            self.named(t, &name);
        }
    }

    fn named(&self, t: &crate::prepared::Title, name: &str) {
        self.host.emit(&event(
            "title",
            vec![("chatId", js::s(t.chat_id.clone())), ("title", js::s(name))],
        ));
        self.host
            .title_save(t.list_id.as_deref(), &t.chat_id, name, &t.first_message);
    }
}

/// #948: whether a request body offers any tool.
pub(super) fn offers_any(body: &JValue) -> bool {
    matches!(body.get("tools"), JValue::Arr(t) if !t.is_empty())
}

/// #948: whether the conversation holds an assistant tool call (a template renders it in its call markup).
pub(super) fn holds_calls(messages: &[JValue]) -> bool {
    messages
        .iter()
        .any(|m| matches!(m.get("tool_calls"), JValue::Arr(c) if !c.is_empty()))
}

/// #948: `text` joined to the last message when it is the person's (two user turns in a row break a template that
/// wants them to alternate), else a user message of its own.
fn with_user_note(messages: &mut Vec<JValue>, text: &str) {
    if let Some(last) = messages
        .last_mut()
        .filter(|m| m.get("role").as_str() == Some("user"))
    {
        match last.get("content").clone() {
            JValue::Str(content) => {
                js::set(last, "content", js::s(format!("{content}\n\n{text}")));
                return;
            }
            JValue::Arr(mut parts) => {
                parts.push(js::obj([("type", js::s("text")), ("text", js::s(text))]));
                js::set(last, "content", JValue::Arr(parts));
                return;
            }
            _ => {}
        }
    }
    messages.push(js::obj([("role", js::s("user")), ("content", js::s(text))]));
}

/// #948: the gate prefetch's exchange (the call and its framed result, the last two messages) taken out of the
/// conversation and its result joined to the person's message before them. Anything else is left as it is.
fn fold_prefetch(messages: &mut Vec<JValue>) {
    let n = messages.len();
    if n < 3 {
        return;
    }
    let (Some(call), Some(result), Some(asked)) = (
        messages.get(n - 2),
        messages.get(n - 1),
        messages.get(n - 3),
    ) else {
        return;
    };
    let is_exchange = call.get("role").as_str() == Some("assistant")
        && matches!(call.get("tool_calls"), JValue::Arr(c) if c.len() == 1)
        && result.get("role").as_str() == Some("tool")
        && asked.get("role").as_str() == Some("user");
    let Some(text) = result
        .get("content")
        .as_str()
        .filter(|_| is_exchange)
        .map(str::to_string)
    else {
        return;
    };
    messages.truncate(n - 2);
    with_user_note(messages, &text);
}

/// Extracts plain text from either a string or a structured content-parts array (`[{ type: "text", text }]`).
fn extract_message_text(content: &JValue) -> Option<String> {
    match content {
        JValue::Str(s) if js::has_text(s) => Some(s.clone()),
        JValue::Arr(parts) => {
            let mut joined = String::new();
            for part in parts {
                let piece = match part {
                    JValue::Str(s) => Some(s.as_str()),
                    JValue::Obj(_) => part.get("text").as_str(),
                    _ => None,
                };
                if let Some(t) = piece.filter(|t| js::has_text(t)) {
                    if !joined.is_empty() {
                        joined.push('\n');
                    }
                    joined.push_str(t);
                }
            }
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

/// Returns true when the last message is a `user` turn whose trailing text already equals/ends with `note`.
fn ends_with_user_note(messages: &[JValue], note: &str) -> bool {
    let Some(last) = messages.last() else {
        return false;
    };
    if last.get("role").as_str() != Some("user") {
        return false;
    }
    match last.get("content") {
        JValue::Str(s) => s.trim_end().ends_with(note),
        JValue::Arr(parts) => parts
            .iter()
            .rev()
            .find_map(|p| p.get("text").as_str())
            .is_some_and(|t| t.trim_end().ends_with(note)),
        _ => false,
    }
}

/// Pushes an `assistant` text turn, coalescing with a preceding `assistant` turn if one exists so
/// strict role-alternating templates never receive consecutive `assistant` messages.
fn push_assistant_merged(messages: &mut Vec<JValue>, text: String) {
    if let Some(last) = messages.last_mut() {
        if last.get("role").as_str() == Some("assistant") {
            if let Some(prev) = last.get("content").as_str() {
                let merged = if prev.is_empty() {
                    text
                } else {
                    format!("{prev}\n\n{text}")
                };
                js::set(last, "content", js::s(merged));
                return;
            }
        }
    }
    messages.push(js::obj([
        ("role", js::s("assistant")),
        ("content", js::s(text)),
    ]));
}

/// Merges a `user` message with `JValue::Arr` content onto a preceding `user` message (converting
/// a preceding `JValue::Str` into a text part if needed) so strict templates never see consecutive `user` turns.
fn merge_user_parts(last: &mut JValue, extra_parts: Vec<JValue>) {
    let existing = match last.get("content") {
        JValue::Arr(parts) => parts.clone(),
        JValue::Str(s) if !s.is_empty() => vec![js::obj([
            ("type", js::s("text")),
            ("text", js::s(s.clone())),
        ])],
        _ => Vec::new(),
    };
    let mut combined = existing;
    combined.extend(extra_parts);
    js::set(last, "content", JValue::Arr(combined));
}

/// #4108: folds every `assistant` message carrying `tool_calls` and every `role: "tool"` result
/// message in `messages` into plain `user` context via [`with_user_note`]. Used when retrying a
/// no-tools final pass after raw `<tool_call>` markup was caught, so the chat template has zero
/// `tool_calls` turns left to render in tool-call XML. Preserves strict user/assistant alternation
/// across multimodal (`JValue::Arr`) user messages, structured tool arrays, and empty tool results.
fn fold_tool_exchanges(messages: &mut Vec<JValue>) {
    if !holds_calls(messages)
        && !messages
            .iter()
            .any(|m| m.get("role").as_str() == Some("tool"))
    {
        return;
    }
    let old = std::mem::take(messages);
    for msg in old {
        let role = msg.get("role").as_str();
        if role == Some("assistant")
            && matches!(msg.get("tool_calls"), JValue::Arr(c) if !c.is_empty())
        {
            if let Some(content) = extract_message_text(msg.get("content")) {
                push_assistant_merged(messages, content);
            }
            continue;
        }
        if role == Some("assistant") {
            if let Some(content) = extract_message_text(msg.get("content")) {
                push_assistant_merged(messages, content);
                continue;
            }
        }
        if role == Some("tool") {
            if let Some(content) = extract_message_text(msg.get("content")) {
                with_user_note(messages, &content);
            }
            continue;
        }
        if role == Some("user")
            && messages
                .last()
                .is_some_and(|m| m.get("role").as_str() == Some("user"))
        {
            match msg.get("content") {
                JValue::Str(content) => {
                    if js::has_text(content) {
                        with_user_note(messages, content);
                    }
                    continue;
                }
                JValue::Arr(parts) => {
                    if let Some(last) = messages.last_mut() {
                        merge_user_parts(last, parts.clone());
                    }
                    continue;
                }
                _ => {}
            }
        }
        messages.push(msg);
    }
}

/// Shared fail-closed prefix-lineage observation helper called on the exact post-`effort::build`
/// wire request right before sending to the engine. Purely observational; permanently disarms on
/// any dynamic Diary flag or Diary tool entry in `wire_body["messages"]`.
pub(super) fn observe_prefix_lineage_slot<H: Host>(
    host: &H,
    slot: &mut Option<crate::prefix_lineage::PrefixLineageTracker>,
    wire_body: &JValue,
) {
    if slot.is_none() {
        return;
    }
    if !host.prefix_lineage_log() {
        *slot = None;
        return;
    }
    let messages = match wire_body.get("messages") {
        JValue::Arr(msgs) => msgs.as_slice(),
        _ => &[],
    };
    if crate::prefix_lineage::messages_contain_diary_tool(messages) {
        *slot = None;
        return;
    }
    let tools = match wire_body.get("tools") {
        JValue::Arr(tools) => tools.as_slice(),
        _ => &[],
    };
    if let Some(tracker) = slot.as_mut() {
        let report = tracker.observe_request(messages, tools);
        host.stage_log(&report.format_log_line());
    }
}

/// Looped Depth: `loop_depth` (and `loop_cd_omega`) on an engine request, only when the turn's frame carried them and
/// the row is the machine's own engine (a provider or cloud row never gets them, whatever a frame says). Without
/// them the body is left exactly as it was.
pub(super) fn apply_loop(p: &Prepared, body: &mut JValue) {
    if !p.provider.local_engine {
        return;
    }
    if let Some(depth) = p.loop_depth {
        js::set(body, "loop_depth", js::n(f64::from(depth)));
        if let Some(omega) = p.loop_cd_omega {
            js::set(body, "loop_cd_omega", js::n(omega));
        }
    }
}

/// Narrow a request body's `tools` to only the gate-required tool and set `tool_choice: "required"`.
/// Returns `false` (leaving `body` unforced) if `tool` is not among `tools`, so we never send
/// `tools: []` with `tool_choice: "required"`.
/// The string `"required"` form with a single tool works on both llama-server (which silently
/// downgrades named-object `tool_choice` to `"auto"` with HTTP 200) and OpenAI-compatible clouds (#3567).
pub(super) fn narrow_to_forced(tools: &[JValue], tool: &str, body: &mut JValue) -> bool {
    let only: Vec<JValue> = tools
        .iter()
        .filter(|t| t.get("function").get("name").as_str() == Some(tool))
        .cloned()
        .collect();
    if only.is_empty() {
        return false;
    }
    js::set(body, "tools", JValue::Arr(only));
    js::set(body, "tool_choice", js::s("required"));
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn the_next_offset_follows_math_max() {
        let slot = |i: f64| {
            (
                i,
                Slot {
                    id: JValue::Null,
                    id_made: true,
                    name: String::new(),
                    args: String::new(),
                    too_large: false,
                    name_cut: false,
                },
            )
        };
        assert_eq!(next_offset(&[slot(0.0), slot(2.0)]), 3.0);
        assert!(next_offset(&[slot(f64::NAN), slot(1.0)]).is_nan());
    }

    #[test]
    fn narrow_to_forced_skips_when_required_tool_absent() {
        let tool_a = js::obj([("function", js::obj([("name", js::s("tool_a"))]))]);
        let tool_b = js::obj([("function", js::obj([("name", js::s("tool_b"))]))]);
        let offered = vec![tool_a.clone(), tool_b];

        // Absent required tool: returns false, preserves offered tools, never sets tool_choice.
        let mut body = js::obj([("tools", JValue::Arr(offered.clone()))]);
        assert!(!narrow_to_forced(&offered, "missing_tool", &mut body));
        assert_eq!(body.get("tools"), &JValue::Arr(offered.clone()));
        assert_eq!(body.get("tool_choice"), &JValue::Undefined);

        // Empty offered list: returns false, never sets tools: [] with tool_choice: "required".
        let mut empty_body = JValue::Obj(Vec::new());
        assert!(!narrow_to_forced(&[], "tool_a", &mut empty_body));
        assert_eq!(empty_body.get("tools"), &JValue::Undefined);
        assert_eq!(empty_body.get("tool_choice"), &JValue::Undefined);

        // Present required tool: returns true, narrows tools and sets tool_choice: "required".
        assert!(narrow_to_forced(&offered, "tool_a", &mut body));
        assert_eq!(body.get("tools"), &JValue::Arr(vec![tool_a]));
        assert_eq!(body.get("tool_choice").as_str(), Some("required"));
    }
}

/// #3867: `note` after the text of the request's last message (its own text part when the content is parts), in the
/// request body only, never in the kept messages.
pub(crate) fn append_time_note(body: &mut JValue, note: &str) {
    let JValue::Obj(fields) = body else { return };
    let Some((_, JValue::Arr(messages))) = fields.iter_mut().find(|(k, _)| k == "messages") else {
        return;
    };
    let Some(JValue::Obj(last)) = messages.last_mut() else {
        return;
    };
    let Some((_, content)) = last.iter_mut().find(|(k, _)| k == "content") else {
        return;
    };
    match content {
        JValue::Str(text) => {
            text.push_str("\n\n");
            text.push_str(note);
        }
        JValue::Arr(parts) => parts.push(js::obj([("type", js::s("text")), ("text", js::s(note))])),
        _ => {}
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod time_note_tests {
    use super::*;

    fn body() -> JValue {
        js_json::parse(
            r#"{"messages":[{"role":"user","content":"q"},{"role":"tool","content":"result"}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn note_goes_after_the_last_message_only() {
        let mut b = body();
        append_time_note(&mut b, "Time now: X.");
        assert_eq!(
            js::stringify(&b),
            r#"{"messages":[{"role":"user","content":"q"},{"role":"tool","content":"result\n\nTime now: X."}]}"#
        );
    }

    #[test]
    fn note_in_a_parts_message_is_a_text_part() {
        let mut b = js_json::parse(
            r#"{"messages":[{"role":"user","content":[{"type":"text","text":"q"}]}]}"#,
        )
        .unwrap();
        append_time_note(&mut b, "Time now: X.");
        assert_eq!(
            js::stringify(&b),
            r#"{"messages":[{"role":"user","content":[{"type":"text","text":"q"},{"type":"text","text":"Time now: X."}]}]}"#
        );
    }
}
