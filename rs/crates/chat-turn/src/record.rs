//! The turn record: the transcript entry a reply leaves when its client goes away, and the partial
//! file a reply keeps while it streams (noevia-core `server/chat-interrupted-turn.cjs`
//! `createTurnRecord`, and `server/chat-partial.cjs` `bounded()` and `finish({ keep })`).
//!
//! [`TurnRecord::observe`] follows the events the turn sends, as the client does;
//! [`TurnRecord::assistant_entry`] is the reply the client would have saved (unfinished tool calls
//! stopped, applied writes kept with a "changes saved" note, the language-neutral `Stopped`
//! placeholder when nothing is left); [`TurnRecord::partial_entry`] is the same reply marked
//! `interrupted`, keeping the thinking when no answer was written yet, and
//! [`TurnRecord::stopped_entry`] the same marked `stopped` (an explicit Stop). [`bounded`] keeps the
//! newest [`PARTIAL_CAP_UNITS`] of `content` and `reasoning` and stamps `savedAt`; [`partial_file`]
//! is what a finished reply the transcript did not take leaves in `chat-partials/<sha>.json`.
//!
//! Values are `js_json::JValue`: objects in Node's key order, numbers as JS numbers, written with
//! `js_json::wtf16::stringify` byte for byte as `JSON.stringify` writes them. Text is
//! `js_json::wtf16` text: a lone surrogate is held as one private-use character, every length, cut
//! and index is in UTF-16 code units, and joining two strings rejoins a lone high half and a lone
//! low half into the character they make, as JS concatenation does. So a cut inside a pair (the
//! 4000-unit tool result, the newest 64 Ki units of a partial field), a delta that splits an emoji,
//! or a narration that removes half of one gives exactly Node's string. Proven by
//! `tests/fixtures/node-turn-record.v1.json` (recorded from the Node functions by
//! `tests/record_entries.cjs`) and the whole turns of `node-turns.v1.json`, compared as bytes.
//!
//! Not a difference: lone surrogates, whether they arrive in an event or a cut makes them. They
//! are held, counted, rejoined and written exactly as Node does (the cases `lone_*`,
//! `preamble_*_half*`, `*_cap_splits_pair`).
//!
//! Named differences from Node (each tested):
//! - **A meta route that `String()` cannot convert** (an object with its own `toString` key):
//!   Node's `observe` throws out of the stream writer; here the event is ignored, which leaves the
//!   record exactly as Node's throw does (the throw comes before any field is set).
//! - **`public` on a tool call** (noevia-rs#965): a `tool_result` the server marks `public` (a public
//!   read such as a web search, from the model's own call or the gate's prefetch) keeps `public: true`
//!   on its saved call, as the web client's `finishedToolCall` saves it (only for a call that ran and
//!   was not an applied write), so a reopened chat still lists its Sources. Node's recorder never
//!   wrote it. A call that is not public has no `public` key.
//! - **`routeFallbacks`** (noevia-rs#762, web#216): a reply whose route meta event named a role that
//!   fell back keeps that note on its entry, as the web client saves it. Node's recorder never wrote
//!   it. A failed reply keeps no `failureAction`: the Automatic-roles refusal (409 `auto_roles_stale`)
//!   comes before any stream, so no turn exists to record, and the client saves that one itself.
//! - **`warning` and `stats.firstTokenSeconds`** (sbstndalton/noevia#4498): the last note a `warning` event
//!   gave about the reply, and the seconds to its first word (`telemetry` or `usage` `timeToFirstToken`),
//!   as the web client saves them, so a reload or a second tab shows both. Node's recorder never wrote
//!   either. A reply that kept nothing (the Stopped placeholder) has no `warning`.
//! - **`model` and the rest of `stats`** (sbstndalton/noevia#4713): a kept turn's reply is read back from this
//!   entry, so it holds what the page showed when the reply finished: the model's name (`Auto (<route>) · <model>`,
//!   as the page writes it), the `usage` event's own `elapsedMs`, `mtpRate` (the share of drafted tokens that were
//!   accepted), `contextUsed` and `contextSize`. A meta event that names no model keeps Node's bare route.
//! - **Sparse tool indexes cost nothing.** Node's tool list is a JS array: an `index` near 2^32
//!   makes its `filter`/`findIndex` walk billions of holes (the turn hangs; the recording keeps
//!   indexes small for that reason). Here the slots are a map; indexes past the last array index
//!   (2^32 - 2), which JS stores as plain properties no later step reads, are ignored.
//! - **An object `content` with its own `length`** (never made by the record): `bounded` compares
//!   a number `length` with the cap as JS does (a boolean or `null` one is never over it, in JS
//!   either); a string, array or object one (JS: converted to a number first, and a TypeError for
//!   an own `toString`) never counts as over the cap.
//! - **No `Infinity` and no reserved characters in inputs.** `js_json::wtf16::parse` refuses a
//!   number outside the `f64` range (`JSON.parse`: `Infinity`, which `count()` drops) and text
//!   holding a character of U+10F800..=U+10FFFF (the range lone surrogates are held in), so such
//!   an event never reaches the record.

use std::collections::BTreeMap;

use js_json::{to_js_string, wtf16, JValue};

/// The model label of a reply that kept nothing (src/chat-labels.ts `STOPPED_SENDER`, #634).
pub const STOPPED_SENDER: &str = "Stopped";
/// UTF-16 units of a tool result the record keeps (src/components/ToolCalls.tsx).
pub const TOOL_RESULT_LIMIT: usize = 4000;
/// UTF-16 units of `content` and `reasoning` a partial keeps, the newest (chat-partial.cjs
/// `PARTIAL_CAP_CHARS`).
pub const PARTIAL_CAP_UNITS: usize = 64 * 1024;
/// The last index a JS array element can have; a larger index is a plain property.
const MAX_ARRAY_INDEX: f64 = 4_294_967_294.0;
/// How many role fallbacks a record keeps (there are five roles).
const FALLBACKS_CAP: usize = 8;
/// How many declined tool names a declined pause keeps.
const DECLINED_CAP: usize = 8;
const COUNTS: [&str; 4] = [
    "promptTokens",
    "completionTokens",
    "totalTokens",
    "tokensPerSecond",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Running,
    Pending,
    Done,
    Denied,
    Stopped,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Pending => "pending",
            Status::Done => "done",
            Status::Denied => "denied",
            Status::Stopped => "stopped",
        }
    }
}

/// One tool call as the client shows it (one slot of Node's `tools` array).
#[derive(Debug, Clone)]
struct Slot {
    name: String,
    args: String,
    /// Only a `tool_result` sets it (and then always, possibly empty).
    result: Option<String>,
    status: Status,
    target: Option<String>,
    target_kind: Option<String>,
    applied: bool,
    /// Only a `tool_result` the server marked `public` sets it (noevia-rs#965).
    public: bool,
}

impl Slot {
    /// `{ name: str(ev.name) || 'tool', args: str(ev.args), status }`
    fn announced(ev: &JValue, status: Status) -> Slot {
        Slot {
            name: name_or_tool(text_of(ev, "name")),
            args: text_of(ev, "args").to_owned(),
            result: None,
            status,
            target: None,
            target_kind: None,
            applied: false,
            public: false,
        }
    }

    /// Node's key order for all three makers: name, args, result, status, target, targetKind,
    /// applied; then `public`, where the web client's `finishedToolCall` writes it.
    fn to_value(&self) -> JValue {
        let mut m = vec![
            ("name".to_owned(), str_value(&self.name)),
            ("args".to_owned(), str_value(&self.args)),
        ];
        if let Some(result) = &self.result {
            m.push(("result".into(), str_value(result)));
        }
        m.push(("status".into(), self.status.as_str().into()));
        if let Some(target) = &self.target {
            m.push(("target".into(), str_value(target)));
        }
        if let Some(kind) = &self.target_kind {
            m.push(("targetKind".into(), str_value(kind)));
        }
        if self.applied {
            m.push(("applied".into(), true.into()));
        }
        if self.public {
            m.push(("public".into(), true.into()));
        }
        JValue::Obj(m)
    }
}

#[derive(Debug, Clone)]
enum Paused {
    Declined {
        applied: f64,
        declined: Vec<String>,
    },
    /// #2968: the client had left and the card ran out; the writes that did not run.
    Unanswered {
        applied: f64,
        declined: Vec<String>,
        /// Not out of time: the card could not stay open once the client had left.
        withdrawn: bool,
    },
    /// #2968: the client had left, the one call its card asked for was approved and has run, and no model round follows.
    Approved,
    Sensitive(f64),
    Supervision(f64),
}

impl Paused {
    fn to_value(&self) -> JValue {
        let (reason, applied) = match self {
            Paused::Declined { applied, .. } => ("declined", applied),
            Paused::Unanswered {
                applied,
                withdrawn: true,
                ..
            } => ("withdrawn", applied),
            Paused::Unanswered { applied, .. } => ("unanswered", applied),
            // The record counts its own changes ([`TurnRecord::assistant_entry`]).
            Paused::Approved => ("approved", &0.0),
            Paused::Sensitive(applied) => ("sensitive", applied),
            Paused::Supervision(applied) => ("supervision", applied),
        };
        let mut m = vec![
            ("reason".to_owned(), reason.into()),
            ("applied".to_owned(), JValue::Num(*applied)),
        ];
        if let Paused::Declined { declined, .. } | Paused::Unanswered { declined, .. } = self {
            let names = declined.iter().map(|n| str_value(n)).collect::<Vec<_>>();
            m.push(("declined".into(), JValue::Arr(names)));
        }
        JValue::Obj(m)
    }
}

/// The speed-up and context figures of a `usage` event, as the page works them out (reply-stats.ts
/// `replyExtrasFromUsage`). Only what the engine reported.
fn shown_figures(ev: &JValue) -> Vec<(String, JValue)> {
    let count = |key: &str| {
        let n = ev.get(key).as_num()?;
        (n >= 0.0 && n.fract() == 0.0 && n <= 9_007_199_254_740_991.0).then_some(n)
    };
    let mut out = Vec::new();
    if let (Some(drafted), Some(accepted)) = (count("drafted"), count("accepted")) {
        if drafted > 0.0 && accepted <= drafted {
            out.push(("mtpRate".to_owned(), JValue::Num(accepted / drafted)));
        }
    }
    for key in ["contextUsed", "contextSize"] {
        if let Some(n) = count(key).filter(|n| key == "contextUsed" || *n > 0.0) {
            out.push((key.to_owned(), JValue::Num(n)));
        }
    }
    out
}

/// Follows one reply's stream events and builds the transcript entry the client would have saved
/// (`createTurnRecord`).
pub struct TurnRecord {
    clock: Box<dyn FnMut() -> i64 + Send>,
    started_at: i64,
    content: String,
    reasoning: String,
    narration: String,
    model: Option<String>,
    /// What the last routed meta event carried (`Undefined` when it had none).
    routing_decision: JValue,
    route_target: Option<JValue>,
    /// What the route's meta event said fell back (`fallbacks`, the `[{role, was, now, why}]` note),
    /// kept only when something did.
    route_fallbacks: Option<Vec<JValue>>,
    sources: Option<Vec<JValue>>,
    /// The card this reply shows (`ui`), as the entry keeps it: `{v, uiId, spec, fallback, untrusted?}`.
    card: Option<JValue>,
    stats: Option<JValue>,
    /// Seconds to the first word, once an event named them (noevia#4498).
    first_token_seconds: Option<f64>,
    /// The last `warning` event's text (noevia#4498).
    warning: Option<String>,
    paused: Option<Paused>,
    failed: bool,
    /// #4160: failure note from a `repetition_loop` error event, so `assistant_entry()` matches
    /// Node `assistantEntry()` (keeping the trimmed reply + `error: true` + `failure`).
    repetition_failure: Option<JValue>,
    /// The JS array's elements by index (holes are absent keys) and its `length`.
    tools: BTreeMap<u32, Slot>,
    len: u64,
}

impl TurnRecord {
    /// A record whose clock is `clock` (Node's injected `now`, in ms): read once now, as the
    /// start, and again at every `usage` event for `stats.elapsedMs`.
    pub fn new(mut clock: impl FnMut() -> i64 + Send + 'static) -> Self {
        let started_at = clock();
        TurnRecord {
            clock: Box::new(clock),
            started_at,
            content: String::new(),
            reasoning: String::new(),
            narration: String::new(),
            model: None,
            routing_decision: JValue::Undefined,
            route_target: None,
            route_fallbacks: None,
            sources: None,
            card: None,
            stats: None,
            first_token_seconds: None,
            warning: None,
            paused: None,
            failed: false,
            repetition_failure: None,
            tools: BTreeMap::new(),
            len: 0,
        }
    }

    /// A record whose clock stands still at `now_ms` (every `elapsedMs` is then 0).
    pub fn at(now_ms: i64) -> Self {
        Self::new(move || now_ms)
    }

    /// A record whose clock began at `started_at`, when the request arrived: the same moment the time to the first
    /// word counts from.
    pub fn since(started_at: i64, clock: impl FnMut() -> i64 + Send + 'static) -> Self {
        TurnRecord {
            started_at,
            ..Self::new(clock)
        }
    }

    /// How long the turn has taken so far, in ms.
    pub fn elapsed_ms(&mut self) -> i64 {
        (self.clock)().saturating_sub(self.started_at).max(0)
    }

    /// Takes one event the turn sent (as `js_json::wtf16::parse` reads it). Anything that is not
    /// an object with a known string `type` is ignored.
    pub fn observe(&mut self, ev: &JValue) {
        if !ev.is_object() {
            return;
        }
        let Some(kind) = ev.get("type").as_str() else {
            return;
        };
        match kind {
            "meta" => self.meta(ev),
            "sources" => {
                if let JValue::Arr(list) = ev.get("sources") {
                    self.sources = Some(list.clone());
                }
            }
            "ui" => {
                self.card = Some(JValue::Obj(
                    ["v", "uiId", "spec", "fallback", "untrusted"]
                        .into_iter()
                        .filter(|k| *ev.get(k) != JValue::Undefined)
                        .map(|k| (k.to_owned(), ev.get(k).clone()))
                        .collect(),
                ));
            }
            "reasoning" => concat(&mut self.reasoning, text_of(ev, "text")),
            "preamble" => self.preamble(text_of(ev, "text")),
            "delta" => concat(&mut self.content, text_of(ev, "text")),
            "tool" => {
                let at = index_of(ev).unwrap_or(self.len as f64);
                self.put(at, Slot::announced(ev, Status::Running));
            }
            "tool_pending" => {
                let at = index_of(ev).unwrap_or(self.len.saturating_sub(1) as f64);
                let target = text_of(ev, "target");
                let kind = ev.get("targetKind").as_str();
                let slot = Slot {
                    target: (!target.is_empty()).then(|| target.to_owned()),
                    target_kind: kind
                        .filter(|k| *k == "drive" || *k == "drive-new")
                        .map(str::to_owned),
                    ..Slot::announced(ev, Status::Pending)
                };
                self.put(at, slot);
            }
            "tool_result" => self.tool_result(ev),
            "paused" => self.paused = Some(paused_of(ev)),
            "warning" => {
                let text = text_of(ev, "text");
                if !text.is_empty() {
                    self.warning = Some(text.to_owned());
                }
            }
            "telemetry" => self.first_token(ev),
            "usage" => {
                self.first_token(ev);
                let now = (self.clock)();
                let mut stats = Vec::new();
                for key in COUNTS {
                    // count(): finite numbers only; the others are undefined and not written.
                    if let JValue::Num(n) = ev.get(key) {
                        if n.is_finite() {
                            stats.push((key.to_owned(), JValue::Num(*n)));
                        }
                    }
                }
                // The time the page was told, so that both show the same.
                let elapsed = match ev.get("elapsedMs") {
                    JValue::Num(n) if n.is_finite() && *n >= 0.0 => JValue::Num(*n),
                    _ => now.saturating_sub(self.started_at).max(0).into(),
                };
                stats.push(("elapsedMs".into(), elapsed));
                stats.extend(shown_figures(ev));
                self.stats = Some(JValue::Obj(stats));
            }
            "error" => {
                if ev.get("code").as_str() == Some("repetition_loop") {
                    if ev.get("repetitionSource").as_str() != Some("reasoning") {
                        self.trim_repeated_content(ev.get("trimmedContent").as_str());
                    }
                    let text = ev.get("text");
                    self.repetition_failure = Some(if text.truthy() {
                        text.clone()
                    } else {
                        JValue::from(crate::native::text::REPETITION_STOP_WARNING)
                    });
                }
                self.failed = true;
            }
            _ => {}
        }
    }

    /// `timeToFirstToken` of an event that knows it; `null` or a missing one keeps what is known.
    fn first_token(&mut self, ev: &JValue) {
        if let JValue::Num(n) = ev.get("timeToFirstToken") {
            if n.is_finite() && *n >= 0.0 {
                self.first_token_seconds = Some(*n);
            }
        }
    }

    /// The entry's `stats`: the usage figures, then `firstTokenSeconds`.
    fn saved_stats(&self) -> Option<JValue> {
        let Some(first) = self.first_token_seconds else {
            return self.stats.clone();
        };
        let mut stats = match &self.stats {
            Some(JValue::Obj(items)) => items.clone(),
            _ => Vec::new(),
        };
        stats.push(("firstTokenSeconds".into(), JValue::Num(first)));
        Some(JValue::Obj(stats))
    }

    fn meta(&mut self, ev: &JValue) {
        // Beside the decision, so a turn without one still says a role fell back (noevia-rs#762).
        if let JValue::Arr(items) = ev.get("fallbacks") {
            let kept: Vec<JValue> = items
                .iter()
                .filter(|f| f.is_object())
                .take(FALLBACKS_CAP)
                .cloned()
                .collect();
            if !kept.is_empty() {
                self.route_fallbacks = Some(kept);
            }
        }
        let route = ev.get("route");
        if route.truthy() {
            // Node's template literal throws here (an own `toString`); nothing is set then.
            let Ok(route) = to_js_string(route) else {
                return;
            };
            let named = text_of(ev, "model");
            let mut model = if named.is_empty() {
                "Assistant · Auto (".to_owned()
            } else {
                "Auto (".to_owned()
            };
            concat(&mut model, &route);
            model.push(')');
            if !named.is_empty() {
                model.push_str(" · ");
                concat(&mut model, named);
            }
            self.model = Some(model);
            self.routing_decision = ev.get("routingDecision").clone();
        } else if !text_of(ev, "model").is_empty() {
            self.model = Some(text_of(ev, "model").to_owned());
        }
        let routing = ev.get("routing");
        if !routing.is_object() {
            return;
        }
        let route = routing.get("route").as_str();
        let Some(route) = route.filter(|r| *r == "local" || *r == "cloud") else {
            return;
        };
        let Some(reason) = routing.get("reason").as_str() else {
            return;
        };
        let mut target = vec![
            ("route".to_owned(), route.into()),
            ("reason".to_owned(), str_value(reason)),
        ];
        if reason == "check-unavailable" {
            if let Some(detail) = routing.get("detail").as_str().filter(|d| detail_code(d)) {
                target.push(("detail".into(), detail.into()));
            }
        }
        self.route_target = Some(JValue::Obj(target));
    }

    /// Narration before a tool call belongs with the thinking, not the answer.
    fn preamble(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        remove_last(&mut self.content, text);
        let trimmed = js_trim(text);
        for field in [&mut self.reasoning, &mut self.narration] {
            if !field.is_empty() {
                field.push_str("\n\n");
            }
            concat(field, trimmed);
        }
    }

    fn tool_result(&mut self, ev: &JValue) {
        let at = match index_of(ev) {
            Some(at) => at,
            None => {
                // findIndex((t) => t && t.name === ev.name): only a string name can match.
                let wanted = ev.get("name").as_str();
                let found = wanted.and_then(|w| {
                    self.tools
                        .iter()
                        .find(|(_, slot)| slot.name == w)
                        .map(|(i, _)| *i)
                });
                found.map_or(self.len as f64, f64::from)
            }
        };
        let previous = element(at).and_then(|i| self.tools.get(&i));
        let target = text_of(ev, "target");
        let target = if target.is_empty() {
            previous.and_then(|p| p.target.clone())
        } else {
            Some(target.to_owned())
        };
        let name = text_of(ev, "name");
        let name = if !name.is_empty() {
            name.to_owned()
        } else {
            previous.map_or_else(|| "tool".to_owned(), |p| name_or_tool(&p.name))
        };
        let status = if ev.get("declined") == &JValue::Bool(true) {
            Status::Denied
        } else if ev.get("notRun") == &JValue::Bool(true) {
            Status::Stopped
        } else {
            Status::Done
        };
        let applied = ev.get("applied") == &JValue::Bool(true);
        // finishedToolCall: `public` only for a call that ran and was no write (noevia-rs#965).
        let public = ev.get("public") == &JValue::Bool(true) && !applied && status == Status::Done;
        let slot = Slot {
            name,
            args: previous.map(|p| p.args.clone()).unwrap_or_default(),
            result: Some(wtf16::slice(text_of(ev, "text"), TOOL_RESULT_LIMIT)),
            status,
            target,
            target_kind: previous.and_then(|p| p.target_kind.clone()),
            applied,
            public,
        };
        self.put(at, slot);
    }

    /// `tools[at] = slot`: an array element below 2^32 - 1 (growing `length`), else a property
    /// nothing reads again.
    fn put(&mut self, at: f64, slot: Slot) {
        if let Some(i) = element(at) {
            self.tools.insert(i, slot);
            self.len = self.len.max(u64::from(i) + 1);
        }
    }

    /// #4160: replace `self.content` with the repetition-cut trimmed text (`trimmedContent` from
    /// the server's terminal event when present, else `trim_repeated_tail(&self.content)`).
    pub fn trim_repeated_content(&mut self, trimmed_override: Option<&str>) {
        self.content = match trimmed_override {
            Some(t) => t.to_owned(),
            None => crate::repetition::trim_repeated_content_tail(&self.content),
        };
    }

    /// #4160: the reply saved when the repetition guard cuts a looping turn — trimmed content
    /// (prefix plus at most one copy of the repeated unit) alongside `error: true` and the
    /// "stopped repeating" `failure` note, matching what the web client shows live.
    pub fn repetition_entry(&self, failure: &JValue) -> JValue {
        let calls = self.settled();
        let applied = calls.iter().filter(|c| c.applied).count();
        let text = if js_trim(&self.content).is_empty() {
            self.narration.as_str()
        } else {
            js_trim_start(&self.content)
        };
        let content = if js_trim(text).is_empty() { "" } else { text };
        let mut entry = vec![
            ("role".to_owned(), JValue::from("assistant")),
            ("content".to_owned(), str_value(content)),
        ];
        if let Some(model) = self.model.as_deref() {
            entry.push(("model".into(), str_value(model)));
        }
        if self.routing_decision.truthy() && !content.is_empty() {
            entry.push(("routingDecision".into(), self.routing_decision.clone()));
        }
        if let Some(target) = &self.route_target {
            entry.push(("routeTarget".into(), target.clone()));
        }
        if let Some(list) = self
            .route_fallbacks
            .as_ref()
            .filter(|_| !content.is_empty())
        {
            entry.push(("routeFallbacks".into(), JValue::Arr(list.clone())));
        }
        if !self.reasoning.is_empty() && !content.is_empty() {
            entry.push(("reasoning".into(), str_value(&self.reasoning)));
        }
        if !calls.is_empty() {
            let list = calls.iter().map(Slot::to_value).collect::<Vec<_>>();
            entry.push(("toolCalls".into(), JValue::Arr(list)));
        }
        if let Some(stats) = self.saved_stats() {
            entry.push(("stats".into(), stats));
        }
        if let Some(warning) = &self.warning {
            entry.push(("warning".into(), str_value(warning)));
        }
        if let Some(sources) = self.sources.as_ref().filter(|s| !s.is_empty()) {
            if !content.is_empty() {
                entry.push(("sources".into(), JValue::Arr(sources.clone())));
            }
        }
        let note = match &self.paused {
            Some(p) => Some(p.to_value()),
            None => (applied > 0).then(|| {
                JValue::obj([
                    ("reason", JValue::from("stopped")),
                    ("applied", JValue::Num(applied as f64)),
                ])
            }),
        };
        if let Some(note) = note {
            entry.push(("paused".into(), note));
        }
        entry.push(("error".into(), JValue::Bool(true)));
        entry.push(("failure".into(), failure.clone()));
        JValue::Obj(entry)
    }

    /// The names of the tools this reply has called so far.
    pub fn tool_names(&self) -> impl Iterator<Item = &str> {
        self.tools.values().map(|c| c.name.as_str())
    }

    /// The tool calls with nothing left running or waiting (settleToolCalls in the client).
    fn settled(&self) -> Vec<Slot> {
        self.tools
            .values()
            .map(|c| match c.status {
                Status::Done | Status::Denied => c.clone(),
                _ => Slot {
                    status: Status::Stopped,
                    ..c.clone()
                },
            })
            .collect()
    }

    /// The reply as it stood when the client went away, or `None` when there is nothing to keep
    /// (`assistantEntry()`).
    pub fn assistant_entry(&self) -> Option<JValue> {
        let calls = self.settled();
        let applied = calls.iter().filter(|c| c.applied).count();
        let stopped_note = || {
            JValue::obj([
                ("reason", JValue::from("stopped")),
                ("applied", JValue::Num(applied as f64)),
            ])
        };
        let mut entry = vec![("role".to_owned(), JValue::from("assistant"))];
        if self.failed {
            // #4160: match Node assistantEntry(): a repetition-cut turn keeps its (trimmed)
            // content plus `error: true` and the "stopped repeating" `failure` note.
            if let Some(failure) = &self.repetition_failure {
                return Some(self.repetition_entry(failure));
            }
            // A failed reply is kept only as the record of the changes it saved (#658).
            if applied == 0 {
                return None;
            }
            entry.push(("content".into(), "".into()));
            let kept = calls
                .iter()
                .filter(|c| c.status != Status::Denied)
                .map(Slot::to_value)
                .collect::<Vec<_>>();
            entry.push(("toolCalls".into(), JValue::Arr(kept)));
            let note = match &self.paused {
                Some(p @ (Paused::Declined { .. } | Paused::Unanswered { .. })) => p.to_value(),
                _ => stopped_note(),
            };
            entry.push(("paused".into(), note));
            return Some(JValue::Obj(entry));
        }
        let text = if js_trim(&self.content).is_empty() {
            self.narration.as_str()
        } else {
            js_trim_start(&self.content)
        };
        let note = match &self.paused {
            Some(Paused::Approved) => Some(JValue::obj([
                ("reason", JValue::from("approved")),
                ("applied", JValue::Num(applied as f64)),
            ])),
            Some(p) => Some(p.to_value()),
            None => (applied > 0).then(stopped_note),
        };
        // No answer and no note: the Stopped placeholder (#634); its unfinished thinking goes.
        // A reply that is only a card has something to keep.
        let stopped = js_trim(text).is_empty() && note.is_none() && self.card.is_none();
        entry.push(("content".into(), str_value(if stopped { "" } else { text })));
        let model = if stopped {
            Some(STOPPED_SENDER)
        } else {
            self.model.as_deref()
        };
        if let Some(model) = model {
            entry.push(("model".into(), str_value(model)));
        }
        if self.routing_decision.truthy() && !stopped {
            entry.push(("routingDecision".into(), self.routing_decision.clone()));
        }
        if let Some(target) = &self.route_target {
            entry.push(("routeTarget".into(), target.clone()));
        }
        if let Some(list) = self.route_fallbacks.as_ref().filter(|_| !stopped) {
            entry.push(("routeFallbacks".into(), JValue::Arr(list.clone())));
        }
        if !self.reasoning.is_empty() && !stopped {
            entry.push(("reasoning".into(), str_value(&self.reasoning)));
        }
        if !calls.is_empty() {
            let list = calls.iter().map(Slot::to_value).collect::<Vec<_>>();
            entry.push(("toolCalls".into(), JValue::Arr(list)));
        }
        if let Some(stats) = self.saved_stats() {
            entry.push(("stats".into(), stats));
        }
        if let Some(warning) = self.warning.as_ref().filter(|_| !stopped) {
            entry.push(("warning".into(), str_value(warning)));
        }
        if let Some(sources) = self.sources.as_ref().filter(|s| !s.is_empty()) {
            if !stopped {
                entry.push(("sources".into(), JValue::Arr(sources.clone())));
            }
        }
        if let Some(card) = &self.card {
            entry.push(("ui".into(), card.clone()));
        }
        if let Some(note) = note {
            entry.push(("paused".into(), note));
        }
        Some(JValue::Obj(entry))
    }

    /// The reply so far marked `interrupted`, for the partial file and a stored turn whose client
    /// left (`partialEntry()`, #1507). Unlike [`TurnRecord::assistant_entry`] it keeps the thinking
    /// when no answer was written; a failed reply, or one with nothing at all, is `None`.
    pub fn partial_entry(&self) -> Option<JValue> {
        self.cut_short("interrupted")
    }

    /// #2968: the reply ended on its card's answer (declined, nobody answered in time, or approved and run after its client left). It is whole as it stands,
    /// whether or not its client was still there.
    pub fn ended_on_a_card(&self) -> bool {
        matches!(
            self.paused,
            Some(Paused::Declined { .. } | Paused::Unanswered { .. } | Paused::Approved)
        )
    }

    /// The same reply so far marked `stopped` instead (noevia-rs#974), for a kept turn ended by an explicit Stop
    /// (`POST /api/chat/stop`): the web client's own stopped reply (web `chat-streams.ts` `stopChatStream`, #1784),
    /// which reads "You stopped this reply", not "interrupted before it finished".
    pub fn stopped_entry(&self) -> Option<JValue> {
        self.cut_short("stopped")
    }

    /// The reply so far (see [`TurnRecord::partial_entry`]) with `mark: true` last.
    fn cut_short(&self, mark: &str) -> Option<JValue> {
        if self.failed {
            return None;
        }
        let base = self.assistant_entry()?;
        let stopped =
            base.get("model").as_str() == Some(STOPPED_SENDER) && !base.get("content").truthy();
        let mut entry = if stopped {
            let mut m = vec![
                ("role".to_owned(), JValue::from("assistant")),
                ("content".to_owned(), JValue::from("")),
                ("model".to_owned(), JValue::from(STOPPED_SENDER)),
            ];
            let calls = base.get("toolCalls");
            if calls.truthy() {
                m.push(("toolCalls".into(), calls.clone()));
            }
            m
        } else {
            match base {
                JValue::Obj(items) => items,
                _ => return None,
            }
        };
        if stopped && !js_trim(&self.reasoning).is_empty() {
            wtf16::set(&mut entry, "reasoning", str_value(&self.reasoning));
        }
        let entry_value = JValue::Obj(entry);
        let has_calls = matches!(entry_value.get("toolCalls"), JValue::Arr(c) if !c.is_empty());
        if !entry_value.get("content").truthy()
            && !entry_value.get("reasoning").truthy()
            && !has_calls
            && !entry_value.get("paused").truthy()
            && !entry_value.get("ui").truthy()
        {
            return None;
        }
        let JValue::Obj(mut entry) = entry_value else {
            return None;
        };
        wtf16::set(&mut entry, mark, true.into());
        Some(JValue::Obj(entry))
    }
}

/// chat-partial.cjs `bounded(entry)`: `{ ...entry, content, savedAt }` with the newest
/// [`PARTIAL_CAP_UNITS`] of a string `content` (missing or `null`: `""`) and of a string
/// `reasoning`, `savedAt: now_ms`, and `truncated: true` when `content` was longer than the cap.
/// Other keys keep their place; a non-object entry contributes none (Node is only ever given an
/// entry object).
pub fn bounded(entry: &JValue, now_ms: i64) -> JValue {
    let mut out = match entry {
        JValue::Obj(items) => items.clone(),
        _ => Vec::new(),
    };
    let content = match entry.get("content") {
        JValue::Undefined | JValue::Null => JValue::from(""),
        JValue::Str(s) => JValue::Str(tail(s, PARTIAL_CAP_UNITS)),
        other => other.clone(),
    };
    wtf16::set(&mut out, "content", content);
    wtf16::set(&mut out, "savedAt", now_ms.into());
    if let JValue::Str(r) = entry.get("reasoning") {
        wtf16::set(
            &mut out,
            "reasoning",
            JValue::Str(tail(r, PARTIAL_CAP_UNITS)),
        );
    }
    // `entry.content && entry.content.length > CAP`: a string's or array's length, or an
    // object's own `length` property (see the module doc for which kinds of it are compared).
    let cap = PARTIAL_CAP_UNITS as f64;
    let long = match entry.get("content") {
        JValue::Str(s) => wtf16::len(s) > PARTIAL_CAP_UNITS,
        JValue::Arr(a) => a.len() > PARTIAL_CAP_UNITS,
        JValue::Obj(_) => matches!(entry.get("content").get("length"), JValue::Num(n) if *n > cap),
        _ => false,
    };
    if long {
        wtf16::set(&mut out, "truncated", true.into());
    }
    JValue::Obj(out)
}

/// What `finish({ keep })` writes for a reply the transcript did not take: [`bounded`], marked
/// `interrupted`, without the `running` marker a live save carries.
pub fn partial_file(entry: &JValue, now_ms: i64) -> JValue {
    let mut out = bounded(entry, now_ms);
    if let JValue::Obj(items) = &mut out {
        wtf16::set(items, "interrupted", true.into());
    }
    out
}

/// A `wtf16` string as UTF-16 code units.
fn units(s: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(s.len());
    let mut buf = [0u16; 2];
    for c in s.chars() {
        match wtf16::lone_unit(c) {
            Some(u) => out.push(u),
            None => out.extend_from_slice(c.encode_utf16(&mut buf)),
        }
    }
    out
}

/// UTF-16 code units as a `wtf16` string (pairs joined, lone surrogates mapped).
fn from_units(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|r| {
            r.unwrap_or_else(|e| wtf16::lone_char(e.unpaired_surrogate()).unwrap_or('\u{fffd}'))
        })
        .collect()
}

/// `a += b` for JS strings: a lone high surrogate ending `a` and a lone low one starting `b`
/// become the one character they are.
fn concat(a: &mut String, b: &str) {
    let mut rest = b.chars();
    let hi = a.chars().next_back().and_then(wtf16::lone_unit);
    let lo = rest.clone().next().and_then(wtf16::lone_unit);
    if let (Some(hi @ 0xd800..=0xdbff), Some(lo @ 0xdc00..=0xdfff)) = (hi, lo) {
        a.pop();
        a.push_str(&from_units(&[hi, lo]));
        rest.next();
        a.push_str(rest.as_str());
    } else {
        a.push_str(b);
    }
}

/// `content = content.slice(0, at) + content.slice(at + text.length)` for
/// `at = content.lastIndexOf(text)`, in UTF-16 units (a match may start or end inside a pair when
/// `text` holds a lone surrogate).
fn remove_last(content: &mut String, text: &str) {
    if !text.chars().any(|c| wtf16::lone_unit(c).is_some()) {
        // A well-formed needle only matches whole characters, so the last byte match is the
        // same occurrence.
        if let Some(at) = content.rfind(text) {
            content.replace_range(at..at + text.len(), "");
        }
        return;
    }
    let hay = units(content);
    let needle = units(text);
    if needle.is_empty() {
        return;
    }
    if let Some(at) = hay.windows(needle.len()).rposition(|w| w == needle) {
        let before = hay.get(..at).unwrap_or_default();
        let after = hay.get(at + needle.len()..).unwrap_or_default();
        *content = from_units(&[before, after].concat());
    }
}

/// `s.slice(-n)` in UTF-16 units (a pair cut in half keeps its lone low half, as in JS).
fn tail(s: &str, n: usize) -> String {
    if wtf16::len(s) <= n {
        return s.to_owned();
    }
    let all = units(s);
    from_units(all.get(all.len().saturating_sub(n)..).unwrap_or_default())
}

fn str_value(s: &str) -> JValue {
    JValue::Str(s.to_owned())
}

/// `str(ev[key])`: the string, or `""` for anything else.
fn text_of<'a>(ev: &'a JValue, key: &str) -> &'a str {
    ev.get(key).as_str().unwrap_or("")
}

fn name_or_tool(name: &str) -> String {
    if name.is_empty() { "tool" } else { name }.to_owned()
}

/// `Number.isInteger(ev.index) && ev.index >= 0 ? ev.index : …`
fn index_of(ev: &JValue) -> Option<f64> {
    let n = ev.get("index").as_num()?;
    (n.is_finite() && n.fract() == 0.0 && n >= 0.0).then_some(n)
}

/// The array element a non-negative integer index names, if it is one.
fn element(at: f64) -> Option<u32> {
    (0.0..=MAX_ARRAY_INDEX).contains(&at).then_some(at as u32)
}

fn paused_of(ev: &JValue) -> Paused {
    let applied = ev
        .get("applied")
        .as_num()
        .filter(|x| x.is_finite() && x.fract() == 0.0 && *x >= 0.0)
        .unwrap_or(0.0);
    match ev.get("reason").as_str() {
        Some(reason @ ("declined" | "unanswered" | "withdrawn")) => {
            let mut declined: Vec<String> = Vec::new();
            let list = match ev.get("declined") {
                JValue::Arr(items) => items.as_slice(),
                _ => &[],
            };
            for name in list
                .iter()
                .filter_map(JValue::as_str)
                .filter(|n| tool_name(n))
            {
                if !declined.iter().any(|d| d == name) {
                    declined.push(name.to_owned());
                }
            }
            declined.truncate(DECLINED_CAP);
            if reason == "declined" {
                Paused::Declined { applied, declined }
            } else {
                Paused::Unanswered {
                    applied,
                    declined,
                    withdrawn: reason == "withdrawn",
                }
            }
        }
        Some("approved") => Paused::Approved,
        Some("sensitive-tool-result") => Paused::Sensitive(applied),
        _ => Paused::Supervision(applied),
    }
}

/// `/^[\w.-]{1,80}$/` (no `u` flag: `\w` is ASCII; `$` is the end of input).
fn tool_name(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

/// `/^[a-z][a-z0-9-]{0,39}$/`
fn detail_code(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && s.len() <= 40
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// JS `WhiteSpace` and `LineTerminator` (what `trim` removes): unlike `char::is_whitespace`, it
/// takes U+FEFF and leaves U+0085.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

fn js_trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_space)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn ev(text: &str) -> JValue {
        wtf16::parse(text).unwrap()
    }

    #[test]
    fn halves_of_a_pair_are_held_and_rejoined() {
        let mut r = TurnRecord::at(0);
        r.observe(&ev(r#"{"type":"delta","text":"QA \ud83d"}"#));
        r.observe(&ev(r#"{"type":"delta","text":"\ude00 😀"}"#));
        // lastIndexOf of a lone high half finds it inside the last pair.
        r.observe(&ev(r#"{"type":"preamble","text":"\ud83d"}"#));
        let entry = wtf16::stringify(&r.assistant_entry().unwrap()).unwrap();
        assert_eq!(
            entry,
            r#"{"role":"assistant","content":"QA 😀 \ude00","reasoning":"\ud83d"}"#
        );
        assert_eq!(
            tail("😀😀", 1),
            wtf16::lone_char(0xde00).unwrap().to_string()
        );
        assert_eq!(tail("x😀", 2), "😀");
    }

    const FALLBACKS: &str =
        r#"[{"role":"fast","was":"qa-gone","now":"qa-here","why":"model_gone"}]"#;

    fn routed(fallbacks: Option<&str>) -> TurnRecord {
        let extra = fallbacks.map_or(String::new(), |f| format!(r#","fallbacks":{f}"#));
        let mut r = TurnRecord::at(0);
        r.observe(&ev(&format!(
            r#"{{"type":"meta","model":"qa","route":"fast","routingDecision":{{"target":"local","fallbacks":{FALLBACKS}}}{extra}}}"#
        )));
        r.observe(&ev(r#"{"type":"delta","text":"answer"}"#));
        r
    }

    /// noevia#4713: a finished reply read back from the server's copy shows what it showed live.
    #[test]
    fn what_was_shown_is_what_is_kept() {
        let mut r = TurnRecord::since(1_000, || 9_200);
        assert_eq!(r.elapsed_ms(), 8_200);
        for e in [
            r#"{"type":"meta","model":"qa-model","route":"fast","routingDecision":{}}"#,
            r#"{"type":"delta","text":"answer"}"#,
            r#"{"type":"usage","completionTokens":171,"tokensPerSecond":123.6,"timeToFirstToken":3.52,"drafted":200,"accepted":198,"contextUsed":900,"contextSize":32768,"elapsedMs":8150}"#,
        ] {
            r.observe(&ev(e));
        }
        let entry = r.assistant_entry().unwrap();
        assert_eq!(entry.get("model").as_str(), Some("Auto (fast) · qa-model"));
        assert_eq!(
            wtf16::stringify(entry.get("stats")).unwrap(),
            r#"{"completionTokens":171,"tokensPerSecond":123.6,"elapsedMs":8150,"mtpRate":0.99,"contextUsed":900,"contextSize":32768,"firstTokenSeconds":3.52}"#
        );
    }

    #[test]
    fn a_picked_model_is_named_and_unreported_figures_are_left_out() {
        let mut r = TurnRecord::since(1_000, || 9_200);
        r.observe(&ev(r#"{"type":"meta","model":"qa-model"}"#));
        r.observe(&ev(r#"{"type":"delta","text":"answer"}"#));
        r.observe(&ev(
            r#"{"type":"usage","drafted":0,"accepted":0,"contextUsed":null,"contextSize":0}"#,
        ));
        let entry = r.assistant_entry().unwrap();
        assert_eq!(entry.get("model").as_str(), Some("qa-model"));
        assert_eq!(
            wtf16::stringify(entry.get("stats")).unwrap(),
            r#"{"elapsedMs":8200}"#
        );
    }

    #[test]
    fn a_role_that_fell_back_is_kept_on_the_entry_and_in_the_decision() {
        let entry = routed(Some(FALLBACKS)).assistant_entry().unwrap();
        assert_eq!(entry.get("routeFallbacks"), &ev(FALLBACKS));
        assert_eq!(
            entry.get("routingDecision").get("fallbacks"),
            &ev(FALLBACKS)
        );
        // A partial (the client left) keeps it too.
        let partial = routed(Some(FALLBACKS)).partial_entry().unwrap();
        assert_eq!(partial.get("routeFallbacks"), &ev(FALLBACKS));
    }

    #[test]
    fn no_fallback_leaves_no_field() {
        for note in [None, Some("[]"), Some("\"x\""), Some("[1,null]")] {
            let entry = routed(note).assistant_entry().unwrap();
            assert_eq!(entry.get("routeFallbacks"), &JValue::Undefined, "{note:?}");
        }
    }

    #[test]
    fn a_turn_without_a_decision_still_says_it_fell_back() {
        let mut r = TurnRecord::at(0);
        r.observe(&ev(&format!(
            r#"{{"type":"meta","model":"qa","fallbacks":{FALLBACKS}}}"#
        )));
        r.observe(&ev(r#"{"type":"delta","text":"answer"}"#));
        let entry = r.assistant_entry().unwrap();
        assert_eq!(entry.get("routeFallbacks"), &ev(FALLBACKS));
        assert_eq!(entry.get("routingDecision"), &JValue::Undefined);
    }

    #[test]
    fn the_note_is_bounded_and_the_stopped_placeholder_has_none() {
        let many = format!("[{}]", vec![r#"{"role":"fast"}"#; 20].join(","));
        let entry = routed(Some(&many)).assistant_entry().unwrap();
        assert!(matches!(entry.get("routeFallbacks"), JValue::Arr(a) if a.len() == FALLBACKS_CAP));
        let mut r = TurnRecord::at(0);
        r.observe(&ev(&format!(
            r#"{{"type":"meta","model":"qa","route":"fast","fallbacks":{FALLBACKS}}}"#
        )));
        r.observe(&ev(r#"{"type":"tool","index":0,"name":"qa_tool"}"#));
        let stopped = r.assistant_entry().unwrap();
        assert_eq!(stopped.get("model").as_str(), Some(STOPPED_SENDER));
        assert_eq!(stopped.get("routeFallbacks"), &JValue::Undefined);
    }

    #[test]
    fn a_failed_reply_is_never_recorded_with_a_failure_action() {
        let mut r = routed(Some(FALLBACKS));
        r.observe(&ev(r#"{"type":"tool","index":0,"name":"qa_write"}"#));
        r.observe(&ev(
            r#"{"type":"tool_result","index":0,"name":"qa_write","applied":true,"result":"ok"}"#,
        ));
        r.observe(&ev(r#"{"type":"error","message":"qa"}"#));
        let entry = r.assistant_entry();
        if let Some(e) = entry {
            assert_eq!(e.get("failureAction"), &JValue::Undefined);
        }
        assert!(
            routed(Some(FALLBACKS))
                .partial_entry()
                .unwrap()
                .get("failureAction")
                == &JValue::Undefined
        );
    }

    #[test]
    fn the_remaining_differences() {
        // A string `length` (JS: "70000" > 65536 is true) never counts as over the cap.
        let out = bounded(&ev(r#"{"content":{"length":"70000"}}"#), 1);
        assert_eq!(out.get("truncated"), &JValue::Undefined);
        // Inputs the record never sees: Infinity, and text in the range lone surrogates use.
        assert!(wtf16::parse(r#"{"type":"usage","promptTokens":1e400}"#).is_err());
        assert!(wtf16::parse("{\"type\":\"delta\",\"text\":\"\u{10f800}\"}").is_err());
    }

    #[test]
    fn indexes_far_past_the_array_cost_nothing() {
        let mut r = TurnRecord::at(0);
        r.observe(&ev(
            r#"{"type":"tool","index":4294967294,"name":"qa_last"}"#,
        ));
        r.observe(&ev(
            r#"{"type":"tool","index":4294967295,"name":"qa_property"}"#,
        ));
        r.observe(&ev(r#"{"type":"tool","index":1e300,"name":"qa_property"}"#));
        let calls = r.assistant_entry().unwrap().get("toolCalls").clone();
        assert!(matches!(&calls, JValue::Arr(c) if c.len() == 1));
        // length is now 2^32 - 1: an append lands on a property, as in JS.
        r.observe(&ev(r#"{"type":"tool","name":"qa_append"}"#));
        assert_eq!(r.assistant_entry().unwrap().get("toolCalls"), &calls);
    }

    /// #4160 (MED #2): Rust `TurnRecord::assistant_entry()` matches Node `assistantEntry()`
    /// when `failed && repetition`, and preserves streamed content on a reasoning-loop cut.
    #[test]
    fn repetition_cut_assistant_entry_matches_node_and_preserves_reasoning_cut_csv_4160() {
        let note = crate::native::text::REPETITION_STOP_WARNING;
        let unit = "The quick brown fox jumps over the lazy dog. ";
        let mut r = TurnRecord::at(1_794_571_200_000);
        r.observe(&JValue::obj([
            ("type", JValue::from("delta")),
            (
                "text",
                JValue::from(format!("Summary:\n{}", unit.repeat(96))),
            ),
        ]));
        r.observe(&JValue::obj([
            ("type", JValue::from("error")),
            ("code", JValue::from("repetition_loop")),
            ("repetitionSource", JValue::from("content")),
            ("text", JValue::from(note)),
            (
                "trimmedContent",
                JValue::from("Summary:\nThe quick brown fox jumps over the lazy dog."),
            ),
        ]));
        let entry = r.assistant_entry().unwrap();
        assert_eq!(
            js_json::wtf16::stringify(&entry).unwrap(),
            format!(
                r#"{{"role":"assistant","content":"Summary:\nThe quick brown fox jumps over the lazy dog.","error":true,"failure":"{note}"}}"#
            )
        );

        // Reasoning-loop cut after a 300-row CSV keeps all 300 rows untouched.
        let header = "date,item,qty,price,status,warehouse\n";
        let row = "2026-01-01,widget,0,0.00,pending,warehouse-a\n";
        let csv = format!("{header}{}", row.repeat(300));
        let mut r_csv = TurnRecord::at(1_794_571_200_000);
        r_csv.observe(&JValue::obj([
            ("type", JValue::from("delta")),
            ("text", JValue::from(csv.as_str())),
        ]));
        r_csv.observe(&JValue::obj([
            ("type", JValue::from("error")),
            ("code", JValue::from("repetition_loop")),
            ("repetitionSource", JValue::from("reasoning")),
            ("text", JValue::from(note)),
        ]));
        let csv_entry = r_csv.assistant_entry().unwrap();
        assert_eq!(csv_entry.get("content").as_str(), Some(csv.as_str()));
        assert_eq!(csv_entry.get("error"), &JValue::Bool(true));
        assert_eq!(csv_entry.get("failure").as_str(), Some(note));
    }
}
