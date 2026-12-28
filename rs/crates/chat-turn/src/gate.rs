//! One tool call of a native turn, from the model's request to the result the model and the client
//! get: chat.cjs's tool loop (lines ~2250-2600) for the turns core hands off. An external row's or a
//! cloud route's turn (#844) also runs chat.cjs `egressToolRefusal` after the oversized-call check and
//! before the account's policy ([`crate::egress`]), and every result of such a turn goes through the
//! cloud hold ([`Tools::hold`]). With the provenance policy on (#769, [`crate::taint`]) a write whose sensitive
//! arguments hold untrusted text (or that could not be checked) is audited `tool.provenance` and asked
//! about on its own card, even under "Allow for this chat", the card naming the sources. A loaded
//! instruction skill revoked meanwhile ([`crate::skills`], #272) refuses the call before it starts,
//! after the card's answer and before the run.
//!
//! In Node's order: the tool-exchange checks and the per-turn result cache (tool-exchange.cjs, the
//! `tool-exchange` crate), a write after a declined one, an oversized call, the account's policy, the
//! card's target (a project file edit's stored file, #648, or a Drive write's, #659, through the core
//! bridges), the chat's permission binding and grant, the approval card and its answer, the checks
//! after the answer (policy, the edit's file again, the write's target, the binding, the edit's file
//! once more), the call through the core bridge (an edit pinned to its file's digest), the audit, then
//! the model's copy (reduced and framed) and the chip's `tool_result` with its flags.
//!
//! chat.cjs's approval target string (`approvalTarget()`, compared with the one shown before the run)
//! is built only of values fixed before the card (the card's target, kind, edit file and account), so
//! it cannot differ here and is not rebuilt.
//!
//! Port contract S9 (the front's approval registry): the card's question is opened before the card is shown
//! (`notAsked` when it cannot be, or when its wait cannot be answered), the chat-wide grant is core's single-use
//! handle for Node's grant check, and a refusal that revokes the grant waits for the revoke. The grant is redeemed
//! by core's execute bridge in the same request that runs the call behind Node's dispatch fence (D17 in the
//! track's progress file): a refused redeem revokes and refuses as a changed binding, an unchecked one refuses as
//! `notChecked`, and a fence closed at the outbound write comes back as `notRun`.
//!
//! Named difference (D17): the last checks before the run (the edit's file once more, the client gone, the
//! policy for dispatch) come before the redeem here and after it in chat.cjs. Only which refusal wins when the
//! redeem and one of those checks both fail differs; markWriteAttempt and the round's write mark are set after a
//! redeemed (or grant-less) call, as Node sets them only after its redeem.
//!
//! Named difference: a project file edit whose file the bridge gave no answer for at all
//! ([`EditTarget::Failed`]: core unreachable, a timeout, a refusal of the call; Node has no bridge and
//! `resolveEditTarget` never throws there, so this case is the executor's own) is refused with the
//! lookup sentence (`The file this would change could not be looked up`) and audited `edit-target`,
//! before the card and after it alike; it never revokes the chat's grant (a transport fault is not
//! a changed file). Only extra refusals: never a run Node would refuse.
//!
//! Named difference (noevia#2575): a call that is asked about anyway (an Automatic-only write, a
//! provenance hit) asks core's grant bridge for no handle; chat.cjs asks the front for a ticket and drops
//! it. The card, its answer and the run are the same; core's per-account handle cap no longer fills with
//! handles nothing redeems.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use js_json::{wtf16, JValue};

use crate::client_result::ClientResults;
use crate::egress::Egress;
use crate::host::{EditTarget, GrantRun, Host, Ran, Target, ToolRun};
use crate::js;
use crate::parallel::{self, ParallelOutcome};
use crate::skills::Skills;
use crate::taint::{self, Taint};

/// Characters that make schedule text show as something other than what is stored: controls
/// (other than newline and tab), zero-width and direction marks, bidi overrides and isolates,
/// line/paragraph separators, BOM and Unicode tag characters (U+E0000..=U+E007F).
/// Mirrors `agent_schedules::strip_hidden` and core `mcp-internal-tools.cjs` `HIDDEN`.
fn hidden_schedule_char(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

/// `text` without [`hidden_schedule_char`] characters.
pub fn strip_hidden(text: &str) -> String {
    text.chars().filter(|c| !hidden_schedule_char(*c)).collect()
}

fn strip_hidden_jvalue(v: &mut JValue, trim: bool) -> bool {
    match v {
        JValue::Str(s) => {
            let stripped = strip_hidden(s);
            let next = if trim {
                js::trim(&stripped).to_owned()
            } else {
                stripped
            };
            if next != *s {
                *s = next;
                true
            } else {
                false
            }
        }
        JValue::Arr(items) => {
            let mut changed = false;
            for item in items {
                if strip_hidden_jvalue(item, false) {
                    changed = true;
                }
            }
            changed
        }
        JValue::Obj(pairs) => {
            let mut changed = false;
            for (k, val) in pairs {
                let ck = strip_hidden(k);
                if ck != *k {
                    *k = ck;
                    changed = true;
                }
                if strip_hidden_jvalue(val, false) {
                    changed = true;
                }
            }
            changed
        }
        _ => false,
    }
}

/// Strip hidden characters from `schedule_create` / `schedule_preview` tool arguments before
/// emitting `tool` / `tool_pending` or running the tool, so the approval card text equals the
/// stored text. Every other tool is returned unchanged.
pub fn clean_schedule_args<'a>(name: &str, raw_args: &'a str) -> Cow<'a, str> {
    if !matches!(name, "schedule_create" | "schedule_preview") || raw_args.is_empty() {
        return Cow::Borrowed(raw_args);
    }
    let Ok(mut parsed) = wtf16::parse(raw_args) else {
        let s = strip_hidden(raw_args);
        return if s == raw_args {
            Cow::Borrowed(raw_args)
        } else {
            Cow::Owned(s)
        };
    };
    let JValue::Obj(ref mut pairs) = parsed else {
        let s = strip_hidden(raw_args);
        return if s == raw_args {
            Cow::Borrowed(raw_args)
        } else {
            Cow::Owned(s)
        };
    };
    let mut changed = false;
    for (k, val) in pairs.iter_mut() {
        let ck = strip_hidden(k);
        if ck != *k {
            *k = ck;
            changed = true;
        }
        let trim = matches!(k.as_str(), "when" | "task" | "timeZone");
        if strip_hidden_jvalue(val, trim) {
            changed = true;
        }
    }
    if !changed && !raw_args.chars().any(hidden_schedule_char) {
        return Cow::Borrowed(raw_args);
    }
    Cow::Owned(js::stringify(&parsed))
}

pub const CHECK_FAULT: &str = "ERROR: the tool call could not be checked; tool was not run.";
pub const ERROR_FAULT: &str = "ERROR: the tool failed and its error could not be read.";
const PERMISSION_UNVERIFIED: &str = "ERROR: the chat permission context could not be verified; the tool was not run. Nothing was changed. Ask again.";
const TARGET_CHANGED: &str =
    "ERROR: the write target changed after approval; the tool was not run. Ask again.";
const BINDING_CHANGED: &str = "ERROR: the chat or permission target changed after approval; the tool was not run. Nothing was changed. Ask again.";
const CANCELLED: &str = "ERROR: exchange cancelled; tool was not run.";
const PERMISSION_CHANGED: &str = "ERROR: permission changed before dispatch; tool was not run.";
const EDIT_TARGET_MOVED: &str =
    "ERROR: the project target changed before dispatch; tool was not run. Ask again.";
/// rust-chat-native.cjs (and chat.cjs for a write target): a lookup that could not be made.
const LOOKUP_FAILED: &str = "The file this would change could not be looked up";

/// A project file edit's file, as resolved before its card (#648).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pin {
    path: String,
    account: Option<String>,
    digest: String,
}

impl Pin {
    /// chat.cjs: `again.path !== editTarget || (again.account || null) !== editAccount`.
    fn same(&self, again: &EditTarget) -> bool {
        matches!(again, EditTarget::Found { path, account, .. }
            if *path == self.path && account.as_deref().filter(|a| !a.is_empty()) == self.account.as_deref())
    }
}

/// One chat's recent writes: (fingerprint, when), oldest first.
type Writes = Vec<(String, f64)>;

/// recent-writes.cjs: the writes that succeeded per account and chat, for a card's repeat flag (#658).
#[derive(Debug, Default)]
pub struct RecentWrites {
    chats: Mutex<Vec<(String, Writes)>>,
}

const RECENT_TTL_MS: f64 = 6.0 * 60.0 * 60.0 * 1000.0;
const RECENT_PER_CHAT: usize = 20;
const RECENT_MAX_CHATS: usize = 500;

impl RecentWrites {
    fn key(user: &str, chat: Option<&str>) -> Option<String> {
        match chat {
            Some(c) if !user.is_empty() && !c.is_empty() => Some(format!("{user}\u{0}{c}")),
            _ => None,
        }
    }

    pub fn record(&self, user: &str, chat: Option<&str>, fp: &str, now: f64) {
        let Some(key) = Self::key(user, chat) else {
            return;
        };
        let Ok(mut chats) = self.chats.lock() else {
            return;
        };
        let mut list: Vec<(String, f64)> = chats
            .iter()
            .position(|(k, _)| *k == key)
            .map(|at| chats.remove(at).1)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, at)| now - at <= RECENT_TTL_MS)
            .collect();
        list.push((fp.to_string(), now));
        let excess = list.len().saturating_sub(RECENT_PER_CHAT);
        list.drain(..excess);
        chats.push((key, list));
        let over = chats.len().saturating_sub(RECENT_MAX_CHATS);
        chats.drain(..over);
    }

    /// recent-writes.cjs `has`: through `live()`, which drops the chat's expired writes (and the chat).
    pub fn has(&self, user: &str, chat: Option<&str>, fp: &str, now: f64) -> bool {
        let Some(key) = Self::key(user, chat) else {
            return false;
        };
        let Ok(mut chats) = self.chats.lock() else {
            return false;
        };
        let Some(at) = chats.iter().position(|(k, _)| *k == key) else {
            return false;
        };
        let live: Writes = chats
            .get(at)
            .map(|(_, l)| {
                l.iter()
                    .filter(|(_, t)| now - t <= RECENT_TTL_MS)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let found = live.iter().any(|(f, _)| f == fp);
        if live.is_empty() {
            chats.remove(at);
        } else if let Some(entry) = chats.get_mut(at) {
            entry.1 = live;
        }
        found
    }
}

/// recent-writes.cjs `canonical`: JSON with object keys sorted.
fn canonical(v: &JValue) -> String {
    match v {
        JValue::Arr(items) => format!(
            "[{}]",
            items.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        JValue::Obj(items) => {
            let mut keys: Vec<&(String, JValue)> = items.iter().collect();
            // Object.keys(...).sort(): UTF-16 code unit order.
            keys.sort_by_key(|k| js::to_units(&k.0));
            format!(
                "{{{}}}",
                keys.iter()
                    .map(|(k, v)| format!("{}:{}", js::stringify(&js::s(k.clone())), canonical(v)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        JValue::Undefined => "null".into(),
        other => js::stringify(other),
    }
}

/// recent-writes.cjs `fingerprint(name, target, rawArgs)`.
pub fn fingerprint(name: &str, target: Option<&str>, raw_args: &str) -> String {
    let args = match js_json::wtf16::parse(if raw_args.is_empty() { "{}" } else { raw_args }) {
        Ok(v) => canonical(&v),
        Err(_) => raw_args.to_string(),
    };
    let target = target.filter(|t| !t.is_empty()).map_or(JValue::Null, js::s);
    context_fit::fingerprint(&JValue::Arr(vec![js::s(name), target, js::s(args)]))
}

/// One call of a round, as the loop holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub index: f64,
    pub id: JValue,
    pub name: String,
    pub args: String,
    pub too_large: bool,
}

/// What one call left behind for the turn.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The `tool_result` event.
    pub event: JValue,
    /// The `role: tool` message for the next round.
    pub message: JValue,
    pub applied: Option<(String, Option<String>)>,
    /// The call was a write and was about to run (#1456).
    pub wrote: bool,
    pub links: Vec<String>,
    /// The whole result of a call that succeeded, for the skill reads (chat.cjs `noteSkillRead`).
    pub read: Option<String>,
    /// The whole result (the client's and the model's copies are cut from it): what the cloud hold reads.
    pub result: String,
    /// Whether the underlying tool execution reported failure (preserved across per-turn cache hits
    /// for the opt-in tool-loop breaker without altering OFF-by-default gate semantics).
    pub(crate) call_failed: bool,
}

/// The turn's tool state shared across its rounds.
pub struct Tools<'a> {
    pub allowed: HashSet<String>,
    /// The offered tool names in the order chat.cjs's `allowedToolNames` Set holds them.
    pub allowed_order: Vec<String>,
    pub writes: HashSet<String>,
    pub public: HashSet<String>,
    pub automatic_only_writes: HashSet<String>,
    /// The offered project file edit tools (chat.cjs `projectEditTool`).
    pub edit_tools: HashSet<String>,
    /// #2446 `neverStanding`: asked about on every call, never under a chat-wide grant (the coworker page save).
    pub once_tools: HashSet<String>,
    /// The turn's instruction skills (#272), when it has a project.
    pub skills: Option<&'a Skills>,
    /// #769: the turn's taint store, when the provenance policy is on (the rounds feed it).
    pub provenance: Option<Taint>,
    pub routes: Vec<(String, String)>,
    pub chat_id: Option<String>,
    pub chat_key: Option<String>,
    pub grant_scope: String,
    pub grant_holder: JValue,
    pub recent: HashSet<String>,
    pub project_id: Option<String>,
    pub exchange_key: String,
    pub decline_ends_reply: bool,
    pub recent_writes: &'a RecentWrites,
    pub reduce: &'a (dyn Fn(&str, usize) -> String + Sync),
    pub source_links: &'a (dyn Fn(&str) -> Vec<String> + Sync),
    pub tool_result_cap: usize,
    cache: HashMap<Vec<u16>, (String, bool, bool)>,
    pub declined: Vec<String>,
    /// #2968: the writes whose card ran out after the client had left: nobody is there for another round, so the reply
    /// ends saying so.
    pub unanswered: Vec<String>,
    /// The writes whose card could not stay open once the client had left ([`Host::await_approval`] "withdrawn").
    pub withdrawn: Vec<String>,
    not_approved: HashSet<String>,
    not_run: HashSet<String>,
    /// #3494: what the client is sent of each tool result, bounded per result and per reply.
    client: ClientResults,
    /// #844: an external row's or a cloud route's egress gate (`None` for every other turn).
    pub egress: Option<&'a Egress>,
    /// #844: chat.cjs `cloudHold`.
    hold: chat_egress::CloudHold,
    /// Opt-in turn-local 3-stage near-duplicate guard for web search/fetch results (`None` when
    /// `NOEVIA_WEB_DEDUP_GUARD` is OFF or on Diary turns). Dropped when the turn ends.
    pub web_dedup: Option<crate::web_dedup::WebDedupGuard>,
}

fn audit_denied<H: Host>(host: &H, name: &str, reason: &str) {
    host.audit(
        "tool.denied",
        &js::obj([("tool", js::s(name)), ("reason", js::s(reason))]),
    );
}

/// An edit whose file the bridge gave no answer for (see the module doc): refused, audited, no revocation.
fn lookup_failed<H: Host>(host: &H, name: &str) -> String {
    audit_denied(host, name, "edit-target");
    format!(
        "ERROR: {} {name} was not run and nothing was changed.",
        sentence(LOOKUP_FAILED)
    )
}

fn blocked_text(name: &str) -> String {
    format!("ERROR: {name} is blocked in this account's settings, so it was not run. Do not retry it; tell the user they can change it in Settings → Integrations.")
}

/// `String(error).replace(/\.?$/, '.')`.
fn sentence(text: &str) -> String {
    format!("{}.", text.strip_suffix('.').unwrap_or(text))
}

/// A validated read-only allowlisted call ready for concurrent execution.
pub(crate) struct PreparedParallel {
    pub call: Call,
    pub key: Vec<u16>,
    pub name_units: Vec<u16>,
    pub run: ToolRun,
}

/// A call refused at preflight, waiting for its turn to be committed.
pub(crate) struct RefusedParallel {
    pub call: Call,
    name_units: Vec<u16>,
    result: String,
}

fn refused(call: Call, name_units: Vec<u16>, result: String) -> ParallelPreflight {
    ParallelPreflight::Refused(Box::new(RefusedParallel {
        call,
        name_units,
        result,
    }))
}

/// Result of preflighting a call planned for a parallel segment.
pub(crate) enum ParallelPreflight {
    /// Call passed all read-only preflight checks and is ready to execute concurrently.
    Ready(Box<PreparedParallel>),
    /// Call was refused before execution (for example skill revocation or stale turn). It is made
    /// into an outcome by [`Tools::commit_refusal`] in its turn, so the client's result budget is
    /// charged in the model's call order.
    Refused(Box<RefusedParallel>),
    /// Call must fall back to sequential execution (for example policy is `"ask"`).
    /// Carries the already-read policy when one was queried, avoiding duplicate `Host::tool_policy` calls.
    FallbackSequential(Option<String>),
}

/// The gate's answer before the call would run.
enum Gate {
    Result(String),
    Run {
        permission: String,
        card_target: Option<String>,
        kind: Option<String>,
        /// For an asked call: the binding shown, the chat-wide grant's handle when one was used, and whether
        /// the call was asked about.
        binding: Option<(JValue, Option<String>, bool)>,
        edit: Option<Pin>,
    },
}

impl<'a> Tools<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        allowed: Vec<String>,
        writes: HashSet<String>,
        public: HashSet<String>,
        automatic_only_writes: HashSet<String>,
        routes: Vec<(String, String)>,
        chat: (
            Option<String>,
            Option<String>,
            String,
            JValue,
            HashSet<String>,
        ),
        project_id: Option<String>,
        exchange_key: String,
        decline_ends_reply: bool,
        recent_writes: &'a RecentWrites,
        reduce: &'a (dyn Fn(&str, usize) -> String + Sync),
        source_links: &'a (dyn Fn(&str) -> Vec<String> + Sync),
        tool_result_cap: usize,
    ) -> Self {
        let (chat_id, chat_key, grant_scope, grant_holder, recent) = chat;
        Tools {
            allowed: allowed.iter().cloned().collect(),
            allowed_order: allowed,
            writes,
            public,
            automatic_only_writes,
            edit_tools: HashSet::new(),
            once_tools: HashSet::new(),
            skills: None,
            provenance: None,
            routes,
            chat_id,
            chat_key,
            grant_scope,
            grant_holder,
            recent,
            project_id,
            exchange_key,
            decline_ends_reply,
            recent_writes,
            reduce,
            source_links,
            tool_result_cap,
            cache: HashMap::new(),
            declined: Vec::new(),
            unanswered: Vec::new(),
            withdrawn: Vec::new(),
            not_approved: HashSet::new(),
            not_run: HashSet::new(),
            client: ClientResults::default(),
            egress: None,
            hold: chat_egress::CloudHold::default(),
            web_dedup: None,
        }
    }

    /// Permanently disable the turn-local web dedup guard for the rest of this turn (e.g. if a
    /// Diary tool is invoked mid-turn).
    pub(crate) fn disable_web_dedup(&mut self) {
        self.web_dedup = None;
    }

    /// Annotate a successful web search / web fetch result strictly AFTER `frame_untrusted` closes
    /// `</untrusted>` (flags-only: 100% of `framed_content` is preserved verbatim and the appended
    /// `[Note: ...]` block sits outside the untrusted boundary so web content cannot spoof flags).
    /// No-op when `web_dedup` is `None`, `host.web_dedup_guard()` is false, or `tool_name` is not
    /// an allowlisted web tool.
    pub(crate) fn annotate_web_result<H: Host>(
        &mut self,
        host: &H,
        tool_name: &str,
        raw_result: &str,
        for_model_view: &str,
        framed_content: String,
    ) -> String {
        if crate::web_dedup::is_diary_tool(tool_name) || !host.web_dedup_guard() {
            self.web_dedup = None;
            return framed_content;
        }
        match self.web_dedup.as_mut() {
            Some(guard) => guard.annotate_tool_result_with_view(
                tool_name,
                raw_result,
                for_model_view,
                framed_content,
            ),
            None => framed_content,
        }
    }

    /// #844 chat.cjs `egressToolRefusal` for a pre-run (prefetch): refused or not, nothing audited (chat.cjs
    /// `prefetchTool` returns null).
    pub fn egress_refuses(&self, name: &str, raw_args: &str) -> bool {
        self.egress
            .is_some_and(|e| e.refusal(name, raw_args).is_some())
    }

    /// #844 chat.cjs `holdForCloud(name, text)`: true when this result is held now (the first flagged one on a
    /// cloud route); its codes-only log entry and line go to the host.
    pub fn hold<H: Host>(&mut self, host: &H, name: &str, text: &str) -> bool {
        let Some(e) = self.egress else {
            return false;
        };
        match e.turn.hold(&mut self.hold, name, text) {
            Some(held) => {
                host.routing_held(&held.log, &held.line);
                true
            }
            None => false,
        }
    }

    /// #844 chat.cjs `cloudHold`: the held result's flag, once one was held.
    pub fn held(&self) -> Option<&'static str> {
        self.hold.held
    }

    /// Whether a tool result is marked `public` for the client's Sources row: a public tool's result, unless it was
    /// an applied write. The model's calls and the gate's prefetch (#936, never a write) share this rule.
    pub fn is_public(&self, name: &str, applied: bool) -> bool {
        !applied && self.public.contains(name)
    }

    /// #3494: the client's copy of one tool result (`clientToolText`), charged to the reply's total.
    pub fn client_text(&mut self, result: &str) -> String {
        self.client.take(result)
    }

    fn route(&self, name: &str) -> Option<&str> {
        self.routes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, s)| s.as_str())
    }

    fn is_write(&self, name: &str) -> bool {
        // chat.cjs isWriteTool: a once-only tool is always a write.
        self.writes.contains(name) || self.once_tools.contains(name)
    }

    /// chat.cjs `policyMode`: the account's mode, an `allow` read as `ask` for a once-only tool (#2446).
    fn policy<H: Host>(&self, host: &H, name: &str, write: bool) -> String {
        let mode = host.tool_policy(name, write);
        if mode == "allow" && self.once_tools.contains(name) {
            "ask".into()
        } else {
            mode
        }
    }

    /// Runs one call through the exchange and the gate and gives what the turn keeps of it.
    pub async fn call<H: Host>(&mut self, host: &H, call: &Call, offset: f64) -> Outcome {
        self.call_with_policy(host, call, offset, None).await
    }

    pub(crate) async fn call_with_policy<H: Host>(
        &mut self,
        host: &H,
        call: &Call,
        offset: f64,
        prechecked_policy: Option<String>,
    ) -> Outcome {
        let cleaned;
        let call = match clean_schedule_args(&call.name, &call.args) {
            Cow::Borrowed(_) => call,
            Cow::Owned(args) => {
                cleaned = Call {
                    index: call.index,
                    id: call.id.clone(),
                    name: call.name.clone(),
                    args,
                    too_large: call.too_large,
                };
                &cleaned
            }
        };
        let mut ran_ok = false;
        let mut failed = false;
        let mut cached_failed = false;
        let mut card_target = None;
        let mut write_print = None;
        let mut wrote = false;
        let name_units = js::to_units(&call.name);
        let args_units = (!call.args.is_empty()).then(|| js::to_units(&call.args));
        let checked = tool_exchange::check(
            host.left(),
            self.allowed.contains(&call.name),
            &name_units,
            args_units.as_deref(),
        );
        let result = match checked {
            Err(_) => CHECK_FAULT.to_string(),
            Ok(tool_exchange::Check::Answer(a)) => js::from_units(&a),
            Ok(tool_exchange::Check::Run(key)) => match self.cache.get(&key) {
                Some((r, _, f)) => {
                    cached_failed = *f;
                    r.clone()
                }
                None => {
                    let write = self.is_write(&call.name);
                    let r = match self
                        .gate(
                            host,
                            call,
                            offset,
                            &mut card_target,
                            &mut write_print,
                            prechecked_policy,
                        )
                        .await
                    {
                        Gate::Result(r) => r,
                        Gate::Run {
                            permission,
                            card_target: shown,
                            kind,
                            binding,
                            edit,
                        } => {
                            // A grant used without a card is redeemed by core's execute bridge (D17).
                            let grant = binding
                                .as_ref()
                                .and_then(|(_, handle, asked)| handle.clone().filter(|_| !*asked));
                            let mut final_binding = None;
                            match self
                                .after_answer(
                                    host,
                                    call,
                                    &permission,
                                    (shown.as_deref(), kind),
                                    binding,
                                    edit.as_ref(),
                                    &mut final_binding,
                                )
                                .await
                            {
                                Some(refused) => refused,
                                None => {
                                    let run = ToolRun {
                                        project_id: self.project_id.clone(),
                                        name: call.name.clone(),
                                        args: call.args.clone(),
                                        allowed: self.allowed_order.clone(),
                                        routes: self.routes.clone(),
                                        chat_key: self.chat_key.clone(),
                                        exchange_key: self.exchange_key.clone(),
                                        edit_target: edit.as_ref().map(|p| p.digest.clone()),
                                        grant: None,
                                    };
                                    // A grant used without a card must reach core with the call; one that
                                    // cannot be carried (no chat, no final binding) never runs unfenced.
                                    let carried = match (grant, &self.chat_id, final_binding) {
                                        (None, ..) => Ok(run),
                                        (Some(handle), Some(chat), Some(binding)) => Ok(ToolRun {
                                            grant: Some(GrantRun {
                                                handle,
                                                chat: chat.clone(),
                                                scope: self.grant_scope.clone(),
                                                binding,
                                            }),
                                            ..run
                                        }),
                                        _ => Err(()),
                                    };
                                    let ran = match &carried {
                                        Ok(run) => host.execute_tool(run).await,
                                        Err(()) => Ran::Unavailable,
                                    };
                                    // markWriteAttempt (a write may change what earlier reads saw) and the
                                    // round's write mark (#1456): chat.cjs sets both just before the call,
                                    // after the redeem, so a refused or unchecked redeem sets neither.
                                    if write
                                        && !matches!(
                                            ran,
                                            Ran::Refused | Ran::Unavailable | Ran::Aborted
                                        )
                                    {
                                        self.cache.retain(|_, (_, w, _)| *w);
                                        wrote = true;
                                    }
                                    match ran {
                                        Ran::Refused => self
                                            .revoked(host, BINDING_CHANGED)
                                            .await
                                            .unwrap_or_default(),
                                        Ran::Unavailable => self.not_checked(host, &call.name),
                                        // chat.cjs: the turn stopped between the redeem and the run.
                                        Ran::Aborted => CANCELLED.to_string(),
                                        Ran::Done {
                                            text,
                                            not_run: true,
                                            ..
                                        } => {
                                            // The executor's fence closed at the outbound write: not run,
                                            // not counted, not a decline.
                                            self.not_run.insert(text.clone());
                                            audit_denied(host, &call.name, "unavailable");
                                            text
                                        }
                                        Ran::Done {
                                            text, failed: f, ..
                                        } => {
                                            ran_ok = true;
                                            failed = f;
                                            if write {
                                                let mut details = vec![
                                                    ("tool", js::s(call.name.clone())),
                                                    ("args", js::s(js::slice(&call.args, 500))),
                                                ];
                                                if let Some(p) = &edit {
                                                    details.push((
                                                        "target",
                                                        js::s(js::slice(&p.path, 500)),
                                                    ));
                                                }
                                                if let Some(s) = self.route(&call.name) {
                                                    details.push(("server", js::s(s)));
                                                }
                                                if f {
                                                    details.push(("failed", JValue::Bool(true)));
                                                }
                                                host.audit("tool.write", &js::obj(details));
                                            }
                                            text
                                        }
                                        Ran::Threw(message) => match tool_exchange::call_error(
                                            &name_units,
                                            &js::to_units(&message),
                                        ) {
                                            Ok(t) => js::from_units(&t),
                                            Err(_) => ERROR_FAULT.to_string(),
                                        },
                                    }
                                }
                            }
                        }
                    };
                    self.cache.insert(key, (r.clone(), write, failed));
                    r
                }
            },
        };
        if crate::web_dedup::is_diary_tool(&call.name) {
            self.disable_web_dedup();
        }
        let is_error = result.starts_with("ERROR")
            && !result.get(5..).is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            });
        let applied = ran_ok && write_print.is_some() && !failed && !is_error;
        let ok = !failed && !is_error;
        let result_succeeded = ok
            && !self.not_approved.contains(&result)
            && !self.not_run.contains(&result);
        let for_model = (self.reduce)(&result, self.tool_result_cap);
        let framed = prompt_framing::framing::frame_untrusted(
            &js::to_units("tool result"),
            &name_units,
            &js::to_units(&for_model),
        );
        let framed_text = js::from_units(&framed);
        let model_content = if result_succeeded {
            self.annotate_web_result(host, &call.name, &result, &for_model, framed_text)
        } else {
            framed_text
        };
        let user = host.user_id();
        if applied {
            if let Some(fp) = &write_print {
                self.recent_writes
                    .record(&user, self.chat_id.as_deref(), fp, host.now_ms());
            }
        }
        let mut event = vec![
            ("type", js::s("tool_result")),
            ("index", js::n(offset + call.index)),
            ("name", js::s(call.name.clone())),
            ("text", js::s(self.client.take(&result))),
        ];
        if applied {
            event.push(("applied", JValue::Bool(true)));
            if let Some(t) = &card_target {
                event.push(("target", js::s(t.clone())));
            }
        }
        if self.not_approved.contains(&result) {
            event.push(("declined", JValue::Bool(true)));
        }
        if self.not_run.contains(&result) {
            event.push(("notRun", JValue::Bool(true)));
        }
        if self.is_public(&call.name, applied) {
            event.push(("public", JValue::Bool(true)));
        }
        let links = if ok {
            (self.source_links)(&result)
        } else {
            Vec::new()
        };
        Outcome {
            event: js::obj(event),
            message: js::obj([
                ("role", js::s("tool")),
                ("tool_call_id", call.id.clone()),
                ("content", js::s(model_content)),
            ]),
            applied: applied.then(|| (call.name.clone(), card_target.clone())),
            wrote,
            links,
            read: ok.then(|| result.clone()),
            result,
            call_failed: failed || cached_failed || is_error,
        }
    }

    /// Returns the per-turn cache key if `call` is statically eligible for concurrent read-only
    /// execution: explicitly allowlisted in [`parallel::PARALLEL_SAFE_TOOLS`], not a
    /// write/edit/once/automatic-only write, allowed in this turn, not refused by egress, valid
    /// under `tool_exchange::check`, and not already cached. Account policy (`"allow"` vs `"ask"`
    /// vs `"block"`) is checked once per call in [`Self::preflight_parallel`].
    pub(crate) fn parallel_key<H: Host>(&self, host: &H, call: &Call) -> Option<Vec<u16>> {
        if !parallel::is_parallel_safe_tool(&call.name) || call.too_large {
            return None;
        }
        if self.is_write(&call.name)
            || self.edit_tools.contains(&call.name)
            || self.automatic_only_writes.contains(&call.name)
            || !self.allowed.contains(&call.name)
        {
            return None;
        }
        let cleaned_args = clean_schedule_args(&call.name, &call.args);
        if self
            .egress
            .and_then(|e| e.refusal(&call.name, &cleaned_args))
            .is_some()
        {
            return None;
        }
        let name_units = js::to_units(&call.name);
        let args_units = (!cleaned_args.is_empty()).then(|| js::to_units(&cleaned_args));
        match tool_exchange::check(host.left(), true, &name_units, args_units.as_deref()) {
            Ok(tool_exchange::Check::Run(key)) if !self.cache.contains_key(&key) => Some(key),
            _ => None,
        }
    }

    /// Runs the pre-execution checks for a read-only call planned for a parallel segment
    /// (skill revocation, account permission policy, turn confirmation) without invoking
    /// `execute_tool`. Calls whose policy is not `"allow"` (for example `"ask"`) fall back to
    /// sequential execution so approval gates are never bypassed or run concurrently.
    pub(crate) async fn preflight_parallel<H: Host>(
        &mut self,
        host: &H,
        call: &Call,
    ) -> ParallelPreflight {
        let cleaned_args = clean_schedule_args(&call.name, &call.args).into_owned();
        let cleaned = Call {
            index: call.index,
            id: call.id.clone(),
            name: call.name.clone(),
            args: cleaned_args,
            too_large: call.too_large,
        };
        let Some(key) = self.parallel_key(host, &cleaned) else {
            return ParallelPreflight::FallbackSequential(None);
        };
        let name_units = js::to_units(&cleaned.name);
        // First policy check (matches `gate()`).
        let policy = self.policy(host, &cleaned.name, false);
        if policy == "block" {
            // A revoked skill outranks the block, as in `gate()`. An allowed call gets the skill
            // check in `after_answer`.
            if let Some(r) = self.skill_refusal(host, &cleaned.name).await {
                self.cache.insert(key, (r.clone(), false, false));
                return refused(cleaned, name_units, r);
            }
            audit_denied(host, &cleaned.name, "blocked");
            let r = blocked_text(&cleaned.name);
            self.cache.insert(key, (r.clone(), false, false));
            return refused(cleaned, name_units, r);
        }
        if policy != "allow" {
            return ParallelPreflight::FallbackSequential(Some(policy));
        }
        let mut final_binding = None;
        if let Some(text) = self
            .after_answer(
                host,
                &cleaned,
                &policy,
                (None, None),
                None,
                None,
                &mut final_binding,
            )
            .await
        {
            self.cache.insert(key, (text.clone(), false, false));
            return refused(cleaned, name_units, text);
        }
        let run = ToolRun {
            project_id: self.project_id.clone(),
            name: cleaned.name.clone(),
            args: cleaned.args.clone(),
            allowed: self.allowed_order.clone(),
            routes: self.routes.clone(),
            chat_key: self.chat_key.clone(),
            exchange_key: self.exchange_key.clone(),
            edit_target: None,
            grant: None,
        };
        ParallelPreflight::Ready(Box::new(PreparedParallel {
            call: cleaned,
            key,
            name_units,
            run,
        }))
    }

    /// Makes the outcome of a call refused at preflight, when its turn in call order has come.
    pub(crate) fn commit_refusal<H: Host>(
        &mut self,
        host: &H,
        refusal: RefusedParallel,
        offset: f64,
    ) -> Outcome {
        self.finalize_read_outcome(
            host,
            &refusal.call,
            &refusal.name_units,
            offset,
            refusal.result,
            false,
        )
    }

    /// The rate-limited provider `name` is routed to, if it is a web search or fetch tool.
    pub(crate) fn provider_key(&self, name: &str) -> Option<String> {
        parallel::rate_limited_provider_key(name, &self.routes)
    }

    /// Commits one completed (or timed-out/failed) read-only call from a parallel batch in deterministic
    /// order, updating the per-turn cache and client result budget identically to [`Tools::call`].
    pub(crate) fn commit_parallel<H: Host>(
        &mut self,
        host: &H,
        prep: PreparedParallel,
        outcome: ParallelOutcome,
        offset: f64,
    ) -> Outcome {
        let mut failed = false;
        let mut cacheable = true;
        let result = match outcome {
            ParallelOutcome::Completed { ran, .. } => match ran {
                Ran::Refused => BINDING_CHANGED.to_string(),
                Ran::Unavailable => self.not_checked(host, &prep.call.name),
                Ran::Aborted => {
                    cacheable = false;
                    CANCELLED.to_string()
                }
                Ran::Done {
                    text,
                    not_run: true,
                    ..
                } => {
                    self.not_run.insert(text.clone());
                    audit_denied(host, &prep.call.name, "unavailable");
                    text
                }
                Ran::Done {
                    text, failed: f, ..
                } => {
                    failed = f;
                    text
                }
                Ran::Threw(message) => {
                    match tool_exchange::call_error(&prep.name_units, &js::to_units(&message)) {
                        Ok(t) => js::from_units(&t),
                        Err(_) => ERROR_FAULT.to_string(),
                    }
                }
            },
            ParallelOutcome::TimedOut { timeout, .. } => {
                cacheable = false;
                let msg = format!("timed out after {}ms", timeout.as_millis());
                match tool_exchange::call_error(&prep.name_units, &js::to_units(&msg)) {
                    Ok(t) => js::from_units(&t),
                    Err(_) => ERROR_FAULT.to_string(),
                }
            }
            ParallelOutcome::Cancelled => {
                cacheable = false;
                CANCELLED.to_string()
            }
        };
        if cacheable {
            self.cache.insert(prep.key, (result.clone(), false, failed));
        }
        self.finalize_read_outcome(host, &prep.call, &prep.name_units, offset, result, failed)
    }

    fn finalize_read_outcome<H: Host>(
        &mut self,
        host: &H,
        call: &Call,
        name_units: &[u16],
        offset: f64,
        result: String,
        failed: bool,
    ) -> Outcome {
        if crate::web_dedup::is_diary_tool(&call.name) {
            self.disable_web_dedup();
        }
        let is_error = result.starts_with("ERROR")
            && !result.get(5..).is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            });
        let ok = !failed && !is_error;
        let result_succeeded = ok
            && !self.not_approved.contains(&result)
            && !self.not_run.contains(&result);
        let for_model = (self.reduce)(&result, self.tool_result_cap);
        let framed = prompt_framing::framing::frame_untrusted(
            &js::to_units("tool result"),
            name_units,
            &js::to_units(&for_model),
        );
        let framed_text = js::from_units(&framed);
        let model_content = if result_succeeded {
            self.annotate_web_result(host, &call.name, &result, &for_model, framed_text)
        } else {
            framed_text
        };
        let mut event = vec![
            ("type", js::s("tool_result")),
            ("index", js::n(offset + call.index)),
            ("name", js::s(call.name.clone())),
            ("text", js::s(self.client.take(&result))),
        ];
        if self.not_approved.contains(&result) {
            event.push(("declined", JValue::Bool(true)));
        }
        if self.not_run.contains(&result) {
            event.push(("notRun", JValue::Bool(true)));
        }
        if self.is_public(&call.name, false) {
            event.push(("public", JValue::Bool(true)));
        }
        let links = if ok {
            (self.source_links)(&result)
        } else {
            Vec::new()
        };
        Outcome {
            event: js::obj(event),
            message: js::obj([
                ("role", js::s("tool")),
                ("tool_call_id", call.id.clone()),
                ("content", js::s(model_content)),
            ]),
            applied: None,
            wrote: false,
            links,
            read: ok.then(|| result.clone()),
            result,
            call_failed: failed || is_error,
        }
    }

    /// The tool gate's prefetch (chat.cjs `prefetchTool`'s `runTool`): the read through the exchange checks and
    /// the turn's result cache, then core's execute bridge; no permission gate (core prefetches only a read the
    /// account allows, checked by the caller). The result and whether the tool said it failed.
    pub async fn prefetch<H: Host>(&mut self, host: &H, call: &Call) -> (String, bool) {
        let name_units = js::to_units(&call.name);
        let args_units = (!call.args.is_empty()).then(|| js::to_units(&call.args));
        let checked = tool_exchange::check(
            host.left(),
            self.allowed.contains(&call.name),
            &name_units,
            args_units.as_deref(),
        );
        let key = match checked {
            Err(_) => return (CHECK_FAULT.to_string(), false),
            Ok(tool_exchange::Check::Answer(a)) => return (js::from_units(&a), false),
            Ok(tool_exchange::Check::Run(key)) => key,
        };
        if let Some((r, _, _)) = self.cache.get(&key) {
            return (r.clone(), false);
        }
        let run = ToolRun {
            project_id: self.project_id.clone(),
            name: call.name.clone(),
            args: call.args.clone(),
            allowed: self.allowed_order.clone(),
            routes: self.routes.clone(),
            chat_key: self.chat_key.clone(),
            exchange_key: self.exchange_key.clone(),
            edit_target: None,
            grant: None,
        };
        let (text, failed) = match host.execute_tool(&run).await {
            Ran::Done { text, failed, .. } => (text, failed),
            Ran::Threw(message) => (
                tool_exchange::call_error(&name_units, &js::to_units(&message))
                    .map_or_else(|_| ERROR_FAULT.to_string(), |t| js::from_units(&t)),
                false,
            ),
            Ran::Aborted => (CANCELLED.to_string(), false),
            // Only a grant's redeem answers these; a prefetch carries none.
            Ran::Refused | Ran::Unavailable => (CHECK_FAULT.to_string(), false),
        };
        self.cache.insert(key, (text.clone(), false, failed));
        (text, failed)
    }

    /// chat.cjs `revokedSkills()` in the gate: `Some(result)` refusing the call when a loaded skill was revoked.
    /// A skills bridge that gave no answer refuses it unchecked (skills.rs).
    async fn skill_refusal<H: Host>(&self, host: &H, name: &str) -> Option<String> {
        let skills = self.skills?;
        if skills.revoked(host).await {
            if skills.failed() {
                return Some(CHECK_FAULT.to_string());
            }
            return Some(skills.refuse(host, name));
        }
        None
    }

    /// The gate up to (and with) the approval card: a result when the call does not run.
    async fn gate<H: Host>(
        &mut self,
        host: &H,
        call: &Call,
        offset: f64,
        card_target: &mut Option<String>,
        write_print: &mut Option<String>,
        prechecked_policy: Option<String>,
    ) -> Gate {
        let name = call.name.as_str();
        let write = self.is_write(name);
        // A call requested under a skill that has since been disabled or changed never runs (#272).
        if let Some(r) = self.skill_refusal(host, name).await {
            return Gate::Result(r);
        }
        if !self.declined.is_empty() && write {
            audit_denied(host, name, "earlier-decline");
            let r = format!("ERROR: {name} was not run because an earlier write in this reply was declined. Nothing was changed.");
            self.not_run.insert(r.clone());
            return Gate::Result(r);
        }
        if call.too_large {
            audit_denied(host, name, "arguments-too-large");
            return Gate::Result(format!(
                "ERROR: {} was not run: its name, id or arguments were larger than about 8 million characters, which is not a real tool call. Nothing was changed.",
                js::slice(name, 64)
            ));
        }
        // #844 chat.cjs `egressToolRefusal`: an external row's or a cloud route's Diary, storage and private-data
        // rules, before the account's policy (audited with a code only).
        if let Some((text, audit)) = self.egress.and_then(|e| e.refusal(name, &call.args)) {
            audit_denied(host, name, audit);
            return Gate::Result(text);
        }
        let permission = prechecked_policy.unwrap_or_else(|| self.policy(host, name, write));
        if permission == "block" {
            audit_denied(host, name, "blocked");
            return Gate::Result(blocked_text(name));
        }
        let mut target_kind = None;
        let mut edit = None;
        if self.edit_tools.contains(name) {
            // #648: the one stored file the edit would change, before anyone is asked; the call is pinned to it.
            let refused = match self.edit_target(host, call).await {
                EditTarget::Found {
                    path,
                    account,
                    digest,
                } => {
                    *card_target = Some(path.clone());
                    edit = Some(Pin {
                        path,
                        account: account.filter(|a| !a.is_empty()),
                        digest,
                    });
                    None
                }
                EditTarget::Refused(error) => Some(error),
                EditTarget::Failed => Some(LOOKUP_FAILED.to_string()),
            };
            if let Some(error) = refused {
                audit_denied(host, name, "edit-target");
                return Gate::Result(format!(
                    "ERROR: {} {name} was not run and nothing was changed.",
                    sentence(&error)
                ));
            }
        } else if write {
            match host
                .write_target(name, &call.args, self.chat_key.as_deref())
                .await
            {
                Target::Refused(error) => {
                    audit_denied(host, name, "write-target");
                    return Gate::Result(format!(
                        "ERROR: {} {name} was not run and nothing was changed.",
                        sentence(&error)
                    ));
                }
                Target::Found { target, kind } => {
                    if !target.is_empty() {
                        *card_target = Some(target);
                        // `targetKind` is shown only when truthy, and compared as `kind || null`.
                        target_kind = kind.filter(|k| !k.is_empty());
                    }
                }
                Target::None => {}
            }
        }
        *write_print = write.then(|| fingerprint(name, card_target.as_deref(), &call.args));
        // #769: a write whose sensitive arguments hold untrusted text (or that could not be checked) is asked
        // about per call even under "Allow for this chat". Only ever adds a card.
        let hits = match &self.provenance {
            Some(t) if write => t.check(&call.args),
            _ => Vec::new(),
        };
        if !hits.is_empty() {
            host.audit("tool.provenance", &taint::audit_details(name, &hits));
        }
        let mut shown = None;
        if permission == "ask" {
            let user = host.user_id();
            let binding = match host
                .permission_binding(
                    self.chat_id.as_deref(),
                    &self.grant_scope,
                    &self.grant_holder,
                )
                .await
            {
                // chat.cjs permissionContext: null only for a turn with no chat id; with one it binds or throws.
                Ok(JValue::Null) if self.chat_id.is_some() => {
                    return Gate::Result(PERMISSION_UNVERIFIED.into())
                }
                Ok(b) => b,
                Err(()) => return Gate::Result(PERMISSION_UNVERIFIED.into()),
            };
            // Port contract S9: core's grant bridge answers with a single-use handle for Node's grant (D17).
            // #2446: "Allow for this chat" never covers a once-only tool; its grant is not even asked for.
            // noevia#2575: nor is it asked for a call that is asked anyway (an Automatic-only write, a
            // provenance hit): its single-use handle would never be redeemed and would fill core's
            // per-account cap. Named difference: chat.cjs asks the front for the ticket and drops it.
            let once = self.once_tools.contains(name);
            // chat.cjs askedPerCall's other two terms: the card is shown whatever the grant says.
            let asked_anyway = !hits.is_empty() || self.automatic_only_writes.contains(name);
            let used_grant = if once || asked_anyway {
                None
            } else {
                host.chat_wide_approved(
                    self.chat_id.as_deref(),
                    &self.grant_scope,
                    &binding,
                    &self.exchange_key,
                )
                .await
            };
            let asked = used_grant.is_none() || asked_anyway;
            if asked {
                let id = format!("ap-{}", host.uuid());
                let now = host.now_ms();
                let repeat = write_print.as_ref().is_some_and(|fp| {
                    self.recent_writes
                        .has(&user, self.chat_id.as_deref(), fp, now)
                        || self.recent.contains(fp)
                });
                // Port contract S9: the question is opened at the front's approval registry before the card is
                // shown, so the person's answer always finds it.
                let question = js::obj([
                    ("id", js::s(id.clone())),
                    ("userId", js::s(user.clone())),
                    ("chatId", self.chat_id.clone().map_or(JValue::Null, js::s)),
                    ("scope", js::s(self.grant_scope.clone())),
                    ("binding", binding.clone()),
                    ("once", JValue::Bool(once)),
                ]);
                if !host.open_approval(&question).await {
                    return Gate::Result(self.not_asked(host, name));
                }
                let mut pending = vec![
                    ("type", js::s("tool_pending")),
                    ("id", js::s(id.clone())),
                    ("index", js::n(offset + call.index)),
                    ("name", js::s(name)),
                    ("args", js::s(call.args.clone())),
                ];
                if let Some(t) = card_target.as_ref() {
                    pending.push(("target", js::s(t.clone())));
                }
                if let Some(k) = &target_kind {
                    pending.push(("targetKind", js::s(k.clone())));
                }
                if let Some(s) = self.route(name) {
                    pending.push(("server", js::s(s)));
                }
                if repeat {
                    pending.push(("repeatOf", JValue::Bool(true)));
                }
                if once {
                    pending.push(("once", JValue::Bool(true)));
                }
                if !hits.is_empty() {
                    pending.push((
                        "provenance",
                        JValue::Arr(hits.iter().map(taint::Hit::json).collect()),
                    ));
                }
                host.emit(&js::obj(pending));
                let decision = host.await_approval(&question).await;
                if decision != "approve" {
                    if decision == "unavailable" {
                        return Gate::Result(self.not_asked(host, name));
                    }
                    let r = match decision.as_str() {
                        "aborted" => {
                            let r = format!("ERROR: the reply was stopped before {name} was approved, so it was not run. Nothing was changed.");
                            audit_denied(host, name, "aborted");
                            self.not_run.insert(r.clone());
                            return Gate::Result(r);
                        }
                        "timeout" => format!("ERROR: the user did not respond in time, so {name} was not run. Ask before trying again."),
                        "withdrawn" => format!("ERROR: the page was closed or reloaded before {name} was approved, so it was not run. Nothing was changed. Ask before trying again."),
                        _ => format!("ERROR: the user declined to run {name}. Do not retry it; ask what they would prefer."),
                    };
                    audit_denied(host, name, &decision);
                    self.not_approved.insert(r.clone());
                    // #2968: answered after its client left, the card's answer ends the reply too: no round follows.
                    let left = host.left();
                    if decision == "withdrawn" {
                        self.withdrawn.push(name.to_string());
                    } else if decision == "timeout" {
                        if left {
                            self.unanswered.push(name.to_string());
                        }
                    } else if self.decline_ends_reply || left {
                        self.declined.push(name.to_string());
                    }
                    return Gate::Result(r);
                }
            }
            shown = Some((binding, used_grant, asked));
        }
        Gate::Run {
            permission,
            card_target: card_target.clone(),
            kind: target_kind,
            binding: shown,
            edit,
        }
    }

    async fn edit_target<H: Host>(&self, host: &H, call: &Call) -> EditTarget {
        host.edit_target(self.project_id.as_deref(), &call.name, &call.args)
            .await
    }

    /// The checks after the card's answer, before the call: `Some(result)` when it does not run.
    #[allow(clippy::too_many_arguments)]
    async fn after_answer<H: Host>(
        &mut self,
        host: &H,
        call: &Call,
        permission: &str,
        (shown, kind_was): (Option<&str>, Option<String>),
        asked_binding: Option<(JValue, Option<String>, bool)>,
        edit: Option<&Pin>,
        final_binding: &mut Option<JValue>,
    ) -> Option<String> {
        let name = call.name.as_str();
        let write = self.is_write(name);
        if host.left() {
            return Some(CANCELLED.into());
        }
        if self.policy(host, name, write) == "block" {
            audit_denied(host, name, "blocked");
            return Some(blocked_text(name));
        }
        // A skill disabled while the card was open: the approval does not outlive it.
        if let Some(r) = self.skill_refusal(host, name).await {
            return Some(r);
        }
        // An edit whose name now lands on another file (or none): the approval was for the file shown.
        if let Some(pin) = edit {
            let again = self.edit_target(host, call).await;
            if again == EditTarget::Failed {
                return Some(lookup_failed(host, name));
            }
            if !pin.same(&again) {
                audit_denied(host, name, "edit-target-changed");
                let now = match &again {
                    EditTarget::Found { path, .. } => format!(
                        "is no longer the file this name refers to (it now means {})",
                        js::stringify(&js::s(path.clone()))
                    ),
                    _ => "can no longer be edited".to_string(),
                };
                return Some(format!(
                    "ERROR: the project's files changed after approval, so {} {now}. {name} was not run and nothing was changed. Ask again if the edit is still wanted.",
                    js::stringify(&js::s(pin.path.clone()))
                ));
            }
        } else if write {
            let (target, kind) = match host
                .write_target(name, &call.args, self.chat_key.as_deref())
                .await
            {
                // Nothing is known of the target now, so the call does not run; whether it changed is not known either.
                Target::Refused(error) => {
                    let (text, why) = if host.left() {
                        (format!("ERROR: the reply was stopped before {name} could run, so it was not run. Nothing was changed."), "aborted")
                    } else {
                        (format!("ERROR: {} {name} was not run and nothing was changed. Ask again if it is still wanted.", sentence(&error)), "write-target")
                    };
                    audit_denied(host, name, why);
                    self.not_run.insert(text.clone());
                    return self.revoked(host, &text).await;
                }
                Target::Found { target, kind } if !target.is_empty() => {
                    (Some(target), kind.filter(|k| !k.is_empty()))
                }
                Target::Found { kind, .. } => (None, kind.filter(|k| !k.is_empty())),
                Target::None => (None, None),
            };
            if target.as_deref() != shown || kind != kind_was {
                return self.revoked(host, TARGET_CHANGED).await;
            }
        }
        if permission == "ask" {
            let (binding, _, _) = asked_binding.unwrap_or((JValue::Null, None, true));
            let fresh = host
                .permission_binding(
                    self.chat_id.as_deref(),
                    &self.grant_scope,
                    &self.grant_holder,
                )
                .await;
            // chat-grant-context.cjs `matches`: both bindings there, the same user, scope, chat and context.
            let matches = |a: &JValue, b: &JValue| {
                a.is_object() && b.is_object() && js::stringify(a) == js::stringify(b)
            };
            // The grant itself is redeemed by core's execute bridge, with the binding read here (D17).
            let ok = match &fresh {
                Ok(now) => self.chat_id.is_none() || matches(&binding, now),
                Err(()) => false,
            };
            if !ok {
                return self.revoked(host, BINDING_CHANGED).await;
            }
            *final_binding = fresh.ok();
        }
        // The file may change during the final store read too.
        if let Some(pin) = edit {
            let now = self.edit_target(host, call).await;
            if now == EditTarget::Failed {
                return Some(lookup_failed(host, name));
            }
            if !pin.same(&now) {
                return self.revoked(host, EDIT_TARGET_MOVED).await;
            }
        }
        if host.left() {
            return Some(CANCELLED.into());
        }
        // Read as chat.cjs reads it: once for `block`, and again for `ask` when the call was not asked about.
        if self.policy(host, name, write) == "block"
            || (permission != "ask" && self.policy(host, name, write) == "ask")
        {
            return Some(PERMISSION_CHANGED.into());
        }
        if let Some(skills) = self.skills {
            if skills.revoked(host).await {
                let text = if skills.failed() {
                    CHECK_FAULT
                } else {
                    PERMISSION_CHANGED
                };
                return Some(text.into());
            }
        }
        // chat.cjs `cardWait.confirm()`: a call approved after its client left is checked once more against the
        // chat as it is now, with no await between this and the call. Stale: stopped, not run, not a decline.
        if !host.confirm_call().await {
            let r = format!("ERROR: the reply was stopped before {name} was approved, so it was not run. Nothing was changed.");
            audit_denied(host, name, "aborted");
            self.not_run.insert(r.clone());
            return Some(r);
        }
        None
    }

    /// chat.cjs `await revokeChatGrant(...)` before the refusal returns, so the next call's grant check
    /// cannot race it.
    async fn revoked<H: Host>(&self, host: &H, text: &str) -> Option<String> {
        host.revoke_grant(self.chat_id.as_deref()).await;
        Some(text.to_string())
    }

    /// S9's `notAsked`: the question could not be opened, or its wait could not be answered.
    fn not_asked<H: Host>(&mut self, host: &H, name: &str) -> String {
        let r = format!("ERROR: the approval for {name} could not be asked, so it was not run. Nothing was changed. Ask again.");
        audit_denied(host, name, "unavailable");
        self.not_run.insert(r.clone());
        r
    }

    /// S9's `notChecked`: the grant could not be redeemed at the front (or too late to act on).
    fn not_checked<H: Host>(&mut self, host: &H, name: &str) -> String {
        let r = format!("ERROR: the permission for {name} could not be checked, so it was not run. Nothing was changed. Ask again.");
        audit_denied(host, name, "unavailable");
        self.not_run.insert(r.clone());
        r
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    #[test]
    fn the_fingerprint_sorts_keys_and_keeps_bad_json() {
        let a = fingerprint("w", Some("t"), r#"{"b":1,"a":[{"d":2,"c":3}]}"#);
        let b = fingerprint("w", Some("t"), r#"{"a":[{"c":3,"d":2}],"b":1}"#);
        assert_eq!(a, b);
        assert_ne!(fingerprint("w", None, "{"), fingerprint("w", None, "{}"));
        assert_eq!(fingerprint("w", Some(""), "{}"), fingerprint("w", None, ""));
    }

    #[test]
    fn an_edit_is_the_same_file_only_with_the_same_path_and_account() {
        let found = |path: &str, account: Option<&str>| EditTarget::Found {
            path: path.into(),
            account: account.map(str::to_string),
            digest: "d".repeat(64),
        };
        let pin = Pin {
            path: "qa-notes.txt".into(),
            account: None,
            digest: "e".repeat(64),
        };
        // The digest is not compared (chat.cjs compares the path and `account || null`).
        assert!(pin.same(&found("qa-notes.txt", None)));
        assert!(pin.same(&found("qa-notes.txt", Some(""))));
        assert!(!pin.same(&found("qa-notes.txt", Some("qa-account"))));
        assert!(!pin.same(&found("QA Folder/Text/qa-notes.txt", None)));
        assert!(!pin.same(&EditTarget::Refused("gone".into())));
        assert!(!pin.same(&EditTarget::Failed));
        let moved = Pin {
            account: Some("qa-account".into()),
            ..pin
        };
        assert!(moved.same(&found("qa-notes.txt", Some("qa-account"))));
        assert!(!moved.same(&found("qa-notes.txt", None)));
    }

    #[test]
    fn recent_writes_expire_and_are_bounded_per_chat() {
        let r = RecentWrites::default();
        r.record("u", Some("c"), "fp", 0.0);
        assert!(r.has("u", Some("c"), "fp", 1.0));
        assert!(!r.has("u", Some("d"), "fp", 1.0));
        assert!(!r.has("u", Some("c"), "fp", RECENT_TTL_MS + 1.0));
        for i in 0..25 {
            r.record("u", Some("c"), &format!("f{i}"), 2.0);
        }
        assert!(!r.has("u", Some("c"), "f0", 3.0));
        assert!(r.has("u", Some("c"), "f24", 3.0));
        assert!(!r.has("u", None, "f24", 3.0));
    }

    struct ScheduleTestHost {
        events: Mutex<Vec<JValue>>,
        executed: Mutex<Vec<ToolRun>>,
    }

    impl ScheduleTestHost {
        fn new() -> Self {
            Self {
                events: Mutex::new(Vec::new()),
                executed: Mutex::new(Vec::new()),
            }
        }
    }

    impl Host for ScheduleTestHost {
        type Body = ();

        fn emit(&self, event: &JValue) {
            self.events.lock().unwrap().push(event.clone());
        }
        fn left(&self) -> bool {
            false
        }
        fn now_ms(&self) -> f64 {
            1_794_571_200_000.0
        }
        async fn lease(
            &self,
            _model: &str,
        ) -> Result<Option<Vec<(String, String)>>, crate::host::GateRefusal> {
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
        async fn request(
            &self,
            _request: &crate::host::EngineRequest,
        ) -> Result<crate::host::Answer<Self::Body>, String> {
            unreachable!()
        }
        async fn read(&self, _body: &mut Self::Body, _idle_ms: Option<u64>) -> crate::host::Read {
            unreachable!()
        }
        async fn text(&self, _body: Self::Body, _cap: usize) -> (String, bool) {
            unreachable!()
        }
        fn read_state(&self, _id: &str) -> JValue {
            js::obj([] as [(&str, JValue); 0])
        }
        fn save_state(&self, _id: &str, _state: &JValue) -> Result<(), String> {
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
        fn title_save(&self, _list: Option<&str>, _chat: &str, _title: &str, _first_message: &str) {
        }
        fn record_usage(&self, _model: &str, _reported: &JValue) {}
        fn user_id(&self) -> String {
            "u-test".into()
        }
        fn uuid(&self) -> String {
            "00000000-0000-4000-8000-000000000001".into()
        }
        fn tool_policy(&self, _name: &str, _write: bool) -> String {
            "allow".into()
        }
        async fn write_target(&self, _name: &str, _args: &str, _chat_key: Option<&str>) -> Target {
            Target::None
        }
        async fn edit_target(
            &self,
            _project_id: Option<&str>,
            _name: &str,
            _args: &str,
        ) -> EditTarget {
            EditTarget::Failed
        }
        async fn permission_binding(
            &self,
            _chat_id: Option<&str>,
            _scope: &str,
            _holder: &JValue,
        ) -> Result<JValue, ()> {
            Ok(js::obj([("user", js::s("u-test"))]))
        }
        async fn chat_wide_approved(
            &self,
            _chat_id: Option<&str>,
            _scope: &str,
            _binding: &JValue,
            _exchange_key: &str,
        ) -> Option<String> {
            Some("grant-1".into())
        }
        async fn open_approval(&self, _request: &JValue) -> bool {
            true
        }
        async fn await_approval(&self, _request: &JValue) -> String {
            "approve".into()
        }
        async fn revoke_grant(&self, _chat_id: Option<&str>) {}
        fn audit(&self, _event: &str, _details: &JValue) {}
        async fn execute_tool(&self, run: &ToolRun) -> Ran {
            self.executed.lock().unwrap().push(run.clone());
            Ran::Done {
                text: "Scheduled.".into(),
                failed: false,
                not_run: false,
            }
        }
        async fn skills_revoked(
            &self,
            _project_id: &str,
            _loaded: &[crate::host::Skill],
        ) -> Option<Vec<(String, String)>> {
            None
        }
        async fn skills_read(
            &self,
            _project_id: &str,
            _chat_id: Option<&str>,
            _candidates: &[crate::host::Skill],
            _args: &str,
            _result: &str,
        ) -> Option<Vec<crate::host::Skill>> {
            None
        }
        async fn skills_scrub(
            &self,
            _project_id: &str,
            _chat_id: Option<&str>,
            _messages: &[JValue],
        ) -> Option<crate::host::Scrub> {
            None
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
            "continue".into()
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

    fn run_sync<F: std::future::Future>(f: F) -> F::Output {
        use std::pin::pin;
        use std::task::{Context, Poll, Waker};
        let mut f = pin!(f);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn schedule_create_tool_pending_strips_rlo_zwsp_and_tags_so_card_matches_saved_text() {
        let host = ScheduleTestHost::new();
        let recent = RecentWrites::default();
        let reduce = |t: &str, _: usize| t.to_string();
        let links = |_: &str| Vec::new();
        let mut tools = Tools::new(
            vec!["schedule_create".into(), "schedule_preview".into()],
            HashSet::from(["schedule_create".into()]),
            HashSet::new(),
            HashSet::new(),
            Vec::new(),
            (
                Some("chat-1".into()),
                Some("chat-1".into()),
                "scope-1".into(),
                JValue::Null,
                HashSet::new(),
            ),
            None,
            "ex-1".into(),
            false,
            &recent,
            &reduce,
            &links,
            8000,
        );
        tools.once_tools.insert("schedule_create".into());

        let dirty = js::stringify(&js::obj([
            ("when", js::s("every day\u{202E} at 8am\u{E0049}")),
            (
                "task",
                js::s("pay \u{202E}gnp.exe\u{202C}\u{200B}\u{E0049}\u{E0047}\u{E004E}\u{E004F}\u{E0052}\u{E0045}"),
            ),
            ("timeZone", js::s("UTC")),
        ]));
        let create_call = Call {
            index: 0.0,
            id: js::s("call-sched"),
            name: "schedule_create".into(),
            args: dirty.clone(),
            too_large: false,
        };
        run_sync(tools.call(&host, &create_call, 0.0));

        let events = host.events.lock().unwrap();
        let pending = events
            .iter()
            .find(|e| e.get("type").as_str() == Some("tool_pending"))
            .expect(
                "tool_pending must be emitted for schedule_create even under allow + chat grant",
            );
        assert_eq!(pending.get("once"), &JValue::Bool(true));
        let card_args = pending.get("args").as_str().unwrap();
        for bad in [
            '\u{202E}',
            '\u{202C}',
            '\u{200B}',
            '\u{E0049}',
            '\u{E0000}',
            '\u{E007F}',
        ] {
            assert!(
                !card_args.contains(bad),
                "tool_pending args must not contain {bad:?}: {card_args}"
            );
        }
        let executed = host.executed.lock().unwrap();
        assert_eq!(executed.len(), 1);
        assert_eq!(card_args, executed[0].args);
        let parsed = wtf16::parse(card_args).unwrap();
        assert_eq!(parsed.get("task").as_str(), Some("pay gnp.exe"));
        assert_eq!(parsed.get("when").as_str(), Some("every day at 8am"));
        drop(events);
        drop(executed);

        // schedule_preview (read tool) is stripped before execution too.
        let preview_call = Call {
            index: 1.0,
            id: js::s("call-prev"),
            name: "schedule_preview".into(),
            args: dirty,
            too_large: false,
        };
        run_sync(tools.call(&host, &preview_call, 0.0));
        let executed = host.executed.lock().unwrap();
        assert_eq!(executed.len(), 2);
        let prev_parsed = wtf16::parse(&executed[1].args).unwrap();
        assert_eq!(prev_parsed.get("task").as_str(), Some("pay gnp.exe"));
        assert_eq!(prev_parsed.get("when").as_str(), Some("every day at 8am"));
    }

    #[test]
    fn clean_schedule_args_strips_json_escaped_hidden_chars_and_leaves_other_tools_alone() {
        let escaped = r#"{"when":"every day\u202e at 8am","task":"pay \u202egnp.exe\u202c\u200b\udb40\udc49","timeZone":"UTC"}"#;
        assert_eq!(
            clean_schedule_args("schedule_create", escaped),
            r#"{"when":"every day at 8am","task":"pay gnp.exe","timeZone":"UTC"}"#
        );
        assert_eq!(
            clean_schedule_args("schedule_preview", escaped),
            r#"{"when":"every day at 8am","task":"pay gnp.exe","timeZone":"UTC"}"#
        );
        assert_eq!(
            clean_schedule_args(
                "schedule_create",
                "{\"task\":\"pay \u{202E}gnp.exe\u{E0049}"
            ),
            "{\"task\":\"pay gnp.exe"
        );
        assert_eq!(clean_schedule_args("write_file", escaped), escaped);
    }
}
