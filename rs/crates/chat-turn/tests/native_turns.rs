//! The native continuation replayed against the recorded Node turns (`record_turns.cjs`): each case's
//! `prepared` frame (recorded from core's hand-off) is run by `chat_turn::native::run`, then the turn's
//! end ([`Saving::finish`]), against a host that answers only what the recording says Node's edges
//! answered: the engine's rounds and bytes, the model manager, the tool bridges (`bridge`), and the
//! other stubs after the cut (`stubs`: the tool policy, the chat-wide grant, the approval decision, the
//! tombstones, the template tools gate, the engine's busy signal), each asked in Node's order per stub. The
//! skills bridges (#272, #546) are in `bridge` too, in Node's order with the tool bridges; a read's ledger file
//! (core's record) lands in the workspace files as the bridge answers, and the files the preparation wrote
//! (`handoff.files`, a pinned skill's ledger) are there from the start. The clock moves on with the engine's
//! `{ tick }` frames, as the recorder's does.
//!
//! Everything after the cut must be Node's, byte for byte: the events, the engine requests (url,
//! headers, body, whether streamed, the deadline), the approval requests, every field of each tool run,
//! the tools run, the store calls and the workspace files; and every recorded answer must be asked for.
//!
//! The host gives the lease back the moment the client leaves, as Node's `close` handler does, so what
//! the turn still does after that (an audit, the bridge's count of a tool that was running) follows it.
//!
//! Every recorded prepared turn runs; a case not covered yet would be named in `NOT_YET`, with why.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use chat_turn::after::{Keep, Saving};
use chat_turn::egress::Egress;
use chat_turn::host::{
    Answer, EditTarget, EngineRequest, GateRefusal, Host, Ran, Read, Scrub, Skill, Target, ToolRun,
};
use chat_turn::js;
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::prepared::Prepared;
use chat_turn::record::TurnRecord;
use js_json::{wtf16, JValue};
use sha2::{Digest, Sha256};

const FIXED_NOW: f64 = 1_794_571_200_000.0;

/// The cases this step does not run yet, and why.
const NOT_YET: [(&str, &str); 0] = [];

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// An engine answer from the script: chunks to read, or the body text.
#[derive(Debug, Default)]
struct Body {
    chunks: Vec<Chunk>,
    at: usize,
    text: String,
}

#[derive(Debug, Clone)]
enum Chunk {
    Bytes(Vec<u8>),
    Leave,
    Stall,
    /// The clock moves on this many milliseconds before the next chunk.
    Tick(f64),
}

struct Script {
    case: JValue,
    rounds: Vec<JValue>,
    next: Mutex<usize>,
    left: Mutex<bool>,
    events: Mutex<Vec<String>>,
    requests: Mutex<Vec<EngineRequest>>,
    stores: Mutex<Vec<JValue>>,
    files: Mutex<BTreeMap<String, String>>,
    bridge: Mutex<Vec<JValue>>,
    /// The other stubs' recorded answers after the cut, asked in order per stub.
    stubs: Mutex<Vec<JValue>>,
    approvals: Mutex<Vec<String>>,
    executions: Mutex<Vec<String>>,
    uuids: Mutex<u64>,
    /// The policy reads past the recording in a redeem-refusal case (D17: exactly one).
    extra_policy_reads: Mutex<u32>,
    leased: Mutex<bool>,
    /// The chat used the Diary.
    used_diary: bool,
    /// The turn's lease: the recorder's gate counts the leases taken before the cut (a Vision role's description).
    lease: String,
    loaded: Mutex<bool>,
    /// Every event the turn sent, the client's leaving aside, with whether it had left.
    observed: Mutex<Vec<(JValue, bool)>>,
    /// How far the engine's `{ tick }` frames moved the clock on.
    clock: Mutex<f64>,
    /// The skills bridges that give no answer (core unreachable): the named differences' tests.
    down: Vec<&'static str>,
    /// With `skills-revoked` down: how many revocation checks are still answered first.
    revoked_answers: Mutex<usize>,
    /// The engine's busy signal yields once before it answers (two turns interleaved: noevia#2591).
    busy_yields: bool,
    /// The model the model manager reports loaded, when not the case's (an empty model: noevia#2591).
    serving: Option<String>,
    /// #3570: the turn's timing lines.
    stage_lines: Mutex<Vec<String>>,
    /// #3570: answer from a usable gate prefetch (off for the Node replays: Node at the pin has no such rule).
    from_prefetch: bool,
}

/// One `Pending` before `Ready`: an await point a second turn can run in.
struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            Poll::Pending
        }
    }
}

/// The per-start id the recording's grant contexts carry (record_turns.cjs NOEVIA_START_ID).
const START_ID: &str = "0123456789abcdef0123456789abcdef";

/// The bytes the recorder's engine sent for one streamed round, exactly (`input.chunks`).
fn chunks_of(recorded: &JValue) -> Vec<Chunk> {
    let JValue::Arr(items) = recorded else {
        return Vec::new();
    };
    items
        .iter()
        .map(|c| match c {
            JValue::Str(m) if m == "leave" => Chunk::Leave,
            JValue::Str(m) if m == "stall" => Chunk::Stall,
            JValue::Str(m) if m == "wait" => Chunk::Bytes(Vec::new()),
            _ if c.get("tick").as_num().is_some() => Chunk::Tick(c.get("tick").as_num().unwrap()),
            _ if c.get("text").as_str().is_some() => {
                Chunk::Bytes(c.get("text").as_str().unwrap().as_bytes().to_vec())
            }
            _ => Chunk::Bytes(base64(c.get("b64").as_str().unwrap())),
        })
        .collect()
}

/// How many engine requests and store calls the recorded turn made before the cut (a Vision role's
/// description: its request and its lease); the native turn starts after them.
fn before_cut(case: &JValue) -> (usize, usize) {
    let count = |k: &str| case.get("handoff").get(k).as_num().unwrap_or(0.0) as usize;
    (count("requests"), count("stores"))
}

fn base64(text: &str) -> Vec<u8> {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for b in text.bytes().filter(|b| *b != b'=') {
        acc = (acc << 6) | ABC.iter().position(|x| *x == b).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

impl Script {
    fn new(case: JValue) -> Script {
        let JValue::Arr(rounds) = case.get("input").get("rounds").clone() else {
            panic!()
        };
        let case_loaded = case.get("input").get("loaded") != &JValue::Bool(false);
        let recorded = |key: &str| match case.get(key) {
            JValue::Arr(b) => b.clone(),
            _ => Vec::new(),
        };
        let (recorded_bridge, recorded_stubs) = (recorded("bridge"), recorded("stubs"));
        let recorded_stubs = without_asked_anyway_grants(&case, recorded_stubs);
        let (skip, before) = before_cut(&case);
        let earlier = recorded("stores")
            .iter()
            .take(before)
            .filter(|s| s.get("op").as_str() == Some("modelManager.acquireLease"))
            .count();
        let seeded: BTreeMap<String, String> = match case.get("handoff").get("files") {
            JValue::Obj(files) => files
                .iter()
                .map(|(k, v)| (k.clone(), js::stringify(v)))
                .collect(),
            _ => BTreeMap::new(),
        };
        Script {
            case,
            rounds,
            next: Mutex::new(skip),
            left: Mutex::new(false),
            events: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            stores: Mutex::new(Vec::new()),
            files: Mutex::new(seeded),
            bridge: Mutex::new(recorded_bridge),
            stubs: Mutex::new(recorded_stubs),
            approvals: Mutex::new(Vec::new()),
            executions: Mutex::new(Vec::new()),
            uuids: Mutex::new(0),
            extra_policy_reads: Mutex::new(0),
            leased: Mutex::new(false),
            lease: format!("qa-lease-{}", earlier + 1),
            loaded: Mutex::new(case_loaded),
            observed: Mutex::new(Vec::new()),
            clock: Mutex::new(0.0),
            down: Vec::new(),
            revoked_answers: Mutex::new(0),
            busy_yields: false,
            used_diary: false,
            serving: None,
            stage_lines: Mutex::new(Vec::new()),
            from_prefetch: false,
        }
    }

    /// The next recorded bridge call, which must be `op`.
    fn bridged(&self, op: &str) -> JValue {
        let next = self.bridge.lock().unwrap().remove(0);
        assert_eq!(next.get("op").as_str(), Some(op), "the next bridge call");
        next
    }

    fn skill_list(v: &JValue) -> Vec<Skill> {
        let JValue::Arr(items) = v else {
            panic!("not a skill list: {v:?}")
        };
        items
            .iter()
            .map(|k| Skill {
                file: k.get("file").as_str().unwrap().to_string(),
                hash: k.get("hash").as_str().unwrap().to_string(),
                name: k.get("name").as_str().unwrap().to_string(),
            })
            .collect()
    }

    fn chat_asked(&self, recorded: &JValue, chat_id: Option<&str>) {
        // chat.cjs's chatId: the frame's (a Diary extras turn's is made up for it), else the request's.
        let frame = self
            .case
            .get("handoff")
            .get("prepared")
            .get("chat")
            .get("id");
        let want = frame
            .as_str()
            .or_else(|| self.case.get("input").get("body").get("chatId").as_str());
        assert_eq!(chat_id, want, "the chat a skills bridge names");
        if !matches!(recorded, JValue::Undefined) {
            assert_eq!(recorded.as_str(), chat_id, "the chat the scrub ran for");
        }
    }

    fn store(&self, op: &str, mut pairs: Vec<(&str, JValue)>) {
        pairs.insert(0, ("op", js::s(op)));
        self.stores.lock().unwrap().push(js::obj(pairs));
    }

    fn file_name(id: &str) -> String {
        format!("context-{}.json", context_fit::fingerprint(&js::s(id)))
    }

    /// The next recorded answer of stub `op`, whose recorded question must be `asked`.
    fn answer(&self, op: &str, asked: &[(&str, JValue)]) -> JValue {
        let mut stubs = self.stubs.lock().unwrap();
        let at = stubs
            .iter()
            .position(|s| s.get("op").as_str() == Some(op))
            .unwrap_or_else(|| panic!("Node's {op} was not asked this often (asked {asked:?})"));
        let entry = stubs.remove(at);
        for (k, v) in asked {
            assert_eq!(
                js::stringify(entry.get(k)),
                js::stringify(v),
                "{op}: the question's {k}"
            );
        }
        entry.get("answer").clone()
    }

    /// The client goes away: the front gives the lease back at once, as Node's `close` handler does.
    fn leave(&self) {
        *self.left.lock().unwrap() = true;
        self.release_lease();
    }
}

/// noevia#2575, a named difference: the native gate asks no grant for a call it asks about anyway (a
/// provenance hit, an Automatic-only write), where chat.cjs asks the front for a ticket and drops it.
/// Those recorded grant checks are not answered here (record_turns.cjs marks each with its tool and, for
/// a provenance hit, `askedAnyway`).
fn without_asked_anyway_grants(case: &JValue, stubs: Vec<JValue>) -> Vec<JValue> {
    let automatic_only: Vec<&str> = match case
        .get("handoff")
        .get("prepared")
        .get("automaticOnlyWrites")
    {
        JValue::Arr(names) => names.iter().filter_map(|n| n.as_str()).collect(),
        _ => Vec::new(),
    };
    stubs
        .into_iter()
        .filter(|s| {
            s.get("op").as_str() != Some("chatWideApproved")
                || !(s.get("askedAnyway") == &JValue::Bool(true)
                    || s.get("tool")
                        .as_str()
                        .is_some_and(|t| automatic_only.contains(&t)))
        })
        .collect()
}

impl Host for Script {
    type Body = Body;

    fn emit(&self, event: &JValue) {
        let left = *self.left.lock().unwrap();
        self.observed.lock().unwrap().push((event.clone(), left));
        if !left {
            self.events.lock().unwrap().push(js::stringify(event));
        }
    }

    fn left(&self) -> bool {
        *self.left.lock().unwrap()
    }

    fn now_ms(&self) -> f64 {
        FIXED_NOW + *self.clock.lock().unwrap()
    }

    fn answer_from_prefetch(&self) -> bool {
        self.from_prefetch
    }

    fn stage_log(&self, line: &str) {
        self.stage_lines.lock().unwrap().push(line.to_string());
    }

    async fn lease(&self, model: &str) -> Result<Option<Vec<(String, String)>>, GateRefusal> {
        let refusal = self.case.get("input").get("leaseRefusal");
        if refusal.is_object() {
            return Err(GateRefusal {
                text: refusal.get("publicMessage").as_str().unwrap().to_string(),
                code: refusal.get("code").as_str().map(str::to_string),
                retryable: refusal.get("retryable").as_bool(),
            });
        }
        *self.leased.lock().unwrap() = true;
        self.store(
            "modelManager.acquireLease",
            vec![
                ("model", js::s(model)),
                ("lease", js::s(self.lease.clone())),
            ],
        );
        Ok(Some(vec![("X-Noevia-Lease".into(), self.lease.clone())]))
    }

    async fn health(&self) -> Option<JValue> {
        let ctx = self.case.get("input").get("ctxSize").clone();
        let model = self.serving.clone().unwrap_or_else(|| {
            self.case
                .get("input")
                .get("project")
                .get("model")
                .as_str()
                .unwrap_or("qa-model")
                .to_string()
        });
        let rows = if *self.loaded.lock().unwrap() {
            vec![js::obj([
                ("model_name", js::s(model)),
                ("loaded", JValue::Bool(true)),
                ("recipe_options", js::obj([("ctx_size", ctx)])),
            ])]
        } else {
            Vec::new()
        };
        Some(js::obj([("all_models_loaded", JValue::Arr(rows))]))
    }

    async fn load(&self, model: &str) -> bool {
        self.store("modelManager.load", vec![("model", js::s(model))]);
        *self.loaded.lock().unwrap() = true;
        true
    }

    async fn template_allows_tools(&self, model: &str) -> bool {
        self.answer("allowsTools", &[("model", js::s(model))]) == JValue::Bool(true)
    }

    async fn request(&self, request: &EngineRequest) -> Result<Answer<Body>, String> {
        self.requests.lock().unwrap().push(request.clone());
        if self.down.contains(&"engine-hang") {
            // An engine that accepts the connection and never answers: only a deadline ends the wait.
            assert!(
                request.first_byte_ms.is_some(),
                "a request with no deadline would wait forever"
            );
            return Err("timed out waiting for the engine".to_string());
        }
        let mut next = self.next.lock().unwrap();
        let round = self
            .rounds
            .get(*next)
            .cloned()
            .unwrap_or_else(|| panic!("no engine round {}", *next + 1));
        *next += 1;
        if let Some(t) = round.get("throws").as_str() {
            return Err(t.to_string());
        }
        if let Some(status) = round.get("status").as_num().filter(|s| *s != 200.0) {
            let text = round.get("body").as_str().unwrap_or("").to_string();
            let headers = match round.get("headers") {
                JValue::Obj(pairs) => pairs
                    .iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect(),
                _ => Vec::new(),
            };
            return Ok(Answer {
                status: status as u16,
                headers,
                body: Body {
                    text,
                    ..Body::default()
                },
            });
        }
        if round.get("json").is_object() {
            return Ok(Answer {
                status: 200,
                headers: Vec::new(),
                body: Body {
                    text: js::stringify(round.get("json")),
                    ..Body::default()
                },
            });
        }
        let recorded = self.case.get("input").get("chunks").clone();
        let JValue::Arr(per_round) = recorded else {
            panic!()
        };
        Ok(Answer {
            status: 200,
            headers: Vec::new(),
            body: Body {
                chunks: chunks_of(&per_round[*next - 1]),
                ..Body::default()
            },
        })
    }

    async fn read(&self, body: &mut Body, idle_ms: Option<u64>) -> Read {
        if *self.left.lock().unwrap() {
            return Read::Aborted;
        }
        if self.down.contains(&"no-first-chunk") {
            // Headers sent, no chunk ever: only a limit on the first read ends the wait.
            return match idle_ms {
                Some(_) => Read::Idle,
                None => panic!("a first read with no limit would wait forever"),
            };
        }
        while let Some(Chunk::Tick(ms)) = body.chunks.get(body.at) {
            *self.clock.lock().unwrap() += *ms;
            body.at += 1;
        }
        let Some(chunk) = body.chunks.get(body.at).cloned() else {
            return Read::End;
        };
        body.at += 1;
        match chunk {
            Chunk::Bytes(b) => Read::Chunk(b),
            Chunk::Leave => {
                self.leave();
                Read::Aborted
            }
            Chunk::Stall => match idle_ms {
                Some(_) => Read::Idle,
                None => panic!("a stall before the first output would wait forever"),
            },
            Chunk::Tick(_) => unreachable!(),
        }
    }

    async fn text(&self, body: Body, cap: usize) -> (String, bool) {
        let capped = body.text.len() > cap;
        (body.text, capped)
    }

    fn read_state(&self, id: &str) -> JValue {
        match self.files.lock().unwrap().get(&Script::file_name(id)) {
            Some(text) => wtf16::parse(text).unwrap(),
            None => js::obj(Vec::<(String, JValue)>::new()),
        }
    }

    fn save_state(&self, id: &str, state: &JValue) -> Result<(), String> {
        self.files
            .lock()
            .unwrap()
            .insert(Script::file_name(id), js::stringify(state));
        Ok(())
    }

    fn release_lease(&self) {
        if std::mem::take(&mut *self.leased.lock().unwrap()) {
            self.store("lease.release", vec![("lease", js::s(self.lease.clone()))]);
        }
    }

    fn mark_tools_unsupported(&self, model: &str) {
        self.store(
            "templateToolsGate.markUnsupported",
            vec![("model", js::s(model))],
        );
    }

    fn gate_record(&self, event: &str, tool: &str) {
        self.store(
            "toolGate.record",
            vec![("event", js::s(event)), ("tool", js::s(tool))],
        );
    }

    async fn engine_busy(&self) -> bool {
        if self.busy_yields {
            YieldOnce(false).await;
        }
        self.answer("inferenceBusy", &[("n", js::n(1.0))]) == JValue::Bool(true)
    }

    async fn condense(
        &self,
        kind: &str,
        message: &str,
        tool: &str,
        result_text: &str,
        model: &str,
    ) -> Option<(String, JValue)> {
        // The recorder answers core's framing reasoner (framing-reasoner.cjs condense) with the case's packet.
        // `reasoner.leave`: the client goes away as it is asked; the front's call then loses to the leaving.
        let leave = self.case.get("input").get("reasoner").get("leave") == &JValue::Bool(true);
        let answer = self.answer(
            "condense",
            &[
                ("kind", js::s(kind)),
                ("message", js::s(message)),
                ("tool", js::s(tool)),
                ("resultText", js::s(result_text)),
                ("model", js::s(model)),
            ],
        );
        if leave {
            self.leave();
            return None;
        }
        let rendered = answer.get("rendered").as_str()?.to_string();
        Some((rendered, answer.get("trace").clone()))
    }

    async fn reasoner_trace(&self, trace: &JValue, answer_chars: f64, answer_ms: f64) {
        // Core's reasoner-trace op: appended only when the person opted in (the case's `reasoner.traces`), as
        // chat.cjs builds the entry ({...trace, answerChars, timings: {...timings, answerMs}}).
        if self.case.get("input").get("reasoner").get("traces") != &JValue::Bool(true) {
            return;
        }
        let mut timings = trace.get("timings").clone();
        js::set(&mut timings, "answerMs", js::n(answer_ms));
        let mut entry = trace.clone();
        js::set(&mut entry, "answerChars", js::n(answer_chars));
        js::set(&mut entry, "timings", timings);
        self.store("reasoningTraces.append", vec![("entry", entry)]);
    }

    async fn supervise(&self, round: i32, outputs: &[JValue], goal: &str, wrote: bool) -> String {
        // The recorder answers core's supervisor (step-supervision.cjs decide) with the case's verdicts.
        self.answer(
            "supervise",
            &[
                ("round", js::n(f64::from(round))),
                ("goal", js::s(goal)),
                ("wrote", JValue::Bool(wrote)),
                ("outputs", JValue::Arr(outputs.to_vec())),
            ],
        )
        .as_str()
        .unwrap_or("continue")
        .to_string()
    }

    async fn title_auto_named(&self, list: Option<&str>, chat: &str, first: &str) -> bool {
        self.store(
            "chatTitles.autoNamed",
            vec![
                ("listId", list.map_or(JValue::Null, js::s)),
                ("chatId", js::s(chat)),
                ("first", js::s(first)),
            ],
        );
        self.case.get("input").get("titles").get("autoNamed") != &JValue::Bool(false)
    }

    async fn chat_used_diary(&self, _chat: &str) -> bool {
        self.used_diary
    }

    fn title_save(&self, list: Option<&str>, chat: &str, title: &str, first: &str) {
        self.store(
            "chatTitles.save",
            vec![
                ("listId", list.map_or(JValue::Null, js::s)),
                ("chatId", js::s(chat)),
                ("title", js::s(title)),
                ("first", js::s(first)),
            ],
        );
    }

    fn record_usage(&self, model: &str, reported: &JValue) {
        self.store(
            "recordUsage",
            vec![("model", js::s(model)), ("reported", reported.clone())],
        );
    }

    fn user_id(&self) -> String {
        "qa-user".into()
    }

    fn uuid(&self) -> String {
        let mut n = self.uuids.lock().unwrap();
        *n += 1;
        format!("00000000-0000-4000-8000-{:012}", *n)
    }

    fn tool_policy(&self, name: &str, write: bool) -> String {
        // Named difference (D17): the native gate reads the policy for dispatch before core's execute bridge
        // redeems the grant; chat.cjs redeems first and stops there when the redeem is refused or unchecked, so
        // its recording has one policy read fewer. Those cases' writes ask (the default).
        let redeem_refused = self
            .case
            .get("input")
            .get("approvalFront")
            .get("redeem")
            .as_str()
            .is_some();
        let left = self
            .stubs
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.get("op").as_str() == Some("policy"));
        if redeem_refused && !left {
            // Exactly one read more than Node's.
            let mut extra = self.extra_policy_reads.lock().unwrap();
            *extra += 1;
            assert_eq!(*extra, 1, "more than the one extra policy read");
            return "ask".into();
        }
        self.answer(
            "policy",
            &[("name", js::s(name)), ("write", JValue::Bool(write))],
        )
        .as_str()
        .unwrap()
        .to_string()
    }

    async fn write_target(&self, name: &str, args: &str, _chat_key: Option<&str>) -> Target {
        let next = self.bridge.lock().unwrap().remove(0);
        assert_eq!(
            (
                next.get("op").as_str(),
                next.get("name").as_str(),
                next.get("args").as_str()
            ),
            (Some("target"), Some(name), Some(args))
        );
        let found = next.get("found");
        if let Some(e) = found.get("error").as_str() {
            Target::Refused(e.to_string())
        } else if let Some(t) = found.get("target").as_str() {
            Target::Found {
                target: t.to_string(),
                kind: found.get("kind").as_str().map(str::to_string),
            }
        } else {
            Target::None
        }
    }

    async fn edit_target(&self, project_id: Option<&str>, name: &str, args: &str) -> EditTarget {
        let next = self.bridge.lock().unwrap().remove(0);
        assert_eq!(
            (next.get("op").as_str(), next.get("args").as_str()),
            (Some("edit-target"), Some(args)),
            "{name}: the edit target asked"
        );
        // chat.cjs resolves against the turn's own project (`project ? getProject(project.id) : null`).
        assert_eq!(
            project_id,
            self.case.get("input").get("project").get("id").as_str()
        );
        let found = next.get("found");
        match (found.get("error").as_str(), found.get("path").as_str()) {
            (Some(e), _) => EditTarget::Refused(e.to_string()),
            (None, Some(path)) => EditTarget::Found {
                path: path.to_string(),
                account: found.get("account").as_str().map(str::to_string),
                digest: found.get("digest").as_str().unwrap().to_string(),
            },
            _ => EditTarget::Failed,
        }
    }

    async fn permission_binding(
        &self,
        chat_id: Option<&str>,
        scope: &str,
        _holder: &JValue,
    ) -> Result<JValue, ()> {
        let Some(chat) = chat_id else {
            return Ok(JValue::Null);
        };
        let context = js::obj([
            ("canonicalChatId", js::s(chat)),
            ("holder", js::obj([("kind", js::s("absent"))])),
            ("generation", js::s("0")),
            ("start", js::s(START_ID)),
            ("tombstoned", JValue::Bool(false)),
        ]);
        Ok(js::obj([
            ("user", js::s("qa-user")),
            ("canonicalChatId", js::s(chat)),
            ("scope", js::s(scope)),
            ("context", context),
        ]))
    }

    async fn chat_wide_approved(
        &self,
        chat_id: Option<&str>,
        scope: &str,
        _binding: &JValue,
        _exchange_key: &str,
    ) -> Option<String> {
        // `leaveInGrant`: the client goes away while the grant check is out; its answer still comes.
        if self
            .case
            .get("input")
            .get("approvalFront")
            .get("leaveInGrant")
            == &JValue::Bool(true)
        {
            self.leave();
        }
        (self.answer(
            "chatWideApproved",
            &[
                ("chatId", chat_id.map_or(JValue::Null, js::s)),
                ("scope", js::s(scope)),
            ],
        ) == JValue::Bool(true))
        .then(|| "0123456789abcdef0123456789abcdef".to_string())
    }

    async fn open_approval(&self, _request: &JValue) -> bool {
        self.answer("openApproval", &[]) == JValue::Bool(true)
    }

    async fn await_approval(&self, request: &JValue) -> String {
        self.approvals.lock().unwrap().push(js::stringify(request));
        let left = self
            .stubs
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.get("op").as_str() == Some("awaitApproval"))
            .is_some_and(|s| s.get("left") == &JValue::Bool(true));
        let decision = self.answer("awaitApproval", &[]);
        if left {
            // The card was open when the client left: the gate's abortSignal answers 'aborted'.
            self.leave();
        }
        decision.as_str().unwrap().to_string()
    }

    async fn revoke_grant(&self, chat_id: Option<&str>) {
        self.store(
            "revokeChatGrant",
            vec![
                ("userId", js::s("qa-user")),
                ("chatId", chat_id.map_or(JValue::Null, js::s)),
            ],
        );
    }

    /// #844: the hold's codes-only routing log entry, as Node logged it (`routingModes.log`, a stub after the cut).
    fn routing_held(&self, entry: &JValue, line: &str) {
        let answer = self.answer("routingLog", &[]);
        assert_eq!(
            js::stringify(entry),
            js::stringify(&answer),
            "the hold's log entry"
        );
        assert!(line.starts_with("[routing] tool result held from cloud flag="));
    }

    fn audit(&self, event: &str, details: &JValue) {
        self.store(
            "audit",
            vec![
                ("event", js::s(event)),
                ("actor", js::s("qa-user")),
                ("subject", js::s("qa-user")),
                ("details", details.clone()),
            ],
        );
    }

    async fn execute_tool(&self, run: &ToolRun) -> Ran {
        // A grant is redeemed by the execute bridge itself: Node's redeem answer comes first (D17).
        if let Some(grant) = &run.grant {
            assert_eq!(grant.chat, "qa-chat-1", "the grant's chat");
            let redeemed = self.answer("redeemChatGrant", &[("scope", js::s(grant.scope.clone()))]);
            match redeemed.as_str() {
                Some("refused") => return Ran::Refused,
                Some("unavailable") => return Ran::Unavailable,
                _ => {}
            }
        }
        let next = self.bridge.lock().unwrap().remove(0);
        assert_eq!(
            next.get("fenced") == &JValue::Bool(true),
            run.grant.is_some(),
            "the tool run under a redeemed grant"
        );
        // Every field the bridge request carries, as Node passed it to executeToolCall.
        let opt = |v: &Option<String>| v.clone().map_or(JValue::Null, js::s);
        let asked = js::obj([
            ("op", js::s("execute")),
            ("projectId", opt(&run.project_id)),
            ("name", js::s(run.name.clone())),
            ("args", js::s(run.args.clone())),
            (
                "allowed",
                JValue::Arr(run.allowed.iter().cloned().map(js::s).collect()),
            ),
            (
                "routes",
                JValue::Arr(
                    run.routes
                        .iter()
                        .map(|(n, s)| JValue::Arr(vec![js::s(n.clone()), js::s(s.clone())]))
                        .collect(),
                ),
            ),
            ("chatKey", opt(&run.chat_key)),
            ("exchangeKey", js::s(run.exchange_key.clone())),
        ]);
        let JValue::Obj(fields) = &asked else {
            panic!()
        };
        assert_eq!(
            next.get("editTarget").as_str(),
            run.edit_target.as_deref(),
            "the tool run's editTarget"
        );
        for (k, v) in fields {
            assert_eq!(
                js::stringify(next.get(k)),
                js::stringify(v),
                "the tool run's {k}"
            );
        }
        // The recorder lists what the Drive and MCP tool engines ran; core's built-in tools run in its toolboxes.
        if !["read_project_file", "get_current_time", "space_page_save"]
            .contains(&run.name.as_str())
        {
            self.executions.lock().unwrap().push(run.name.clone());
        }
        if let Some(message) = next.get("threw").as_str() {
            return Ran::Threw(message.to_string());
        }
        if next.get("left") == &JValue::Bool(true) {
            self.leave();
        }
        let not_run = next.get("notRun") == &JValue::Bool(true);
        // The bridge counts the call as chat.cjs does (not one its fence stopped).
        if !not_run {
            self.store("recordToolUse", vec![("name", js::s(run.name.clone()))]);
        }
        Ran::Done {
            text: next.get("text").as_str().unwrap().to_string(),
            failed: next.get("failed") == &JValue::Bool(true),
            not_run,
        }
    }

    async fn skills_revoked(
        &self,
        project_id: &str,
        loaded: &[Skill],
    ) -> Option<Vec<(String, String)>> {
        if self.down.contains(&"skills-revoked") {
            let mut left = self.revoked_answers.lock().unwrap();
            if *left == 0 {
                return None;
            }
            *left -= 1;
        }
        let next = self.bridged("skills-revoked");
        assert_eq!(
            Some(project_id),
            self.case.get("input").get("project").get("id").as_str()
        );
        assert_eq!(
            loaded,
            Script::skill_list(next.get("loaded")),
            "the loaded skills checked"
        );
        let JValue::Arr(gone) = next.get("gone") else {
            panic!()
        };
        Some(
            gone.iter()
                .map(|g| {
                    (
                        g.get("file").as_str().unwrap().to_string(),
                        g.get("name").as_str().unwrap().to_string(),
                    )
                })
                .collect(),
        )
    }

    async fn skills_read(
        &self,
        project_id: &str,
        chat_id: Option<&str>,
        candidates: &[Skill],
        args: &str,
        result: &str,
    ) -> Option<Vec<Skill>> {
        if self.down.contains(&"skills-read") {
            return None;
        }
        let next = self.bridged("skills-read");
        assert_eq!(
            Some(project_id),
            self.case.get("input").get("project").get("id").as_str()
        );
        self.chat_asked(&JValue::Undefined, chat_id);
        assert_eq!(
            candidates,
            Script::skill_list(next.get("candidates")),
            "the read's candidates"
        );
        assert_eq!(Some(args), next.get("args").as_str(), "the read's args");
        assert_eq!(
            Some(result),
            next.get("result").as_str(),
            "the read's result"
        );
        // Core records each loaded version in the account's skill ledger.
        if next.get("ledger").is_object() {
            self.files.lock().unwrap().insert(
                "skill-history.json".into(),
                js::stringify(next.get("ledger")),
            );
        }
        Some(Script::skill_list(next.get("loaded")))
    }

    async fn skills_scrub(
        &self,
        project_id: &str,
        chat_id: Option<&str>,
        messages: &[JValue],
    ) -> Option<Scrub> {
        if self.down.contains(&"skills-scrub") {
            return None;
        }
        let next = self.bridged("skills-scrub");
        assert_eq!(
            Some(project_id),
            self.case.get("input").get("project").get("id").as_str()
        );
        self.chat_asked(next.get("chatId"), chat_id);
        assert_eq!(
            js::stringify(&JValue::Arr(messages.to_vec())),
            js::stringify(next.get("messages")),
            "the messages the scrub reads"
        );
        let (JValue::Arr(changed), JValue::Arr(removed)) =
            (next.get("changed"), next.get("removed"))
        else {
            panic!()
        };
        Some(Scrub {
            changed: changed
                .iter()
                .map(|c| {
                    let JValue::Arr(pair) = c else { panic!() };
                    (
                        pair[0].as_num().unwrap() as usize,
                        pair[1].as_str().unwrap().to_string(),
                    )
                })
                .collect(),
            removed: removed
                .iter()
                .map(|n| n.as_str().unwrap().to_string())
                .collect(),
        })
    }

    fn prefill_sample(&self, _model: &str, _prompt: f64, _ms: f64) {}

    fn mtp_evidence(&self, _model: &str, _drafted: f64, _accepted: f64) {}
}

impl Keep for Script {
    fn append_if_last(&self, chat: &str, message: &str, entry: &JValue) -> Result<String, String> {
        self.store(
            "transcripts.appendIfLast",
            vec![
                ("chatId", js::s(chat)),
                ("message", js::s(message)),
                ("entry", entry.clone()),
                ("options", js::obj([("origin", js::s("turn"))])),
            ],
        );
        Ok(self
            .case
            .get("input")
            .get("appendOutcome")
            .as_str()
            .unwrap_or("saved")
            .to_string())
    }

    fn keep_partial(&self, chat: &str, file: &JValue) {
        self.files
            .lock()
            .unwrap()
            .insert(partial_name(chat), js::stringify(file));
    }

    fn end_partial(&self, chat: &str) {
        self.files.lock().unwrap().remove(&partial_name(chat));
    }

    fn tombstoned(&self, chat: &str) -> bool {
        let JValue::Arr(ids) = self.answer("tombstones", &[]) else {
            panic!("tombstones: not a list")
        };
        ids.iter().any(|id| id.as_str() == Some(chat))
    }

    fn delete_unlisted(&self, chat: &str) {
        // The store's delete of a chat no list holds, as core calls it (handleChatTurn's finally).
        self.store(
            "transcripts.deleteChat",
            vec![
                ("chatId", js::s(chat)),
                (
                    "options",
                    js::obj([("kind", js::s("unlisted")), ("origin", js::s("turn"))]),
                ),
            ],
        );
    }
}

/// chat-partial.cjs fileFor: the sha256 of the chat id itself.
fn partial_name(chat: &str) -> String {
    let digest = Sha256::digest(chat.as_bytes());
    format!(
        "chat-partials/{}.json",
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

fn fixture() -> JValue {
    wtf16::parse(common::FIXTURE).unwrap()
}

fn headers_json(h: &[(String, String)]) -> String {
    js::stringify(&JValue::Obj(
        h.iter()
            .map(|(k, v)| (k.clone(), js::s(v.clone())))
            .collect(),
    ))
}

/// Named difference (noevia#3567): on a gate-required round, Rust narrows `tools` to only the required tool and sends
/// `tool_choice: "required"` (accepted by llama-server and OpenAI-compatible clouds alike), where Node at the recorded
/// pin sent all offered tools with an object `tool_choice` (silently downgraded to `"auto"` by llama-server).
fn narrow_recorded_forced_choice(body: &mut JValue) {
    let tool = body
        .get("tool_choice")
        .get("function")
        .get("name")
        .as_str()
        .filter(|_| body.get("tool_choice").get("type").as_str() == Some("function"))
        .map(str::to_string);
    if let Some(tool) = tool {
        if let JValue::Arr(tools) = body.get("tools").clone() {
            let only: Vec<JValue> = tools
                .into_iter()
                .filter(|t| t.get("function").get("name").as_str() == Some(tool.as_str()))
                .collect();
            js::set(body, "tools", JValue::Arr(only));
        }
        js::set(body, "tool_choice", js::s("required"));
    }
}

/// An event as sent, a `meta` event without its `thinkingCap` (noevia#3570: a round's share of the reply's budget).
fn without_round_cap(event: &str) -> String {
    let parsed = wtf16::parse(event).unwrap();
    match parsed {
        JValue::Obj(pairs)
            if pairs
                .iter()
                .any(|(k, v)| k == "type" && v.as_str() == Some("meta")) =>
        {
            js::stringify(&JValue::Obj(
                pairs
                    .into_iter()
                    .filter(|(k, _)| k != "thinkingCap")
                    .collect(),
            ))
        }
        _ => event.to_string(),
    }
}

fn replay(f: &JValue, case: &JValue) -> (Script, Ended) {
    replay_with(f, case, &[])
}

fn replay_with(f: &JValue, case: &JValue, down: &[&'static str]) -> (Script, Ended) {
    replay_flag(f, case, down, false)
}

fn replay_flag(
    f: &JValue,
    case: &JValue,
    down: &[&'static str],
    from_prefetch: bool,
) -> (Script, Ended) {
    replay_gated(f, case, down, from_prefetch, None)
}

/// #844 PR-B: a replay through `native::run_gated` with the egress gate the front would build at the cut.
fn replay_gated(
    f: &JValue,
    case: &JValue,
    down: &[&'static str],
    from_prefetch: bool,
    egress: Option<&Egress>,
) -> (Script, Ended) {
    let prepared =
        Prepared::read(case.get("handoff").get("prepared")).unwrap_or_else(|e| panic!("{e:?}"));
    let mut script = Script::new(case.clone());
    script.down = down.to_vec();
    script.from_prefetch = from_prefetch;
    let process = Process::default();
    let helpers = Helpers {
        clean_search_args: &|n, a| chat_turn::helpers::clean_search_args(n, a).into_owned(),
        announces_tool_action: &chat_turn::helpers::announces_tool_action,
        announced_note: chat_turn::helpers::ANNOUNCED_NOTE,
        reduce_tool_result: &|text, cap| chat_turn::reduce::reduce_tool_result(text, cap).text,
        source_links: &chat_turn::helpers::source_links,
        fallback_text: &|s| chat_turn::helpers::fallback_text(s),
        final_answer_note: chat_turn::helpers::FINAL_ANSWER_NOTE,
        tool_result_cap: 8000,
    };
    let ended = block_on(native::run_gated(
        &script, &process, &helpers, &prepared, egress,
    ));
    // The executor's turn guard: the record of everything sent (the relayed events first), then the
    // interrupted reply and the partial.
    let mut saving = Saving::new(TurnRecord::at(FIXED_NOW as i64));
    let JValue::Arr(events) = case.get("events") else {
        panic!()
    };
    let before = case.get("handoff").get("before").as_num().unwrap() as usize;
    for e in &events[..before] {
        saving.observe(e, false);
    }
    for (e, left) in script.observed.lock().unwrap().iter() {
        saving.observe(e, *left);
    }
    let left = matches!(ended, Ended::Left);
    let chat = case
        .get("input")
        .get("body")
        .get("chatId")
        .as_str()
        .map(str::to_string);
    // The lease goes back as the response ends or the client leaves, before the store is asked.
    saving.finish(
        &script,
        chat.as_deref(),
        prepared.record,
        &prepared.message,
        if left {
            chat_turn::after::Client::Left
        } else {
            chat_turn::after::Client::Stayed
        },
        FIXED_NOW as i64,
    );
    let _ = f;
    (script, ended)
}

#[test]
fn every_prepared_turn_reads() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let mut read = 0;
    let mut refused = Vec::new();
    for c in cases.iter().filter(|c| c.get("handoff").is_object()) {
        let name = c.get("name").as_str().unwrap();
        if let Some(why) = c.get("handoff").get("refused").as_str() {
            // A turn core keeps: no frame, Node runs it.
            assert_eq!(c.get("handoff").get("prepared"), &JValue::Null, "{name}");
            refused.push(format!("{name}: {why}"));
            continue;
        }
        let p = Prepared::read(c.get("handoff").get("prepared"))
            .unwrap_or_else(|e| panic!("{}: {e:?}", c.get("name").as_str().unwrap()));
        assert!(p.model.starts_with("qa"));
        // In the recordings the cut comes right after the preparation's `tools_scope` (and a pinned skill's
        // `skills_scope`); a pending route pre-load's `loadingModel` status could follow it (no case has one).
        let JValue::Arr(events) = c.get("events") else {
            panic!()
        };
        let mut scope = events
            .iter()
            .position(|e| e.get("type").as_str() == Some("tools_scope"))
            .unwrap_or_else(|| panic!("{}: no tools_scope", c.get("name").as_str().unwrap()));
        if events.get(scope + 1).map(|e| e.get("type").as_str()) == Some(Some("skills_scope")) {
            scope += 1;
        }
        assert_eq!(
            c.get("handoff").get("before").as_num(),
            Some((scope + 1) as f64),
            "{}",
            c.get("name").as_str().unwrap()
        );
        // The project edit tools are named for the gate (chat.cjs projectEditTool) exactly when offered.
        let offered = |n: &str| {
            p.tools
                .iter()
                .any(|t| t.get("function").get("name").as_str() == Some(n))
        };
        let edits: Vec<&str> = ["project_append_file", "project_replace_text"]
            .into_iter()
            .filter(|n| offered(n))
            .collect();
        assert_eq!(p.edit_tools, edits, "{name}");
        read += 1;
    }
    assert!(read >= 30);
    // The coworker page save (#2446) is handed off too now (the `once` capability): no recorded turn stays in Node.
    // Every recorded turn is handed off now (the tool gate's prefetch too).
    assert_eq!(refused, Vec::<String>::new());
}

#[test]
fn the_native_continuation_is_node_after_the_cut() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let mut ran = Vec::new();
    for c in cases
        .iter()
        .filter(|c| c.get("handoff").get("prepared").is_object())
    {
        let name = c.get("name").as_str().unwrap().to_string();
        let idle = c
            .get("handoff")
            .get("prepared")
            .get("turn")
            .get("streamIdleMs")
            .as_num()
            .unwrap_or(0.0);
        if NOT_YET.iter().any(|(n, _)| *n == name) {
            continue;
        }
        let (script, _ended) = replay(&f, c);
        assert_node_after_the_cut(&f, c, &script, &name, idle);
        ran.push(name);
    }
    eprintln!("native replay ran: {ran:?}");
    // R15's 156 (2 obsolete 4xx-tool_choice-fallback cases removed in #3567), and track R16's five.
    assert_eq!(ran.len(), 161, "{ran:?}");
}

/// What a replayed turn did after the cut, against what Node did: the events, the engine requests (url, headers,
/// body, deadline), the approval requests, the tools run, every bridge and stub answer asked for, the store calls and
/// the workspace files.
/// Named difference (noevia#4498): a saved reply keeps its note and the time to its first word; Node's kept neither.
/// Both are taken off before the comparison (tests/record_notes_4498.rs asserts them).
fn without_notes(v: &JValue) -> JValue {
    let JValue::Obj(items) = v else {
        return v.clone();
    };
    let reply = v.get("role").as_str() == Some("assistant");
    let mut out = Vec::new();
    for (k, x) in items {
        let kept = match (k.as_str(), x) {
            ("warning", _) if reply => continue,
            ("stats", JValue::Obj(figures)) if reply => {
                let figures: Vec<_> = figures
                    .iter()
                    .filter(|(name, _)| name != "firstTokenSeconds")
                    .cloned()
                    .collect();
                if figures.is_empty() {
                    continue;
                }
                JValue::Obj(figures)
            }
            _ => without_notes(x),
        };
        out.push((k.clone(), kept));
    }
    JValue::Obj(out)
}

fn assert_node_after_the_cut(f: &JValue, c: &JValue, script: &Script, name: &str, idle: f64) {
    let JValue::Arr(events) = c.get("events") else {
        panic!()
    };
    let before = c.get("handoff").get("before").as_num().unwrap() as usize;
    // Named difference (noevia#3570): the thinking cap is one budget for the whole reply, so a later round's
    // `meta` carries what the earlier rounds left; Node at the recorded pin gave every round the whole cap.
    // The cap's own numbers are asserted in the #3570 tests below; the rest of the event is compared here.
    let want: Vec<String> = events[before..]
        .iter()
        .map(|e| without_round_cap(&js::stringify(e)))
        .collect();
    let got: Vec<String> = script
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|e| without_round_cap(e))
        .collect();
    let kinds = |list: &[String]| {
        list.iter()
            .map(|e| {
                wtf16::parse(e)
                    .unwrap()
                    .get("type")
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(
        got,
        want,
        "{name}: events after the cut\n native: {}\n node:   {}",
        kinds(&got),
        kinds(&want)
    );
    let (skip, earlier) = before_cut(c);
    let JValue::Arr(requests) = c.get("requests") else {
        panic!()
    };
    let requests = &requests[skip..];
    let sent = script.requests.lock().unwrap().clone();
    assert_eq!(sent.len(), requests.len(), "{name}: engine requests");
    for (i, (s, r)) in sent.iter().zip(requests).enumerate() {
        assert_eq!(s.url, r.get("url").as_str().unwrap(), "{name} request {i}");
        assert_eq!(
            headers_json(&s.headers),
            js::stringify(r.get("headers")),
            "{name} request {i} headers"
        );
        let mut body = r.get("body").clone();
        if let Some(key) = body.get("tools").get("$tools").as_str() {
            let tools = f.get("tools").get(key).clone();
            js::set(&mut body, "tools", tools);
        }
        narrow_recorded_forced_choice(&mut body);
        assert_eq!(s.body, js::stringify(&body), "{name} request {i} body");
        assert_eq!(
            JValue::Bool(s.stream),
            *r.get("stream"),
            "{name} request {i} streamed"
        );
        // noevia#2982: the total deadline is Node's own; the native round's first-byte bound is extra.
        assert_eq!(
            s.timeout_ms.map_or(JValue::Null, |ms| js::n(ms as f64)),
            r.get("timeoutMs").clone(),
            "{name} request {i} deadline"
        );
        if matches!(r.get("timeoutMs"), JValue::Null) {
            assert_eq!(s.first_byte_ms, Some(idle as u64 * 2), "{name} request {i}");
        }
    }
    let JValue::Arr(approvals) = c.get("approvals") else {
        panic!()
    };
    let want: Vec<String> = approvals.iter().map(js::stringify).collect();
    assert_eq!(
        *script.approvals.lock().unwrap(),
        want,
        "{name}: approval requests"
    );
    let JValue::Arr(executions) = c.get("executions") else {
        panic!()
    };
    let want: Vec<String> = executions
        .iter()
        .map(|e| e.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        *script.executions.lock().unwrap(),
        want,
        "{name}: tools run"
    );
    assert!(
        script.bridge.lock().unwrap().is_empty(),
        "{name}: every bridge answer was asked for"
    );
    assert_eq!(
        *script.stubs.lock().unwrap(),
        Vec::<JValue>::new(),
        "{name}: every stub answer was asked for"
    );

    {
        let JValue::Arr(stores) = c.get("stores") else {
            panic!()
        };
        let mut want: Vec<String> = stores[earlier..].iter().map(js::stringify).collect();
        // Named difference (track R16, deleted_chat_read): Node removes a chat deleted while its turn ran in
        // handleChatTurn's finally, which runs before the response's `finish` gives the model lease back; the
        // native turn gives the lease back as it ends, and its turn end (after.rs) removes the chat after that.
        // Nothing outside the process sees the order.
        if let [.., delete, release] = want.as_mut_slice() {
            if delete.starts_with(r#"{"op":"transcripts.deleteChat""#)
                && release.starts_with(r#"{"op":"lease.release""#)
            {
                std::mem::swap(delete, release);
            }
        }
        let got: Vec<String> = script
            .stores
            .lock()
            .unwrap()
            .iter()
            .map(|s| js::stringify(&without_notes(s)))
            .collect();
        assert_eq!(got, want, "{name}: store calls");
        let JValue::Obj(files) = c.get("files") else {
            panic!()
        };
        // A Diary extras preparation's record (diary-conversations/) is core's own: the front feeds it through
        // core's diary-journal op (track R16), whose events the front's end-to-end test compares.
        let core_own = |k: &str| k.starts_with("diary-conversations/");
        let mine: BTreeMap<String, String> = script
            .files
            .lock()
            .unwrap()
            .clone()
            .into_iter()
            .filter(|(k, _)| !core_own(k))
            .map(|(k, v)| {
                let file = wtf16::parse(&v).unwrap();
                (k, js::stringify(&without_notes(&file)))
            })
            .collect();
        let want: BTreeMap<String, String> = files
            .iter()
            .filter(|(k, _)| !core_own(k))
            .map(|(k, v)| (k.clone(), js::stringify(v)))
            .collect();
        assert_eq!(mine, want, "{name}: workspace files");
    }
}

/// A tool the account blocks is not offered: no request lists it, and the model's call of it anyway is
/// the exchange's refusal (it is not in the allowed set), before any policy read.
#[test]
fn a_blocked_tool_is_not_offered_and_its_call_is_refused() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let c = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("tool_policy_block"))
        .unwrap();
    assert_eq!(
        js::stringify(c.get("input").get("policy")),
        r#"{"drive_get_metadata":"block"}"#
    );
    let JValue::Arr(requests) = c.get("requests") else {
        panic!()
    };
    assert!(!requests.is_empty());
    for r in requests {
        let key = r.get("body").get("tools").get("$tools").as_str().unwrap();
        let JValue::Arr(tools) = f.get("tools").get(key) else {
            panic!()
        };
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("function").get("name").as_str())
            .collect();
        assert!(names.contains(&"drive_read_file"), "{names:?}");
        assert!(!names.contains(&"drive_get_metadata"), "{names:?}");
    }
    let JValue::Arr(events) = c.get("events") else {
        panic!()
    };
    let result = events
        .iter()
        .find(|e| e.get("type").as_str() == Some("tool_result"))
        .unwrap();
    assert_eq!(
        result.get("text").as_str(),
        Some(r#"ERROR: tool "drive_get_metadata" is not enabled for this project"#)
    );
    assert!(!js::stringify(c.get("stubs")).contains(r#""op":"policy""#));
}

/// Named difference (gate.rs): an edit whose file the bridge gives no answer for, at the check after the
/// card or the one before the run, is refused with the lookup sentence and audited `edit-target`; the
/// chat's grant is not revoked and nothing runs. Node has no bridge, so this is the executor's own.
#[test]
fn an_edit_the_bridge_cannot_resolve_after_the_card_is_refused_without_revoking() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let base = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("edit_approved"))
        .unwrap();
    for at in [1usize, 2] {
        let mut case = base.clone();
        let JValue::Arr(mut bridge) = case.get("bridge").clone() else {
            panic!()
        };
        let edits: Vec<usize> = bridge
            .iter()
            .enumerate()
            .filter(|(_, b)| b.get("op").as_str() == Some("edit-target"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            edits.len(),
            3,
            "edit_approved resolves its file three times"
        );
        js::set(
            &mut bridge[edits[at]],
            "found",
            js::obj(Vec::<(String, JValue)>::new()),
        );
        js::set(&mut case, "bridge", JValue::Arr(bridge));
        let (script, _) = replay(&f, &case);
        let events = script.events.lock().unwrap().clone();
        let result = events
            .iter()
            .map(|e| wtf16::parse(e).unwrap())
            .find(|e| e.get("type").as_str() == Some("tool_result"))
            .unwrap_or_else(|| panic!("{at}: no tool_result in {events:?}"));
        assert_eq!(
            result.get("text").as_str(),
            Some("ERROR: The file this would change could not be looked up. project_append_file was not run and nothing was changed."),
            "{at}"
        );
        let stores: Vec<String> = script
            .stores
            .lock()
            .unwrap()
            .iter()
            .map(js::stringify)
            .collect();
        assert!(
            !stores.iter().any(|s| s.contains("revokeChatGrant")),
            "{at}: {stores:?}"
        );
        assert!(
            stores.iter().any(|s| s.contains(r#""event":"tool.denied""#)
                && s.contains(r#""reason":"edit-target""#)),
            "{at}: {stores:?}"
        );
        assert!(script.executions.lock().unwrap().is_empty(), "{at}");
    }
}

/// noevia#1550 under the replay (review of noevia-rs#566 @8279d07d): the recorded "Allow for this chat" write
/// (`tool_chat_wide_grant`), with its tool reachable only through a box Automatic added (the frame's
/// `automaticOnlyWrites`, as chat.cjs names it). The grant does not cover it: the gate asks no grant
/// (Node's recorded `chatWideApproved` question is dropped, [`without_asked_anyway_grants`], and asking it would fail
/// the replay), opens its own card, and once approved runs the call without the grant's handle (unfenced, no redeem).
#[test]
fn an_automatic_only_write_under_the_chat_grant_asks_its_own_card() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let base = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("tool_chat_wide_grant"))
        .unwrap();
    let mut case = base.clone();
    let mut handoff = case.get("handoff").clone();
    let mut prepared = handoff.get("prepared").clone();
    js::set(
        &mut prepared,
        "automaticOnlyWrites",
        JValue::Arr(vec![js::s("drive_trash_file")]),
    );
    js::set(&mut handoff, "prepared", prepared);
    js::set(&mut case, "handoff", handoff);
    let JValue::Arr(stubs) = case.get("stubs").clone() else {
        panic!()
    };
    let mut stubs: Vec<JValue> = stubs
        .into_iter()
        .filter(|s| s.get("op").as_str() != Some("redeemChatGrant"))
        .collect();
    assert_eq!(
        stubs
            .iter()
            .filter(|s| s.get("op").as_str() == Some("chatWideApproved"))
            .count(),
        1,
        "the recording asks its grant once"
    );
    stubs.push(js::obj([
        ("op", js::s("openApproval")),
        ("answer", JValue::Bool(true)),
    ]));
    stubs.push(js::obj([
        ("op", js::s("awaitApproval")),
        ("answer", js::s("approve")),
    ]));
    js::set(&mut case, "stubs", JValue::Arr(stubs));
    let JValue::Arr(mut bridge) = case.get("bridge").clone() else {
        panic!()
    };
    let execute = bridge
        .iter()
        .position(|b| b.get("op").as_str() == Some("execute"))
        .unwrap();
    assert_eq!(bridge[execute].get("fenced"), &JValue::Bool(true));
    js::set(&mut bridge[execute], "fenced", JValue::Bool(false));
    js::set(&mut case, "bridge", JValue::Arr(bridge));

    let (script, _) = replay(&f, &case);
    let approvals = script.approvals.lock().unwrap().clone();
    assert_eq!(approvals.len(), 1, "its own card: {approvals:?}");
    assert!(
        approvals[0].contains(r#""chatId":"qa-chat-1","scope":"project:qa-project""#),
        "{approvals:?}"
    );
    assert_eq!(
        *script.executions.lock().unwrap(),
        ["drive_trash_file"],
        "approved, the call runs"
    );
    let left: Vec<String> = script
        .stubs
        .lock()
        .unwrap()
        .iter()
        .filter(|s| {
            matches!(
                s.get("op").as_str(),
                Some("chatWideApproved" | "redeemChatGrant" | "openApproval" | "awaitApproval")
            )
        })
        .map(js::stringify)
        .collect();
    assert!(left.is_empty(), "asked: {left:?}");
    let events = script.events.lock().unwrap().clone();
    let result = events
        .iter()
        .map(|e| wtf16::parse(e).unwrap())
        .find(|e| e.get("type").as_str() == Some("tool_result"))
        .unwrap_or_else(|| panic!("no tool_result in {events:?}"));
    assert_eq!(result.get("name").as_str(), Some("drive_trash_file"));
}

/// Named differences (skills.rs): a skills bridge that gives no answer fails closed, ending the turn with the
/// failure text (not skill_revoked: nothing was revoked) before any further round or tool. Node asks no bridge,
/// so no recording shows these.
#[test]
fn a_skills_bridge_without_an_answer_ends_the_turn_with_the_failure_text() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let case = |name: &str| {
        cases
            .iter()
            .find(|c| c.get("name").as_str() == Some(name))
            .unwrap()
    };
    let events = |script: &Script| -> Vec<JValue> {
        script
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| wtf16::parse(e).unwrap())
            .collect()
    };
    let failed = format!(r#"{{"type":"error","text":"{}"}}"#, native::FAILED_TEXT);
    let last = |script: &Script| js::stringify(events(script).last().unwrap());
    // The revocation check at the pinned turn's first round: nothing is asked of the engine.
    let (pinned, ended) = replay_with(&f, case("skills_pinned"), &["skills-revoked"]);
    assert_eq!(ended, Ended::Error);
    assert_eq!(last(&pinned), failed);
    assert!(pinned.requests.lock().unwrap().is_empty());
    assert!(!events(&pinned)
        .iter()
        .any(|e| e.get("code").as_str() == Some("skill_revoked")));
    // The read after the first round's call: its result is shown, then the turn ends; no second round, and
    // the ledger has no record core did not write.
    let (read, ended) = replay_with(&f, case("skills_read_noted"), &["skills-read"]);
    assert_eq!(ended, Ended::Error);
    assert_eq!(last(&read), failed);
    assert_eq!(
        read.requests.lock().unwrap().len(),
        1,
        "no round after the read"
    );
    let types: Vec<String> = events(&read)
        .iter()
        .map(|e| e.get("type").as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        types[types.len() - 2..],
        ["tool_result".to_string(), "error".to_string()]
    );
    assert!(!read
        .files
        .lock()
        .unwrap()
        .contains_key("skill-history.json"));
    // The revocation check in the gate (the pinned turn's first call): refused unchecked, unaudited, not run.
    let gated = Script::new(case("skills_pinned").clone());
    *gated.revoked_answers.lock().unwrap() = 1;
    let mut gated = gated;
    gated.down = vec!["skills-revoked"];
    let prepared = Prepared::read(case("skills_pinned").get("handoff").get("prepared")).unwrap();
    let helpers = Helpers {
        clean_search_args: &|n, a| chat_turn::helpers::clean_search_args(n, a).into_owned(),
        announces_tool_action: &chat_turn::helpers::announces_tool_action,
        announced_note: chat_turn::helpers::ANNOUNCED_NOTE,
        reduce_tool_result: &|text, cap| chat_turn::reduce::reduce_tool_result(text, cap).text,
        source_links: &chat_turn::helpers::source_links,
        fallback_text: &|s| chat_turn::helpers::fallback_text(s),
        final_answer_note: chat_turn::helpers::FINAL_ANSWER_NOTE,
        tool_result_cap: 8000,
    };
    let ended = block_on(native::run(
        &gated,
        &Process::default(),
        &helpers,
        &prepared,
    ));
    assert_eq!(ended, Ended::Error);
    let got = events(&gated);
    let result = got
        .iter()
        .find(|e| e.get("type").as_str() == Some("tool_result"))
        .unwrap();
    assert_eq!(
        result.get("text").as_str(),
        Some(chat_turn::gate::CHECK_FAULT)
    );
    assert_eq!(js::stringify(got.last().unwrap()), failed);
    assert_eq!(
        gated.requests.lock().unwrap().len(),
        1,
        "no round after the call"
    );
    assert!(gated.executions.lock().unwrap().is_empty());
    assert!(!gated
        .stores
        .lock()
        .unwrap()
        .iter()
        .any(|s| s.get("op").as_str() == Some("audit")));
    // The round-0 scrub: before any request.
    let (plain, ended) = replay_with(&f, case("skills_plain"), &["skills-scrub"]);
    assert_eq!(ended, Ended::Error);
    assert_eq!(last(&plain), failed);
    assert!(plain.requests.lock().unwrap().is_empty());
}

/// noevia#2591: chat-title.cjs `generateTitle` asks nothing with an empty model (the attempt still counts, as
/// in Node), and two turns of one chat that reach the title at its last allowed attempt make one title request,
/// not two: Node checks and records the attempt with no await between them, the native turn awaits the engine's
/// busy signal in between, so it re-checks under the counter's lock.
#[test]
fn a_title_needs_a_model_and_its_attempts_hold_across_turns_of_one_chat() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("title"))
        .unwrap();
    let helpers = Helpers {
        clean_search_args: &|n, a| chat_turn::helpers::clean_search_args(n, a).into_owned(),
        announces_tool_action: &chat_turn::helpers::announces_tool_action,
        announced_note: chat_turn::helpers::ANNOUNCED_NOTE,
        reduce_tool_result: &|text, cap| chat_turn::reduce::reduce_tool_result(text, cap).text,
        source_links: &chat_turn::helpers::source_links,
        fallback_text: &|s| chat_turn::helpers::fallback_text(s),
        final_answer_note: chat_turn::helpers::FINAL_ANSWER_NOTE,
        tool_result_cap: 8000,
    };
    let prepared = Prepared::read(case.get("handoff").get("prepared")).unwrap();
    let titles = |script: &Script| {
        script
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| !r.stream)
            .count()
    };
    let named = |script: &Script| {
        script
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| wtf16::parse(e).unwrap().get("type").as_str() == Some("title"))
    };

    // An empty model: the turn ends with `done` and no title request.
    let mut unnamed = prepared.clone();
    unnamed.model = String::new();
    let unnamed_turn = || {
        let mut script = Script::new(case.clone());
        script.serving = Some(String::new());
        script
    };
    let script = unnamed_turn();
    let ended = block_on(native::run(
        &script,
        &Process::default(),
        &helpers,
        &unnamed,
    ));
    assert_eq!(ended, Ended::Done, "{:?}", script.events.lock().unwrap());
    assert_eq!(titles(&script), 0, "no title request without a model");
    assert!(!named(&script));

    // A chat that used the Diary is named by the person's own first message, and the engine is not asked.
    let mut script = Script::new(case.clone());
    script.used_diary = true;
    block_on(native::run(
        &script,
        &Process::default(),
        &helpers,
        &prepared,
    ));
    assert!(prepared.title.first_reply);
    assert_eq!(
        titles(&script),
        0,
        "the reply was shown to the title request"
    );
    let title = script
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|e| wtf16::parse(e).unwrap())
        .find(|e| e.get("type").as_str() == Some("title"))
        .expect("a name of its own");
    assert_eq!(
        title.get("title").as_str(),
        Some(chat_turn::title::derived_title(&prepared.title.first_message).as_str())
    );
    // On a later reply it keeps the name it has.
    let mut later = prepared.clone();
    later.title.first_reply = false;
    let mut script = Script::new(case.clone());
    script.used_diary = true;
    block_on(native::run(&script, &Process::default(), &helpers, &later));
    assert_eq!(titles(&script), 0);
    assert!(!named(&script));

    // Two attempts made, one by an unnamed turn (it still counts), then two turns of the chat at once.
    let process = Process::default();
    let script = unnamed_turn();
    block_on(native::run(&script, &process, &helpers, &unnamed));
    let script = Script::new(case.clone());
    block_on(native::run(&script, &process, &helpers, &prepared));
    assert_eq!(titles(&script), 1);
    let mut a = Script::new(case.clone());
    a.busy_yields = true;
    let mut b = Script::new(case.clone());
    b.busy_yields = true;
    let (mut ta, mut tb) = (
        pin!(native::run(&a, &process, &helpers, &prepared)),
        pin!(native::run(&b, &process, &helpers, &prepared)),
    );
    let mut cx = Context::from_waker(Waker::noop());
    let (mut ea, mut eb) = (None, None);
    while ea.is_none() || eb.is_none() {
        if ea.is_none() {
            if let Poll::Ready(e) = ta.as_mut().poll(&mut cx) {
                ea = Some(e);
            }
        }
        if eb.is_none() {
            if let Poll::Ready(e) = tb.as_mut().poll(&mut cx) {
                eb = Some(e);
            }
        }
    }
    assert_eq!((ea, eb), (Some(Ended::Done), Some(Ended::Done)));
    assert_eq!(
        titles(&a) + titles(&b),
        1,
        "the third attempt is the last (title::MAX_ATTEMPTS)"
    );
    assert!(named(&a) != named(&b));
    // And none after it.
    let script = Script::new(case.clone());
    block_on(native::run(&script, &process, &helpers, &prepared));
    assert_eq!(titles(&script), 0);
}

/// Core keeps a turn whose prepared frame is longer than its cap in Node (rust-chat-native.cjs
/// `frameTooLarge`); the front's reader must take every frame up to that cap, or such a turn would fail
/// after core let it go.
#[test]
fn the_reader_takes_every_frame_core_hands_off() {
    let f = fixture();
    let cap = f
        .get("preparedCap")
        .as_num()
        .expect("the recording names core's cap") as usize;
    assert!(
        cap <= chat_turn::handoff::PREPARED_CAP,
        "core {cap} > front {}",
        chat_turn::handoff::PREPARED_CAP
    );
}

/// The front spawns the turn on its runtime: `native::run` must be `Send` for a `Send + Sync` host.
#[test]
fn the_native_turn_can_be_spawned() {
    fn spawnable<T: Send>(_: &T) {}
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let prepared = Prepared::read(cases[0].get("handoff").get("prepared")).unwrap();
    let script = Script::new(cases[0].clone());
    let process = Process::default();
    let helpers = Helpers {
        clean_search_args: &|n, a| chat_turn::helpers::clean_search_args(n, a).into_owned(),
        announces_tool_action: &chat_turn::helpers::announces_tool_action,
        announced_note: chat_turn::helpers::ANNOUNCED_NOTE,
        reduce_tool_result: &|text, cap| chat_turn::reduce::reduce_tool_result(text, cap).text,
        source_links: &chat_turn::helpers::source_links,
        fallback_text: &|s| chat_turn::helpers::fallback_text(s),
        final_answer_note: chat_turn::helpers::FINAL_ANSWER_NOTE,
        tool_result_cap: 8000,
    };
    let turn = native::run(&script, &process, &helpers, &prepared);
    spawnable(&turn);
}

/// What core wrote for each hand-off, on the front's NDJSON wire (chat port S7: rust-chat-wire.cjs writes
/// `JSON.stringify(event) + "\n"` where the recording's event stream has `data: <same>\n\n`), split by
/// the front's reader at several chunk sizes: the lines before `prepared` pass on as written, and the
/// `prepared` line is the recorded frame.
#[test]
fn the_frame_reader_finds_every_recorded_hand_off() {
    use chat_turn::handoff::{Frames, Piece};
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    for c in cases
        .iter()
        .filter(|c| c.get("handoff").get("prepared").is_object())
    {
        let JValue::Arr(raw) = c.get("handoff").get("raw") else {
            panic!()
        };
        let lines: Vec<String> = raw
            .iter()
            .map(|l| {
                let sse = l.as_str().unwrap();
                let json = sse
                    .strip_prefix("data: ")
                    .and_then(|t| t.strip_suffix("\n\n"))
                    .unwrap_or_else(|| panic!("not one event frame: {sse:?}"));
                format!("{json}\n")
            })
            .collect();
        let bytes = lines.concat().into_bytes();
        let before: Vec<u8> = lines[..lines.len() - 1].concat().into_bytes();
        for size in [1, 7, 64, 4096, bytes.len()] {
            let mut frames = Frames::new();
            let mut forwarded = Vec::new();
            let mut prepared = None;
            for chunk in bytes.chunks(size) {
                for piece in frames.feed(chunk) {
                    match piece {
                        Piece::Forward(b) => forwarded.extend(b),
                        Piece::Prepared(p) => prepared = Some(p),
                        Piece::Unreadable => {
                            panic!("{}: unreadable", c.get("name").as_str().unwrap())
                        }
                    }
                }
            }
            assert_eq!(
                forwarded,
                before,
                "{} at {size}",
                c.get("name").as_str().unwrap()
            );
            assert_eq!(
                js::stringify(&prepared.unwrap()),
                js::stringify(c.get("handoff").get("prepared"))
            );
        }
    }
}

/// #769 (R15): a frame with the provenance policy on says `provenance: true`; any other present value refuses the
/// frame (it is never read as "off"), and a frame without the key is a turn without the policy.
#[test]
fn the_provenance_flag_is_true_or_absent() {
    let fixture = wtf16::parse(common::FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases") else {
        panic!()
    };
    let case = |name: &str| {
        cases
            .iter()
            .find(|c| c.get("name").as_str() == Some(name))
            .unwrap()
            .clone()
    };
    let frame = case("provenance_answer")
        .get("handoff")
        .get("prepared")
        .clone();
    assert!(Prepared::read(&frame).unwrap().provenance);
    for bad in [js::s("true"), js::n(1.0), JValue::Null, JValue::Bool(false)] {
        let mut f = frame.clone();
        js::set(&mut f, "provenance", bad.clone());
        assert!(Prepared::read(&f).is_err(), "{bad:?}");
    }
    let plain = case("plain");
    assert!(
        !Prepared::read(plain.get("handoff").get("prepared"))
            .unwrap()
            .provenance
    );
}

/// A frame whose gate names a write (chat.cjs never forces or prefetches one) is refused, not run without its card
/// (R15 review): the recorded `gate_require_called` frame with its tool swapped for one of the frame's writes.
#[test]
fn a_gate_naming_a_write_refuses_the_frame() {
    let fixture = wtf16::parse(common::FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases") else {
        panic!()
    };
    let frame = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("gate_require_called"))
        .unwrap()
        .get("handoff")
        .get("prepared")
        .clone();
    assert_eq!(
        Prepared::read(&frame).unwrap().gate_tool.as_deref(),
        Some("drive_read_file")
    );
    let JValue::Arr(writes) = frame.get("writes") else {
        panic!()
    };
    let write = writes.first().unwrap().clone();
    let mut f = frame.clone();
    js::set(&mut f, "gate", js::obj([("tool", write)]));
    assert!(Prepared::read(&f).is_err());
}

/// noevia#2982: an engine that accepts and withholds its headers, or sends them and never a first chunk,
/// ends the turn at the first-byte limit (twice the idle limit); an engine that answers in time is unchanged (every replay above).
#[test]
fn an_engine_that_never_answers_ends_the_turn_at_the_deadline() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("skills_read_noted"))
        .unwrap();
    let idle = Prepared::read(case.get("handoff").get("prepared"))
        .unwrap_or_else(|e| panic!("{e:?}"))
        .stream_idle_ms;
    assert!(idle > 0.0);
    let idle_text = "The model sent no output for";
    for down in ["engine-hang", "no-first-chunk"] {
        let (script, _) = replay_with(&f, case, &[down]);
        let events = script.events.lock().unwrap();
        let text = events.last().unwrap();
        if down == "no-first-chunk" {
            // The stalled stream's own failure.
            assert!(
                events.iter().any(|e| e.contains(idle_text)),
                "{down}: got {text}"
            );
        } else {
            // The request's deadline passing: the engine counts as unreachable and the turn ends with its error.
            assert!(
                events.iter().any(|e| e.contains("unreachable")),
                "{down}: got {text}"
            );
        }
        // Every request the turn made carries the first-byte bound (twice the idle limit, larger than it) and
        // no total deadline, which would cut a long stream that keeps sending.
        for r in script.requests.lock().unwrap().iter() {
            assert_eq!(r.first_byte_ms, Some(idle as u64 * 2), "{down}");
            assert_eq!(r.timeout_ms, None, "{down}");
        }
    }
}

/// `case` with `key` of its object set to `value`.
fn with(case: &JValue, key: &str, value: JValue) -> JValue {
    let mut out = case.clone();
    js::set(&mut out, key, value);
    out
}

/// #3494 (live QA), on the native executor's own path: the gate's prefetched search carried the whole question,
/// citation instruction included ("... released? Cite your sources."), and the client was sent only the first 300
/// characters of the result, so the sources a reply cited could not be checked. The recorded `gate_prefetch` turn,
/// with its read swapped for a search the gate prefetches with the whole message as the query.
#[test]
fn a_prefetched_search_runs_a_cleaned_query_and_the_client_gets_up_to_4000_characters_of_json() {
    let f = fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("gate_prefetch"))
        .unwrap();
    let question = "What is the latest stable version of the Rust programming language, and when was it released? Cite your sources.";
    let cleaned = "What is the latest stable version of the Rust programming language, and when was it released";
    let long = format!(
        "{{\"results\":[{{\"url\":\"https://example.invalid/rust\",\"content\":\"{}\"}}]}}",
        "Rust 1.100.1 stable. ".repeat(600)
    );
    // The turn: the gate prefetches `drive_search_files` with the question as the query.
    let mut prepared = case.get("handoff").get("prepared").clone();
    js::set(
        &mut prepared,
        "gate",
        js::obj([
            ("tool", js::s("drive_search_files")),
            ("prefetch", js::obj([("query", js::s(question))])),
        ]),
    );
    let handoff = with(case.get("handoff"), "prepared", prepared);
    // What Node's bridge recorded for the read: the cleaned arguments and the long result, then the scrub of the
    // messages the turn holds (the result framed for the model, reduced to the model's cap).
    let ran_args = js::stringify(&js::obj([("query", js::s(cleaned))]));
    let JValue::Arr(bridge) = case.get("bridge") else {
        panic!()
    };
    let reduced = chat_turn::reduce::reduce_tool_result(&long, 8000).text;
    let framed = js::from_units(&prompt_framing::framing::frame_untrusted(
        &js::to_units("tool result"),
        &js::to_units("drive_search_files"),
        &js::to_units(&reduced),
    ));
    let mut bridge = bridge.clone();
    let mut run = with(&bridge[0], "name", js::s("drive_search_files"));
    js::set(&mut run, "args", js::s(ran_args.clone()));
    js::set(&mut run, "text", js::s(long.clone()));
    bridge[0] = run;
    let JValue::Arr(held) = bridge[1].get("messages").clone() else {
        panic!()
    };
    let held: Vec<JValue> = held
        .into_iter()
        .map(|m| match m.get("role").as_str() {
            Some("tool") => js::obj([("role", js::s("tool")), ("content", js::s(framed.clone()))]),
            _ => m,
        })
        .collect();
    bridge[1] = with(&bridge[1], "messages", JValue::Arr(held));
    let JValue::Arr(stubs) = case.get("stubs") else {
        panic!()
    };
    let stubs: Vec<JValue> = stubs
        .iter()
        .map(|s| {
            if s.get("op").as_str() == Some("policy") {
                with(s, "name", js::s("drive_search_files"))
            } else {
                s.clone()
            }
        })
        .collect();
    let mut turn = with(case, "handoff", handoff);
    turn = with(&turn, "bridge", JValue::Arr(bridge));
    turn = with(&turn, "stubs", JValue::Arr(stubs));

    let (script, _) = replay(&f, &turn);
    let events: Vec<JValue> = script
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|e| wtf16::parse(e).unwrap())
        .collect();
    let chip = events
        .iter()
        .find(|e| e.get("type").as_str() == Some("tool"))
        .expect("the tool chip");
    assert_eq!(
        chip.get("args").as_str(),
        Some(ran_args.as_str()),
        "the chip shows the query that ran, with no citation instruction"
    );
    let result = events
        .iter()
        .find(|e| e.get("type").as_str() == Some("tool_result"))
        .expect("the tool result");
    let text = result.get("text").as_str().unwrap();
    // noevia-rs#976: the client gets the search as JSON it can read, within its 4000 characters (no longer the
    // first 4000 characters, cut mid-JSON), the page's link kept and its snippet more than 300 characters' worth.
    assert!(js::len(text) <= 4000, "{}", js::len(text));
    assert_eq!(text, chat_turn::client_result::fit(&long, 4000));
    let parsed = wtf16::parse(text).expect("the client reads JSON");
    let JValue::Arr(pages) = parsed.get("results") else {
        panic!("{text}")
    };
    assert_eq!(
        pages.first().map(|p| p.get("url").clone()),
        Some(js::s("https://example.invalid/rust"))
    );
}

// ── #3570 ───────────────────────────────────────────────────────────────────

fn case_named(f: &JValue, name: &str) -> JValue {
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    cases
        .iter()
        .find(|c| c.get("name").as_str() == Some(name))
        .unwrap()
        .clone()
}

fn field_mut<'a>(v: &'a mut JValue, key: &str) -> &'a mut JValue {
    let JValue::Obj(pairs) = v else { panic!() };
    &mut pairs.iter_mut().find(|(k, _)| k == key).unwrap().1
}

/// The events a replayed turn sent, parsed.
fn sent(script: &Script) -> Vec<JValue> {
    script
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|e| wtf16::parse(e).unwrap())
        .collect()
}

/// A recorded turn with `chars` of reasoning streamed ahead of each engine round's own bytes.
fn thinking_each_round(case: &JValue, chars: usize) -> JValue {
    let think = format!(
        "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"reasoning_content\":\"{}\"}}}}]}}\n\n",
        "x".repeat(chars)
    );
    let mut c = case.clone();
    let JValue::Arr(rounds) = field_mut(field_mut(&mut c, "input"), "chunks") else {
        panic!()
    };
    for round in rounds.iter_mut() {
        let JValue::Arr(chunks) = round else { panic!() };
        chunks.insert(0, js::obj([("text", js::s(think.clone()))]));
    }
    c
}

/// noevia#3570: three tool rounds and the final answer, each thinking 300 tokens, ask for what is left of the one
/// budget, not for the whole cap each (recorded: 2048 four times before). The turn logs where its time went.
#[test]
fn the_rounds_of_a_reply_share_one_thinking_budget_and_the_turn_logs_its_stages() {
    let f = fixture();
    let case = thinking_each_round(&case_named(&f, "final_pass"), 1200);
    let (script, ended) = replay(&f, &case);
    assert!(matches!(ended, Ended::Done));
    let caps: Vec<f64> = sent(&script)
        .iter()
        .filter(|e| e.get("type").as_str() == Some("meta"))
        .map(|e| e.get("thinkingCap").as_num().unwrap())
        .collect();
    assert_eq!(caps, [2048.0, 1748.0, 1448.0, 1148.0]);
    let lines = script.stage_lines.lock().unwrap();
    assert_eq!(lines.len(), 1, "one line per turn: {lines:?}");
    let line = &lines[0];
    assert!(line.starts_with("[stages] prepare="), "{line}");
    for stage in [
        "round0.first=",
        "round0=",
        "round3=",
        "tool.drive_read_file=",
        " first=",
    ] {
        assert!(line.contains(stage), "{stage} in {line}");
    }
    assert!(
        !line.contains("Final answer") && !line.contains("qa-"),
        "names and milliseconds only: {line}"
    );
}

/// A turn with one round (or no tools) asks for the whole cap, as before.
#[test]
fn a_reply_with_one_round_keeps_the_whole_cap() {
    let f = fixture();
    let case = thinking_each_round(&case_named(&f, "plain"), 4000);
    let (script, _) = replay(&f, &case);
    let caps: Vec<f64> = sent(&script)
        .iter()
        .filter(|e| e.get("type").as_str() == Some("meta"))
        .filter_map(|e| e.get("thinkingCap").as_num())
        .collect();
    assert_eq!(caps, [2048.0]);
}

/// noevia-web#245: a search takes seconds, so the client is told before the prefetch starts.
#[test]
fn a_prefetched_search_says_so_before_it_starts() {
    let f = fixture();
    let case = case_named(&f, "gate_prefetch");
    let renamed =
        wtf16::parse(&js::stringify(&case).replace("drive_read_file", "drive_search_files"))
            .unwrap();
    let (script, _) = replay(&f, &renamed);
    let events = sent(&script);
    let at = |kind: &str| {
        events
            .iter()
            .position(|e| e.get("type").as_str() == Some(kind))
    };
    let searching = events
        .iter()
        .position(|e| e.get("id").as_str() == Some("searching"))
        .expect("the searching status");
    assert!(
        searching < at("tool").unwrap(),
        "before the prefetch's tool event"
    );
    assert_eq!(events[searching].get("type").as_str(), Some("status"));
    assert_eq!(
        events[searching].get("text").as_str(),
        Some("Searching\u{2026}")
    );
    assert!(script.stage_lines.lock().unwrap()[0].contains(" prefetch="));
    // A read that is not a search says nothing.
    let (script, _) = replay(&f, &case);
    assert!(!sent(&script)
        .iter()
        .any(|e| e.get("id").as_str() == Some("searching")));
}

/// The recorded `gate_prefetch` turn with its read renamed to a search and the frame's `public` tools set.
fn prefetched_search_with_public(f: &JValue, public: &[&str]) -> JValue {
    let mut case = renamed(&case_named(f, "gate_prefetch"), true, true);
    let prepared = field_mut(field_mut(&mut case, "handoff"), "prepared");
    *field_mut(prepared, "public") = JValue::Arr(public.iter().map(|n| js::s(*n)).collect());
    case
}

/// The prefetch's `tool_result` event for `name`.
fn prefetch_result(script: &Script, name: &str) -> JValue {
    sent(script)
        .into_iter()
        .find(|e| {
            e.get("type").as_str() == Some("tool_result") && e.get("name").as_str() == Some(name)
        })
        .expect("the prefetch's tool_result")
}

/// #936: a prefetched public search's result is marked public like the model's own call, so the client's Sources row
/// lists it.
#[test]
fn a_prefetched_public_search_result_is_public() {
    let f = fixture();
    let case = prefetched_search_with_public(&f, &["drive_search_files"]);
    let (script, _) = replay(&f, &case);
    let result = prefetch_result(&script, "drive_search_files");
    assert_eq!(result.get("public").as_bool(), Some(true), "{result:?}");
}

/// #936: a prefetched tool outside the public set carries no `public` mark.
#[test]
fn a_prefetched_tool_outside_the_public_set_is_not_public() {
    let f = fixture();
    let case = prefetched_search_with_public(&f, &["some_other_search"]);
    let (script, _) = replay(&f, &case);
    let result = prefetch_result(&script, "drive_search_files");
    assert!(result.get("public").as_bool().is_none(), "{result:?}");
}

// ── #965: a reply the server records keeps `public` ─────────────────────────

/// Saves only what the turn end appends (the other stores are not asked here).
#[derive(Default)]
struct Appended(Mutex<Vec<JValue>>);

impl Keep for Appended {
    fn append_if_last(
        &self,
        _chat: &str,
        _message: &str,
        entry: &JValue,
    ) -> Result<String, String> {
        self.0.lock().unwrap().push(entry.clone());
        Ok("saved".to_string())
    }
    fn keep_partial(&self, _chat: &str, _file: &JValue) {}
    fn end_partial(&self, _chat: &str) {}
    fn tombstoned(&self, _chat: &str) -> bool {
        false
    }
    fn delete_unlisted(&self, _chat: &str) {}
}

/// The entry the server appends for a replayed turn's events when the client asked the front to keep the
/// reply (noevia-rs#918 detach) and when it left mid-turn: its saved tool calls, one list per client.
fn server_saved_calls(script: &Script) -> Vec<Vec<JValue>> {
    [
        chat_turn::after::Client::Detached { done: true },
        chat_turn::after::Client::Left,
    ]
    .into_iter()
    .map(|client| {
        let mut saving = Saving::new(TurnRecord::at(FIXED_NOW as i64));
        for e in sent(script) {
            saving.observe(&e, false);
        }
        let keep = Appended::default();
        saving.finish(
            &keep,
            Some("qa-chat-1"),
            true,
            "QA",
            client,
            FIXED_NOW as i64,
        );
        let appended = keep.0.lock().unwrap();
        assert_eq!(appended.len(), 1, "{client:?}: one entry");
        let JValue::Arr(calls) = appended[0].get("toolCalls") else {
            panic!("{client:?}: no toolCalls in {:?}", appended[0])
        };
        calls.clone()
    })
    .collect()
}

/// #965: a prefetched public search, recorded by the server, keeps `public: true` on its saved call.
#[test]
fn a_server_recorded_prefetched_public_search_keeps_public() {
    let f = fixture();
    let case = prefetched_search_with_public(&f, &["drive_search_files"]);
    let (script, _) = replay(&f, &case);
    for calls in server_saved_calls(&script) {
        let call = calls
            .iter()
            .find(|c| c.get("name").as_str() == Some("drive_search_files"))
            .expect("the prefetched call");
        assert_eq!(call.get("public"), &JValue::Bool(true), "{call:?}");
    }
    // Outside the public set: no key.
    let case = prefetched_search_with_public(&f, &["some_other_search"]);
    let (script, _) = replay(&f, &case);
    for calls in server_saved_calls(&script) {
        assert!(
            calls.iter().all(|c| c.get("public") == &JValue::Undefined),
            "{calls:?}"
        );
    }
}

/// #965: the model's own call of a public tool, recorded by the server, keeps `public: true`; the same call
/// outside the public set saves no key.
#[test]
fn a_server_recorded_public_model_call_keeps_public() {
    let f = fixture();
    let with_public = |public: &[&str]| {
        let mut case = case_named(&f, "tool_read");
        let prepared = field_mut(field_mut(&mut case, "handoff"), "prepared");
        *field_mut(prepared, "public") = JValue::Arr(public.iter().map(|n| js::s(*n)).collect());
        case
    };
    let (script, _) = replay(&f, &with_public(&["drive_read_file"]));
    let result = sent(&script)
        .into_iter()
        .find(|e| e.get("type").as_str() == Some("tool_result"))
        .expect("the call's result");
    assert_eq!(result.get("public"), &JValue::Bool(true), "{result:?}");
    for calls in server_saved_calls(&script) {
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].get("public"), &JValue::Bool(true), "{calls:?}");
    }
    let (script, _) = replay(&f, &with_public(&[]));
    for calls in server_saved_calls(&script) {
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].get("public"), &JValue::Undefined, "{calls:?}");
    }
}

// ── #3570: answer from the gate's prefetch ──────────────────────────────────

/// The recorded prefetch turns with the gate's read renamed to a search (`search` true) or left a file read, and the
/// project's write tools kept (`writes` true) or dropped from the frame's `writes`.
fn renamed(case: &JValue, search: bool, writes: bool) -> JValue {
    let mut text = js::stringify(case);
    if search {
        text = text.replace("drive_read_file", "drive_search_files");
    }
    let mut case = wtf16::parse(&text).unwrap();
    if !writes {
        let prepared = field_mut(field_mut(&mut case, "handoff"), "prepared");
        *field_mut(prepared, "writes") = JValue::Arr(Vec::new());
    }
    case
}

/// The recorded `gate_prefetch` turn (a usable read), but the model's first round writes a search call and a second
/// round answers: the shape of a turn that digs again after a prefetch. `empty` makes the prefetch's result empty.
fn prefetched_then_model_searches(f: &JValue, empty: bool, search: bool, writes: bool) -> JValue {
    let read = case_named(f, "gate_prefetch");
    let failed = case_named(f, "gate_prefetch_failed");
    let mut text = js::stringify(&read);
    if empty {
        text = text.replace("QA drive_read_file result: synthetic-file.txt (1 KB)", "");
    }
    let mut case = wtf16::parse(&text).unwrap();
    let input = field_mut(&mut case, "input");
    *field_mut(input, "rounds") = failed.get("input").get("rounds").clone();
    *field_mut(input, "chunks") = failed.get("input").get("chunks").clone();
    let JValue::Arr(bridge) = field_mut(&mut case, "bridge") else {
        panic!()
    };
    let JValue::Arr(failed_bridge) = failed.get("bridge") else {
        panic!()
    };
    bridge.push(failed_bridge[2].clone());
    *field_mut(&mut case, "stubs") = failed.get("stubs").clone();
    renamed(&case, search, writes)
}

/// The tools each engine request offered.
fn tools_offered(script: &Script) -> Vec<Vec<String>> {
    script
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| match wtf16::parse(&r.body).unwrap().get("tools") {
            JValue::Arr(tools) => tools
                .iter()
                .filter_map(|t| t.get("function").get("name").as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

fn offered_any(script: &Script) -> Vec<bool> {
    tools_offered(script)
        .iter()
        .map(|t| !t.is_empty())
        .collect()
}

fn skipped(script: &Script) -> Option<String> {
    let line = script.stage_lines.lock().unwrap().first().cloned()?;
    line.split(' ')
        .find(|w| w.starts_with("rounds.skipped="))
        .map(str::to_string)
}

/// A usable search prefetch on a turn with no write tool: the model answers from it. No tools are offered, the search
/// its first round writes anyway is not run, and there is no second round.
#[test]
fn a_usable_prefetch_is_answered_from_with_no_extra_round() {
    let f = fixture();
    let case = prefetched_then_model_searches(&f, false, true, false);
    let (script, ended) = replay_flag(&f, &case, &[], true);
    assert!(matches!(ended, Ended::Done));
    assert_eq!(offered_any(&script), [false], "one request, no tools");
    let events = sent(&script);
    let results: Vec<String> = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .map(|e| e.get("text").as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(
        results.len(),
        2,
        "the prefetch's result and the not-run note: {results:?}"
    );
    assert!(results[1].starts_with("Not run"), "{results:?}");
    assert_eq!(skipped(&script).as_deref(), Some("rounds.skipped=3"));
}

/// A search prefetch that returned nothing: the model keeps its tools for ONE round, then the answer is asked for.
#[test]
fn an_empty_prefetch_gets_one_extra_round() {
    let f = fixture();
    let case = prefetched_then_model_searches(&f, true, true, false);
    let (script, ended) = replay_flag(&f, &case, &[], true);
    assert!(matches!(ended, Ended::Done));
    assert_eq!(
        offered_any(&script),
        [true, false],
        "a tool round, then the answer"
    );
    assert_eq!(skipped(&script).as_deref(), Some("rounds.skipped=2"));
}

/// A search prefetch that failed: the tool is required once (as before), then the answer, not up to three more rounds.
#[test]
fn an_errored_prefetch_gets_one_extra_round() {
    let f = fixture();
    let case = renamed(&case_named(&f, "gate_prefetch_failed"), true, false);
    let (script, ended) = replay_flag(&f, &case, &[], true);
    assert!(matches!(ended, Ended::Done));
    assert_eq!(
        offered_any(&script),
        [true, false],
        "a tool round, then the answer"
    );
    assert_eq!(skipped(&script).as_deref(), Some("rounds.skipped=2"));
}

/// The flag off: today's turn. Tools stay offered in every round, whatever the prefetch gave.
#[test]
fn with_the_flag_off_the_rounds_are_what_they_were() {
    let f = fixture();
    for (name, case) in [
        (
            "usable",
            prefetched_then_model_searches(&f, false, true, false),
        ),
        (
            "empty",
            prefetched_then_model_searches(&f, true, true, false),
        ),
        (
            "errored",
            renamed(&case_named(&f, "gate_prefetch_failed"), true, false),
        ),
    ] {
        let (script, ended) = replay_flag(&f, &case, &[], false);
        assert!(matches!(ended, Ended::Done), "{name}");
        assert_eq!(
            offered_any(&script),
            [true, true],
            "{name}: tools in both rounds"
        );
        assert_eq!(skipped(&script), None, "{name}");
    }
}

/// F1: only the search and extract tools are shortcut. A prefetched file read is followed by whatever the person asked
/// next, so its turn keeps every round; and a search turn that has write tools keeps its empty/errored rounds.
#[test]
fn a_prefetch_that_is_not_a_search_or_a_turn_with_writes_keeps_its_rounds() {
    let f = fixture();
    let file_read = prefetched_then_model_searches(&f, false, false, false);
    let (script, _) = replay_flag(&f, &file_read, &[], true);
    assert_eq!(
        offered_any(&script),
        [true, true],
        "a file read is not shortcut"
    );
    assert_eq!(skipped(&script), None);
    let search_with_writes = prefetched_then_model_searches(&f, true, true, true);
    let (script, _) = replay_flag(&f, &search_with_writes, &[], true);
    assert_eq!(
        offered_any(&script),
        [true, true],
        "an empty search with write tools offered keeps its rounds"
    );
    assert_eq!(skipped(&script), None);
}

/// F1: a usable search prefetch followed by an action request ("search it, then trash the file"): the write tool is
/// still offered and the model's write still runs (its card is answered); only the search tools are gone.
#[test]
fn a_usable_search_prefetch_still_gives_a_write_its_round() {
    let f = fixture();
    let read = case_named(&f, "gate_prefetch");
    let failed = case_named(&f, "supervise_two_rounds");
    let mut case = case_named(&f, "tool_approved");
    let JValue::Arr(search_exec) = js::obj([("b", failed.get("bridge").clone())])
        .get("b")
        .clone()
    else {
        panic!()
    };
    let scrub = wtf16::parse(
        &js::stringify(&JValue::Arr(match read.get("bridge") {
            JValue::Arr(b) => vec![b[1].clone()],
            _ => panic!(),
        }))
        .replace("drive_read_file", "drive_search_files"),
    )
    .unwrap();
    let JValue::Arr(base_bridge) = case.get("bridge").clone() else {
        panic!()
    };
    let mut bridge = vec![search_exec[2].clone()];
    let JValue::Arr(scrub) = scrub else { panic!() };
    bridge.push(scrub[0].clone());
    bridge.extend(base_bridge.into_iter().skip(1));
    *field_mut(&mut case, "bridge") = JValue::Arr(bridge);
    let JValue::Arr(base_stubs) = case.get("stubs").clone() else {
        panic!()
    };
    let mut stubs = vec![js::obj([
        ("op", js::s("policy")),
        ("name", js::s("drive_search_files")),
        ("write", JValue::Bool(false)),
        ("answer", js::s("allow")),
    ])];
    stubs.extend(base_stubs);
    *field_mut(&mut case, "stubs") = JValue::Arr(stubs);
    let prepared = field_mut(field_mut(&mut case, "handoff"), "prepared");
    js::set(
        prepared,
        "gate",
        js::obj([
            ("tool", js::s("drive_search_files")),
            ("prefetch", js::obj([("query", js::s("QA"))])),
        ]),
    );
    let (script, ended) = replay_flag(&f, &case, &[], true);
    assert!(matches!(ended, Ended::Done));
    let offered = tools_offered(&script);
    assert_eq!(offered.len(), 2, "the write round, then the answer");
    assert!(
        offered[0].iter().any(|n| n == "drive_trash_file"),
        "{offered:?}"
    );
    assert!(
        !offered[0]
            .iter()
            .any(|n| n.contains("search") || n.contains("extract")),
        "no search tool after the prefetch: {offered:?}"
    );
    let events = sent(&script);
    let ran = events.iter().any(|e| {
        e.get("type").as_str() == Some("tool_result")
            && e.get("name").as_str() == Some("drive_trash_file")
            && !e.get("text").as_str().unwrap_or("").starts_with("Not run")
    });
    assert!(ran, "the write ran: {:?}", sent(&script));
}

// ── #3567: gate require-mode narrowing and wrong-tool miss-check ────────────

fn sse_tool_call_chunks(name: &str, args: &str, id: &str) -> JValue {
    let delta_frame = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            ("index", js::n(0.0)),
            (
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
            ),
            ("finish_reason", JValue::Null),
        ])]),
    )]);
    let finish_frame = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            ("index", js::n(0.0)),
            ("delta", JValue::Obj(Vec::new())),
            ("finish_reason", js::s("tool_calls")),
        ])]),
    )]);
    JValue::Arr(vec![
        js::obj([(
            "text",
            js::s(format!("data: {}\n\n", js::stringify(&delta_frame))),
        )]),
        js::obj([(
            "text",
            js::s(format!("data: {}\n\n", js::stringify(&finish_frame))),
        )]),
        js::obj([("text", js::s("data: [DONE]\n\n"))]),
    ])
}

fn gate_events(script: &Script) -> Vec<(String, String)> {
    script
        .stores
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.get("op").as_str() == Some("toolGate.record"))
        .map(|s| {
            (
                s.get("event").as_str().unwrap_or("").to_string(),
                s.get("tool").as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

fn tool_uses(script: &Script) -> Vec<String> {
    script
        .stores
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.get("op").as_str() == Some("recordToolUse"))
        .map(|s| s.get("name").as_str().unwrap_or("").to_string())
        .collect()
}

/// noevia#3567: in require mode, round 0 (and its non-streaming fallback) sends ONLY the required tool
/// with string `tool_choice: "required"`; round 1 restores all offered tools without `tool_choice`, and
/// calling the required tool in round 0 proceeds as before.
#[test]
fn gate_require_round_zero_sends_only_required_tool_with_required_choice() {
    let f = fixture();
    let case = case_named(&f, "gate_require_called");
    let (script, ended) = replay(&f, &case);
    assert!(matches!(ended, Ended::Done));
    let reqs = script.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2, "round 0 (required) + round 1 (answer)");
    let req0 = wtf16::parse(&reqs[0].body).unwrap();
    let req1 = wtf16::parse(&reqs[1].body).unwrap();
    let offered = tools_offered(&script);
    assert_eq!(offered[0], vec!["drive_read_file"]);
    assert_eq!(req0.get("tool_choice").as_str(), Some("required"));
    assert!(
        offered[1].len() > 1 && offered[1].iter().any(|t| t == "get_current_time"),
        "round 1 restores all tools: {:?}",
        offered[1]
    );
    assert_eq!(req1.get("tool_choice"), &JValue::Undefined);
    assert_eq!(tool_uses(&script), vec!["drive_read_file"]);
    assert!(gate_events(&script).is_empty());
    let text: String = sent(&script)
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert_eq!(text, "Read as required.");

    // Non-streaming fallback on an empty round-0 stream uses the same narrowed required form.
    let empty_case = case_named(&f, "gate_require_empty_stream");
    let (script, ended) = replay(&f, &empty_case);
    assert!(matches!(ended, Ended::Done));
    let reqs = script.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 3);
    let offered = tools_offered(&script);
    for (idx, req) in reqs[..2].iter().enumerate() {
        let body = wtf16::parse(&req.body).unwrap();
        assert_eq!(offered[idx], vec!["drive_read_file"], "request {idx}");
        assert_eq!(
            body.get("tool_choice").as_str(),
            Some("required"),
            "request {idx}"
        );
    }
    let req2 = wtf16::parse(&reqs[2].body).unwrap();
    assert!(offered[2].len() > 1, "round 1 restores all tools");
    assert_eq!(req2.get("tool_choice"), &JValue::Undefined);
}

/// noevia#3567: if round 0 calls only a wrong tool (`get_current_time`) instead of the required tool,
/// the wrong tool is not executed, its streamed `tool` event is settled with a `notRun` `tool_result`,
/// `tool_offset` advances so retry indices do not collide, and `gate.retry` triggers a retry where the
/// required tool runs.
#[test]
fn gate_require_wrong_tool_triggers_retry_and_settles_not_run() {
    let f = fixture();
    let mut case = case_named(&f, "gate_require_retry");
    let JValue::Arr(chunks) = field_mut(field_mut(&mut case, "input"), "chunks") else {
        panic!()
    };
    chunks[0] = sse_tool_call_chunks("get_current_time", "{}", "qa-wrong-1");
    let (script, ended) = replay(&f, &case);
    assert!(matches!(ended, Ended::Done));
    let offered = tools_offered(&script);
    assert_eq!(offered.len(), 3, "attempt 1, retry, answer");
    assert_eq!(offered[0], vec!["drive_read_file"]);
    assert_eq!(offered[1], vec!["drive_read_file"]);
    assert!(offered[2].len() > 1);
    assert_eq!(
        gate_events(&script),
        vec![("gate.retry".to_string(), "drive_read_file".to_string())]
    );
    assert_eq!(
        tool_uses(&script),
        vec!["drive_read_file"],
        "wrong tool must never execute"
    );
    let events = sent(&script);
    let tool_results: Vec<&JValue> = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .collect();
    assert_eq!(tool_results.len(), 2, "{tool_results:?}");
    assert_eq!(tool_results[0].get("index").as_num(), Some(0.0));
    assert_eq!(
        tool_results[0].get("name").as_str(),
        Some("get_current_time")
    );
    assert_eq!(tool_results[0].get("notRun"), &JValue::Bool(true));
    assert!(
        tool_results[0]
            .get("text")
            .as_str()
            .unwrap_or("")
            .starts_with("Not run"),
        "{:?}",
        tool_results[0]
    );
    assert_eq!(tool_results[1].get("index").as_num(), Some(1.0));
    assert_eq!(
        tool_results[1].get("name").as_str(),
        Some("drive_read_file")
    );
    assert_eq!(tool_results[1].get("notRun"), &JValue::Undefined);
    let tool_events: Vec<(f64, String)> = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool"))
        .map(|e| {
            (
                e.get("index").as_num().unwrap(),
                e.get("name").as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        tool_events,
        vec![
            (0.0, "get_current_time".to_string()),
            (1.0, "drive_read_file".to_string()),
        ]
    );
    let JValue::Arr(pre) = case.get("events") else {
        panic!()
    };
    let before = case.get("handoff").get("before").as_num().unwrap() as usize;
    let mut raw_events: Vec<serde_json::Value> = pre[..before]
        .iter()
        .map(|e| serde_json::from_str(&js::stringify(e)).unwrap())
        .collect();
    raw_events.extend(
        script
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| serde_json::from_str(e).unwrap()),
    );
    chat_turn::sink::check_stream(&raw_events, false).expect("valid stream order");
}

/// noevia#3567: if both round-0 attempts call only a wrong tool, neither wrong tool executes,
/// both streamed chips are settled with `notRun` at distinct indices, and both `gate.retry` and
/// `gate.miss` are recorded.
#[test]
fn gate_require_wrong_tool_twice_logs_gate_miss_without_running() {
    let f = fixture();
    let mut case = case_named(&f, "gate_require_miss");
    let JValue::Arr(chunks) = field_mut(field_mut(&mut case, "input"), "chunks") else {
        panic!()
    };
    chunks[0] = sse_tool_call_chunks("get_current_time", "{}", "qa-wrong-1");
    chunks[1] = sse_tool_call_chunks("get_current_time", "{}", "qa-wrong-2");
    let (script, ended) = replay(&f, &case);
    assert!(matches!(ended, Ended::Done));
    assert_eq!(
        gate_events(&script),
        vec![
            ("gate.retry".to_string(), "drive_read_file".to_string()),
            ("gate.miss".to_string(), "drive_read_file".to_string()),
        ]
    );
    assert!(
        tool_uses(&script).is_empty(),
        "wrong tools must never execute: {:?}",
        tool_uses(&script)
    );
    let events = sent(&script);
    let tool_results: Vec<&JValue> = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .collect();
    assert_eq!(tool_results.len(), 2, "{tool_results:?}");
    for (want_idx, tr) in [(0.0, tool_results[0]), (1.0, tool_results[1])] {
        assert_eq!(tr.get("index").as_num(), Some(want_idx));
        assert_eq!(tr.get("name").as_str(), Some("get_current_time"));
        assert_eq!(tr.get("notRun"), &JValue::Bool(true));
    }
    let JValue::Arr(pre) = case.get("events") else {
        panic!()
    };
    let before = case.get("handoff").get("before").as_num().unwrap() as usize;
    let mut raw_events: Vec<serde_json::Value> = pre[..before]
        .iter()
        .map(|e| serde_json::from_str(&js::stringify(e)).unwrap())
        .collect();
    raw_events.extend(
        script
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| serde_json::from_str(e).unwrap()),
    );
    chat_turn::sink::check_stream(&raw_events, false).expect("valid stream order");
}

/// noevia#3567: round 0 already sends `tool_choice: "required"` with only the required tool, so a
/// 4xx naming `tool_choice` surfaces through the normal error path with a single engine request
/// (no dead retry).
#[test]
fn gate_require_tool_choice_4xx_surfaces_without_retry() {
    let f = fixture();
    let mut case = case_named(&f, "gate_other_client_error");
    let JValue::Arr(rounds) = field_mut(field_mut(&mut case, "input"), "rounds") else {
        panic!()
    };
    rounds[0] = js::obj([
        ("status", js::n(400.0)),
        (
            "body",
            js::s(
                r#"{"error":{"message":"QA engine: tool_choice must be auto, none or required","type":"invalid_request_error"}}"#,
            ),
        ),
    ]);
    let (script, ended) = replay(&f, &case);
    assert!(matches!(ended, Ended::Error));
    let reqs = script.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 1, "no retry on 4xx naming tool_choice");
    let events = sent(&script);
    let errs: Vec<&str> = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("error"))
        .filter_map(|e| e.get("text").as_str())
        .collect();
    assert_eq!(errs.len(), 1, "expected one error event: {events:?}");
    assert!(
        errs[0].contains("tool_choice"),
        "expected provider error detail in error event: {}",
        errs[0]
    );
}

/// noevia#2135: a proxied inference-gate refusal on a model round carries `code` and `retryable`
/// onto the stream `error` event alongside the gate's message.
#[test]
fn proxied_gate_refusal_on_round_request_carries_code_and_retryable() {
    let f = fixture();
    let mut case = case_named(&f, "engine_http_500");
    let JValue::Arr(rounds) = field_mut(field_mut(&mut case, "input"), "rounds") else {
        panic!()
    };
    rounds[0] = js::obj([
        ("status", js::n(409.0)),
        (
            "headers",
            js::obj([("x-noevia-gate-refusal", js::s("engine_busy"))]),
        ),
        (
            "body",
            js::s(
                r#"{"error":{"code":"engine_busy","message":"The local model engine is busy.","type":"gate_error","retryable":true}}"#,
            ),
        ),
    ]);
    let (script, ended) = replay(&f, &case);
    assert!(matches!(ended, Ended::Error));
    let events = sent(&script);
    let errs: Vec<&JValue> = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("error"))
        .collect();
    assert_eq!(errs.len(), 1, "expected one error event: {events:?}");
    assert_eq!(
        errs[0].get("text").as_str(),
        Some("The local model engine is busy.")
    );
    assert_eq!(errs[0].get("code").as_str(), Some("engine_busy"));
    assert_eq!(errs[0].get("retryable"), &JValue::Bool(true));

    let JValue::Arr(pre) = case.get("events") else {
        panic!()
    };
    let before = case.get("handoff").get("before").as_num().unwrap() as usize;
    let mut raw_events: Vec<serde_json::Value> = pre[..before]
        .iter()
        .map(|e| serde_json::from_str(&js::stringify(e)).unwrap())
        .collect();
    raw_events.extend(
        script
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| serde_json::from_str(e).unwrap()),
    );
    chat_turn::sink::check_stream(&raw_events, false).expect("valid stream order");
}

/// noevia#2135: a proxied inference-gate refusal on the empty-stream fallback (`stream.rs`) also
/// carries `code` and `retryable` onto the stream `error` event.
#[test]
fn proxied_gate_refusal_on_empty_stream_fallback_carries_code_and_retryable() {
    let f = fixture();
    let mut case = case_named(&f, "empty_stream_fallback");
    let JValue::Arr(rounds) = field_mut(field_mut(&mut case, "input"), "rounds") else {
        panic!()
    };
    rounds[1] = js::obj([
        ("status", js::n(503.0)),
        (
            "headers",
            js::obj([("x-noevia-gate-refusal", js::s("gate_busy"))]),
        ),
        (
            "body",
            js::s(
                r#"{"error":{"code":"gate_busy","message":"Too many requests are waiting.","type":"gate_error","retryable":true}}"#,
            ),
        ),
    ]);
    let (script, ended) = replay(&f, &case);
    assert!(matches!(ended, Ended::Error));
    let events = sent(&script);
    let errs: Vec<&JValue> = events
        .iter()
        .filter(|e| e.get("type").as_str() == Some("error"))
        .collect();
    assert_eq!(errs.len(), 1, "expected one error event: {events:?}");
    assert_eq!(
        errs[0].get("text").as_str(),
        Some("Too many requests are waiting.")
    );
    assert_eq!(errs[0].get("code").as_str(), Some("gate_busy"));
    assert_eq!(errs[0].get("retryable"), &JValue::Bool(true));

    let JValue::Arr(pre) = case.get("events") else {
        panic!()
    };
    let before = case.get("handoff").get("before").as_num().unwrap() as usize;
    let mut raw_events: Vec<serde_json::Value> = pre[..before]
        .iter()
        .map(|e| serde_json::from_str(&js::stringify(e)).unwrap())
        .collect();
    raw_events.extend(
        script
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| serde_json::from_str(e).unwrap()),
    );
    chat_turn::sink::check_stream(&raw_events, false).expect("valid stream order");
}

/// noevia#2135: non-retryable gate refusals keep `retryable: false` and `code`, while plain
/// non-gate provider errors omit both fields.
#[test]
fn proxied_gate_refusal_non_retryable_and_plain_error_shapes() {
    let f = fixture();
    let mut case = case_named(&f, "engine_http_500");
    let JValue::Arr(rounds) = field_mut(field_mut(&mut case, "input"), "rounds") else {
        panic!()
    };
    rounds[0] = js::obj([
        ("status", js::n(404.0)),
        (
            "headers",
            js::obj([("x-noevia-gate-refusal", js::s("model_not_found"))]),
        ),
        (
            "body",
            js::s(
                r#"{"error":{"code":"model_not_found","message":"Model not found.","type":"gate_error","retryable":false}}"#,
            ),
        ),
    ]);
    let (script, ended) = replay(&f, &case);
    assert!(matches!(ended, Ended::Error));
    let events = sent(&script);
    let err = events
        .iter()
        .find(|e| e.get("type").as_str() == Some("error"))
        .unwrap();
    assert_eq!(err.get("code").as_str(), Some("model_not_found"));
    assert_eq!(err.get("retryable"), &JValue::Bool(false));

    let plain_case = case_named(&f, "engine_http_500");
    let (plain_script, plain_ended) = replay(&f, &plain_case);
    assert!(matches!(plain_ended, Ended::Error));
    let plain_events = sent(&plain_script);
    let plain_err = plain_events
        .iter()
        .find(|e| e.get("type").as_str() == Some("error"))
        .unwrap();
    assert_eq!(plain_err.get("code"), &JValue::Undefined);
    assert_eq!(plain_err.get("retryable"), &JValue::Undefined);
}

// ---- #844 PR-B: external-row and cloud-route turns (fixtures/node-egress-turns.v1.json) ----------------------------

/// The recorded external-row and cloud-route turns (`record_egress_turns.cjs`), parsed once.
fn egress_fixture() -> &'static JValue {
    static FIXTURE: std::sync::OnceLock<JValue> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| wtf16::parse(include_str!("fixtures/node-egress-turns.v1.json")).unwrap())
}

fn egress_case(name: &str) -> JValue {
    case_named(egress_fixture(), name)
}

fn units(v: &JValue) -> Vec<u16> {
    v.as_str().unwrap_or("").encode_utf16().collect()
}

/// The catalogue a case recorded (`allToolboxes()`: ids and tool names).
fn recorded_catalogue(case: &JValue) -> Vec<(String, Vec<String>)> {
    let JValue::Arr(boxes) = case.get("egress").get("catalogue") else {
        panic!("no recorded catalogue")
    };
    boxes
        .iter()
        .map(|b| {
            let JValue::Arr(tools) = b.get("tools") else {
                panic!()
            };
            (
                b.get("id").as_str().unwrap().to_string(),
                tools
                    .iter()
                    .map(|t| t.as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect()
}

fn catalogue_boxes(owned: &[(String, Vec<String>)]) -> Vec<chat_egress::CatalogueBox<'_>> {
    owned
        .iter()
        .map(|(id, tools)| chat_egress::CatalogueBox {
            id,
            tools: tools.iter().map(String::as_str).collect(),
        })
        .collect()
}

/// The gate the front builds at the cut from what the recording says it reads there: the frame's egress facts, the
/// runtime catalogue, provider-egress.cjs's projection of the row and of the account's storage.
fn recorded_gate(case: &JValue) -> Option<Egress> {
    let p = Prepared::read(case.get("handoff").get("prepared")).unwrap();
    let frame = p.egress.as_ref()?;
    let owned = recorded_catalogue(case);
    let e = case.get("egress");
    let (row, storage) = (e.get("provider"), e.get("storage"));
    Some(Egress {
        turn: chat_egress::TurnEgress::build(frame, true, &catalogue_boxes(&owned)).unwrap(),
        provider: chat_egress::Provider {
            kind: row.get("kind").as_str().map(|k| k.encode_utf16().collect()),
            external: row.get("external") == &JValue::Bool(true),
            base_url: units(row.get("baseUrl")),
            label: units(row.get("label")),
        },
        storage: (!storage.is_nullish()).then(|| chat_egress::Storage {
            kind: storage
                .get("kind")
                .as_str()
                .map(|k| k.encode_utf16().collect()),
            corpus_root: units(storage.get("corpusRoot")),
            base_url: units(storage.get("baseUrl")),
        }),
    })
}

fn replay_egress(case: &JValue) -> (Script, Ended) {
    let gate = recorded_gate(case);
    replay_gated(egress_fixture(), case, &[], false, gate.as_ref())
}

fn executed(script: &Script) -> Vec<String> {
    script.executions.lock().unwrap().clone()
}

fn audits(script: &Script) -> Vec<(String, String)> {
    script
        .stores
        .lock()
        .unwrap()
        .iter()
        .filter(|s| {
            s.get("op").as_str() == Some("audit") && s.get("event").as_str() == Some("tool.denied")
        })
        .map(|s| {
            (
                s.get("details").get("tool").as_str().unwrap().to_string(),
                s.get("details").get("reason").as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn results(script: &Script) -> Vec<(String, String)> {
    sent(script)
        .iter()
        .filter(|e| e.get("type").as_str() == Some("tool_result"))
        .map(|e| {
            (
                e.get("name").as_str().unwrap().to_string(),
                e.get("text").as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn paused(script: &Script) -> Option<JValue> {
    sent(script)
        .into_iter()
        .find(|e| e.get("type").as_str() == Some("paused"))
}

/// #844 must-fail-before 11: every recorded turn, handed off with its egress facts, is Node's after the cut.
#[test]
fn egress_turns_replay_node_after_the_cut() {
    let f = egress_fixture();
    let JValue::Arr(cases) = f.get("cases") else {
        panic!()
    };
    let mut ran = Vec::new();
    for c in cases {
        let name = c.get("name").as_str().unwrap().to_string();
        assert!(
            c.get("handoff").get("prepared").is_object(),
            "{name}: handed off ({:?})",
            c.get("handoff").get("refused")
        );
        let gated = name != "egress_local_route_unchanged";
        assert_eq!(c.get("egress").is_object(), gated, "{name}: egress facts");
        let idle = c
            .get("handoff")
            .get("prepared")
            .get("turn")
            .get("streamIdleMs")
            .as_num()
            .unwrap_or(0.0);
        let (script, _ended) = replay_egress(c);
        // Named difference (#3570, noevia-web#245, not at the recorded pin): a search the gate prefetches is announced
        // with a `Searching…` status before it starts.
        script
            .events
            .lock()
            .unwrap()
            .retain(|e| e != r#"{"type":"status","text":"Searching…","id":"searching"}"#);
        assert_node_after_the_cut(f, c, &script, &name, idle);
        ran.push(name);
    }
    assert_eq!(ran.len(), 10, "{ran:?}");
}

/// #887 R1: the sets the executor builds from the runtime catalogue are chat.cjs's own classification
/// (`isPrivateTool`, `isPublicTool` over `allToolboxes()`) of every name the catalogue offers, and the frame's lists
/// agree with them.
#[test]
fn catalogue_classification_is_node_s() {
    let JValue::Arr(cases) = egress_fixture().get("cases") else {
        panic!()
    };
    let mut names = 0;
    for c in cases.iter().filter(|c| c.get("egress").is_object()) {
        let owned = recorded_catalogue(c);
        let classified = chat_egress::classify(&catalogue_boxes(&owned));
        let JValue::Obj(node) = c.get("egress").get("classified") else {
            panic!()
        };
        assert!(node.len() >= 10, "the catalogue offers the QA boxes");
        for (name, verdict) in node {
            assert_eq!(
                classified.private.contains(name),
                verdict.get("private") == &JValue::Bool(true),
                "isPrivateTool({name})"
            );
            assert_eq!(
                classified.public.contains(name),
                verdict.get("public") == &JValue::Bool(true),
                "isPublicTool({name})"
            );
            assert!(classified.known.contains(name), "{name} known");
            names += 1;
        }
        let gate = recorded_gate(c).unwrap();
        let frame = Prepared::read(c.get("handoff").get("prepared"))
            .unwrap()
            .egress
            .unwrap();
        let set = |v: &[String]| v.iter().cloned().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(gate.turn.private_tools, classified.private);
        assert!(set(&frame.private_tools).is_subset(&classified.private));
        assert_eq!(set(&frame.public_tools), classified.public);
        assert_eq!(gate.turn.public_tools, classified.public);
    }
    assert!(names > 40, "{names}");
}

/// #887 R1: a gate is never built from an empty catalogue, and a turn handed a gate with no catalogue is not run.
#[test]
fn empty_known_tools_fails_closed() {
    let frame = chat_egress::Frame {
        route_cloud: true,
        hybrid_ungranted: true,
        ..Default::default()
    };
    assert_eq!(
        chat_egress::TurnEgress::build(&frame, true, &[]),
        Err(chat_egress::BuildError::NoCatalogue)
    );
    let empty = [chat_egress::CatalogueBox {
        id: "core",
        tools: Vec::new(),
    }];
    assert_eq!(
        chat_egress::TurnEgress::build(&frame, true, &empty),
        Err(chat_egress::BuildError::NoCatalogue)
    );
    let c = egress_case("egress_cloud_ungranted_private_stripped");
    let mut gate = recorded_gate(&c).unwrap();
    gate.turn.known_tools.clear();
    let (script, ended) = replay_gated(egress_fixture(), &c, &[], false, Some(&gate));
    assert!(matches!(ended, Ended::Error));
    assert!(script.requests.lock().unwrap().is_empty(), "nothing sent");
    assert_eq!(
        sent(&script),
        vec![js::obj([
            ("type", js::s("error")),
            ("text", js::s(native::FAILED_TEXT))
        ])]
    );
}

/// #844 must-fail-before 1: an external row's `diary_search` is refused before it runs (no bridge call), audited with
/// a code only, and the next request carries the refusal, not Diary text.
#[test]
fn diary_tool_never_reaches_external_provider() {
    let c = egress_case("egress_external_diary_search");
    let (script, _) = replay_egress(&c);
    assert_eq!(executed(&script), Vec::<String>::new(), "nothing ran");
    assert_eq!(
        audits(&script),
        vec![("diary_search".into(), "external-provider-diary".into())]
    );
    let refusal = "ERROR: diary_search is not available with QA External: Diary content is never sent to an external provider.";
    assert_eq!(
        results(&script),
        vec![("diary_search".into(), refusal.into())]
    );
    let reqs = script.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    assert!(
        reqs[1].body.contains(refusal),
        "the next round carries the refusal"
    );
    assert!(!reqs[1].body.contains("result: done"), "no tool output");
}

/// #844 must-fail-before 2: on a cloud route a `diary_*` call is refused (the row is external) and held by name:
/// one request, then `paused`.
#[test]
fn diary_result_never_sent_to_cloud() {
    let c = egress_case("egress_cloud_granted_diary_held");
    let (script, _) = replay_egress(&c);
    assert_eq!(executed(&script), Vec::<String>::new());
    assert_eq!(
        script.requests.lock().unwrap().len(),
        1,
        "the round that asked only"
    );
    let p = paused(&script).expect("paused");
    assert_eq!(p.get("reason").as_str(), Some("sensitive-tool-result"));
    assert_eq!(p.get("flag").as_str(), Some("diary"));
}

/// #844 must-fail-before 3: a tool result holding an IBAN on a cloud route is held: no further request.
#[test]
fn sensitive_result_held_no_further_request() {
    let c = egress_case("egress_cloud_granted_iban_held_then_refused");
    let (script, _) = replay_egress(&c);
    assert_eq!(script.requests.lock().unwrap().len(), 1);
    let p = paused(&script).expect("paused");
    assert_eq!(p.get("flag").as_str(), Some("iban"));
    assert_eq!(p.get("text").as_str(), Some(chat_turn::egress::HELD_TEXT));
    assert!(sent(&script)
        .iter()
        .all(|e| e.get("type").as_str() != Some("title")));
}

/// Overseer (REQUIRED): one round, tool 1's result is held (sensitive-tool-result) and tool 2 is `diary_search`: tool
/// 2 still goes through chat-egress's per-call gate (refused, audited, never executed) and no request follows.
#[test]
fn multi_tool_round_hold_then_refused() {
    let c = egress_case("egress_cloud_granted_iban_held_then_refused");
    let (script, _) = replay_egress(&c);
    assert_eq!(
        executed(&script),
        vec!["qa_notes_search".to_string()],
        "only tool 1 ran"
    );
    let r = results(&script);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].0, "qa_notes_search");
    assert_eq!(r[1].0, "diary_search");
    assert!(
        r[1].1.starts_with(
            "ERROR: diary_search is not available with QA Cloud: Diary content is never sent"
        ),
        "{}",
        r[1].1
    );
    assert_eq!(
        audits(&script),
        vec![("diary_search".into(), "external-provider-diary".into())]
    );
    assert_eq!(
        script.requests.lock().unwrap().len(),
        1,
        "zero upstream requests after the round"
    );
    assert_eq!(paused(&script).unwrap().get("flag").as_str(), Some("iban"));
}

/// A tool-call round of several calls in one SSE stream.
fn calls_round(calls: &[(&str, &str)]) -> JValue {
    let mut out = Vec::new();
    for (i, (name, args)) in calls.iter().enumerate() {
        let frame = js::obj([(
            "choices",
            JValue::Arr(vec![js::obj([
                ("index", js::n(0.0)),
                (
                    "delta",
                    js::obj([(
                        "tool_calls",
                        JValue::Arr(vec![js::obj([
                            ("index", js::n(i as f64)),
                            ("id", js::s(format!("qa-call-{}", i + 1))),
                            ("type", js::s("function")),
                            (
                                "function",
                                js::obj([("name", js::s(*name)), ("arguments", js::s(*args))]),
                            ),
                        ])]),
                    )]),
                ),
                ("finish_reason", JValue::Null),
            ])]),
        )]);
        out.push(js::obj([(
            "text",
            js::s(format!("data: {}\n\n", js::stringify(&frame))),
        )]));
    }
    out.push(js::obj([(
        "text",
        js::s("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n"),
    )]));
    JValue::Arr(out)
}

fn answer_round(text: &str) -> JValue {
    JValue::Arr(vec![js::obj([(
        "text",
        js::s(format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":null}}]}}\n\ndata: [DONE]\n\n"
        )),
    )])])
}

fn offer(name: &str) -> JValue {
    js::obj([
        ("type", js::s("function")),
        (
            "function",
            js::obj([
                ("name", js::s(name)),
                ("parameters", js::obj([("type", js::s("object"))])),
            ]),
        ),
    ])
}

/// A recorded case scripted anew: its engine rounds replaced by `rounds`, its offered tools extended by `offered`.
fn scripted(case: &JValue, rounds: Vec<JValue>, offered: &[&str]) -> JValue {
    let mut c = case.clone();
    let input = field_mut(&mut c, "input");
    *field_mut(input, "rounds") = JValue::Arr(
        rounds
            .iter()
            .map(|_| js::obj([("frames", JValue::Arr(Vec::new()))]))
            .collect(),
    );
    *field_mut(input, "chunks") = JValue::Arr(rounds);
    let prepared = field_mut(field_mut(&mut c, "handoff"), "prepared");
    let JValue::Arr(tools) = field_mut(prepared, "tools") else {
        panic!()
    };
    tools.extend(offered.iter().map(|n| offer(n)));
    c
}

/// #844 must-fail-before 4: on an ungranted cloud route every private-data tool (the project reader, a private MCP
/// box's, storage, a Drive tool the catalogue does not know) is refused P1 even when offered: not run, audited.
#[test]
fn private_tools_refused_on_unapproved_cloud_route() {
    let base = egress_case("egress_cloud_ungranted_private_stripped");
    let tools = [
        ("read_project_file", r#"{"name":"qa-notes.txt"}"#),
        ("qa_notes_search", r#"{"query":"QA"}"#),
        ("nc_webdav_read_file", r#"{"path":"Documents/qa.txt"}"#),
        ("qa_shared_lookup", r#"{"term":"QA"}"#),
        ("drive_read_file", r#"{"fileId":"qa-file"}"#),
    ];
    let names: Vec<&str> = tools.iter().map(|(n, _)| *n).collect();
    let c = scripted(
        &base,
        vec![calls_round(&tools), answer_round("Use a local model.")],
        &names,
    );
    let (script, _) = replay_egress(&c);
    assert_eq!(executed(&script), Vec::<String>::new(), "nothing ran");
    let r = results(&script);
    assert_eq!(r.len(), tools.len());
    for ((name, text), want) in r.iter().zip(&names) {
        assert_eq!(name, want);
        assert_eq!(text, &format!("ERROR: {want} reads private data and is not available while this chat answers through a cloud model. It was not run. Do not retry it; tell the user they can switch this chat to a local model."));
    }
    assert_eq!(
        audits(&script),
        names
            .iter()
            .map(|n| (n.to_string(), "external-provider-diary".to_string()))
            .collect::<Vec<_>>()
    );
    // A public tool still runs there.
    assert!(recorded_gate(&base)
        .unwrap()
        .refusal("web_search", r#"{"query":"QA"}"#)
        .is_none());
}

/// #844 must-fail-before 5a: a prefetch the egress gate refuses is never run: no chip, no bridge call; the gate logs
/// `prefetch.failed` and the model's own call meets the same refusal.
#[test]
fn prefetch_never_runs_refused_tool() {
    let mut c = egress_case("egress_external_diary_search");
    // The account allows the read (chat.cjs asks its policy first, then the egress rules).
    let JValue::Arr(stubs) = field_mut(&mut c, "stubs") else {
        panic!()
    };
    stubs.insert(
        0,
        js::obj([
            ("op", js::s("policy")),
            ("name", js::s("diary_search")),
            ("write", JValue::Bool(false)),
            ("answer", js::s("allow")),
        ]),
    );
    let prepared = field_mut(field_mut(&mut c, "handoff"), "prepared");
    js::set(
        prepared,
        "gate",
        js::obj([
            ("tool", js::s("diary_search")),
            ("prefetch", js::obj([("query", js::s("QA mood"))])),
        ]),
    );
    let (script, _) = replay_egress(&c);
    assert_eq!(executed(&script), Vec::<String>::new(), "nothing ran");
    assert!(
        gate_events(&script).contains(&("prefetch.failed".to_string(), "diary_search".to_string()))
    );
    let before_first_request = sent(&script)
        .iter()
        .take_while(|e| e.get("type").as_str() != Some("meta"))
        .filter(|e| matches!(e.get("type").as_str(), Some("tool") | Some("tool_result")))
        .count();
    assert_eq!(before_first_request, 0, "no pre-run chip");
}

/// #844 must-fail-before 5b: a held pre-run result is not handed on: no model round at all, `paused`.
#[test]
fn prefetch_held_result_not_forwarded() {
    let c = egress_case("egress_cloud_prefetch_held");
    let (script, _) = replay_egress(&c);
    assert_eq!(executed(&script), vec!["qa_notes_search".to_string()]);
    assert!(
        script.requests.lock().unwrap().is_empty(),
        "nothing went to the cloud model"
    );
    assert_eq!(paused(&script).unwrap().get("flag").as_str(), Some("iban"));
}

/// #844 must-fail-before 6: a frame with egress facts and no gate, a gate for a frame with none, and an unreadable
/// `egress` object all end the turn before anything is sent (P02).
#[test]
fn missing_egress_frame_fails_closed() {
    let failed = vec![js::obj([
        ("type", js::s("error")),
        ("text", js::s(native::FAILED_TEXT)),
    ])];
    let external = egress_case("egress_external_diary_search");
    let (script, ended) = replay_gated(egress_fixture(), &external, &[], false, None);
    assert!(matches!(ended, Ended::Error));
    assert!(script.requests.lock().unwrap().is_empty());
    assert_eq!(sent(&script), failed);
    let local = egress_case("egress_local_route_unchanged");
    let stray = recorded_gate(&external).unwrap();
    let (script, ended) = replay_gated(egress_fixture(), &local, &[], false, Some(&stray));
    assert!(matches!(ended, Ended::Error));
    assert!(script.requests.lock().unwrap().is_empty());
    assert_eq!(sent(&script), failed);
    let frame = external.get("handoff").get("prepared").clone();
    for bad in [
        "null",
        "true",
        "[]",
        r#"{}"#,
        r#"{"routeCloud":false,"hybridUngranted":true,"privateStripped":false,"privateTools":[],"publicTools":[]}"#,
        r#"{"routeCloud":"yes","hybridUngranted":false,"privateStripped":false,"privateTools":[],"publicTools":[]}"#,
        r#"{"routeCloud":true,"hybridUngranted":false,"privateStripped":false,"privateTools":[1],"publicTools":[]}"#,
        r#"{"routeCloud":true,"hybridUngranted":false,"privateStripped":false,"privateTools":[]}"#,
    ] {
        let f = with(&frame, "egress", wtf16::parse(bad).unwrap());
        assert!(Prepared::read(&f).is_err(), "{bad}");
    }
}

/// #922 F4: `prepared.egress` carries exactly the keys core's `egressFacts` sends. Every recorded frame (and core's
/// exact shape) is read; one key more, whatever its name or value, refuses the frame (P02).
#[test]
fn egress_frame_keys_are_exactly_cores() {
    let keys = [
        "routeCloud",
        "hybridUngranted",
        "privateStripped",
        "privateTools",
        "publicTools",
    ];
    let JValue::Arr(cases) = egress_fixture().get("cases") else {
        panic!("no cases")
    };
    let mut seen = 0;
    for case in cases {
        let frame = case.get("handoff").get("prepared");
        let JValue::Obj(items) = frame.get("egress") else {
            continue;
        };
        let names: Vec<&str> = items.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names.len(), keys.len(), "{names:?}");
        assert!(names.iter().all(|k| keys.contains(k)), "{names:?}");
        assert!(Prepared::read(frame).unwrap().egress.is_some());
        seen += 1;
    }
    assert!(seen > 0, "no recorded egress frame");
    let frame = egress_case("egress_external_diary_search")
        .get("handoff")
        .get("prepared")
        .clone();
    let core = r#"{"routeCloud":true,"hybridUngranted":true,"privateStripped":true,"privateTools":["read_project_file"],"publicTools":["web_search"]}"#;
    let f = with(&frame, "egress", wtf16::parse(core).unwrap());
    assert!(Prepared::read(&f).unwrap().egress.is_some(), "core's shape");
    for extra in [
        r#""routeCloudOverride":true"#,
        r#""allowPrivate":false"#,
        r#""":null"#,
        r#""RouteCloud":false"#,
    ] {
        let bad = format!("{},{extra}}}", core.trim_end_matches('}'));
        let f = with(&frame, "egress", wtf16::parse(&bad).unwrap());
        assert!(Prepared::read(&f).is_err(), "{bad}");
    }
}

/// #844 must-fail-before 10: an off-box reply is never titled, even from a frame that says titles are on.
#[test]
fn no_title_off_box() {
    let mut c = egress_case("egress_cloud_first_reply_no_title");
    let (script, _) = replay_egress(&c);
    assert_eq!(script.requests.lock().unwrap().len(), 1, "no title request");
    let title = field_mut(
        field_mut(field_mut(field_mut(&mut c, "handoff"), "prepared"), "chat"),
        "title",
    );
    js::set(title, "enabled", JValue::Bool(true));
    js::set(title, "firstReply", JValue::Bool(true));
    let (script, ended) = replay_egress(&c);
    assert!(matches!(ended, Ended::Done));
    assert_eq!(script.requests.lock().unwrap().len(), 1, "no title request");
    assert!(sent(&script)
        .iter()
        .all(|e| e.get("type").as_str() != Some("title")));
}

// ── noevia-rs#948: a tool call written as answer text ───────────────────────

/// A call in the markup a template renders `tool_calls` with (`<tool_call>` around `<function=…>`
/// and `<parameter=…>` tags, the sighting's format), split across stream chunks as an engine sends it.
const CALL_AS_TEXT: [&str; 4] = [
    "<tool",
    "_call>\n<function=web_fetch>\n<parameter=url>\n",
    "https://go.dev/dl\n</parameter>\n</function>\n",
    "</tool_call>",
];

/// One streamed round whose content is `pieces`, then the stream's end.
fn content_round(pieces: &[&str]) -> JValue {
    let mut chunks: Vec<JValue> = pieces
        .iter()
        .map(|p| {
            let frame = js::obj([(
                "choices",
                JValue::Arr(vec![js::obj([
                    ("index", js::n(0.0)),
                    ("delta", js::obj([("content", js::s(*p))])),
                ])]),
            )]);
            js::obj([(
                "text",
                js::s(format!("data: {}\n\n", js::stringify(&frame))),
            )])
        })
        .collect();
    chunks.push(js::obj([("text", js::s("data: [DONE]\n\n"))]));
    JValue::Arr(chunks)
}

/// A usable search prefetch (no write tools) whose engine rounds stream `rounds`, one content round each.
fn prefetch_then(f: &JValue, rounds: &[&[&str]]) -> JValue {
    let mut case = prefetched_then_model_searches(f, false, true, false);
    let input = field_mut(&mut case, "input");
    *field_mut(input, "chunks") = JValue::Arr(rounds.iter().map(|r| content_round(r)).collect());
    case
}

/// The answer text the client was sent (every `delta`, joined) and what a saved reply keeps.
fn answer_and_saved(script: &Script) -> (String, String) {
    let shown: String = sent(script)
        .iter()
        .filter(|e| e.get("type").as_str() == Some("delta"))
        .map(|e| e.get("text").as_str().unwrap_or("").to_string())
        .collect();
    let mut record = TurnRecord::at(FIXED_NOW as i64);
    for (e, _) in script.observed.lock().unwrap().iter() {
        record.observe(e);
    }
    let saved = record
        .assistant_entry()
        .map(|e| e.get("content").as_str().unwrap_or("").to_string())
        .unwrap_or_default();
    (shown, saved)
}

fn assert_no_markup(script: &Script, shown: &str, saved: &str) {
    for text in [shown, saved] {
        assert!(
            !text.contains("tool_call>") && !text.contains("<function="),
            "{text:?}"
        );
    }
    for e in script.events.lock().unwrap().iter() {
        assert!(
            !e.contains("tool_call>") && !e.contains("<function="),
            "an event carried the call: {e}"
        );
    }
}

/// Root cause, native: the answer round after a usable prefetch offers no tools, so the prefetch must not be shown
/// to the model as a call it made (its template would render the call's markup and invite another). The fetched
/// result goes with the person's message.
#[test]
fn the_answer_round_after_a_usable_prefetch_holds_no_call_for_the_template_to_render() {
    let f = fixture();
    let case = prefetch_then(&f, &[&["Go 1.25 is current."]]);
    let (script, ended) = replay_flag(&f, &case, &[], true);
    assert!(matches!(ended, Ended::Done));
    let requests = script.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let body = wtf16::parse(&requests[0].body).unwrap();
    assert!(
        matches!(body.get("tools"), JValue::Undefined),
        "no tools offered"
    );
    let JValue::Arr(messages) = body.get("messages").clone() else {
        panic!()
    };
    assert!(
        messages
            .iter()
            .all(|m| matches!(m.get("tool_calls"), JValue::Undefined)
                && m.get("role").as_str() != Some("tool")),
        "no call and no tool result in the answer round: {messages:?}"
    );
    let last = messages.last().unwrap();
    assert_eq!(last.get("role").as_str(), Some("user"));
    let content = last.get("content").as_str().unwrap();
    assert!(
        content.contains("QA drive_search_files result"),
        "the fetched result goes with the person's message: {content}"
    );
}

/// The sighting, native: after a prefetch the engine streams a call as text in the no-tools answer round. It is
/// never streamed or saved; the answer is asked for once more, and that answer is the reply.
#[test]
fn a_call_written_as_text_after_a_prefetch_is_never_shown_and_the_answer_is_asked_again() {
    let f = fixture();
    let answer = "Go 1.25.5 is the latest stable release (https://go.dev/dl).";
    let case = prefetch_then(
        &f,
        &[
            &CALL_AS_TEXT,
            &[
                "Go 1.25.5 is the latest",
                " stable release (https://go.dev/dl).",
            ],
        ],
    );
    let (script, ended) = replay_flag(&f, &case, &[], true);
    assert!(matches!(ended, Ended::Done));
    let (shown, saved) = answer_and_saved(&script);
    assert_no_markup(&script, &shown, &saved);
    assert_eq!(shown, answer);
    assert_eq!(saved, answer);
    assert_eq!(
        offered_any(&script),
        [false, false],
        "no tools in either round"
    );
    let second = wtf16::parse(&script.requests.lock().unwrap()[1].body).unwrap();
    let JValue::Arr(messages) = second.get("messages").clone() else {
        panic!()
    };
    let last = messages.last().unwrap();
    assert_eq!(
        last.get("role").as_str(),
        Some("user"),
        "no two user turns in a row"
    );
    assert!(last
        .get("content")
        .as_str()
        .unwrap()
        .ends_with(chat_turn::helpers::FINAL_ANSWER_NOTE));
}

/// The call again in the extra round: the reply is the plain "no final answer" note, never the markup.
#[test]
fn a_call_written_as_text_twice_leaves_the_plain_note() {
    let f = fixture();
    let case = prefetch_then(
        &f,
        &[
            &CALL_AS_TEXT,
            &["Here is the page.\n", &CALL_AS_TEXT.concat()],
        ],
    );
    let (script, ended) = replay_flag(&f, &case, &[], true);
    assert!(matches!(ended, Ended::Done));
    let (shown, saved) = answer_and_saved(&script);
    assert_no_markup(&script, &shown, &saved);
    assert_eq!(
        script.requests.lock().unwrap().len(),
        2,
        "one extra round only"
    );
    assert!(
        saved.contains("Here is the page.") || saved.contains("did not write a final answer"),
        "{saved:?}"
    );
}

/// No false positive: an answer that shows the markup inside a code block is the answer, whole, in one round.
#[test]
fn an_answer_showing_the_markup_in_a_code_block_is_left_alone() {
    let f = fixture();
    let answer = "A call looks like this:\n```xml\n<tool_call>\n<function=web_fetch>\n<parameter=url>\nhttps://go.dev/dl\n</parameter>\n</function>\n</tool_call>\n```\nInline too: `<tool_call>`.";
    let pieces: Vec<String> = answer
        .as_bytes()
        .chunks(5)
        .map(|c| String::from_utf8(c.to_vec()).unwrap())
        .collect();
    let refs: Vec<&str> = pieces.iter().map(String::as_str).collect();
    let case = prefetch_then(&f, &[&refs]);
    let (script, ended) = replay_flag(&f, &case, &[], true);
    assert!(matches!(ended, Ended::Done));
    let (shown, saved) = answer_and_saved(&script);
    assert_eq!(shown, answer);
    assert_eq!(saved, answer);
    assert_eq!(script.requests.lock().unwrap().len(), 1);
}

/// `case` whose prepared frame carries `fields` (Looped Depth's `loopDepth` / `loopCdOmega`).
fn with_prepared(case: &JValue, fields: &[(&str, JValue)]) -> JValue {
    let mut c = case.clone();
    for (k, v) in fields {
        js::set(
            field_mut(field_mut(&mut c, "handoff"), "prepared"),
            k,
            v.clone(),
        );
    }
    c
}

/// Looped Depth: a frame without `loopDepth` reads as no ask, and the engine requests are the recorded ones byte for
/// byte (`assert_node_after_the_cut` above holds that for every recorded turn); a frame with it reads, and a frame that
/// holds a wrong depth, a wrong omega, or an omega without a depth is refused (never read as off).
#[test]
fn the_loop_fields_of_a_frame_are_read_or_refused() {
    let f = fixture();
    let plain = case_named(&f, "plain");
    let p = Prepared::read(plain.get("handoff").get("prepared")).unwrap();
    assert_eq!((p.loop_depth, p.loop_cd_omega), (None, None));
    let asked = with_prepared(
        &plain,
        &[("loopDepth", js::n(3.0)), ("loopCdOmega", js::n(0.1))],
    );
    let p = Prepared::read(asked.get("handoff").get("prepared")).unwrap();
    assert_eq!((p.loop_depth, p.loop_cd_omega), (Some(3), Some(0.1)));
    let two = with_prepared(&plain, &[("loopDepth", js::n(2.0))]);
    let p = Prepared::read(two.get("handoff").get("prepared")).unwrap();
    assert_eq!((p.loop_depth, p.loop_cd_omega), (Some(2), None));
    let off = with_prepared(&plain, &[("loopDepth", js::n(1.0))]);
    let p = Prepared::read(off.get("handoff").get("prepared")).unwrap();
    assert_eq!((p.loop_depth, p.loop_cd_omega), (Some(1), None));
    for bad in [
        vec![("loopDepth", js::n(0.0))],
        vec![("loopDepth", js::n(17.0))],
        vec![("loopDepth", js::n(1.0)), ("loopCdOmega", js::n(0.1))],
        vec![("loopDepth", js::n(2.5))],
        vec![("loopDepth", js::s("2"))],
        vec![("loopDepth", JValue::Null)],
        vec![("loopDepth", JValue::Bool(true))],
        vec![("loopDepth", js::n(2.0)), ("loopCdOmega", js::n(0.3))],
        vec![("loopDepth", js::n(2.0)), ("loopCdOmega", js::n(-0.1))],
        vec![("loopDepth", js::n(2.0)), ("loopCdOmega", js::s("0.1"))],
        vec![("loopDepth", js::n(2.0)), ("loopCdOmega", JValue::Null)],
        vec![("loopCdOmega", js::n(0.1))],
    ] {
        let c = with_prepared(&plain, &bad);
        assert!(
            Prepared::read(c.get("handoff").get("prepared")).is_err(),
            "{bad:?}"
        );
    }
}

/// Looped Depth: with `loopDepth` in the frame every streamed round of the turn asks the engine for it (and the optional
/// omega); the request is otherwise exactly the recorded one; the title request (not a reply round) never carries it.
/// Without it no request mentions a loop at all.
#[test]
fn a_looped_turn_asks_every_round_and_an_unlooped_one_asks_nothing() {
    let f = fixture();
    for name in ["plain", "final_pass"] {
        let case = case_named(&f, name);
        let (base, ended) = replay(&f, &case);
        assert!(matches!(ended, Ended::Done), "{name}");
        let base_bodies: Vec<String> = base
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.body.clone())
            .collect();
        assert!(!base_bodies.is_empty());
        for b in &base_bodies {
            assert!(
                !b.contains("loop_depth") && !b.contains("loop_cd_omega"),
                "{name}: {b}"
            );
        }
        for (omega, want_omega) in [(None, false), (Some(0.0), true), (Some(0.25), true)] {
            let mut fields = vec![("loopDepth", js::n(3.0))];
            if let Some(o) = omega {
                fields.push(("loopCdOmega", js::n(o)));
            }
            let (script, ended) = replay(&f, &with_prepared(&case, &fields));
            assert!(matches!(ended, Ended::Done), "{name}");
            let sent = script.requests.lock().unwrap().clone();
            assert_eq!(sent.len(), base_bodies.len(), "{name}: same requests");
            let mut rounds = 0;
            for (s, was) in sent.iter().zip(&base_bodies) {
                let mut body = wtf16::parse(&s.body).unwrap();
                if !s.stream {
                    // The title request: untouched.
                    assert_eq!(&s.body, was, "{name}: a non-reply request is unchanged");
                    continue;
                }
                rounds += 1;
                assert_eq!(body.get("loop_depth").as_num(), Some(3.0), "{name}");
                assert_eq!(body.get("loop_cd_omega").as_num(), omega, "{name}");
                assert_eq!(body.get("loop_cd_omega").is_nullish(), !want_omega);
                // Take the loop keys out again: what is left is the recorded request, byte for byte.
                if let JValue::Obj(pairs) = &mut body {
                    pairs.retain(|(k, _)| k != "loop_depth" && k != "loop_cd_omega");
                }
                assert_eq!(js::stringify(&body), *was, "{name}: otherwise unchanged");
            }
            assert!(rounds >= 1, "{name}");
        }
    }
}

/// Looped Depth: a provider or cloud row (`localEngine: false`) never gets the loop keys, whatever its frame says.
#[test]
fn a_row_that_is_not_the_local_engine_is_never_asked_for_a_loop() {
    let f = fixture();
    let mut case = with_prepared(
        &case_named(&f, "plain"),
        &[("loopDepth", js::n(3.0)), ("loopCdOmega", js::n(0.1))],
    );
    js::set(
        field_mut(
            field_mut(field_mut(&mut case, "handoff"), "prepared"),
            "provider",
        ),
        "localEngine",
        JValue::Bool(false),
    );
    let (script, _) = replay(&f, &case);
    let sent = script.requests.lock().unwrap().clone();
    assert!(!sent.is_empty());
    for r in &sent {
        assert!(
            !r.body.contains("loop_depth") && !r.body.contains("loop_cd_omega"),
            "{}",
            r.body
        );
    }
}

/// #3627 (HIGH #2): every round/stream/fallback error path returns `Ended::Error` and skips
/// post-step compaction, `telemetry(complete)`/`done`, and any LLM title call — even when partial
/// content already streamed on a first-reply chat whose title generation is enabled.
#[test]
fn emitted_error_skips_close_and_title_and_returns_error_3627() {
    let f = fixture();
    for name in [
        "engine_http_500",
        "engine_unreachable",
        "engine_stalls",
        "fallback_fails_then_final_pass",
        "thinking_cut_forced_fails",
    ] {
        let mut case = case_named(&f, name);
        // Enable title generation on a first reply so a regression calling `self.close(&s)` after
        // an error with partial content (e.g. `engine_stalls`) would visibly attempt a title call.
        if let JValue::Obj(_) = case.get("handoff").get("prepared").get("title") {
            let title = field_mut(
                field_mut(field_mut(&mut case, "handoff"), "prepared"),
                "title",
            );
            js::set(title, "enabled", JValue::Bool(true));
            js::set(title, "firstReply", JValue::Bool(true));
            js::set(title, "chatId", js::s("qa-title-3627"));
        }
        let (script, ended) = replay(&f, &case);
        assert_eq!(
            ended,
            Ended::Error,
            "{name}: emitted error must return Ended::Error, not {ended:?}"
        );
        let evs = sent(&script);
        let types: Vec<&str> = evs.iter().filter_map(|e| e.get("type").as_str()).collect();
        assert_eq!(
            types.last().copied(),
            Some("error"),
            "{name}: no telemetry/done/title event may follow error, got {types:?}"
        );
        assert!(
            !types.contains(&"done") && !types.contains(&"title"),
            "{name}: close()/title() must not run after emitted error: {types:?}"
        );
        let title_reqs: Vec<_> = script
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.body.contains("Generate a short title") || r.body.contains("chat title"))
            .cloned()
            .collect();
        assert!(
            title_reqs.is_empty(),
            "{name}: 0 title LLM calls may run after emitted error, got {}",
            title_reqs.len()
        );
    }
}

// ── #3567: prompt-echo detection & recovery after decision-model timeout ─────

const ISSUE_3567_PROMPT: &str = "QA keyboard test line one about the weather today.\n\
Line two: please list three facts about the moon.\n\
Line three keeps going so the composer grows taller than usual.\n\
Line four is here.\n\
Line five checks the send button stays reachable.\n\
Line six for extra height.";

fn sse_text_chunks(content: &str) -> JValue {
    let delta_frame = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            ("index", js::n(0.0)),
            ("delta", js::obj([("content", js::s(content))])),
            ("finish_reason", JValue::Null),
        ])]),
    )]);
    let finish_frame = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([
            ("index", js::n(0.0)),
            ("delta", JValue::Obj(Vec::new())),
            ("finish_reason", js::s("stop")),
        ])]),
    )]);
    JValue::Arr(vec![
        js::obj([(
            "text",
            js::s(format!("data: {}\n\n", js::stringify(&delta_frame))),
        )]),
        js::obj([(
            "text",
            js::s(format!("data: {}\n\n", js::stringify(&finish_frame))),
        )]),
        js::obj([("text", js::s("data: [DONE]\n\n"))]),
    ])
}

fn timeout_echo_case(f: &JValue, replies: Vec<JValue>) -> JValue {
    let mut case = case_named(f, "plain");
    let prepared = field_mut(field_mut(&mut case, "handoff"), "prepared");
    let turn = field_mut(prepared, "turn");
    js::set(turn, "message", js::s(ISSUE_3567_PROMPT));
    if let JValue::Obj(_) = prepared.get("route") {
        let route = field_mut(prepared, "route");
        js::set(route, "source", js::s("decision_model_timeout"));
        js::set(route, "role", js::s("fast"));
    }
    if let JValue::Arr(msgs) = field_mut(prepared, "messages") {
        if let Some(last_user) = msgs
            .iter_mut()
            .rev()
            .find(|m| m.get("role").as_str() == Some("user"))
        {
            js::set(last_user, "content", js::s(ISSUE_3567_PROMPT));
        }
    }
    let n = replies.len();
    let input = field_mut(&mut case, "input");
    if let JValue::Arr(rounds) = field_mut(input, "rounds") {
        let first = rounds[0].clone();
        while rounds.len() < n {
            rounds.push(first.clone());
        }
    }
    js::set(input, "chunks", JValue::Arr(replies));
    if let JValue::Arr(bridge) = field_mut(&mut case, "bridge") {
        if let Some(first) = bridge.first().cloned() {
            while bridge.len() < n {
                bridge.push(first.clone());
            }
        }
    }
    case
}

fn saved_assistant_content(script: &Script) -> String {
    let mut record = TurnRecord::at(FIXED_NOW as i64);
    for (e, _) in script.observed.lock().unwrap().iter() {
        record.observe(e);
    }
    record
        .assistant_entry()
        .map(|e| e.get("content").as_str().unwrap_or("").to_string())
        .unwrap_or_default()
}

fn check_valid_stream(case: &JValue, script: &Script) {
    let JValue::Arr(pre) = case.get("events") else {
        panic!()
    };
    let before = case.get("handoff").get("before").as_num().unwrap() as usize;
    let mut raw_events: Vec<serde_json::Value> = pre[..before]
        .iter()
        .map(|e| serde_json::from_str(&js::stringify(e)).unwrap())
        .collect();
    raw_events.extend(
        script
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| serde_json::from_str(e).unwrap()),
    );
    chat_turn::sink::check_stream(&raw_events, false).expect("valid stream order");
}

/// #3567: after a decision-model timeout, a reply that repeats the user's message word for word is
/// cleared via `preamble`, retried once with a direct-answer instruction (without consecutive user
/// messages), and the regenerated answer is what is saved and shown.
#[test]
fn echo_after_decision_model_timeout_retries_and_returns_answer_3567() {
    let f = fixture();
    let answer = "Three facts about the moon: it orbits Earth, drives ocean tides, and shows phases. Share your city for today's weather.";
    let case = timeout_echo_case(
        &f,
        vec![sse_text_chunks(ISSUE_3567_PROMPT), sse_text_chunks(answer)],
    );
    let (script, ended) = replay(&f, &case);
    assert_eq!(ended, Ended::Done);

    let reqs = script.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2, "one retry after echoed user prompt");
    let retry_body = wtf16::parse(&reqs[1].body).unwrap();
    let JValue::Arr(msgs) = retry_body.get("messages") else {
        panic!("messages array expected");
    };
    let roles: Vec<&str> = msgs.iter().filter_map(|m| m.get("role").as_str()).collect();
    for pair in roles.windows(2) {
        assert!(
            !(pair[0] == "user" && pair[1] == "user"),
            "retry must not emit consecutive user roles: {roles:?}"
        );
    }
    assert!(
        msgs.iter().any(|m| {
            m.get("role").as_str() == Some("user")
                && m.get("content")
                    .as_str()
                    .unwrap_or("")
                    .contains(chat_turn::echo::ECHO_RETRY_NOTE)
        }),
        "retry request must carry ECHO_RETRY_NOTE"
    );

    let evs = sent(&script);
    assert!(evs.iter().any(|e| {
        e.get("type").as_str() == Some("preamble")
            && e.get("text").as_str() == Some(ISSUE_3567_PROMPT)
    }));
    assert_eq!(saved_assistant_content(&script), answer);
    check_valid_stream(&case, &script);
}

/// #3567: if the retry also echoes the user's message word for word, the turn stops after one retry
/// and delivers `ECHO_FALLBACK_NOTE` rather than echoing the user's message as the answer.
#[test]
fn persistent_echo_after_timeout_returns_fallback_never_user_message_3567() {
    let f = fixture();
    let case = timeout_echo_case(
        &f,
        vec![
            sse_text_chunks(ISSUE_3567_PROMPT),
            sse_text_chunks(ISSUE_3567_PROMPT),
        ],
    );
    let (script, ended) = replay(&f, &case);
    assert_eq!(ended, Ended::Done);

    let reqs = script.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2, "bounded to one echo retry");
    let saved = saved_assistant_content(&script);
    assert_eq!(saved, chat_turn::echo::ECHO_FALLBACK_NOTE);
    assert_ne!(saved, ISSUE_3567_PROMPT);
    check_valid_stream(&case, &script);
}

/// #3567: shared Node/Rust parity fixture locking exact normalization and echo verdicts across
/// reformat, uppercase/Title Case, quote/backtick wrap, two-fenced-blocks, Greek final sigma,
/// U+0085 (NEL), and U+FEFF (BOM).
#[test]
fn prompt_echo_shared_parity_fixture_3567() {
    let raw = include_str!("../../../../core/tests/fixtures/prompt-echo-3567.v1.json");
    let doc: serde_json::Value = serde_json::from_str(raw).expect("valid parity fixture JSON");
    let cases = doc["cases"].as_array().expect("cases array");
    assert!(cases.len() >= 20, "expected full parity matrix");
    for c in cases {
        let name = c["name"].as_str().expect("case name");
        let user = c["user"].as_str().expect("user string");
        let reply = c["reply"].as_str().expect("reply string");
        let expected = c["echo"].as_bool().expect("echo bool");
        assert_eq!(
            chat_turn::echo::is_user_message_echo(reply, user),
            expected,
            "case {name}: expected echo={expected}"
        );
        if let Some(norm_u) = c.get("expectedNormalizedUser").and_then(|v| v.as_str()) {
            assert_eq!(
                chat_turn::echo::normalize(user),
                norm_u,
                "case {name}: normalized user"
            );
        }
        if let Some(norm_r) = c.get("expectedNormalizedReply").and_then(|v| v.as_str()) {
            assert_eq!(
                chat_turn::echo::normalize(reply),
                norm_r,
                "case {name}: normalized reply"
            );
        }
    }
}

/// #3567 negative: reformatting a one-line SQL prompt into a fenced multi-line SQL block is a
/// legitimate transformation and must never be dropped or retried as an echo.
#[test]
fn legitimate_reformat_not_dropped_as_echo_3567() {
    let f = fixture();
    let sql_prompt = "SELECT id, name, email FROM users WHERE active = 1;";
    let sql_reply = "```sql\nSELECT id, name, email\nFROM users\nWHERE active = 1;\n```";
    let mut case = case_named(&f, "plain");
    let prepared = field_mut(field_mut(&mut case, "handoff"), "prepared");
    let turn = field_mut(prepared, "turn");
    js::set(turn, "message", js::s(sql_prompt));
    if let JValue::Arr(msgs) = field_mut(prepared, "messages") {
        if let Some(last_user) = msgs
            .iter_mut()
            .rev()
            .find(|m| m.get("role").as_str() == Some("user"))
        {
            js::set(last_user, "content", js::s(sql_prompt));
        }
    }
    let input = field_mut(&mut case, "input");
    js::set(
        input,
        "chunks",
        JValue::Arr(vec![sse_text_chunks(sql_reply)]),
    );

    let (script, ended) = replay(&f, &case);
    assert_eq!(ended, Ended::Done);
    assert_eq!(script.requests.lock().unwrap().len(), 1, "no echo retry");
    assert!(
        !sent(&script)
            .iter()
            .any(|e| e.get("type").as_str() == Some("preamble")),
        "no preamble emitted for legitimate reformat"
    );
    assert_eq!(saved_assistant_content(&script), sql_reply);
    check_valid_stream(&case, &script);
}

/// #3567: multimodal user message (parts array) preserves strict user/assistant alternation when
/// attaching ECHO_RETRY_NOTE on retry.
#[test]
fn multimodal_echo_retry_appends_text_part_without_consecutive_user_3567() {
    let f = fixture();
    let answer = "Three facts about the moon: orbits Earth, drives tides, shows phases.";
    let mut case = timeout_echo_case(
        &f,
        vec![sse_text_chunks(ISSUE_3567_PROMPT), sse_text_chunks(answer)],
    );
    let prepared = field_mut(field_mut(&mut case, "handoff"), "prepared");
    if let JValue::Arr(msgs) = field_mut(prepared, "messages") {
        if let Some(last_user) = msgs
            .iter_mut()
            .rev()
            .find(|m| m.get("role").as_str() == Some("user"))
        {
            js::set(
                last_user,
                "content",
                JValue::Arr(vec![
                    js::obj([("type", js::s("text")), ("text", js::s(ISSUE_3567_PROMPT))]),
                    js::obj([
                        ("type", js::s("image_url")),
                        (
                            "image_url",
                            js::obj([("url", js::s("data:image/png;base64,AA=="))]),
                        ),
                    ]),
                ]),
            );
        }
    }
    let (script, ended) = replay(&f, &case);
    assert_eq!(ended, Ended::Done);
    let reqs = script.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    let retry_body = wtf16::parse(&reqs[1].body).unwrap();
    let JValue::Arr(msgs) = retry_body.get("messages") else {
        panic!("messages array expected");
    };
    let roles: Vec<&str> = msgs.iter().filter_map(|m| m.get("role").as_str()).collect();
    for pair in roles.windows(2) {
        assert!(!(pair[0] == "user" && pair[1] == "user"), "{roles:?}");
    }
    let last_user = msgs
        .iter()
        .rev()
        .find(|m| m.get("role").as_str() == Some("user"))
        .expect("user message");
    let JValue::Arr(parts) = last_user.get("content") else {
        panic!("expected multimodal parts array");
    };
    assert!(parts.iter().any(|p| {
        p.get("type").as_str() == Some("text")
            && p.get("text").as_str() == Some(chat_turn::echo::ECHO_RETRY_NOTE)
    }));
    assert_eq!(saved_assistant_content(&script), answer);
    check_valid_stream(&case, &script);
}
