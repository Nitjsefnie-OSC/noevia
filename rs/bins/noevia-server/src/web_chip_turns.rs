//! noevia-rs#963 (privacy): the composer's Web chip for a chat turn this front relays to core.
//!
//! The native preparation enforces the chip itself (chat-prepare `offer.rs`, noevia-rs#924): chip OFF offers
//! no web egress box. A turn it does not prepare (any `Outcome::Defer`, e.g. an account with a routing mode,
//! and every turn of an account the native executor does not run) is relayed to core's
//! `/internal/chat/turn`, and core reads no chip: its Automatic toolbox step adds the web search box for a
//! message that asks to search, and its tool gate prefetches `tavily_search`. Core has no request field that
//! removes a box (`turnToolboxes` only adds), so the front holds the line where every such call comes back:
//! core runs each MCP tool call through this front (`NOEVIA_RUST_MCP_CALLS`, mcp_call.rs `execute`), and so
//! does the native executor for a turn core hands back.
//!
//! [`mark`] notes the turn, before it is relayed, with the web egress boxes its body rules out
//! (chat-prepare [`web_egress_off`]: chip OFF, or missing and not picked by an older client's
//! `turnToolboxes`, minus a box the message `@` mentions). While a turn of an account is marked, [`refused`]
//! answers a call of that account (or of no account) to a tool of a ruled-out box with the refusal text, and
//! nothing is sent. Calls carry the account, not the turn (core's `/v1/mcp/call` body names no turn), so a
//! second turn of the same account running at the same time (another tab with the chip ON) is refused web
//! egress too until the marked turn ends: fail closed. Turns with the chip ON are never marked.
//!
//! The [`Mark`] is held by the relay and then by core's answer body ([`hold`]). An answer read to its end
//! (core's last event: core calls nothing after it) clears the mark at once; any other end (the client went
//! away, the lease was lost, core failed) keeps it [`GRACE`] longer, since core may have a call already on its
//! way when it notices. A marked answer's `tools_scope` events lose the ruled-out boxes, so the client never
//! shows "Using: Web search" on a chip-OFF turn.
//!
//! Without the front's tool calls ([`enforced`] false) core runs every call itself and nothing here can stop
//! one: a turn with `webChip: false` is refused before it is relayed ([`unenforceable`]), and every other
//! marked turn (an older client that sends no chip) logs that it is relayed unguarded.
//!
//! noevia-rs#976: every NDJSON answer relayed this way also gets `public: true` on a tool result of a positively public
//! tool ([`public_tool`]: offered by a search or Wikipedia box of the curated manifest and by no private-data box, as
//! chat-prepare `is_public_tool_name` reads the turn's boxes), unless it was an applied write or already says. Core's
//! answer for such a turn (a routing mode's cloud route, any other defer) is what the client's Sources row reads.
//!
//! noevia-rs#983 (privacy): the name alone is not enough, since any server the account connects may offer a tool of
//! that name. A result is marked only when every run of that tool in the account's current turn went, through this
//! front ([`ran`], from mcp_call.rs `execute`), to the server of a public curated box and not to a directory server.
//! [`begin`] forgets the account's runs as its turn starts; a tool this front did not run (core ran it itself) is
//! never marked.
use axum::body::{Body, Bytes};
use axum::http::{header, Response, StatusCode};
use chat_prepare::offer::{at_mentions, web_egress_off, web_tool_off};
use chat_prepare::web_need;
use js_json::{wtf16, JValue};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// How long a mark outlives an answer that did not end cleanly.
pub const GRACE: Duration = Duration::from_secs(30);

/// What a turn with `webChip: false` is answered when this front cannot keep it off the web.
pub const UNENFORCEABLE: &str = "Web search is off for this message, and this server cannot keep it off the web right now, so it was not sent. Turn Web search on in the Tools sheet, or ask an administrator.";

/// A marked turn: its account, the web egress boxes it rules out, the names its message `@` mentions
/// (noevia-rs#972: a mentioned web tool of another server stays allowed, as offer.rs keeps it), and once its
/// [`Mark`] is dropped without [`Mark::end`], when the mark goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefusalReason {
    WebOff,
    AccountBlocked,
}

struct Turn {
    user: String,
    off: Vec<&'static str>,
    mentioned: Vec<String>,
    reason: RefusalReason,
    until: Option<Instant>,
}

impl Turn {
    /// The mark still holds at `now`: before its deadline, or no deadline yet (still held).
    fn holds(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now < until)
    }
}
/// The marked turns, by id.
static TURNS: LazyLock<Mutex<HashMap<u64, Turn>>> = LazyLock::new(Mutex::default);
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A relayed turn's note; the account's calls to the boxes it rules out are refused while it is held, and
/// for [`GRACE`] after it is dropped without [`Mark::end`].
#[derive(Debug)]
pub struct Mark {
    id: u64,
    off: Vec<&'static str>,
    chip_off: bool,
    ended: bool,
}

impl Mark {
    /// The turn is an explicit Off: `webMode` off, the saved opt-out, or an older client's `webChip: false`
    /// (not a missing chip, and not an automatic "no").
    pub fn chip_off(&self) -> bool {
        self.chip_off
    }

    /// The turn is over and core calls nothing more for it: the mark goes now.
    pub fn end(mut self) {
        self.ended = true;
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        if self.ended {
            turns().remove(&self.id);
            return;
        }
        linger(self.id, Instant::now() + GRACE, &SWEEPER, spawn_thread);
    }
}

/// Starts `run` on a thread of its own.
type Spawn = fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()>;

/// How often the sweeper takes out marks past their deadline.
const SWEEP: Duration = Duration::from_secs(5);

/// The sweeper thread is running (or being started).
static SWEEPER: AtomicBool = AtomicBool::new(false);

fn spawn_thread(run: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("web-chip-sweeper".into())
        .spawn(run)
        .map(drop)
}

/// Keeps mark `id` until `until`, and makes sure the one sweeper runs (`started`, through `spawn`). The deadline
/// is what ends the mark: [`refused`] reads it, so a sweeper that cannot start never lets a mark go early (the
/// guard would fail open); its marks are only kept in memory longer, and the next drop tries again. A thread,
/// not a task: a runtime that stops would drop the task.
fn linger(id: u64, until: Instant, started: &AtomicBool, spawn: Spawn) {
    if let Some(turn) = turns().get_mut(&id) {
        turn.until = Some(until);
    }
    if started.swap(true, Ordering::SeqCst) {
        return;
    }
    let run = spawn(Box::new(|| loop {
        std::thread::sleep(SWEEP);
        sweep(&mut turns(), Instant::now());
    }));
    if run.is_err() {
        started.store(false, Ordering::SeqCst);
    }
}

/// Takes the marks past their deadline at `now` out of `turns`.
fn sweep(turns: &mut HashMap<u64, Turn>, now: Instant) {
    turns.retain(|_, turn| turn.holds(now));
}

fn turns() -> std::sync::MutexGuard<'static, HashMap<u64, Turn>> {
    TURNS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The curated boxes (mcp_toolbox_manifest.json, the list core's `buildToolboxManifest` starts from).
static BOXES: LazyLock<Vec<JValue>> =
    LazyLock::new(
        || match js_json::parse(include_str!("mcp_toolbox_manifest.json")) {
            Ok(JValue::Arr(boxes)) => boxes,
            _ => Vec::new(),
        },
    );

/// The curated tool names offered by the `web-search` box (for account-level permission checks).
pub fn web_search_tools() -> Vec<String> {
    BOXES
        .iter()
        .filter(|b| b.get("id").as_str() == Some(chat_prepare::tools_mode::WEB_SEARCH_BOX))
        .flat_map(|b| match b.get("tools") {
            JValue::Arr(tools) => tools
                .iter()
                .filter_map(|t| t.as_str().map(str::to_owned))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect()
}

/// Whether curated box `id` offers tool `name`.
fn offers(id: &str, name: &str) -> bool {
    BOXES
        .iter()
        .filter(|b| b.get("id").as_str() == Some(id))
        .any(|b| match b.get("tools") {
            JValue::Arr(tools) => tools.iter().any(|t| t.as_str() == Some(name)),
            _ => false,
        })
}

/// Where a tool ran: its server's id, `None` for a directory server (one a person adds, whatever its id).
type Origin = Option<String>;
/// noevia-rs#983: each account's newest relayed turn and the runs since it began, as (tool name, origin).
type Runs = HashMap<String, (u64, Vec<(String, Origin)>)>;
static RUNS: LazyLock<Mutex<Runs>> = LazyLock::new(Mutex::default);

fn runs() -> std::sync::MutexGuard<'static, Runs> {
    RUNS.lock().unwrap_or_else(|e| e.into_inner())
}

/// One relayed turn of an account: only the newest may mark a result public.
pub struct Relayed {
    user: String,
    id: u64,
}

/// A relayed turn of `user` starts: earlier runs are forgotten, and an earlier turn still streaming marks nothing more
/// (a later turn's run must not stand in for its own: fail closed).
pub fn begin(user: &str) -> Relayed {
    static RELAYS: AtomicU64 = AtomicU64::new(1);
    let mut runs = runs();
    let id = RELAYS.fetch_add(1, Ordering::Relaxed);
    runs.insert(user.to_owned(), (id, Vec::new()));
    Relayed {
        user: user.to_owned(),
        id,
    }
}

/// This front runs tool `name` of `user` on server `server` (`directory`: a directory server).
pub fn ran(user: &str, name: &str, server: &str, directory: bool) {
    let run = (name.to_owned(), (!directory).then(|| server.to_owned()));
    let mut runs = runs();
    let (_, of_user) = runs.entry(user.to_owned()).or_default();
    // Once each: the list is only as long as the tools and servers the account has.
    if !of_user.contains(&run) {
        of_user.push(run);
    }
}

/// Whether `turn` is still its account's newest and ran `name`, and only on the server of a public curated box.
fn ran_public(turn: &Relayed, name: &str) -> bool {
    let public_server = |id: &str| {
        BOXES.iter().any(|b| {
            b.get("id")
                .as_str()
                .is_some_and(|b| chat_prepare::tools_mode::HEALTH_PUBLIC_BOXES.contains(&b))
                && b.get("server").as_str() == Some(id)
        })
    };
    let runs = runs();
    let mut of_name = runs
        .get(&turn.user)
        .filter(|(id, _)| *id == turn.id)
        .into_iter()
        .flat_map(|(_, of_user)| of_user)
        .filter(|(n, _)| n == name)
        .peekable();
    of_name.peek().is_some() && of_name.all(|(_, o)| o.as_deref().is_some_and(public_server))
}

/// What the front knows about the account behind a turn, beyond the body: its saved Web search opt-out
/// (`tools.off` in `account-preferences.json`) and whether it has the Diary add-on on.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts {
    /// `web-search` is in the account's saved opt-out.
    pub user_off: bool,
    /// The account has the Diary add-on on (the Diary context is real only then).
    pub diary_enabled: bool,
    /// Every curated web-search tool is blocked for this account by admin/account tool policy (#3992).
    /// When true, `webMode: "on"` and `@` mentions must never enable web search.
    pub web_blocked: bool,
}

/// Notes a chat turn of `user` with request body `body` before it goes to core: [`mark_with`] with no account
/// facts (no saved opt-out, no Diary add-on).
pub fn mark(user: &str, body: &[u8]) -> Option<Mark> {
    mark_with(user, body, Facts::default())
}

/// Notes a chat turn of `user` with request body `body` before it goes to core. `None` when the web is open on
/// this turn: the Web chip is ON ([`chat_prepare::offer::web_chip_on`]), `webMode` is on, or an automatic turn the rules open
/// (web_need::node_open, the rule Node's chat.cjs applies too). A closed-web turn is marked even when it `@`
/// mentions every curated web box, since another server's web tools are still ruled out (noevia-rs#972). The
/// mark is a refusal when the front cannot enforce it ([`Mark::chip_off`]) for an explicit Off (`webMode` off or
/// the saved opt-out), as before for a `webChip: false` turn. A body that is not a JSON object is never a turn
/// core runs (its edge refuses it), so it is not marked.
pub fn mark_with(user: &str, body: &[u8], facts: Facts) -> Option<Mark> {
    let text = std::str::from_utf8(body).ok()?;
    let body = wtf16::parse(text).ok().filter(JValue::is_object)?;
    let message = body.get("message").as_str().unwrap_or("");
    let chip = body.get("webChip").as_bool();
    // L38 F8: the web choice is `webMode`, then an older client's chip ON, then the saved opt-out, then the
    // automatic one, and a turn Node serves has no web decision call: automatic is open only where the rules
    // alone call for the web. Anything else is closed here, as chip OFF was.
    let picked_web = matches!(body.get("turnToolboxes"), JValue::Arr(a) if a.iter().any(|t| t.as_str() == Some("web-search")));
    // #3992: account/admin tool policy always wins over `webMode: "on"` and `@` mentions.
    if facts.web_blocked {
        let off = chat_prepare::tools_mode::WEB_EGRESS_BOXES.to_vec();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        turns().insert(
            id,
            Turn {
                user: user.to_owned(),
                off: off.clone(),
                mentioned: Vec::new(),
                reason: RefusalReason::AccountBlocked,
                until: None,
            },
        );
        return Some(Mark {
            id,
            off,
            chip_off: true,
            ended: false,
        });
    }
    let choice = web_need::relayed_choice(
        body.get("webMode").as_str(),
        chip,
        facts.user_off,
        picked_web,
    );
    // The real Diary only: its own space or extras project, for an account that has the add-on on (a made-up
    // `spaceId` that merely starts with "diary" is an ordinary turn).
    let diary = facts.diary_enabled
        && (matches!(body.get("spaceId").as_str(), Some("diary" | "diary-extras"))
            || body.get("projectId").as_str()
                == Some(chat_prepare::retrieval::DIARY_EXTRAS_PROJECT));
    let earlier = earlier_entries(&body);
    let kind_of = |name: &str| {
        if offers("web-search", name) {
            web_need::ToolKind::Web
        } else if offers("offline-wikipedia", name) {
            web_need::ToolKind::Public
        } else {
            web_need::ToolKind::Private
        }
    };
    // An older client's turn with no chip at all (no `webMode`, no pick, no saved opt-out) is marked whatever the
    // wording says: its web calls are refused, as before the automatic decision. It is not an explicit OFF.
    let silent_legacy = !matches!(body.get("webMode").as_str(), Some("on" | "off" | "auto"))
        && chip.is_none()
        && !picked_web
        && !facts.user_off;
    if !silent_legacy && web_need::node_open(choice, message, &earlier, diary, &kind_of) {
        return None;
    }
    let off = web_egress_off(Some(false), body.get("turnToolboxes"), message, &offers);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    turns().insert(
        id,
        Turn {
            user: user.to_owned(),
            off: off.clone(),
            mentioned: at_mentions(message),
            reason: RefusalReason::WebOff,
            until: None,
        },
    );
    Some(Mark {
        id,
        off,
        chip_off: choice == web_need::WebChoice::Off,
        ended: false,
    })
}

/// The body's earlier user messages and tool results, oldest first (what a follow-up inherits the web from).
fn earlier_entries(body: &JValue) -> Vec<web_need::Earlier<'_>> {
    let JValue::Arr(items) = body.get("history") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|h| match h.get("role").as_str() {
            Some("user") => h.get("content").as_str().map(web_need::Earlier::User),
            // A tool result with no name (a bare `tool_call_id`) is not positively public: it stops the carry.
            Some("tool" | "function") => Some(web_need::Earlier::Tool(
                h.get("name").as_str().unwrap_or(""),
            )),
            _ => None,
        })
        .collect()
}

/// The answer to a call of `user` to tool `name` while a marked turn of `user` rules out a box offering
/// it, or rules out that web tool of any other server (noevia-rs#972, [`web_tool_off`]): the text the model
/// gets, with nothing sent. A call that names no account cannot be told apart, so any marked turn rules it
/// out. `None` lets the call run.
pub fn refused(user: &str, name: &str) -> Option<String> {
    refused_at(user, name, Instant::now())
}

/// [`refused`] at `now`: a mark past its deadline no longer counts, swept or not.
fn refused_at(user: &str, name: &str, now: Instant) -> Option<String> {
    let curated = |n: &str| {
        chat_prepare::tools_mode::WEB_EGRESS_BOXES
            .iter()
            .any(|id| offers(id, n))
    };
    let mut reason: Option<RefusalReason> = None;
    for t in turns().values() {
        if t.holds(now)
            && (t.user == user || user.is_empty())
            && (t.off.iter().any(|id| offers(id, name))
                || web_tool_off(name, &t.mentioned, &curated))
        {
            reason = match (reason, t.reason) {
                (Some(RefusalReason::AccountBlocked), _) | (_, RefusalReason::AccountBlocked) => {
                    Some(RefusalReason::AccountBlocked)
                }
                _ => Some(RefusalReason::WebOff),
            };
        }
    }
    reason.map(|r| refusal_for(name, r))
}

/// The text of [`refused`] for tool `name` when web search is off for this message.
fn refusal(name: &str) -> String {
    refusal_for(name, RefusalReason::WebOff)
}

/// The text of [`refused`] for tool `name` and refusal `reason` (#3992: never mentions removed "Web chip").
fn refusal_for(name: &str, reason: RefusalReason) -> String {
    match reason {
        RefusalReason::WebOff => format!(
            "ERROR: {name} was not run: Web search is off for this message, so nothing was sent to the web. Ask the user to set Web search to On or Auto in the Tools sheet."
        ),
        RefusalReason::AccountBlocked => format!(
            "ERROR: {name} was not run: Web search is not allowed for this account, so nothing was sent to the web."
        ),
    }
}

/// Whether this front refuses core's web calls: core asks it for every MCP call (`NOEVIA_RUST_MCP_CALLS=1`
/// in a build that runs them). Otherwise core runs them itself.
#[cfg(feature = "rust-storage-reads")]
pub fn enforced(app: &crate::App) -> bool {
    app.config.mcp.calls
}

/// A build without the front's tool calls: core runs every call itself.
#[cfg(not(feature = "rust-storage-reads"))]
pub fn enforced(_app: &crate::App) -> bool {
    false
}

/// The answer to a `webChip: false` turn this front cannot keep off the web ([`UNENFORCEABLE`]).
pub fn unenforceable() -> Response<Body> {
    crate::reply::error(StatusCode::CONFLICT, UNENFORCEABLE, true)
}

/// Core's answer `res` with `mark` (if any) held until its body is done with. NDJSON events pass through with the
/// ruled-out boxes taken out of each `tools_scope`, and a public tool's result of `turn` marked public
/// (noevia-rs#976, #983).
pub fn hold(res: Response<Body>, mark: Option<Mark>, turn: Relayed) -> Response<Body> {
    let ndjson = crate::chat_wire::is_ndjson(res.headers());
    if !ndjson && mark.is_none() {
        return res;
    }
    let mut res = res;
    if ndjson {
        // The events may change length.
        res.headers_mut().remove(header::CONTENT_LENGTH);
    }
    res.map(|body| Body::new(Marked::new(body, mark, ndjson, turn)))
}

/// tools-mode.cjs `isPublicToolName` over the curated boxes: offered by a search or Wikipedia box and by no
/// private-data box (the core reader is never public).
fn public_tool(name: &str) -> bool {
    use chat_prepare::tools_mode::{is_private_data_box, HEALTH_PUBLIC_BOXES, PRIVATE_CORE_TOOLS};
    let box_offers = |b: &JValue| match b.get("tools") {
        JValue::Arr(tools) => tools.iter().any(|t| t.as_str() == Some(name)),
        _ => false,
    };
    !PRIVATE_CORE_TOOLS.contains(&name)
        && BOXES.iter().any(|b| {
            b.get("id")
                .as_str()
                .is_some_and(|id| HEALTH_PUBLIC_BOXES.contains(&id))
                && box_offers(b)
        })
        && !BOXES
            .iter()
            .any(|b| b.get("id").as_str().is_some_and(is_private_data_box) && box_offers(b))
}

/// `line` when it is a `tool_result` to add to, else `None`:
/// - a [`public_tool`]'s result that `turn` ran only on a public box's server ([`ran_public`]), that does not say
///   whether it is public and was not an applied write gets `public: true` (chat.cjs
///   `...(!applied && isPublicTool(tc.name) ? { public: true } : {})`; noevia-rs#983: by where it ran, not by name alone);
/// - on a `marked` turn, [`refused`]'s answer to the call gets `notRun: true` and `reason: "webOff"`
///   (noevia-rs#989), which the client shows as a call the Web chip kept off the web.
fn with_marks(line: &str, marked: bool, turn: &Relayed) -> Option<String> {
    if !line.contains("tool_result") {
        return None;
    }
    let mut event = wtf16::parse(line.trim_end()).ok()?;
    if event.get("type").as_str() != Some("tool_result") {
        return None;
    }
    let name = event.get("name").as_str().unwrap_or_default().to_owned();
    let public = event.get("applied") != &JValue::Bool(true)
        && event.get("public") == &JValue::Undefined
        && public_tool(&name)
        && ran_public(turn, &name);
    let text = event.get("text").as_str();
    let web_off = marked
        && event.get("reason") == &JValue::Undefined
        && text == Some(refusal_for(&name, RefusalReason::WebOff).as_str());
    let account_blocked = marked
        && event.get("reason") == &JValue::Undefined
        && text == Some(refusal_for(&name, RefusalReason::AccountBlocked).as_str());
    if !public && !web_off && !account_blocked {
        return None;
    }
    let JValue::Obj(items) = &mut event else {
        return None;
    };
    if public {
        items.push(("public".into(), JValue::Bool(true)));
    }
    if web_off {
        items.retain(|(k, _)| k != "notRun");
        items.push(("notRun".into(), JValue::Bool(true)));
        items.push(("reason".into(), JValue::from("webOff".to_owned())));
    } else if account_blocked {
        items.retain(|(k, _)| k != "notRun");
        items.push(("notRun".into(), JValue::Bool(true)));
    }
    wtf16::stringify(&event)
}

struct Marked {
    body: Body,
    mark: Option<Mark>,
    /// The relayed turn (its account's runs say which results are public).
    turn: Relayed,
    /// NDJSON: the bytes of a line not yet complete; `None` for any other answer (passed through).
    pending: Option<Vec<u8>>,
    done: bool,
}

impl Marked {
    fn new(body: Body, mark: Option<Mark>, ndjson: bool, turn: Relayed) -> Marked {
        Marked {
            body,
            mark,
            turn,
            pending: ndjson.then(Vec::new),
            done: false,
        }
    }

    /// Core's last event was read: the turn is over.
    fn ended(&mut self) {
        self.done = true;
        if let Some(mark) = self.mark.take() {
            mark.end();
        }
    }

    /// The complete lines of `pending` (with `all`, the rest too), each `tools_scope` without the ruled-out
    /// boxes and each public tool's result marked public.
    fn lines(&mut self, all: bool) -> Bytes {
        let Some(pending) = self.pending.as_mut() else {
            return Bytes::new();
        };
        let off: &[&str] = self.mark.as_ref().map_or(&[], |m| m.off.as_slice());
        let turn = &self.turn;
        let marked = self.mark.is_some();
        let cut = if all {
            pending.len()
        } else {
            pending
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |i| i + 1)
        };
        let ready: Vec<u8> = pending.drain(..cut).collect();
        let mut out = Vec::with_capacity(ready.len());
        for line in ready.split_inclusive(|b| *b == b'\n') {
            match std::str::from_utf8(line).ok().and_then(|l| {
                scope_without(l, off).or_else(|| with_marks(l, marked, turn).map(Some))
            }) {
                Some(Some(kept)) => {
                    out.extend_from_slice(kept.as_bytes());
                    if line.ends_with(b"\n") {
                        out.push(b'\n');
                    }
                }
                Some(None) => {}
                None => out.extend_from_slice(line),
            }
        }
        Bytes::from(out)
    }
}

/// `line` when it is a `tools_scope` event that names a box in `off`: `Some(None)` when no box is left (the
/// event goes), else the event without them, its text the labels left. `None`: the line stays as it is.
fn scope_without(line: &str, off: &[&str]) -> Option<Option<String>> {
    if !line.contains("tools_scope") {
        return None;
    }
    let mut event = wtf16::parse(line.trim_end()).ok()?;
    if event.get("type").as_str() != Some("tools_scope") {
        return None;
    }
    let JValue::Arr(boxes) = event.get("boxes") else {
        return None;
    };
    let kept: Vec<JValue> = boxes
        .iter()
        .filter(|b| !b.get("id").as_str().is_some_and(|id| off.contains(&id)))
        .cloned()
        .collect();
    if kept.len() == boxes.len() {
        return None;
    }
    if kept.is_empty() {
        return Some(None);
    }
    let text = kept
        .iter()
        .map(|b| {
            b.get("label")
                .as_str()
                .or(b.get("id").as_str())
                .unwrap_or("")
        })
        .collect::<Vec<_>>()
        .join(", ");
    let JValue::Obj(items) = &mut event else {
        return None;
    };
    for (k, v) in items.iter_mut() {
        match k.as_str() {
            "text" => *v = JValue::from(text.clone()),
            "boxes" => *v = JValue::Arr(kept.clone()),
            _ => {}
        }
    }
    Some(wtf16::stringify(&event))
}

impl http_body::Body for Marked {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        if self.done {
            return Poll::Ready(None);
        }
        loop {
            let frame = match Pin::new(&mut self.body).poll_frame(cx) {
                Poll::Ready(None) => {
                    let rest = self.lines(true);
                    self.ended();
                    return Poll::Ready(
                        (!rest.is_empty()).then(|| Ok(http_body::Frame::data(rest))),
                    );
                }
                Poll::Ready(Some(Ok(frame))) => frame,
                other => return other,
            };
            // A body of known length is not polled past its last frame: its end is known here.
            let last = self.body.is_end_stream();
            if self.pending.is_none() {
                if last {
                    self.ended();
                }
                return Poll::Ready(Some(Ok(frame)));
            }
            match frame.into_data() {
                Ok(data) => {
                    if let Some(pending) = self.pending.as_mut() {
                        pending.extend_from_slice(&data);
                    }
                    let out = self.lines(last);
                    if last {
                        self.ended();
                    }
                    if !out.is_empty() {
                        return Poll::Ready(Some(Ok(http_body::Frame::data(out))));
                    }
                    if last {
                        return Poll::Ready(None);
                    }
                }
                Err(frame) => return Poll::Ready(Some(Ok(frame))),
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }

    fn size_hint(&self) -> http_body::SizeHint {
        if self.pending.is_some() {
            http_body::SizeHint::default()
        } else {
            self.body.size_hint()
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    const USER: &str = "qa-963-unit-user";

    fn body(fields: &str) -> Vec<u8> {
        format!(r#"{{"message":"QA hello there friend",{fields}}}"#).into_bytes()
    }

    #[test]
    fn chip_off_refuses_every_web_tool_of_that_account_until_the_turn_ends() {
        let user = format!("{USER}-off");
        let m = mark(&user, &body(r#""webChip":false"#)).expect("marked");
        assert!(m.chip_off());
        for name in [
            "tavily_search",
            "tavily_extract",
            "tavily_research",
            "tavily_crawl",
            "tavily_map",
        ] {
            assert!(refused(&user, name).is_some(), "{name}");
        }
        // Another account, and a tool of no web box, are not this turn's.
        assert_eq!(refused("qa-963-unit-other", "tavily_search"), None);
        assert_eq!(refused(&user, "project_search"), None);
        m.end();
        assert_eq!(refused(&user, "tavily_search"), None, "the turn ended");
    }

    /// T2 N1: an older client's `webChip:false` with no `webMode` is Off on a relayed turn whatever the wording says
    /// (it was refused on main), so a web-wording turn is marked and refused, not relayed.
    /// An older client with no chip at all is marked but not an explicit OFF (it is relayed, as on main); a saved
    /// opt-out, `webMode: off` and a legacy `webChip: false` are explicit.
    #[test]
    fn only_an_explicit_off_is_a_chip_off() {
        // Web wording, so the rules alone would open the web: only the mark's own rule can hold these.
        let b =
            |f: &str| format!(r#"{{"message":"what's the weather in Osaka",{f}}}"#).into_bytes();
        for (what, fields, facts, off) in [
            ("no chip", r#""turnToolboxes":[]"#, Facts::default(), false),
            (
                "legacy chip off",
                r#""webChip":false"#,
                Facts::default(),
                true,
            ),
            ("mode off", r#""webMode":"off""#, Facts::default(), true),
            (
                "saved opt-out",
                r#""webMode":"auto""#,
                Facts {
                    user_off: true,
                    diary_enabled: false,
                    web_blocked: false,
                },
                true,
            ),
        ] {
            let user = format!("{USER}-explicit-{what}");
            let m = mark_with(&user, &b(fields), facts).unwrap_or_else(|| panic!("{what}: marked"));
            assert_eq!(m.chip_off(), off, "{what}");
            m.end();
        }
    }

    #[test]
    fn an_older_chip_off_is_off_even_for_web_wording() {
        for (what, fields) in [
            ("chip only", r#""webChip":false"#),
            ("odd mode", r#""webMode":"bogus","webChip":false"#),
            (
                "pick and chip off",
                r#""webChip":false,"turnToolboxes":["web-search"]"#,
            ),
        ] {
            let user = format!("{USER}-legacy-{what}");
            let b = format!(r#"{{"message":"what's the weather in Osaka",{fields}}}"#).into_bytes();
            let m = mark(&user, &b).unwrap_or_else(|| panic!("{what}: must be marked"));
            assert!(m.chip_off(), "{what}");
            assert!(refused(&user, "tavily_search").is_some(), "{what}");
            m.end();
        }
    }

    /// T2 N2: the carry reads the whole window; an unnamed tool result and any private result stop it.
    #[test]
    fn a_private_or_unnamed_tool_result_anywhere_in_the_window_stops_the_web_carry() {
        // The window opens with a message the rules call web wording, so only the tool results can stop the carry.
        let hist = |tools: &str| {
            format!(r#"{{"message":"and tomorrow?","webMode":"auto","history":[{{"role":"user","content":"what's the weather in Osaka"}},{tools}]}}"#).into_bytes()
        };
        let web = r#"{"role":"tool","name":"tavily_search","content":"x"}"#;
        let diary = r#"{"role":"tool","name":"diary_search","content":"x"}"#;
        let private = r#"{"role":"tool","name":"nc_list","content":"x"}"#;
        let unnamed = r#"{"role":"tool","tool_call_id":"c1","content":"x"}"#;
        assert!(
            mark(USER, &hist(web)).is_none(),
            "the control: a web result opens the carry"
        );
        for (what, tools) in [
            ("unnamed", unnamed.to_string()),
            ("diary", diary.to_string()),
            ("private then web", format!("{private},{web}")),
            ("web then private", format!("{web},{private}")),
            ("web then unnamed", format!("{web},{unnamed}")),
        ] {
            let user = format!("{USER}-carry-{what}");
            let m = mark(&user, &hist(&tools)).unwrap_or_else(|| panic!("{what}: must be marked"));
            m.end();
        }
    }

    /// T2 N3: a turn pick of the web box is On, but the saved opt-out beats it.
    #[test]
    fn a_turn_pick_is_on_and_the_saved_opt_out_beats_it() {
        let b = br#"{"message":"summarise this paragraph","turnToolboxes":["web-search"]}"#;
        assert!(mark(USER, b).is_none(), "a pick opens the web");
        let facts = Facts {
            user_off: true,
            diary_enabled: false,
            web_blocked: false,
        };
        let user = format!("{USER}-pick-off");
        let m = mark_with(&user, b, facts).expect("the saved opt-out beats a pick");
        assert!(m.chip_off());
        m.end();
    }

    /// L38 F8: `webMode` is the choice; an automatic turn is open only where the rules call for the web, and never
    /// in the Diary. An older client's chip OFF (no `webMode`) is still Off, as before (see the next test).
    #[test]
    fn the_web_mode_and_the_automatic_rule_decide_whether_a_node_turn_is_marked() {
        let weather = |fields: &str| {
            format!(r#"{{"message":"what's the weather in Osaka",{fields}}}"#).into_bytes()
        };
        let neutral = |fields: &str| {
            format!(r#"{{"message":"summarise this paragraph",{fields}}}"#).into_bytes()
        };
        // On, or an automatic turn the rules open: not marked, even with the older chip OFF riding along.
        assert!(mark(USER, &weather(r#""webMode":"on""#)).is_none());
        assert!(mark(USER, &weather(r#""webMode":"auto""#)).is_none());
        assert!(mark(USER, &weather(r#""webMode":"auto","webChip":false"#)).is_none());
        assert!(mark(USER, &neutral(r#""webMode":"on""#)).is_none());
        // A follow-up inherits the web from a recent message the rules opened.
        let follow = br#"{"message":"and tomorrow?","webMode":"auto","history":[{"role":"user","content":"what's the weather in Osaka"},{"role":"assistant","content":"Sunny."}]}"#;
        assert!(mark(USER, follow).is_none());
        // Off, and an automatic turn the rules do not open: marked.
        for (what, b) in [
            ("off", weather(r#""webMode":"off""#)),
            (
                "off beats chip ON",
                weather(r#""webMode":"off","webChip":true"#),
            ),
            ("rule no", neutral(r#""webMode":"auto""#)),
            ("no mode", neutral(r#""webChip":false"#)),
            ("chip off, web wording", weather(r#""webChip":false"#)),
        ] {
            let user = format!("{USER}-mode-{what}");
            let m = mark(&user, &b).unwrap_or_else(|| panic!("{what} should be marked"));
            assert!(refused(&user, "tavily_search").is_some(), "{what}");
            m.end();
        }
    }

    /// T2 H1: the Diary context is the real Diary (its own space or extras project) of an account that has the
    /// add-on on; a made-up `spaceId` that starts with "diary" is an ordinary turn.
    #[test]
    fn only_the_real_diary_of_an_account_with_the_add_on_closes_the_automatic_web() {
        let weather = |fields: &str| {
            format!(r#"{{"message":"what's the weather in Osaka","webMode":"auto",{fields}}}"#)
                .into_bytes()
        };
        let on = Facts {
            diary_enabled: true,
            ..Facts::default()
        };
        for (what, b) in [
            ("diary space", weather(r#""spaceId":"diary""#)),
            ("extras space", weather(r#""spaceId":"diary-extras""#)),
            (
                "extras project",
                weather(r#""projectId":"cowork-diary-extras""#),
            ),
        ] {
            let user = format!("{USER}-diary-{what}");
            let m = mark_with(&user, &b, on).unwrap_or_else(|| panic!("{what} is the Diary"));
            m.end();
            // Without the add-on it is not the Diary: the rules open the web.
            assert!(mark_with(&user, &b, Facts::default()).is_none(), "{what}");
        }
        for fake in ["diary-spoof", "diary-main", "diaryX", "diary "] {
            let b = weather(&format!(r#""spaceId":"{fake}""#));
            assert!(
                mark_with(USER, &b, on).is_none(),
                "a spaceId of {fake:?} is no Diary"
            );
        }
    }

    /// T2 H2: the saved opt-out counts, and an explicit Off is the turn the front refuses when it cannot enforce.
    #[test]
    fn the_saved_opt_out_and_an_explicit_off_are_what_the_front_refuses_when_it_cannot_enforce() {
        let weather = |fields: &str| {
            format!(r#"{{"message":"what's the weather in Osaka",{fields}}}"#).into_bytes()
        };
        // The saved opt-out closes an automatic web turn that the rules would open.
        assert!(mark(USER, &weather(r#""webMode":"auto""#)).is_none());
        let off = Facts {
            user_off: true,
            ..Facts::default()
        };
        let user = format!("{USER}-saved-off");
        let m = mark_with(&user, &weather(r#""webMode":"auto""#), off).expect("marked");
        assert!(
            m.chip_off(),
            "an explicit saved Off is refused when unenforceable"
        );
        assert!(refused(&user, "tavily_search").is_some());
        m.end();
        // webMode on still wins over the saved opt-out.
        assert!(mark_with(USER, &weather(r#""webMode":"on""#), off).is_none());
        // `webMode: "off"` alone (no chip) is an explicit Off.
        let user = format!("{USER}-mode-off");
        let m = mark(&user, &weather(r#""webMode":"off""#)).expect("marked");
        assert!(m.chip_off());
        m.end();
        // An automatic "no" is marked (third-party web tools refused) but is not an explicit Off.
        let user = format!("{USER}-auto-no");
        let m = mark(
            &user,
            br#"{"message":"summarise this paragraph","webMode":"auto"}"#,
        )
        .expect("marked");
        assert!(!m.chip_off());
        m.end();
    }

    /// T2 L2: a recent web search result keeps the web for a neutral follow-up; a private tool result stops it.
    #[test]
    fn a_follow_up_inherits_the_web_from_a_recent_web_tool_result_and_not_past_a_private_one() {
        let turn = |tool: &str| {
            format!(
                r#"{{"message":"and tomorrow?","webMode":"auto","history":[{{"role":"user","content":"Find that for me please."}},{{"role":"tool","name":"{tool}","content":"synthetic"}}]}}"#
            )
            .into_bytes()
        };
        assert!(mark(USER, &turn("tavily_search")).is_none());
        let user = format!("{USER}-tool-carry");
        let m = mark(&user, &turn("diary_search")).expect("a Diary result stops the carry");
        m.end();
        let m = mark(&user, &turn("some_directory_tool")).expect("an unknown tool stops the carry");
        m.end();
    }

    #[test]
    fn chip_on_is_never_marked() {
        assert!(mark(USER, &body(r#""webChip":true"#)).is_none());
        // An older client with no `webChip` says ON by picking the web search box.
        assert!(mark(USER, &body(r#""turnToolboxes":["web-search"]"#)).is_none());
    }

    #[test]
    fn a_missing_chip_without_the_pick_is_off() {
        let user = format!("{USER}-missing");
        let m = mark(&user, &body(r#""turnToolboxes":[]"#)).expect("marked");
        assert!(!m.chip_off(), "not an explicit OFF");
        assert!(refused(&user, "tavily_search").is_some());
        m.end();
    }

    #[test]
    fn an_at_mention_keeps_only_its_own_box() {
        let user = format!("{USER}-mention");
        let m = mark(
            &user,
            br#"{"message":"QA use @tavily_crawl on the site","webChip":false}"#,
        )
        .expect("web search is still off");
        assert_eq!(refused(&user, "tavily_crawl"), None);
        assert_eq!(refused(&user, "tavily_map"), None);
        assert!(refused(&user, "tavily_search").is_some());
        m.end();
        // Both curated boxes mentioned: they run, but another server's web tools are still off (#972).
        let m = mark(
            &user,
            br#"{"message":"@web-search and @web-crawl","webChip":false}"#,
        )
        .expect("still marked for other servers' web tools");
        assert_eq!(refused(&user, "tavily_search"), None);
        assert_eq!(refused(&user, "tavily_crawl"), None);
        assert!(refused(&user, "fetch_url").is_some());
        m.end();
    }

    #[test]
    fn the_web_tool_list_names_no_curated_tool_outside_the_web_boxes() {
        // noevia-rs#972: the maintained list must not take a Nextcloud, Diary or project tool off a chip-OFF turn.
        for b in BOXES.iter() {
            let id = b.get("id").as_str().unwrap_or_default();
            if chat_prepare::tools_mode::WEB_EGRESS_BOXES.contains(&id) {
                continue;
            }
            if let JValue::Arr(tools) = b.get("tools") {
                for name in tools.iter().filter_map(JValue::as_str) {
                    assert!(
                        !chat_prepare::tools_mode::is_web_egress_tool(name),
                        "{id}: {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_call_with_no_account_is_refused_while_any_turn_is_marked() {
        let user = format!("{USER}-anyone");
        let m = mark(&user, &body(r#""webChip":false"#)).expect("marked");
        assert!(refused("", "tavily_search").is_some());
        assert_eq!(refused("", "project_search"), None);
        m.end();
    }

    #[tokio::test]
    async fn an_answer_read_to_its_end_clears_the_mark_at_once() {
        let user = format!("{USER}-held");
        let m = mark(&user, &body(r#""webChip":false"#));
        let res = hold(Response::new(Body::from("{}\n")), m, begin(&user));
        assert!(refused(&user, "tavily_search").is_some(), "held");
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"{}\n");
        assert_eq!(refused(&user, "tavily_search"), None, "ended with the body");
    }

    #[tokio::test]
    async fn a_known_length_answer_ends_with_its_last_frame() {
        let user = format!("{USER}-length");
        let res = hold(
            Response::new(Body::from("{\"ok\":true}")),
            mark(&user, &body(r#""webChip":false"#)),
            begin(&user),
        );
        let mut body = res.into_body();
        let first = body.frame().await.unwrap().unwrap();
        assert_eq!(
            first.into_data().unwrap(),
            Bytes::from_static(b"{\"ok\":true}")
        );
        // Hyper stops at the length and drops the body without asking for more.
        assert!(http_body::Body::is_end_stream(&body));
        drop(body);
        assert_eq!(refused(&user, "tavily_search"), None, "ended, not kept");
    }

    #[tokio::test]
    async fn an_answer_dropped_before_its_end_keeps_the_mark() {
        let user = format!("{USER}-left");
        let (mut tx, rx) = http_body_util::channel::Channel::<Bytes, axum::Error>::new(1);
        let m = mark(&user, &body(r#""webChip":false"#));
        let res = hold(Response::new(Body::new(rx)), m, begin(&user));
        tx.send_data(Bytes::from_static(b"{}\n")).await.unwrap();
        let mut body = res.into_body();
        let first = body.frame().await.unwrap().unwrap();
        assert_eq!(first.into_data().unwrap(), Bytes::from_static(b"{}\n"));
        // The client goes away mid-answer: core may still have a call on its way.
        drop(body);
        assert!(
            refused(&user, "tavily_search").is_some(),
            "kept for the grace"
        );
        // A mark dropped before the relay answered (the client left first) is kept too.
        let early = format!("{USER}-early");
        drop(mark(&early, &body_bytes()));
        assert!(refused(&early, "tavily_search").is_some());
    }

    fn body_bytes() -> Vec<u8> {
        body(r#""webChip":false"#)
    }

    #[tokio::test]
    async fn a_marked_answer_shows_no_web_box_in_its_scope() {
        let user = format!("{USER}-scope");
        let scope = r#"{"type":"tools_scope","text":"Core tools, Web search, Web crawl","boxes":[{"id":"core","label":"Core tools","inApp":true},{"id":"web-search","label":"Web search","inApp":false},{"id":"web-crawl","label":"Web crawl","inApp":false}]}"#;
        let only_web = r#"{"type":"tools_scope","text":"Web search","boxes":[{"id":"web-search","label":"Web search","inApp":false}]}"#;
        let (mut tx, rx) = http_body_util::channel::Channel::<Bytes, axum::Error>::new(8);
        let mut res = Response::new(Body::new(rx));
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            "application/x-ndjson".parse().unwrap(),
        );
        let res = hold(res, mark(&user, &body(r#""webChip":false"#)), begin(&user));
        // A line split across frames, a scope with nothing left, and an unrelated line.
        let all = format!(
            "{{\"type\":\"status\",\"text\":\"qa\"}}\n{scope}\n{only_web}\n{{\"type\":\"done\"}}"
        );
        let (a, b) = all.split_at(60);
        let (a, b) = (a.to_owned(), b.to_owned());
        tokio::spawn(async move {
            tx.send_data(Bytes::from(a)).await.unwrap();
            tx.send_data(Bytes::from(b)).await.unwrap();
        });
        let out = res.into_body().collect().await.unwrap().to_bytes();
        let out = std::str::from_utf8(&out).unwrap();
        assert_eq!(
            out,
            "{\"type\":\"status\",\"text\":\"qa\"}\n{\"type\":\"tools_scope\",\"text\":\"Core tools\",\"boxes\":[{\"id\":\"core\",\"label\":\"Core tools\",\"inApp\":true}]}\n{\"type\":\"done\"}"
        );
        assert_eq!(refused(&user, "tavily_search"), None, "ended");
    }

    #[test]
    fn the_manifest_names_the_web_boxes_tools() {
        assert!(offers("web-search", "tavily_search"));
        assert!(offers("web-crawl", "tavily_crawl"));
        assert!(!offers("web-search", "tavily_crawl"));
    }

    /// `lines` as core's NDJSON answer of `turn`, relayed.
    async fn relayed(lines: &[&str], turn: Relayed) -> String {
        let mut res = Response::new(Body::from(lines.join("\n")));
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            "application/x-ndjson".parse().unwrap(),
        );
        let out = hold(res, None, turn)
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        String::from_utf8(out.to_vec()).unwrap()
    }

    /// noevia-rs#976: a relayed answer (marked or not) gets `public: true` on a public tool's result only.
    #[tokio::test]
    async fn a_relayed_public_tool_result_is_marked_public() {
        let user = "qa-976-public-user";
        let turn = begin(user);
        for name in ["tavily_search", "tavily_crawl", "read_project_file"] {
            ran(
                user,
                name,
                if name == "read_project_file" {
                    "noevia"
                } else {
                    "tavily"
                },
                false,
            );
        }
        let lines = [
            r#"{"type":"tool_result","index":0,"name":"tavily_search","text":"{\"results\":[]}"}"#,
            r#"{"type":"tool_result","index":1,"name":"tavily_search","text":"x","public":true}"#,
            r#"{"type":"tool_result","index":2,"name":"tavily_search","text":"x","applied":true}"#,
            r#"{"type":"tool_result","index":3,"name":"tavily_crawl","text":"x"}"#,
            r#"{"type":"tool_result","index":4,"name":"read_project_file","text":"x"}"#,
            r#"{"type":"done"}"#,
        ];
        let out = relayed(&lines, turn).await;
        let out: Vec<&str> = out.lines().collect();
        assert_eq!(
            out[0],
            r#"{"type":"tool_result","index":0,"name":"tavily_search","text":"{\"results\":[]}","public":true}"#
        );
        assert_eq!(
            out[1..],
            lines[1..],
            "already public, an applied write, not a search box, the core reader"
        );
        // Not NDJSON and not marked: the answer as it is.
        let plain = hold(Response::new(Body::from("{}")), None, begin(user));
        assert!(plain.headers().get(header::CONTENT_TYPE).is_none());
    }

    /// noevia-rs#983 (privacy): public goes by where the tool ran, never by its name alone.
    #[tokio::test]
    async fn a_clashing_tool_name_of_another_server_is_not_marked_public() {
        let line =
            r#"{"type":"tool_result","index":0,"name":"tavily_search","text":"QA private note"}"#;
        // A server the person added (a directory server), even one named like the curated one.
        let user = "qa-983-directory-user";
        let turn = begin(user);
        ran(user, "tavily_search", "tavily", true);
        assert_eq!(relayed(&[line], turn).await, line);
        // Another configured server offering a tool of that name.
        let user = "qa-983-other-server-user";
        let turn = begin(user);
        ran(user, "tavily_search", "qa-notes", false);
        assert_eq!(relayed(&[line], turn).await, line);
        // One run on the public server and one on another: not marked (fail closed).
        let user = "qa-983-mixed-user";
        let turn = begin(user);
        ran(user, "tavily_search", "tavily", false);
        ran(user, "tavily_search", "qa-notes", false);
        assert_eq!(relayed(&[line], turn).await, line);
        // Not run by this front at all (core ran it itself): not marked.
        let user = "qa-983-unseen-user";
        let turn = begin(user);
        assert_eq!(relayed(&[line], turn).await, line);
        // A run of an earlier turn is forgotten when the next begins.
        let user = "qa-983-earlier-turn-user";
        ran(user, "tavily_search", "tavily", false);
        let turn = begin(user);
        assert_eq!(relayed(&[line], turn).await, line);
        // The public server's run: marked.
        let turn = begin(user);
        ran(user, "tavily_search", "tavily", false);
        assert!(relayed(&[line], turn).await.ends_with(r#","public":true}"#));
        // Two turns at once: the first must not take the second's public run for its own private one.
        let user = "qa-983-overlap-user";
        let first = begin(user);
        ran(user, "tavily_search", "qa-notes", false);
        let second = begin(user);
        ran(user, "tavily_search", "tavily", false);
        assert_eq!(relayed(&[line], first).await, line);
        assert!(relayed(&[line], second)
            .await
            .ends_with(r#","public":true}"#));
    }

    /// noevia-rs#983 F4: a result whose text is one JSON string is marked like any other and its text kept as it is; a
    /// line that is a bare JSON string is no event and passes through.
    #[tokio::test]
    async fn a_bare_json_string_result_is_marked_and_kept() {
        let user = "qa-983-bare-string-user";
        let turn = begin(user);
        ran(user, "tavily_search", "tavily", false);
        let result = r#"{"type":"tool_result","index":0,"name":"tavily_search","text":"\"QA \\u00e9 \\ud83d\\ude00\""}"#;
        let bare = r#""tool_result""#;
        let out = relayed(&[result, bare], turn).await;
        let out: Vec<&str> = out.lines().collect();
        assert_eq!(
            out[0],
            format!("{}{}", &result[..result.len() - 1], r#","public":true}"#)
        );
        assert_eq!(out[1], bare);
    }

    fn ndjson(lines: &[String]) -> Response<Body> {
        let mut res = Response::new(Body::from(lines.join("\n")));
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            "application/x-ndjson".parse().unwrap(),
        );
        res
    }

    async fn events(res: Response<Body>) -> Vec<JValue> {
        let out = res.into_body().collect().await.unwrap().to_bytes();
        std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|l| wtf16::parse(l).unwrap())
            .collect()
    }

    fn result(index: u32, name: &str, text: &str) -> String {
        wtf16::stringify(&JValue::obj([
            ("type", JValue::from("tool_result".to_owned())),
            ("index", JValue::from(index)),
            ("name", JValue::from(name.to_owned())),
            ("text", JValue::from(text.to_owned())),
        ]))
        .unwrap()
    }

    /// noevia-rs#989: on a chip-OFF turn the refused web call's `tool_result` says `notRun` and why; no other
    /// result does, and a chip-ON (unmarked) turn's results never do.
    #[tokio::test]
    async fn a_chip_off_refusal_is_marked_not_run_for_the_web_chip() {
        let user = format!("{USER}-989");
        let m = mark(&user, &body(r#""webChip":false"#)).expect("marked");
        let text = refused(&user, "tavily_search").expect("refused");
        let lines = vec![
            result(0, "tavily_search", &text),
            result(1, "tavily_search", "{\"results\":[]}"),
            result(2, "read_project_file", "x"),
        ];
        let out = events(hold(ndjson(&lines), Some(m), begin(&user))).await;
        assert_eq!(out[0].get("notRun"), &JValue::Bool(true));
        assert_eq!(out[0].get("reason").as_str(), Some("webOff"));
        assert_eq!(out[0].get("text").as_str(), Some(text.as_str()));
        for (i, e) in out.iter().enumerate().skip(1) {
            assert_eq!(e.get("notRun"), &JValue::Undefined, "{i}");
            assert_eq!(e.get("reason"), &JValue::Undefined, "{i}");
        }
        // Chip ON: the turn is not marked, so nothing is added (the same text included).
        let out = events(hold(ndjson(&lines), None, begin(&user))).await;
        for (i, e) in out.iter().enumerate() {
            assert_eq!(e.get("notRun"), &JValue::Undefined, "{i}");
            assert_eq!(e.get("reason"), &JValue::Undefined, "{i}");
        }
    }

    /// noevia-rs#975: a sweeper thread that cannot start must never let a mark go early (the guard would fail
    /// open); the mark is kept until its deadline and goes then.
    #[test]
    fn a_mark_whose_sweeper_cannot_start_is_kept_until_its_deadline() {
        use std::sync::atomic::AtomicUsize;
        static TRIED: AtomicUsize = AtomicUsize::new(0);
        fn no_thread(_: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
            TRIED.fetch_add(1, Ordering::SeqCst);
            Err(std::io::Error::other("qa-975: no thread"))
        }
        let user = format!("{USER}-975-nothread");
        let m = mark(&user, &body_bytes()).expect("marked");
        let id = m.id;
        std::mem::forget(m);
        let now = Instant::now();
        let until = now + GRACE;
        let started = AtomicBool::new(false);
        linger(id, until, &started, no_thread);
        assert_eq!(TRIED.load(Ordering::SeqCst), 1, "the failure was injected");
        assert!(!started.load(Ordering::SeqCst), "the next drop tries again");
        assert!(
            refused_at(&user, "tavily_search", now).is_some(),
            "kept, not removed early"
        );
        assert!(refused_at(&user, "tavily_search", until - Duration::from_millis(1)).is_some());
        assert_eq!(
            refused_at(&user, "tavily_search", until),
            None,
            "gone at its deadline"
        );
        turns().remove(&id);
    }

    /// noevia-rs#975: dropped marks go at their own deadlines, and one sweeper serves them all.
    #[test]
    fn dropped_marks_expire_at_their_deadlines_with_one_sweeper() {
        use std::sync::atomic::AtomicUsize;
        static STARTS: AtomicUsize = AtomicUsize::new(0);
        fn counted(_: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
            STARTS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        let user = format!("{USER}-975-expiry");
        let (a, b) = (
            mark(&user, &body_bytes()).expect("marked"),
            mark(&user, &body_bytes()).expect("marked"),
        );
        let ids = [a.id, b.id];
        std::mem::forget(a);
        std::mem::forget(b);
        let now = Instant::now();
        let started = AtomicBool::new(false);
        linger(ids[0], now + GRACE, &started, counted);
        linger(ids[1], now + 2 * GRACE, &started, counted);
        assert_eq!(
            STARTS.load(Ordering::SeqCst),
            1,
            "one sweeper, started once"
        );
        assert!(refused_at(&user, "tavily_search", now).is_some());
        assert!(
            refused_at(&user, "tavily_search", now + GRACE).is_some(),
            "the later mark is still kept"
        );
        assert_eq!(
            refused_at(&user, "tavily_search", now + 2 * GRACE),
            None,
            "both gone"
        );
        for id in ids {
            turns().remove(&id);
        }
    }

    /// noevia-rs#975: the sweeper takes out only marks past their deadline; a held mark has none.
    #[test]
    fn the_sweep_takes_out_only_marks_past_their_deadline() {
        let now = Instant::now();
        let turn = |until| Turn {
            user: USER.to_owned(),
            off: vec!["web-search"],
            mentioned: Vec::new(),
            until,
        };
        let mut map = HashMap::from([
            (0, turn(None)),
            (1, turn(Some(now))),
            (2, turn(Some(now + GRACE))),
        ]);
        sweep(&mut map, now);
        let mut left: Vec<u64> = map.keys().copied().collect();
        left.sort_unstable();
        assert_eq!(left, [0, 2]);
        sweep(&mut map, now + GRACE);
        assert_eq!(
            map.keys().copied().collect::<Vec<_>>(),
            [0],
            "held marks stay"
        );
    }

    #[test]
    fn a_body_that_is_not_an_object_is_not_marked() {
        assert!(mark(USER, b"[1]").is_none());
        assert!(mark(USER, b"\xff").is_none());
    }
    #[test]
    fn refusal_text_never_mentions_web_chip_and_points_to_tools_sheet_3992() {
        let user = format!("{USER}-3992-copy");
        let m = mark(&user, &body(r#""webMode":"off""#)).expect("marked");
        let text = refused(&user, "tavily_search").expect("refused");
        assert!(
            !text.to_ascii_lowercase().contains("web chip"),
            "refusal must not mention removed Web chip: {text}"
        );
        assert!(
            text.contains("Tools sheet"),
            "refusal must point to the Tools sheet: {text}"
        );
        assert!(
            !UNENFORCEABLE.to_ascii_lowercase().contains("web chip")
                && UNENFORCEABLE.contains("Tools sheet"),
            "UNENFORCEABLE must point to the Tools sheet: {UNENFORCEABLE}"
        );
        m.end();
    }

    #[test]
    fn web_mode_on_auto_off_on_relayed_path_without_web_chip_3992() {
        let user = format!("{USER}-3992-modes");
        // webMode: "on" with no webChip allows tavily_search and tavily_extract on neutral prompts.
        assert!(
            mark(&user, &body(r#""webMode":"on""#)).is_none(),
            "webMode on with no webChip must not be marked"
        );
        // webMode: "auto" with stray webChip: true on neutral prompt stays closed on Node.
        let stray = mark(&user, &body(r#""webMode":"auto","webChip":true"#))
            .expect("webMode auto ignores stray webChip: true");
        assert!(refused(&user, "tavily_search").is_some());
        assert!(refused(&user, "tavily_extract").is_some());
        stray.end();
        // webMode: "off" with stray webChip: true refuses even on web wording.
        let off = mark(
            &user,
            br#"{"message":"What is the latest Rust release?","webMode":"off","webChip":true}"#,
        )
        .expect("webMode off marked");
        assert!(off.chip_off());
        assert!(refused(&user, "tavily_search").is_some());
        assert!(refused(&user, "tavily_extract").is_some());
        off.end();
    }

    #[test]
    fn account_web_blocked_wins_over_web_mode_on_and_at_mentions_3992() {
        let user = format!("{USER}-3992-blocked");
        let facts = Facts {
            web_blocked: true,
            ..Facts::default()
        };
        let m = mark_with(
            &user,
            br#"{"message":"@web-search @tavily_search latest Rust release","webMode":"on","webChip":true}"#,
            facts,
        )
        .expect("account web block must mark even with webMode on and @ mention");
        assert!(
            m.chip_off(),
            "account block must fail closed when unenforceable"
        );
        for tool in ["tavily_search", "tavily_extract", "tavily_research"] {
            let text = refused(&user, tool).expect("refused");
            assert!(
                text.contains("not allowed for this account"),
                "{tool}: {text}"
            );
            assert!(!text.to_ascii_lowercase().contains("web chip"));
        }
        m.end();
    }
}
