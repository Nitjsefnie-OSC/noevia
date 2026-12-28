//! Track R8 end to end: `POST /api/chat` through a real front whose executor switch is `native`, against
//! the recorded Node turns (`crates/chat-turn/tests/fixtures/node-turns.v1.json`). A fake Core on a local
//! port answers the turn with the recorded hand-off (`handoff.raw`, its `prepared` frame pointed at a fake
//! engine), the loopback bridges and the admission latch from the recording; the fake engine answers each
//! round with the recorded bytes. The client's SSE frames, the engine request bodies, the approval cards,
//! the tool runs and the account's state files must be the recording's.
//!
//! What is the front's own and not stubbed: the tool policy (the account's `tool_policies` rows, set
//! from the case's `input.policy`), the tombstones, the transcript (seeded with the turn's user message,
//! as core's preparation leaves it), the state and partial files, the lease's lifetime.
//! What the stubs answer, from the case's `stubs`: the card's question opened and its answer (this test's
//! [`Approvals`]), the chat-wide grant and its redeem (core's grant and execute bridges, D17), the template
//! tools gate and the engine-busy signal (core's bridges).
//!
//! The rewrite before comparing, applied to what the front produced (the recording ran on a fixed clock,
//! counted uuids and user `qa-user`; the front runs on the real ones). Nothing else is rewritten:
//! - a number under `updatedAt`, `observedAt`, `compactedAt`, `savedAt` or `startedAt` that lies inside
//!   this case's run reads as the recording's fixed instant;
//! - a number under `timeToFirstToken` or `elapsedMs` below a minute reads as 0;
//! - a saved reply's `warning` and `stats.firstTokenSeconds` are taken off: Node kept neither (noevia#4498; asserted in
//!   chat-turn's tests/record_notes_4498.rs);
//! - the signed-in user's id reads as `qa-user`;
//! - a uuid v4 string, bare or after `ap-` or `gate-`, reads as `<uuid>` (on both sides), and a `gate-` uuid
//!   inside an engine request body is numbered by first appearance (`gate-<1>`).
//!
//! Synthetic data only; local ports only; no model runs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use bytes::Bytes;
use chat_turn::js;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use js_json::{wtf16, JValue};
use noevia_server::chat_native::{Approvals, CardAnswer};
use noevia_server::config::Config;
use noevia_server::serve::{serve, Limits};
use server_store::rusqlite::Connection;
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

const FIXTURE: &str = include_str!("../../../crates/chat-turn/tests/fixtures/node-turns.v1.json");
const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const POLICIES: &str = "CREATE TABLE IF NOT EXISTS tool_policies(user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, tool TEXT NOT NULL, mode TEXT NOT NULL CHECK(mode IN ('allow','ask','block')), updated_at INTEGER NOT NULL, PRIMARY KEY(user_id, tool))";
const CODE: &str = "synthetic-chat-native-code";
const ORIGIN: &str = "http://127.0.0.1:18021";
const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";
const START: &str = "0123456789abcdef0123456789abcdef";
const FIXED_NOW: f64 = 1_794_571_200_000.0;
const LEASE: &str = "qalease1";
const LEASE_PATH: &str = "/internal/inference-admission/lease/";
/// How long the client keeps reading after the recording says it leaves: what the front sends before it
/// sees the client go is still the client's.
const QUIET: Duration = Duration::from_millis(300);

/// Recorded prepared cases this test does not run, and why. Every other recorded prepared case runs.
const SKIPPED: &[(&str, &str)] = &[
    (
        "engine_unreachable",
        "`throws` carries Node's own transport error text (connect ECONNREFUSED qa-engine.invalid); a refused local socket gives the front's HTTP client's wording, which the event quotes",
    ),
    (
        "edit_allowed_by_policy",
        "a write tool's stored policy is only ever ask or block (tool-policy.cjs mode, policy_leaves::mode): the recorder's stub allows a write to exercise chat.cjs's allow branch, which the crate replay covers",
    ),
    (
        "edit_allow_then_ask",
        "the same: a write is never allowed by the account's policy, so its change to ask cannot happen; the crate replay covers the branch",
    ),
    (
        "deleted_chat_read",
        "a named difference (noevia#2977): the recorded turn of a deleted chat ran on and was cleaned up after it; it now ends before it asks the engine (chat_native.rs deleting_a_chat_stops_its_running_turn_and_the_engine)",
    ),
];

type UpBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

/// The sending half of a [`sent_body`]. Dropped, it ends the body.
struct BodySender(tokio::sync::mpsc::Sender<Bytes>);

impl BodySender {
    async fn send_data(
        &mut self,
        data: Bytes,
    ) -> Result<(), tokio::sync::mpsc::error::SendError<Bytes>> {
        self.0.send(data).await
    }
}

struct SentBody(tokio::sync::mpsc::Receiver<Bytes>);

impl http_body::Body for SentBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        self.0
            .poll_recv(cx)
            .map(|got| got.map(|b| Ok(http_body::Frame::data(b))))
    }
}

/// A body fed by hand, which ends only after everything sent was read. http-body-util's `Channel` (0.1.5) looks for data
/// and then, separately, whether its sender is gone: sent and dropped between the two looks, the data is lost and the
/// body reads as ended. The engine's reply was then empty, and the turn rightly asked once more (#4772).
fn sent_body(buffer: usize) -> (BodySender, SentBody) {
    let (tx, rx) = tokio::sync::mpsc::channel(buffer);
    (BodySender(tx), SentBody(rx))
}

fn full(status: u16, ctype: &str, text: String) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .header("content-type", ctype)
        .body(Full::new(Bytes::from(text)).map_err(|e| match e {}).boxed())
        .unwrap()
}

fn json(status: u16, v: &JValue) -> Response<UpBody> {
    full(status, "application/json", js::stringify(v))
}

fn empty(status: u16) -> Response<UpBody> {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()).map_err(|e| match e {}).boxed())
        .unwrap()
}

fn arr(v: &JValue) -> Vec<JValue> {
    match v {
        JValue::Arr(a) => a.clone(),
        _ => Vec::new(),
    }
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

/// The client going away, as the recording has it: `leave` is fired by the fake that reaches the
/// recorded leaving point, `gone` once the client's connection is closed.
#[derive(Default)]
struct Leaving {
    leave: Notify,
    gone: Notify,
    is_gone: AtomicBool,
    /// noevia-rs#918: what `POST /api/chat/stop` answered (status, stopped) when the client stopped as it left.
    stop_answer: Mutex<Option<(u16, bool)>>,
    /// noevia-rs#1034: the fake Core holds the turn here until the client has gone: `arrived` once it does.
    arrived: Notify,
}

impl Leaving {
    async fn wait_gone(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while !self.is_gone.load(Ordering::SeqCst) {
            if tokio::time::timeout_at(deadline, self.gone.notified())
                .await
                .is_err()
            {
                return;
            }
        }
        // The front notices the closed socket a moment later.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// What the fakes answer for the case under test, and what they saw.
struct Script {
    case: JValue,
    engine: String,
    started: f64,
    user: String,
    data: PathBuf,
    loaded: bool,
    round: usize,
    bridge: Vec<JValue>,
    /// The stubs the fakes answer (see the module doc); the rest of `stubs` is the front's own.
    stubs: Vec<JValue>,
    /// "METHOD path" of every call to the fake Core.
    calls: Vec<String>,
    /// Contract breaks seen by the fakes (a fake answering in a server task cannot fail the test).
    errors: Vec<String>,
    handoff_header: Option<String>,
    engine_bodies: Vec<String>,
    engine_leases: Vec<Option<String>>,
    asked: Vec<JValue>,
    executions: Vec<String>,
    /// The ids of the model leases asked for (PUT with a `model`).
    model_leases: Vec<String>,
    /// Set: the turn answers one line and then nothing; the flag is raised when the front drops it.
    quiet: Option<Arc<AtomicBool>>,
    /// Engine streams held open by a `stall` or `leave`.
    held: Vec<BodySender>,
    leaving: Arc<Leaving>,
    /// Run once, by the fake Core, while it answers the next target check (a change in the chat during the
    /// gate's own awaits, after a card was approved).
    on_target: Option<Box<dyn FnOnce() + Send>>,
    /// noevia-rs#566: the token handed off in `chat.turnFence` (`None`: an older core, which hands off none).
    turn_fence: Option<String>,
    /// Run once, by the fake Core, while it answers the next execute call (after every check the front made).
    on_execute: Option<OnExecute>,
    /// Set: core's turn fence for the chat is closed (a newer turn started there), as turn-fence.cjs answers.
    fence_closed: bool,
    /// The `turnFence` of every execute call.
    fenced: Vec<JValue>,
    /// The chats core's revoke bridge was asked to revoke (Node's revokeChatGrant).
    revokes: Vec<String>,
    /// Set: core's revoke bridge fails, so the front revokes at its own registry instead.
    revoke_fails: bool,
    /// Set: the reasoner's engine call answers 500, so the front hands on the raw result (#740).
    condense_fails: bool,
    /// The framing reasoner's engine calls (#740; the front's own reasoner, chat_framing_native.rs).
    reasoned: usize,
    /// Track R16: the events core's diary-journal op was fed, in order, and whether it was finished.
    journal: Vec<JValue>,
    journal_finished: bool,
    /// noevia#2805: the chat's partial file as a `probePartial` chunk read it mid-reply (`null`: none).
    partials: Vec<JValue>,
}

/// A change the fake Core makes while it answers an execute call ([`Script::on_execute`]).
type OnExecute = Box<dyn FnOnce(&mut Script) + Send>;

impl Default for Script {
    fn default() -> Self {
        Script {
            case: JValue::Null,
            engine: String::new(),
            started: 0.0,
            user: String::new(),
            data: PathBuf::new(),
            loaded: false,
            round: 0,
            bridge: Vec::new(),
            stubs: Vec::new(),
            calls: Vec::new(),
            errors: Vec::new(),
            handoff_header: None,
            engine_bodies: Vec::new(),
            engine_leases: Vec::new(),
            asked: Vec::new(),
            executions: Vec::new(),
            model_leases: Vec::new(),
            quiet: None,
            held: Vec::new(),
            leaving: Arc::default(),
            on_target: None,
            turn_fence: None,
            on_execute: None,
            fence_closed: false,
            fenced: Vec::new(),
            revokes: Vec::new(),
            revoke_fails: false,
            condense_fails: false,
            reasoned: 0,
            journal: Vec::new(),
            journal_finished: false,
            partials: Vec::new(),
        }
    }
}

type Shared = Arc<Mutex<Script>>;

/// How many of the recorded engine requests core made before the hand-off.
fn pre_cut_requests(case: &JValue) -> usize {
    case.get("handoff")
        .get("requests")
        .as_num()
        .map_or(0, |n| n as usize)
}

/// Every model lease the turn took was given back (a DELETE of its id).
fn model_lease_released(sc: &Script) -> bool {
    !sc.model_leases.is_empty()
        && sc.model_leases.iter().all(|id| {
            let gone = format!("DELETE {LEASE_PATH}{id}");
            sc.calls.iter().any(|c| c == &gone)
        })
}

/// The handle the fake core's grant bridge gives (one per case is enough: each is redeemed at once).
const GRANT_HANDLE: &str = "0123456789abcdef0123456789abcdef";
/// noevia-rs#566: the newest-turn token the fake Core hands off in `chat.turnFence` (core turn-fence.cjs).
const TURN_FENCE: &str = "fedcba9876543210fedcba9876543210";
/// What core's executor answers for a write its closed fence refused (tool-write-fence.cjs).
const FENCE_REFUSAL: &str =
    "ERROR: The permission changed before the write was sent; tool was not run. Ask again.";

fn ok_granted(granted: bool) -> Response<UpBody> {
    json(
        200,
        &if granted {
            js::obj([
                ("granted", JValue::Bool(true)),
                ("handle", js::s(GRANT_HANDLE)),
            ])
        } else {
            js::obj([("granted", JValue::Bool(false))])
        },
    )
}

/// Recorded cases also run against the front's own approval registry, and the answer the client gives
/// each card through the public decision route.
const REGISTRY_CASES: &[(&str, &str)] = &[
    ("tool_approved", "approve"),
    ("tool_declined", "deny"),
    ("edit_approved", "approve_all"),
    // The client leaves when the card shows: the question stays open (#2936); declined from another tab, nothing runs, the
    // reply says that it was declined (#2968; Node recorded it as interrupted), and a second answer finds nothing.
    ("approval_left", "leave"),
    // #2936, #2490: approved from another tab after the client left, the one call runs and is kept.
    ("approval_left", "leave_approve"),
    // #2936: the same text sent again in that chat after the client left: the old card's late approval runs nothing.
    ("approval_left", "leave_resent"),
    // noevia#2954: the same, but sent while the approved call's own target check is still being answered.
    ("approval_left", "leave_raced"),
    // noevia-rs#566: the same, but sent while the approved call is in flight to core (after every check here):
    // core's turn fence refuses it at the outbound write; nothing is written, the call is recorded as not run.
    ("approval_left", "leave_inflight"),
    // noevia-rs#566: an older core that hands off no turn fence: the late approval runs nothing.
    ("approval_left", "leave_unfenced"),
    // The turn started before its own message was saved, so it never knew its place in the chat: no card stays open for a yes
    // that would run nothing, and the reply says that nothing was changed.
    ("approval_left", "leave_unplaced"),
    // #2446: approve_all on the coworker page save's once card approves that call only, no grant is stored.
    ("page_save_approved", "approve_all"),
];

/// Recorded cases also run with core's revoke bridge failing.
const REVOKE_FAILS: &[&str] = &["grant_redeem_refused"];

/// Recorded cases whose reasoner skipped, also run with core's condense op failing (500): the raw result goes on.
const CONDENSE_FAILS: &[&str] = &["reasoner_bad_packet"];

/// The stubs this test's fakes answer.
const ANSWERED: &[&str] = &[
    "chatWideApproved",
    "openApproval",
    "awaitApproval",
    "redeemChatGrant",
    "allowsTools",
    "inferenceBusy",
    "supervise",
    "condense",
];

impl Script {
    /// The next recorded stub `op`, or a contract break.
    fn stub(&mut self, op: &str) -> Option<JValue> {
        match self
            .stubs
            .iter()
            .position(|s| s.get("op").as_str() == Some(op))
        {
            Some(at) => Some(self.stubs.remove(at)),
            None => {
                self.errors
                    .push(format!("{op} asked more often than Node asked it"));
                None
            }
        }
    }
}

async fn listen<F, Fut>(f: F) -> SocketAddr
where
    F: Fn(Request<Incoming>) -> Fut + Send + Sync + Clone + 'static,
    Fut: std::future::Future<Output = Result<Response<UpBody>, std::io::Error>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let f = f.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |r| f.clone()(r));
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    addr
}

async fn read_req(req: Request<Incoming>) -> (String, String, HashMap<String, String>, String) {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let headers = req
        .headers()
        .iter()
        .map(|(k, v)| {
            (
                k.to_string(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let body = req
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    (
        method,
        path,
        headers,
        String::from_utf8_lossy(&body).into_owned(),
    )
}

/// The hand-off on the front's NDJSON wire (chat port S7, core rust-chat-wire.cjs: `JSON.stringify(event)`
/// and a line break where the recording's event stream has `data: <same>` and a blank line): the recorded
/// lines, the `prepared` one pointed at the fake engine and started now.
fn handoff(sc: &Script) -> Response<UpBody> {
    let mut lines: Vec<String> = arr(sc.case.get("handoff").get("raw"))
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
    let last = lines.pop().unwrap();
    let mut prepared = wtf16::parse(last.trim_end()).unwrap();
    js::set(&mut prepared, "upstreamUrl", js::s(sc.engine.clone()));
    js::set(&mut prepared, "startedAt", js::n(sc.started));
    if let Some(token) = &sc.turn_fence {
        let mut chat = prepared.get("chat").clone();
        js::set(&mut chat, "turnFence", js::s(token.clone()));
        js::set(&mut prepared, "chat", chat);
    }
    lines.push(format!("{}\n", js::stringify(&prepared)));
    let (mut tx, b) = sent_body(64);
    tokio::spawn(async move {
        for l in lines {
            if tx.send_data(Bytes::from(l)).await.is_err() {
                return;
            }
        }
    });
    Response::builder()
        .status(200)
        .header("content-type", "application/x-ndjson")
        .header("cache-control", "no-store")
        .body(b.boxed())
        .unwrap()
}

/// A turn answer that sends one line and then waits forever; dropping it raises `dropped`.
struct Quiet {
    first: Option<Bytes>,
    dropped: Arc<AtomicBool>,
}

impl http_body::Body for Quiet {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        match self.first.take() {
            Some(b) => std::task::Poll::Ready(Some(Ok(http_body::Frame::data(b)))),
            None => std::task::Poll::Pending,
        }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

/// Review B1: a client that leaves while core prepares and writes nothing ends core's turn at once (its
/// stream is dropped, as the relay of a Node turn drops it), not at core's next line.
async fn a_client_leaving_while_core_is_quiet_ends_cores_stream(
    case: &JValue,
) -> Result<(), String> {
    let dropped = Arc::new(AtomicBool::new(false));
    let script: Shared = Arc::new(Mutex::new(Script {
        case: case.clone(),
        quiet: Some(Arc::clone(&dropped)),
        ..Script::default()
    }));
    let s = Arc::clone(&script);
    let core = listen(move |r| core_service(Arc::clone(&s), r)).await;
    let f = front(core).await;
    let stream = TcpStream::connect(f.addr).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    let conn = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/chat")
        .header("host", "front.test")
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .header("cookie", &f.jar)
        .header("x-csrf-token", &f.csrf)
        .body(Full::new(Bytes::from(js::stringify(
            case.get("input").get("body"),
        ))))
        .unwrap();
    let res = send.send_request(req).await.unwrap();
    let mut body = res.into_body();
    let first = tokio::time::timeout(Duration::from_secs(10), body.frame()).await;
    if !matches!(first, Ok(Some(Ok(_)))) {
        return Err(format!("quiet core: no first frame ({first:?})"));
    }
    drop(body);
    drop(send);
    conn.abort();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !dropped.load(Ordering::SeqCst) {
        if tokio::time::Instant::now() >= deadline {
            return Err("quiet core: the front kept core's stream after the client left".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// noevia#2805 (follow-up of #2750): the recorded `plain` turn, its reply held still for 4.8 s after its first words.
/// Core's saver left a partial at the cut (another text, this start); the front clears it at the turn's start and its
/// own 4 s saver goes on, so mid-reply the chat's partial is this reply's first words, marked running under this
/// start; after `done` it is gone (the end state is the recording's, which has no partial). If the start of the turn
/// closed the saver again, no partial would be there mid-reply; if it did not clear core's, the old text would be.
async fn a_reply_past_the_savers_tick_has_its_partial(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    let mut case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .ok_or("partial saver: no recorded plain turn")?
        .clone();
    let chat = case
        .get("input")
        .get("body")
        .get("chatId")
        .as_str()
        .unwrap_or("")
        .to_string();
    let JValue::Obj(input) = &mut case else {
        return Err("partial saver: the case".into());
    };
    let Some(JValue::Obj(fields)) = input.iter_mut().find(|(k, _)| k == "input").map(|(_, v)| v)
    else {
        return Err("partial saver: no input".into());
    };
    let Some(JValue::Arr(rounds)) = fields
        .iter_mut()
        .find(|(k, _)| k == "chunks")
        .map(|(_, v)| v)
    else {
        return Err("partial saver: no chunks".into());
    };
    let Some(JValue::Arr(first)) = rounds.first_mut() else {
        return Err("partial saver: no first round".into());
    };
    // After the role frame and "Hello from ".
    first.insert(2, js::obj([("probePartial", JValue::Num(4800.0))]));
    let stale = js::obj([
        ("role", js::s("assistant")),
        ("content", js::s("QA partial core left at the cut")),
        ("interrupted", JValue::Bool(true)),
        ("running", js::obj([("start", js::s(START))])),
    ]);
    let name = server_projects::partial::file_for(Path::new(""), &chat)
        .display()
        .to_string();
    let mut handoff = case.get("handoff").clone();
    let mut files = match handoff.get("files") {
        JValue::Obj(_) => handoff.get("files").clone(),
        _ => js::obj::<&str>([]),
    };
    js::set(&mut files, &name, stale);
    js::set(&mut handoff, "files", files);
    js::set(&mut case, "handoff", handoff);
    run_case(fixture, &case, current, None, false, false)
        .await
        .map_err(|e| format!("partial saver: {e}"))?;
    let partials = current
        .lock()
        .unwrap()
        .as_ref()
        .map(|s| s.lock().unwrap().partials.clone())
        .unwrap_or_default();
    let [mid] = partials.as_slice() else {
        return Err(format!("partial saver: read {} times", partials.len()));
    };
    if mid.get("content").as_str() != Some("Hello from ")
        || mid.get("running").get("start").as_str() != Some(START)
        || mid.get("interrupted") != &JValue::Bool(true)
    {
        return Err(format!(
            "partial saver: mid-reply the partial is {}",
            js::stringify(mid)
        ));
    }
    Ok(())
}

/// noevia-rs#918: the recorded `plain` turn asked to outlive its client (`x-noevia-detach: 1`), its client gone
/// after the first words, where the reply holds still for 1 s. The turn runs on: the chat keeps the finished
/// reply after the turn's user message, not marked interrupted. Before, the client leaving ended the turn
/// (#679) and the chat kept "Hello from " as interrupted.
async fn a_detached_turn_outlives_its_client(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    detached_plain(fixture, cases, current, false, false)
        .await
        .map_err(|e| format!("detached turn: {e}"))
}

/// The recorded card turn asked to outlive its client, its client gone as the card shows (with the front's own registry).
/// The gate gets its lease back at once, not after the card's 5 minutes (noevia-rs#918 review m1), and the card stays open
/// (#2968): declined or approved by the reloaded page it does what it says, and an explicit Stop withdraws it.
async fn a_detached_turns_card_outlives_its_client(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    let mut case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("approval_left"))
        .ok_or("no recorded approval_left turn")?
        .clone();
    let mut input = case.get("input").clone();
    js::set(&mut input, "detach", JValue::Bool(true));
    js::set(&mut case, "input", input);
    for how in [
        "leave_detached",
        "leave_detached_approve",
        "leave_detached_stop",
        "leave_detached_unplaced",
    ] {
        run_case(fixture, &case, current, Some(how), false, false)
            .await
            .map_err(|e| format!("detached card turn, {how}: {e}"))?;
    }
    Ok(())
}

/// noevia-rs#918 review M1: the recorded `plain` turn asked to be detached but sent without its chat id: the front
/// does not keep it, says `kept: false` and sends no kept header, and its client leaving ends it as before (#679):
/// the chat keeps "Hello from " as interrupted.
async fn a_turn_not_kept_ends_with_its_client(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    let mut case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .ok_or("no recorded plain turn")?
        .clone();
    let mut input = case.get("input").clone();
    let JValue::Arr(mut rounds) = input.get("chunks").clone() else {
        return Err("no chunks".into());
    };
    let Some(JValue::Arr(first)) = rounds.first_mut() else {
        return Err("no first round".into());
    };
    first.insert(2, js::obj([("leaveFor", JValue::Num(1000.0))]));
    js::set(&mut input, "chunks", JValue::Arr(rounds));
    js::set(&mut input, "detach", JValue::Bool(true));
    js::set(&mut input, "sendWithoutChatId", JValue::Bool(true));
    js::set(&mut input, "expectKept", JValue::Bool(false));
    js::set(
        &mut input,
        "keptReply",
        js::obj([
            ("content", js::s("Hello from ")),
            ("interrupted", JValue::Bool(true)),
        ]),
    );
    js::set(&mut case, "input", input);
    let events: Vec<JValue> = arr(case.get("events"))
        .into_iter()
        .take_while(|e| e.get("text").as_str() != Some("QA."))
        .collect();
    js::set(&mut case, "events", JValue::Arr(events));
    let stores: Vec<JValue> = arr(case.get("stores"))
        .into_iter()
        .filter(|s| s.get("op").as_str() != Some("recordUsage"))
        .collect();
    js::set(&mut case, "stores", JValue::Arr(stores));
    run_case(fixture, &case, current, None, false, false)
        .await
        .map_err(|e| format!("turn not kept: {e}"))
}

/// noevia-rs#918: the same detached turn, its client sending `POST /api/chat/stop` as it leaves: the turn ends as
/// a client leaving ended it before. noevia-rs#974: the reply so far is kept marked `stopped` (as the client marks
/// its own Stop), with no `interrupted`.
async fn a_detached_turn_ends_on_an_explicit_stop(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    detached_plain(fixture, cases, current, true, false)
        .await
        .map_err(|e| format!("detached turn, stopped: {e}"))
}

/// noevia-rs#951 hypothesis 2: the client goes by resetting its connection (TCP RST, not a clean close), so the
/// front's next write of the reply fails with a connection error. The recorded `plain` turn, reset after its first
/// words, keeps "Hello from " marked interrupted: a failed write is the client leaving, never a reply silently cut.
async fn a_reset_client_mid_reply_keeps_it_interrupted(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    let mut case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .ok_or("no recorded plain turn")?
        .clone();
    let mut input = case.get("input").clone();
    let JValue::Arr(mut rounds) = input.get("chunks").clone() else {
        return Err("no chunks".into());
    };
    let Some(JValue::Arr(first)) = rounds.first_mut() else {
        return Err("no first round".into());
    };
    // After the role frame and "Hello from ".
    first.insert(2, js::obj([("leaveFor", JValue::Num(1000.0))]));
    js::set(&mut input, "chunks", JValue::Arr(rounds));
    js::set(&mut input, "leaveByReset", JValue::Bool(true));
    js::set(
        &mut input,
        "keptReply",
        js::obj([
            ("content", js::s("Hello from ")),
            ("interrupted", JValue::Bool(true)),
        ]),
    );
    js::set(&mut case, "input", input);
    let events: Vec<JValue> = arr(case.get("events"))
        .into_iter()
        .take_while(|e| e.get("text").as_str() != Some("QA."))
        .collect();
    js::set(&mut case, "events", JValue::Arr(events));
    let stores: Vec<JValue> = arr(case.get("stores"))
        .into_iter()
        .filter(|s| s.get("op").as_str() != Some("recordUsage"))
        .collect();
    js::set(&mut case, "stores", JValue::Arr(stores));
    run_case(fixture, &case, current, None, false, false)
        .await
        .map_err(|e| format!("reset client: {e}"))
}

/// noevia-rs#951 hypothesis 2: the same reset (TCP RST) for a detached turn: the front's writes to the client fail,
/// the turn runs on, and the chat keeps the finished reply, not marked interrupted.
async fn a_detached_turn_outlives_a_reset_client(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    detached_plain(fixture, cases, current, false, true)
        .await
        .map_err(|e| format!("detached turn, reset client: {e}"))
}

/// noevia-rs#1034 (preparation OFF: Core prepares and hands the turn over): the recorded `plain` turn, named by its
/// client, which goes before the answer begins. Core hands over all the same, the front runs the turn and the chat
/// keeps the finished reply. Before, the dropped request took the hand-off with it and nothing was ever saved.
async fn a_named_turn_outlives_a_client_gone_before_the_answer(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    for at in ["headers", "frame"] {
        let mut case = cases
            .iter()
            .find(|c| c.get("name").as_str() == Some("plain"))
            .ok_or("no recorded plain turn")?
            .clone();
        let mut input = case.get("input").clone();
        js::set(&mut input, "detach", JValue::Bool(true));
        js::set(&mut input, "dropBefore", js::s(at));
        js::set(
            &mut input,
            "keptReply",
            js::obj([
                ("content", js::s("Hello from QA.")),
                ("interrupted", JValue::Bool(false)),
            ]),
        );
        js::set(&mut case, "input", input);
        js::set(&mut case, "events", JValue::Arr(Vec::new()));
        run_case(fixture, &case, current, None, false, false)
            .await
            .map_err(|e| format!("client gone before the {at}: {e}"))?;
    }
    Ok(())
}

async fn detached_plain(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
    stop: bool,
    reset: bool,
) -> Result<(), String> {
    let mut case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .ok_or("no recorded plain turn")?
        .clone();
    let mut input = case.get("input").clone();
    let JValue::Arr(mut rounds) = input.get("chunks").clone() else {
        return Err("no chunks".into());
    };
    let Some(JValue::Arr(first)) = rounds.first_mut() else {
        return Err("no first round".into());
    };
    // After the role frame and "Hello from ".
    first.insert(2, js::obj([("leaveFor", JValue::Num(1000.0))]));
    js::set(&mut input, "chunks", JValue::Arr(rounds));
    js::set(&mut input, "detach", JValue::Bool(true));
    // Finished when the turn ran on; the first words, stopped (noevia-rs#974), when it was stopped.
    let want = if stop {
        "Hello from "
    } else {
        "Hello from QA."
    };
    js::set(
        &mut input,
        "keptReply",
        js::obj([
            ("content", js::s(want)),
            ("interrupted", JValue::Bool(false)),
            ("stopped", JValue::Bool(stop)),
        ]),
    );
    js::set(&mut input, "stopOnLeave", JValue::Bool(stop));
    js::set(&mut input, "leaveByReset", JValue::Bool(reset));
    js::set(&mut case, "input", input);
    // What the client read before it left: everything up to the first words.
    let events: Vec<JValue> = arr(case.get("events"))
        .into_iter()
        .take_while(|e| e.get("text").as_str() != Some("QA."))
        .collect();
    js::set(&mut case, "events", JValue::Arr(events));
    if stop {
        // The stopped reply never reached its usage.
        let stores: Vec<JValue> = arr(case.get("stores"))
            .into_iter()
            .filter(|s| s.get("op").as_str() != Some("recordUsage"))
            .collect();
        js::set(&mut case, "stores", JValue::Arr(stores));
    }
    let outcome = run_case(fixture, &case, current, None, false, false).await;
    if stop {
        let answer = current
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|s| *s.lock().unwrap().leaving.stop_answer.lock().unwrap());
        if answer != Some((200, true)) {
            return Err(format!("POST /api/chat/stop answered {answer:?}"));
        }
    }
    outcome
}

fn health(sc: &Script) -> JValue {
    let input = sc.case.get("input");
    let model = input
        .get("project")
        .get("model")
        .as_str()
        .unwrap_or("qa-model")
        .to_string();
    let rows = if sc.loaded {
        vec![js::obj([
            ("model_name", js::s(model)),
            ("loaded", JValue::Bool(true)),
            (
                "recipe_options",
                js::obj([("ctx_size", input.get("ctxSize").clone())]),
            ),
        ])]
    } else {
        Vec::new()
    };
    js::obj([
        ("ok", JValue::Bool(true)),
        ("body", js::obj([("all_models_loaded", JValue::Arr(rows))])),
    ])
}

/// The recorded tool bridge call: every field Node passed, the user's id read as `qa-user`.
fn tool_bridge(sc: &mut Script, op: &str, sent: &JValue) -> Option<JValue> {
    if sc.bridge.is_empty() {
        sc.errors
            .push(format!("an unrecorded {op}: {}", js::stringify(sent)));
        return None;
    }
    // The front runs reads of one round side by side, so they may arrive in any order (noevia#4772): the recorded
    // answer is the one to this call, not the one to whichever came first. Only past other such reads: a call that
    // has its place in the turn still has to come in its place.
    let at = sc
        .bridge
        .iter()
        .take_while(|b| {
            b.get("op").as_str() == Some("execute")
                && b.get("name")
                    .as_str()
                    .is_some_and(chat_turn::parallel::is_parallel_safe_tool)
        })
        .position(|b| {
            op == "execute"
                && ["name", "args"]
                    .iter()
                    .all(|k| js::stringify(b.get(k)) == js::stringify(sent.get(k)))
        })
        .unwrap_or(0);
    let next = sc.bridge.remove(at);
    if next.get("op").as_str() != Some(op) {
        sc.errors.push(format!(
            "{op} asked where Node asked {}",
            js::stringify(&next)
        ));
        return None;
    }
    // The fields of a recorded call that are core's answer, not what the front sends.
    let answers: &[&str] = match op {
        "skills-revoked" => &["gone"],
        "skills-read" => &["loaded", "ledger"],
        "skills-scrub" => &["changed", "removed"],
        _ => &[],
    };
    if let JValue::Obj(fields) = &next {
        for (k, v) in fields {
            if matches!(
                k.as_str(),
                "op" | "text" | "failed" | "threw" | "left" | "found" | "fenced" | "notRun"
            ) || answers.contains(&k.as_str())
            {
                continue;
            }
            let mut got = sent.get(k).clone();
            settle(&mut got, &sc.user, (0.0, 0.0));
            let mut want = v.clone();
            settle(&mut want, "", (0.0, 0.0));
            if js::stringify(&got) != js::stringify(&want) {
                sc.errors.push(format!(
                    "{op} {k}: front {} node {}",
                    js::stringify(&got),
                    js::stringify(&want)
                ));
            }
        }
    }
    Some(next)
}

/// The tools that ran, with each run of reads the front may make side by side in one fixed order: which of them
/// core saw first says nothing (noevia#4772). Every other call keeps its place.
fn in_any_order_reads(ran: &[String]) -> Vec<String> {
    let mut out = ran.to_vec();
    out.chunk_by_mut(|a, b| {
        chat_turn::parallel::is_parallel_safe_tool(a)
            && chat_turn::parallel::is_parallel_safe_tool(b)
    })
    .for_each(<[String]>::sort);
    out
}

/// A body whose first frame waits for `wait` (noevia-rs#1034).
struct Held {
    wait: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + Sync>>,
    waited: bool,
    body: UpBody,
}

impl hyper::body::Body for Held {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, std::io::Error>>> {
        if !self.waited {
            if self.wait.as_mut().poll(cx).is_pending() {
                return std::task::Poll::Pending;
            }
            self.waited = true;
        }
        std::pin::Pin::new(&mut self.body).poll_frame(cx)
    }
}

/// noevia-rs#1034: the client goes while Core still prepares (`dropBefore: "headers"`) or has answered its headers
/// and no event yet (`"frame"`); Core goes on a moment after. `None` for any other case.
async fn held_handoff(s: &Shared, headers: &HashMap<String, String>) -> Option<Response<UpBody>> {
    let (at, answer, leaving) = {
        let mut sc = s.lock().unwrap();
        let at = sc.case.get("input").get("dropBefore").as_str()?.to_string();
        sc.calls.push("POST /internal/chat/turn".into());
        sc.handoff_header = headers.get("x-noevia-chat-handoff").cloned();
        (at, handoff(&sc), Arc::clone(&sc.leaving))
    };
    let gone = async move {
        leaving.arrived.notify_one();
        leaving.wait_gone().await;
    };
    if at == "headers" {
        gone.await;
        return Some(answer);
    }
    let (parts, body) = answer.into_parts();
    let body = Held {
        wait: Box::pin(gone),
        waited: false,
        body,
    };
    Some(Response::from_parts(parts, body.boxed()))
}

async fn core_service(
    s: Shared,
    req: Request<Incoming>,
) -> Result<Response<UpBody>, std::io::Error> {
    let hold = req.uri().query() == Some("hold=1");
    let (method, path, headers, body) = read_req(req).await;
    let sent = if body.is_empty() {
        JValue::Null
    } else {
        wtf16::parse(&body).unwrap_or(JValue::Null)
    };
    if path == "/internal/chat/turn" {
        if let Some(answer) = held_handoff(&s, &headers).await {
            return Ok(answer);
        }
    }
    let mut sc = s.lock().unwrap();
    sc.calls.push(format!("{method} {path}"));
    let input = sc.case.get("input").clone();
    // The bridge contract (rust-chat-native.cjs): every native, usage and prefill body names the user.
    let bridged = path.starts_with("/internal/chat/native/")
        || path == "/internal/chat/usage"
        || path == "/internal/chat/prefill"
        || path.starts_with("/internal/chat/tools/");
    if bridged {
        if headers.get("x-noevia-store-token").map(String::as_str) != Some(STORE_TOKEN) {
            sc.errors.push(format!("{path}: without the store token"));
        }
        if sent.get("user").as_str() != Some(sc.user.as_str()) {
            sc.errors
                .push(format!("{path}: user {}", js::stringify(sent.get("user"))));
        }
    }
    // Track R16: a Diary extras preparation's journal (core rust-chat-journal.cjs), held under the frame's handle:
    // what the front feeds it is compared with what Node's `send` journaled after the cut (the case's `journal`).
    if path == "/internal/chat/native/diary-journal" {
        let want = sc
            .case
            .get("handoff")
            .get("prepared")
            .get("turn")
            .get("diaryJournal")
            .as_str()
            .map(str::to_string);
        let finished = sc.journal_finished;
        if want.is_none() || sent.get("handle").as_str() != want.as_deref() || finished {
            sc.errors.push(format!(
                "{path}: handle {} (finished: {finished})",
                js::stringify(sent.get("handle")),
            ));
            return Ok(empty(404));
        }
        sc.journal.extend(arr(sent.get("events")));
        sc.journal_finished = sent.get("finish") == &JValue::Bool(true);
        return Ok(empty(204));
    }
    if path == "/internal/chat/gate" {
        if hold {
            let (mut tx, b) = sent_body(1);
            tokio::spawn(async move {
                let _ = tx.send_data(Bytes::from_static(b"held\n")).await;
                while tx.send_data(Bytes::new()).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
            return Ok(Response::builder()
                .status(200)
                .header("x-noevia-gate-lease", "lease-1")
                .body(b.boxed())
                .unwrap());
        }
        return Ok(empty(204));
    }
    if let Some(rest) = path.strip_prefix(LEASE_PATH) {
        if method == "PUT" {
            // The model's lease ({model}) is the one the case refuses; the chat route's own admission
            // ({gate}, chat port S8) is granted.
            let for_model = !matches!(sent.get("model"), JValue::Undefined);
            if for_model {
                sc.model_leases.push(rest.to_string());
            }
            let refusal = input.get("leaseRefusal");
            if refusal.is_object() && for_model {
                return Ok(json(
                    503,
                    &js::obj([
                        ("error", refusal.get("publicMessage").clone()),
                        ("code", refusal.get("code").clone()),
                    ]),
                ));
            }
            return Ok(json(
                201,
                &js::obj([
                    ("lease", js::s(rest)),
                    ("ttlMs", js::n(30_000.0)),
                    ("headers", js::obj([("x-noevia-lease", js::s(LEASE))])),
                ]),
            ));
        }
        return Ok(if rest.ends_with("/renew") {
            empty(200)
        } else {
            empty(204)
        });
    }
    let ok = |v: JValue| Ok(json(200, &v));
    match path.as_str() {
        "/internal/chat/turn" if sc.quiet.is_some() => {
            let dropped = sc.quiet.clone().unwrap();
            Ok(Response::builder()
                .status(200)
                .header("content-type", "application/x-ndjson")
                .body(
                    Quiet {
                        first: Some(Bytes::from_static(
                            b"{\"type\":\"meta\",\"model\":\"qa-model\"}\n",
                        )),
                        dropped,
                    }
                    .boxed(),
                )
                .unwrap())
        }
        "/internal/chat/turn" => {
            sc.handoff_header = headers.get("x-noevia-chat-handoff").cloned();
            if headers
                .get("x-noevia-chat-handoff-caps")
                .map(String::as_str)
                != Some(chat_turn::handoff::HANDOFF_CAPS)
            {
                sc.errors.push(format!(
                    "turn: caps header {:?}",
                    headers.get("x-noevia-chat-handoff-caps")
                ));
            }
            if headers.get("x-noevia-chat-wire").map(String::as_str) != Some("ndjson/1") {
                sc.errors.push(format!(
                    "turn: wire header {:?}",
                    headers.get("x-noevia-chat-wire")
                ));
            }
            // A policy the account changed once core's preparation ended (`input.policyAfterCut`, R15): stored as
            // the prepared frame goes out, so the front reads it from the cut on.
            if let JValue::Obj(after) = sc.case.get("input").get("policyAfterCut").clone() {
                for (tool, mode) in after {
                    match mode.as_str() {
                        Some(mode) => set_policy(&sc.data, &sc.user, &tool, mode),
                        None => sc
                            .errors
                            .push(format!("policyAfterCut {tool}: not one mode")),
                    }
                }
            }
            Ok(handoff(&sc))
        }
        "/internal/chat/native/health" => ok(health(&sc)),
        "/internal/chat/native/load" => {
            if sent.get("lease").as_str() != Some(LEASE) {
                sc.errors
                    .push(format!("load: lease {}", js::stringify(sent.get("lease"))));
            }
            sc.loaded = true;
            ok(js::obj([("ok", JValue::Bool(true))]))
        }
        "/internal/chat/native/tools-allowed" => {
            let allowed = sc
                .stub("allowsTools")
                .is_none_or(|s| s.get("answer") != &JValue::Bool(false));
            ok(js::obj([("allowed", JValue::Bool(allowed))]))
        }
        // Track R15: core's step supervisor, answered from the recorded decide (its question checked).
        // #740: the framing reasoner, its trace and the tool gate's log are the front's own now; core has no such ops.
        "/internal/chat/native/condense"
        | "/internal/chat/native/reasoner-trace"
        | "/internal/chat/native/gate-record" => {
            sc.errors.push(format!(
                "core asked for {path}, which core no longer answers"
            ));
            Ok(empty(404))
        }
        "/internal/chat/native/supervise" => {
            let Some(rec) = sc.stub("supervise") else {
                sc.errors.push("supervise: not asked in Node".into());
                return ok(js::obj([("action", js::s("continue"))]));
            };
            for k in ["round", "goal", "wrote", "outputs"] {
                if js::stringify(sent.get(k)) != js::stringify(rec.get(k)) {
                    sc.errors.push(format!(
                        "supervise: {k} {} (Node {})",
                        js::stringify(sent.get(k)),
                        js::stringify(rec.get(k))
                    ));
                }
            }
            ok(js::obj([("action", rec.get("answer").clone())]))
        }
        "/internal/chat/native/busy" => {
            // At the title the turn holds the route's admission lease and the model's: two counts.
            if sent.get("own").as_num() != Some(2.0) {
                sc.errors
                    .push(format!("busy: own {}", js::stringify(sent.get("own"))));
            }
            let busy = sc
                .stub("inferenceBusy")
                .is_some_and(|s| s.get("answer") == &JValue::Bool(true));
            ok(js::obj([("busy", JValue::Bool(busy))]))
        }
        "/internal/chat/native/title-auto-named" => {
            let named = input.get("titles").get("autoNamed") != &JValue::Bool(false);
            ok(js::obj([("autoNamed", JValue::Bool(named))]))
        }
        "/internal/chat/tools/target" => {
            let Some(next) = tool_bridge(&mut sc, "target", &sent) else {
                return Ok(json(500, &js::obj([("error", js::s("unrecorded"))])));
            };
            if let Some(change) = sc.on_target.take() {
                change();
            }
            let found = next.get("found");
            ok(if found.is_object() {
                found.clone()
            } else {
                js::obj(Vec::<(String, JValue)>::new())
            })
        }
        "/internal/chat/skills/revoked" => {
            let Some(next) = tool_bridge(&mut sc, "skills-revoked", &sent) else {
                return Ok(json(500, &js::obj([("error", js::s("unrecorded"))])));
            };
            ok(js::obj([("gone", next.get("gone").clone())]))
        }
        "/internal/chat/skills/read" => {
            let Some(next) = tool_bridge(&mut sc, "skills-read", &sent) else {
                return Ok(json(500, &js::obj([("error", js::s("unrecorded"))])));
            };
            // Core records the read in the account's skill ledger, as Node's turn did.
            if next.get("ledger").is_object() {
                if let Ok(dir) = server_projects::store::user_dir(&sc.data, &sc.user) {
                    let _ = std::fs::write(
                        dir.join("skill-history.json"),
                        js::stringify(next.get("ledger")),
                    );
                }
            }
            ok(js::obj([("loaded", next.get("loaded").clone())]))
        }
        "/internal/chat/skills/scrub" => {
            let Some(next) = tool_bridge(&mut sc, "skills-scrub", &sent) else {
                return Ok(json(500, &js::obj([("error", js::s("unrecorded"))])));
            };
            ok(js::obj([
                ("changed", next.get("changed").clone()),
                ("removed", next.get("removed").clone()),
            ]))
        }
        "/internal/chat/tools/edit-target" => {
            let Some(next) = tool_bridge(&mut sc, "edit-target", &sent) else {
                return Ok(json(500, &js::obj([("error", js::s("unrecorded"))])));
            };
            ok(next.get("found").clone())
        }
        "/internal/chat/tools/grant" => {
            // Node's chatWideApproved (D17): the recorded answer, under a handle the execute call carries.
            let Some(stub) = sc.stub("chatWideApproved") else {
                sc.errors.push("grant: Node asked no grant check".into());
                return Ok(ok_granted(false));
            };
            if stub.get("chatId").as_str() != sent.get("chat").as_str()
                || stub.get("scope").as_str() != sent.get("scope").as_str()
                || !sent.get("binding").is_object()
                || sent.get("exchangeKey").as_str().is_none_or(str::is_empty)
            {
                sc.errors.push(format!(
                    "grant: asked {}, Node asked {}",
                    js::stringify(&sent),
                    js::stringify(&stub)
                ));
            }
            let granted = stub.get("answer") == &JValue::Bool(true);
            if input.get("approvalFront").get("leaveInGrant") == &JValue::Bool(true) {
                // The client leaves while the check is out; the answer still comes once it has gone.
                let leaving = Arc::clone(&sc.leaving);
                drop(sc);
                let (mut tx, b) = sent_body(1);
                tokio::spawn(async move {
                    leaving.leave.notify_one();
                    leaving.wait_gone().await;
                    let answer = if granted {
                        js::obj([
                            ("granted", JValue::Bool(true)),
                            ("handle", js::s(GRANT_HANDLE)),
                        ])
                    } else {
                        js::obj([("granted", JValue::Bool(false))])
                    };
                    let _ = tx.send_data(Bytes::from(js::stringify(&answer))).await;
                });
                return Ok(Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(b.boxed())
                    .unwrap());
            }
            Ok(ok_granted(granted))
        }
        "/internal/chat/tools/revoke" => {
            sc.revokes
                .push(sent.get("chat").as_str().unwrap_or("").to_string());
            if sc.revoke_fails {
                return Ok(json(500, &js::obj([("error", js::s("QA revoke failure"))])));
            }
            ok(js::obj([("revoked", JValue::Bool(true))]))
        }
        "/internal/chat/tools/execute" => {
            // noevia-rs#566: core checks a held call's turn fence as it arrives and at its outbound write; this fake
            // answers as that write's refusal does once the fence closed (toolboxes.cjs: not run, not counted).
            if let Some(run) = sc.on_execute.take() {
                run(&mut sc);
            }
            let fence = sent.get("turnFence").clone();
            if fence != JValue::Undefined {
                // A held call says so and carries its approval's time (core refuses it without both); no other
                // call carries either. `fenced` keeps the held calls' fences, as chat and token.
                let held = sent.get("held") == &JValue::Bool(true);
                let approved = matches!(fence.get("approvedAt"), JValue::Num(n) if *n > 0.0);
                let unheld = sent.get("held") == &JValue::Undefined
                    && fence.get("approvedAt") == &JValue::Undefined;
                if fence.get("token").as_str() != sc.turn_fence.as_deref()
                    || !((held && approved) || unheld)
                {
                    sc.errors
                        .push(format!("execute: turnFence {}", js::stringify(&fence)));
                }
                if held {
                    sc.fenced.push(js::obj([
                        ("chat", fence.get("chat").clone()),
                        ("token", fence.get("token").clone()),
                    ]));
                }
                if sc.fence_closed {
                    return ok(js::obj([
                        ("text", js::s(FENCE_REFUSAL)),
                        ("failed", JValue::Bool(true)),
                        ("notRun", JValue::Bool(true)),
                    ]));
                }
            }
            if sent.get("grant").is_object() {
                if sent.get("grant").get("handle").as_str() != Some(GRANT_HANDLE) {
                    sc.errors.push(format!(
                        "execute: grant {}",
                        js::stringify(sent.get("grant"))
                    ));
                }
                let redeemed = sc.stub("redeemChatGrant").unwrap_or(JValue::Null);
                match redeemed.get("answer").as_str() {
                    Some("refused") => return ok(js::obj([("redeem", js::s("refused"))])),
                    Some("unavailable") => return ok(js::obj([("redeem", js::s("unavailable"))])),
                    _ => {}
                }
            }
            let Some(next) = tool_bridge(&mut sc, "execute", &sent) else {
                return Ok(json(500, &js::obj([("error", js::s("unrecorded"))])));
            };
            if (next.get("fenced") == &JValue::Bool(true)) != sent.get("grant").is_object() {
                sc.errors.push(format!(
                    "execute: grant {} where Node's run was fenced: {}",
                    js::stringify(sent.get("grant")),
                    next.get("fenced") == &JValue::Bool(true)
                ));
            }
            let name = next.get("name").as_str().unwrap_or("").to_string();
            sc.executions.push(name);
            if let Some(message) = next.get("threw").as_str() {
                return Ok(json(500, &js::obj([("error", js::s(message))])));
            }
            let mut answer = vec![
                ("text", next.get("text").clone()),
                (
                    "failed",
                    JValue::Bool(next.get("failed") == &JValue::Bool(true)),
                ),
            ];
            if next.get("notRun") == &JValue::Bool(true) {
                answer.push(("notRun", JValue::Bool(true)));
            }
            let answer = js::obj(answer);
            if next.get("left") == &JValue::Bool(true) {
                // The client leaves while the tool runs; the run still finishes and answers.
                let leaving = Arc::clone(&sc.leaving);
                drop(sc);
                let (mut tx, b) = sent_body(1);
                tokio::spawn(async move {
                    leaving.leave.notify_one();
                    leaving.wait_gone().await;
                    let _ = tx.send_data(Bytes::from(js::stringify(&answer))).await;
                });
                return Ok(Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(b.boxed())
                    .unwrap());
            }
            ok(answer)
        }
        "/internal/chat/usage"
        | "/internal/chat/prefill"
        | "/internal/chat/native/title-save"
        | "/internal/chat/native/tools-unsupported" => Ok(empty(204)),
        _ => Ok(json(404, &js::obj([("error", js::s("not found"))]))),
    }
}

/// The framing reasoner's engine call (#740): the front's own reasoner (chat_framing_native.rs) asks the
/// deployment's default engine, which this fake is in a reasoner case. Its question must be the one core's
/// reasoner asked in the recording (the condense stub's message, tool and reduced result); it answers with the
/// recorded engine output (`input.reasoner.output`). With the client leaving inside it (noevia#2663) the
/// answer comes once the client has gone; with `condense_fails`, a 500 (the raw result goes on).
async fn reasoner_service(s: &Shared, body: &str) -> Result<Response<UpBody>, std::io::Error> {
    let (leave, output, fails, leaving) = {
        let mut sc = s.lock().unwrap();
        sc.reasoned += 1;
        let sent = wtf16::parse(body).unwrap_or(JValue::Null);
        match sc.stub("condense") {
            Some(rec) => {
                let want = noevia_server::chat_framing_native::reasoner_messages(
                    rec.get("message").as_str().unwrap_or(""),
                    rec.get("tool").as_str().unwrap_or(""),
                    rec.get("resultText").as_str().unwrap_or(""),
                );
                if js::stringify(sent.get("messages")) != js::stringify(&want) {
                    sc.errors.push(format!(
                        "reasoner: messages {} (Node {})",
                        js::stringify(sent.get("messages")),
                        js::stringify(&want)
                    ));
                }
            }
            None => sc.errors.push("reasoner: not asked in Node".into()),
        }
        let r = sc.case.get("input").get("reasoner").clone();
        (
            r.get("leave") == &JValue::Bool(true),
            r.get("output").as_str().unwrap_or("").to_string(),
            sc.condense_fails,
            Arc::clone(&sc.leaving),
        )
    };
    if fails {
        return Ok(full(
            500,
            "application/json",
            r#"{"error":"QA reasoner failed"}"#.into(),
        ));
    }
    let answer = js::stringify(&js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([(
            "message",
            js::obj([("content", js::s(output))]),
        )])]),
    )]));
    if leave {
        let (mut tx, b) = sent_body(1);
        tokio::spawn(async move {
            leaving.leave.notify_one();
            leaving.wait_gone().await;
            let _ = tx.send_data(Bytes::from(answer)).await;
        });
        return Ok(Response::builder()
            .status(200)
            .header("content-type", "application/json")
            .body(b.boxed())
            .unwrap());
    }
    Ok(full(200, "application/json", answer))
}

async fn engine_service(
    s: Shared,
    req: Request<Incoming>,
) -> Result<Response<UpBody>, std::io::Error> {
    let (_, _, headers, body) = read_req(req).await;
    if body.contains(r#""stream":false"#) && body.contains("You condense a tool result") {
        return reasoner_service(&s, &body).await;
    }
    let (round, chunks) = {
        let mut sc = s.lock().unwrap();
        sc.engine_bodies.push(body);
        sc.engine_leases
            .push(headers.get("x-noevia-lease").cloned());
        let i = sc.round;
        sc.round += 1;
        let input = sc.case.get("input").clone();
        let Some(round) = arr(input.get("rounds")).get(i).cloned() else {
            sc.errors.push(format!("no engine round {}", i + 1));
            return Err(std::io::Error::other("no such round"));
        };
        let chunks = arr(input.get("chunks"))
            .get(i)
            .cloned()
            .unwrap_or(JValue::Null);
        (round, chunks)
    };
    if round.get("throws").as_str().is_some() {
        // The connection closes without an answer.
        return Err(std::io::Error::other("the engine went away"));
    }
    if let Some(status) = round.get("status").as_num().filter(|n| *n != 200.0) {
        let text = round.get("body").as_str().unwrap_or("").to_string();
        return Ok(full(status as u16, "application/json", text));
    }
    if round.get("json").is_object() {
        return Ok(json(200, round.get("json")));
    }
    let (mut tx, b) = sent_body(64);
    let s2 = Arc::clone(&s);
    tokio::spawn(async move {
        for c in arr(&chunks) {
            match &c {
                JValue::Str(m) if m == "wait" => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                JValue::Str(m) if m == "stall" || m == "leave" => {
                    let mut sc = s2.lock().unwrap();
                    if m == "leave" {
                        sc.leaving.leave.notify_one();
                    }
                    // Held open: nothing more is sent.
                    sc.held.push(tx);
                    return;
                }
                JValue::Str(_) => return,
                // noevia#2805: the reply holds still past the 4 s saver's tick, and the chat's partial file is read.
                _ if c.get("probePartial").as_num().is_some() => {
                    let ms = c.get("probePartial").as_num().unwrap_or(0.0).max(0.0);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    tokio::time::sleep(Duration::from_millis(ms as u64)).await;
                    let mut sc = s2.lock().unwrap();
                    let chat = sc
                        .case
                        .get("input")
                        .get("body")
                        .get("chatId")
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    let read = server_projects::store::user_dir(&sc.data, &sc.user)
                        .ok()
                        .and_then(|dir| {
                            std::fs::read_to_string(server_projects::partial::file_for(&dir, &chat))
                                .ok()
                        })
                        .and_then(|t| wtf16::parse(&t).ok())
                        .unwrap_or(JValue::Null);
                    sc.partials.push(read);
                }
                // noevia-rs#918: the client leaves here (as at `leave`), and the reply goes on `leaveFor` ms later.
                _ if c.get("leaveFor").as_num().is_some() => {
                    let ms = c.get("leaveFor").as_num().unwrap_or(0.0).max(0.0);
                    let leaving = Arc::clone(&s2.lock().unwrap().leaving);
                    leaving.leave.notify_one();
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    tokio::time::sleep(Duration::from_millis(ms as u64)).await;
                }
                // The recorder's clock moves on (a skill check is due once a second): so does this one.
                _ if c.get("tick").as_num().is_some() => {
                    let ms = c.get("tick").as_num().unwrap_or(0.0).max(0.0);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    tokio::time::sleep(Duration::from_millis(ms as u64 + 20)).await;
                }
                _ => {
                    let bytes = match c.get("text").as_str() {
                        Some(t) => t.as_bytes().to_vec(),
                        None => base64(c.get("b64").as_str().unwrap()),
                    };
                    if tx.send_data(Bytes::from(bytes)).await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    Ok(Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .body(b.boxed())
        .unwrap())
}

/// The approval registry the test installs: native_turns.rs's binding; the chat-wide grant and the
/// card's answer from the case's stubs. A card the recording left open (`left`) makes the client leave
/// and never answers; a policy the case turns to `block` on the card is written as the card answers.
struct TestApprovals(Arc<Mutex<Option<Shared>>>);

impl TestApprovals {
    fn script(&self) -> Shared {
        self.0.lock().unwrap().clone().unwrap()
    }
}

impl Approvals for TestApprovals {
    fn binding(&self, user: &str, chat: &str, scope: &str, _holder: &JValue) -> Option<JValue> {
        let context = js::obj([
            ("canonicalChatId", js::s(chat)),
            ("holder", js::obj([("kind", js::s("absent"))])),
            ("generation", js::s("0")),
            ("start", js::s(START)),
            ("tombstoned", JValue::Bool(false)),
        ]);
        Some(js::obj([
            ("user", js::s(user)),
            ("canonicalChatId", js::s(chat)),
            ("scope", js::s(scope)),
            ("context", context),
        ]))
    }

    fn open(&self, _user: &str, _request: &JValue) -> bool {
        let s = self.script();
        let mut sc = s.lock().unwrap();
        sc.stub("openApproval")
            .is_some_and(|stub| stub.get("answer") == &JValue::Bool(true))
    }

    fn wait(
        &self,
        _user: &str,
        request: &JValue,
    ) -> Pin<Box<dyn std::future::Future<Output = CardAnswer> + Send>> {
        let s = self.script();
        let mut sc = s.lock().unwrap();
        sc.asked.push(request.clone());
        let stub = sc.stub("awaitApproval").unwrap_or(JValue::Null);
        if stub.get("left") == &JValue::Bool(true) || stub.get("answer").as_str() == Some("aborted")
        {
            // #2936: the turn now waits on after its client left; nobody answers this card, so it times out
            // (the turn then ends as stopped, as recorded).
            sc.leaving.leave.notify_one();
            let leaving = Arc::clone(&sc.leaving);
            return Box::pin(async move {
                leaving.wait_gone().await;
                CardAnswer::new("timeout", None)
            });
        }
        // A policy that changes while the card is open (`input.policy[tool]: [before, after]`).
        if let JValue::Obj(policy) = sc.case.get("input").get("policy").clone() {
            for (tool, modes) in policy {
                if let Some(after) = arr(&modes).get(1).and_then(|m| m.as_str()) {
                    set_policy(&sc.data, &sc.user, &tool, after);
                }
            }
        }
        let answer = stub.get("answer").as_str().unwrap_or("approve").to_string();
        let at = Some(noevia_server::identity::now_ms());
        Box::pin(async move { CardAnswer::new(&answer, at) })
    }

    fn cancel(&self, _user: &str, _id: &str) {}
}

fn set_policy(data: &Path, user: &str, tool: &str, mode: &str) {
    let c = Connection::open(server_store::db_path(data)).unwrap();
    c.busy_timeout(Duration::from_secs(5)).unwrap();
    c.execute_batch(POLICIES).unwrap();
    c.execute(
        "INSERT INTO tool_policies(user_id,tool,mode,updated_at) VALUES(?1,?2,?3,1) ON CONFLICT(user_id,tool) DO UPDATE SET mode=excluded.mode",
        [user, tool, mode],
    )
    .unwrap();
}

/// council p31-1: the next fronts start with NOEVIA_RUST_CHAT_SAVES=1 and NOEVIA_RUST_USAGE_WRITES=1, so the
/// turn's title and usage ops are the front's own (chat_saves.rs) and core's bridges for them are never called.
static FRONT_SAVES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Slice 1 (`NOEVIA_RUST_CHAT_BRIDGES=1`): the front's saves again, through the one switch.
static FRONT_BRIDGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Chat executor slice 2: the next fronts start with NOEVIA_RUST_TOOL_EXEC=drive,page-save (and the front's
/// saves, so a call answered here is counted here). They do NOT set NOEVIA_RUST_CHAT_GRANTS or
/// NOEVIA_RUST_TURN_FENCE: without the turn-fence owner the families are inert (tool_runner.rs
/// `startup_note`), so every recorded call still goes to core's execute bridge with its recorded body. The
/// grant and fence paths run in tests/tool_runner_drive.rs and tests/chat_grants.rs.
static FRONT_TOOLS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Recorded turns the second pass leaves out: each is a first-time turn, and this process already learnt
/// what it teaches when the first pass ran it (the memory is process-wide, as in the server).
const SAVES_NOT_REPEATED: &[(&str, &str)] = &[
    (
        "model_loads",
        "the first pass timed this model's load, so a second load here announces an expected wait",
    ),
    (
        "effort_rejected",
        "the first pass learnt that this provider rejects the effort, so a second turn sends the hint at once without the warning",
    ),
];
/// The four bridge calls the front makes none of with the front's saves on.
const SAVES_BRIDGES: [&str; 4] = [
    "POST /internal/chat/native/title-auto-named",
    "POST /internal/chat/native/title-save",
    "POST /internal/chat/native/tool-used",
    "POST /internal/chat/usage",
];

struct Front {
    _dir: tempfile::TempDir,
    data: PathBuf,
    addr: SocketAddr,
    jar: String,
    csrf: String,
    user: String,
    /// The front's own approval registry (S9), to read what a card's answer left behind.
    approvals: Arc<noevia_server::approval_registry::Registry>,
    app: Arc<noevia_server::App>,
}

async fn front(core: SocketAddr) -> Front {
    front_with(core, &[]).await
}

/// [`front`] with more of the deployment's environment.
async fn front_with(core: SocketAddr, extra: &[(&'static str, String)]) -> Front {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let c = Connection::open(server_store::db_path(&data)).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    c.execute_batch(POLICIES).unwrap();
    c.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(CODE)],
    )
    .unwrap();
    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_LEGACY_UPSTREAM", format!("http://{core}"));
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", ORIGIN.into());
    env.insert("NOEVIA_START_ID", START.into());
    env.insert("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into());
    env.insert("NOEVIA_CHAT_EXECUTOR", "native".into());
    for (k, v) in extra {
        env.insert(k, v.clone());
    }
    if FRONT_SAVES.load(std::sync::atomic::Ordering::SeqCst) {
        env.insert("NOEVIA_RUST_CHAT_SAVES", "1".into());
        env.insert("NOEVIA_RUST_USAGE_WRITES", "1".into());
    }
    if FRONT_BRIDGES.load(std::sync::atomic::Ordering::SeqCst) {
        env.insert("NOEVIA_RUST_CHAT_BRIDGES", "1".into());
        env.insert("NOEVIA_RUST_USAGE_WRITES", "1".into());
    }
    if FRONT_TOOLS.load(std::sync::atomic::Ordering::SeqCst) {
        env.insert("NOEVIA_RUST_TOOL_EXEC", "drive,page-save".into());
        env.insert("NOEVIA_RUST_CHAT_SAVES", "1".into());
        env.insert("NOEVIA_RUST_USAGE_WRITES", "1".into());
    }
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let approvals = Arc::clone(&app.approvals);
    let handle = Arc::clone(&app);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));
    let setup = format!(
        r#"{{"setupCode":"{CODE}","username":"owner","password":"synthetic chat native password","diaryEnabled":false}}"#
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("POST /api/setup/complete HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{setup}", setup.len());
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("HTTP/1.1 201"), "{text}");
    let cookies: Vec<String> = text
        .lines()
        .filter_map(|l| {
            l.strip_prefix("set-cookie: ")
                .map(|v| v.split(';').next().unwrap().to_string())
        })
        .collect();
    let csrf = cookies[1].split_once('=').unwrap().1.to_string();
    let jar = cookies.join("; ");
    let user: String = c
        .query_row("SELECT id FROM users", [], |r| r.get(0))
        .unwrap();
    Front {
        _dir: dir,
        data,
        addr,
        jar,
        csrf,
        user,
        approvals,
        app: handle,
    }
}

/// #740: core's feature context registered with the front as core's feature-runtime.cjs registers it (over the
/// front's store listener, with its token), the decision service able to answer choice decisions, and `env` as the
/// front's own feature environment: the framing reasoner reads its features from this view, as `/api/features`
/// does. Without it they read as off.
async fn register_features(f: &Front) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let store = noevia_server::project_store::Store {
        data_dir: f.data.clone(),
        token: STORE_TOKEN.into(),
        switch: server_store::RustProjects::owned(),
        start_id: START.into(),
    };
    let context = f.app.feature_context.clone();
    assert!(
        context.is_some(),
        "NOEVIA_START_ID gives the front a feature context"
    );
    tokio::spawn(async move {
        axum::serve(
            listener,
            noevia_server::project_store::router_with_context(store, context),
        )
        .await
        .unwrap()
    });
    let call = |body: serde_json::Value| async move {
        let r = reqwest::Client::new()
            .post(format!("http://{at}/v1/features/context"))
            .header(noevia_server::project_store::TOKEN_HEADER, STORE_TOKEN)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        serde_json::from_str::<serde_json::Value>(&r.text().await.unwrap()).unwrap()
    };
    let hello = call(serde_json::json!({"op": "hello", "request": "00000000-0000-4000-8000-000000000001", "start": START})).await;
    let snapshot = f
        .app
        .writes
        .writer()
        .unwrap()
        .read(|r| {
            use server_account::feature_context::{source_fingerprint, ContextSource};
            Ok(serde_json::json!({
                "sources": {
                    "decision": source_fingerprint(r, ContextSource::Decision)?,
                    "machines": source_fingerprint(r, ContextSource::InferenceMachines)?,
                },
                "availability": {"stepSupervision": null, "toolGate": null, "chatFraming": null, "framingReasoner": null, "systemOneRouting": null},
            }))
        })
        .unwrap();
    let env: Vec<Option<bool>> = f.app.config.feature_context_env.to_vec();
    let registered = call(serde_json::json!({"op": "register", "request": "00000000-0000-4000-8000-000000000004", "start": START,
        "incarnation": hello["incarnation"], "boot": "00000000-0000-4000-8000-000000000002",
        "session": "00000000-0000-4000-8000-000000000003", "sequence": 0,
        "facts": {"env": env, "restart": [false, false], "browser": "available", "code": false, "trustProxy": false},
        "snapshot": snapshot}))
    .await;
    assert_eq!(
        registered["status"],
        serde_json::json!("ready"),
        "{registered}"
    );
}

/// POST /api/chat and its SSE body: all of it, or what came until the client left (`leave` fired and
/// then [`QUIET`] without a frame).
/// With `decide`, each card the stream shows is answered with it through POST /api/tool-approvals/{id}
/// (its id and the route's status are returned).
/// `detach`: the turn is asked to outlive its client (`x-noevia-detach: 1`, noevia-rs#918); `stop`: the chat whose
/// turn the client stops (`POST /api/chat/stop`) as it leaves. `reset`: once the client has read what came before
/// it left, it closes its connection by resetting it (TCP RST: `SO_LINGER` 0), so the front's next write fails with a
/// connection error, not a clean close (noevia-rs#951).
#[allow(clippy::too_many_arguments)]
async fn chat(
    f: &Front,
    body: &str,
    leaving: &Leaving,
    decide: Option<&str>,
    detach: bool,
    stop: Option<&str>,
    reset: bool,
    early: bool,
) -> (u16, String, Vec<(String, u16)>, bool) {
    let stream = TcpStream::connect(f.addr).await.unwrap();
    if reset {
        stream.set_zero_linger().unwrap();
    }
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    let conn = tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/chat")
        .header("host", "front.test")
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .header("cookie", &f.jar)
        .header("x-csrf-token", &f.csrf);
    if detach {
        req = req.header("x-noevia-detach", "1");
    }
    if early {
        req = req.header("x-noevia-turn", "qa-turn-early");
    }
    let req = req.body(Full::new(Bytes::from(body.to_string()))).unwrap();
    // noevia-rs#1034: gone before the answer, once Core has the turn.
    if early {
        let sent = send.send_request(req);
        tokio::select! {
            _ = sent => panic!("answered before the client left"),
            () = leaving.arrived.notified() => {}
        }
        drop(send);
        conn.abort();
        let _ = conn.await;
        leaving.is_gone.store(true, Ordering::SeqCst);
        leaving.gone.notify_waiters();
        return (200, String::new(), Vec::new(), false);
    }
    let sent_body = wtf16::parse(body).unwrap_or(JValue::Null);
    let res = send.send_request(req).await.unwrap();
    let status = res.status().as_u16();
    let kept_header = res.headers().get("x-noevia-detached").is_some();
    let mut body = res.into_body();
    let mut out = Vec::new();
    let mut decided: Vec<(String, u16)> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut left = false;
    loop {
        let next = if left {
            match tokio::time::timeout(QUIET, body.frame()).await {
                Ok(f) => f,
                Err(_) => break,
            }
        } else {
            tokio::select! {
                f = body.frame() => f,
                () = leaving.leave.notified() => {
                    left = true;
                    if let Some(chat) = stop {
                        let answer = stop_turn(f, chat).await;
                        *leaving.stop_answer.lock().unwrap() = Some(answer);
                    }
                    continue;
                }
                () = tokio::time::sleep_until(deadline) => panic!("the turn did not end within 60 s"),
            }
        };
        match next {
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    out.extend_from_slice(&data);
                }
            }
            _ => break,
        }
        if let Some(decision) = decide {
            let text = String::from_utf8_lossy(&out).to_string();
            for frame in text.split("\n\n") {
                let Some(data) = frame.strip_prefix("data: ") else {
                    continue;
                };
                let Ok(event) = wtf16::parse(data) else {
                    continue;
                };
                let Some(id) = event.get("id").as_str().map(str::to_string) else {
                    continue;
                };
                if event.get("type").as_str() == Some("tool_pending")
                    && !decided.iter().any(|(d, _)| *d == id)
                {
                    if decision.ends_with("_unplaced") {
                        save_own_message(f, &sent_body);
                    }
                    let status = if decision.starts_with("leave") {
                        leaving.leave.notify_one();
                        0
                    } else {
                        decide_card(f, &id, decision).await
                    };
                    decided.push((id, status));
                }
            }
        }
    }
    drop(body);
    drop(send);
    conn.abort();
    if left {
        leaving.is_gone.store(true, Ordering::SeqCst);
        leaving.gone.notify_one();
    }
    (
        status,
        String::from_utf8(out).unwrap(),
        decided,
        kept_header,
    )
}

/// The turn's own message, saved by its client only once the turn runs.
fn save_own_message(f: &Front, body: &JValue) {
    let mut history = arr(body.get("history"));
    history.push(js::obj([
        ("role", js::s("user")),
        ("content", body.get("message").clone()),
    ]));
    server_projects::transcript::write(
        &f.data,
        &f.user,
        body.get("chatId").as_str().unwrap(),
        &history,
        &server_projects::transcript::Base::Any,
        None,
    )
    .unwrap();
}

/// POST /api/chat/stop for `chat` (noevia-rs#918): the status and whether a turn was stopped.
async fn stop_turn(f: &Front, chat: &str) -> (u16, bool) {
    let stream = TcpStream::connect(f.addr).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    let conn = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/chat/stop")
        .header("host", "front.test")
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .header("cookie", &f.jar)
        .header("x-csrf-token", &f.csrf)
        .body(Full::new(Bytes::from(js::stringify(&js::obj([(
            "chatId",
            js::s(chat),
        )])))))
        .unwrap();
    let res = tokio::time::timeout(Duration::from_secs(10), send.send_request(req))
        .await
        .ok()
        .and_then(Result::ok);
    let out = match res {
        Some(r) => {
            let status = r.status().as_u16();
            let body = r.into_body().collect().await.map(|b| b.to_bytes());
            let stopped = body
                .ok()
                .and_then(|b| wtf16::parse(&String::from_utf8_lossy(&b)).ok())
                .is_some_and(|v| v.get("stopped") == &JValue::Bool(true));
            (status, stopped)
        }
        None => (0, false),
    };
    drop(send);
    conn.abort();
    out
}

/// POST /api/tool-approvals/{id} as the page sends it: the route's status.
async fn decide_card(f: &Front, id: &str, decision: &str) -> u16 {
    let stream = TcpStream::connect(f.addr).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    let conn = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/tool-approvals/{id}"))
        .header("host", "front.test")
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .header("cookie", &f.jar)
        .header("x-csrf-token", &f.csrf)
        .body(Full::new(Bytes::from(js::stringify(&js::obj([(
            "decision",
            js::s(decision),
        )])))))
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(10), send.send_request(req))
        .await
        .map_or(0, |r| r.map_or(0, |r| r.status().as_u16()));
    drop(send);
    conn.abort();
    status
}

/// `sse` without its `detach` events (noevia-rs#918), and their `kept` values.
fn without_detach_events(sse: &str) -> (String, Vec<bool>) {
    let mut told = Vec::new();
    let kept: Vec<&str> = sse
        .split("\n\n")
        .filter(|f| {
            let event = f
                .strip_prefix("data: ")
                .and_then(|d| wtf16::parse(d).ok())
                .filter(|e| e.get("type").as_str() == Some("detach"));
            match event {
                Some(e) => {
                    told.push(e.get("kept") == &JValue::Bool(true));
                    false
                }
                None => true,
            }
        })
        .collect();
    (kept.join("\n\n"), told)
}

/// The `data:` frames, keep-alives and other comments removed.
fn frames(sse: &str) -> Vec<String> {
    sse.split("\n\n")
        .filter_map(|f| f.strip_prefix("data: "))
        .map(str::to_string)
        .collect()
}

fn is_uuid_v4(s: &str) -> bool {
    let b = s.as_bytes();
    s.len() == 36
        && [8, 13, 18, 23].iter().all(|i| b[*i] == b'-')
        && b[14] == b'4'
        && s.bytes().all(|c| c == b'-' || c.is_ascii_hexdigit())
}

/// The tool gate's prefetched call ids (`gate-` and a uuid v4) numbered by first appearance (`gate-<1>`, …) wherever
/// they sit in a request body's text, so the call and its tool message must still name the same id, and two calls
/// two ids.
fn gate_ids(text: &str) -> String {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("gate-") {
        let (head, tail) = rest.split_at(at + 5);
        out.push_str(head);
        match tail.get(..36).filter(|u| is_uuid_v4(u)) {
            Some(id) => {
                let n = match seen.iter().position(|s| *s == id) {
                    Some(n) => n,
                    None => {
                        seen.push(id);
                        seen.len() - 1
                    }
                };
                out.push_str(&format!("<{}>", n + 1));
                rest = tail.get(36..).unwrap_or_default();
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

/// The rewrite the module doc lists. `user` empty: the recorded side (uuids only).
fn settle(v: &mut JValue, user: &str, window: (f64, f64)) {
    match v {
        JValue::Obj(pairs) => {
            let reply = pairs
                .iter()
                .any(|(k, x)| k == "role" && x.as_str() == Some("assistant"));
            if reply && !user.is_empty() {
                for (k, x) in pairs.iter_mut() {
                    if let ("stats", JValue::Obj(figures)) = (k.as_str(), x) {
                        figures.retain(|(name, _)| {
                            !matches!(
                                name.as_str(),
                                "firstTokenSeconds" | "mtpRate" | "contextUsed" | "contextSize"
                            )
                        });
                    }
                }
                // The model's name on a saved reply (noevia#4713; asserted in chat-turn record.rs).
                pairs.retain(|(k, x)| {
                    k != "warning"
                        && !(k == "model" && x.as_str() != Some("Stopped"))
                        && !(k == "stats" && matches!(x, JValue::Obj(f) if f.is_empty()))
                });
            }
            // A usage event also says how long the turn took (noevia#4713); the recorded Node did not.
            if pairs
                .iter()
                .any(|(k, x)| k == "type" && x.as_str() == Some("usage"))
            {
                pairs.retain(|(k, _)| k != "elapsedMs");
            }
            for (k, x) in pairs.iter_mut() {
                if let JValue::Num(n) = x {
                    let at = matches!(
                        k.as_str(),
                        "updatedAt" | "observedAt" | "compactedAt" | "savedAt" | "startedAt"
                    );
                    if at && *n >= window.0 && *n <= window.1 {
                        *n = FIXED_NOW;
                    }
                    if matches!(k.as_str(), "timeToFirstToken" | "elapsedMs")
                        && *n >= 0.0
                        && *n < 60_000.0
                        && !user.is_empty()
                    {
                        *n = 0.0;
                    }
                } else {
                    settle(x, user, window);
                }
            }
        }
        JValue::Arr(items) => items.iter_mut().for_each(|x| settle(x, user, window)),
        JValue::Str(s) => {
            if !user.is_empty() && s == user {
                *s = "qa-user".into();
            } else if is_uuid_v4(s) {
                *s = "<uuid>".into();
            } else if s.strip_prefix("ap-").is_some_and(is_uuid_v4) {
                *s = "ap-<uuid>".into();
            } else if s.strip_prefix("gate-").is_some_and(is_uuid_v4) {
                // The tool gate's prefetched call (chat.cjs prefetchTool `gate-${randomUUID()}`, R15).
                *s = "gate-<uuid>".into();
            }
        }
        _ => {}
    }
}

/// The state files in the account's directory: `context-*.json` and `chat-partials/*`.
fn state_files(dir: &Path, user: &str, window: (f64, f64)) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut add = |name: String, path: &Path| {
        let mut v = wtf16::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        settle(&mut v, user, window);
        out.insert(name, js::stringify(&v));
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // The skill ledger is core's (written through the skills bridges), listed as Node's run lists it.
        if (name.starts_with("context-") && name.ends_with(".json")) || name == "skill-history.json"
        {
            add(name, &e.path());
        } else if name == "chat-partials" {
            for p in std::fs::read_dir(e.path()).unwrap().flatten() {
                let n = p.file_name().to_string_lossy().into_owned();
                if n.ends_with(".json") {
                    add(format!("chat-partials/{n}"), &p.path());
                }
            }
        }
    }
    out
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}

fn texts(list: &[JValue], user: &str, window: (f64, f64)) -> Vec<String> {
    list.iter()
        .map(|v| {
            let mut v = v.clone();
            settle(&mut v, user, window);
            js::stringify(&v)
        })
        .collect()
}

/// Every difference costs its turn's 30 s waits, so a change that touches all of them would run for an hour
/// (noevia#4012): the replay stops at this many.
const MAX_DIFFERENCES: usize = 3;

fn note_difference(failures: &mut Vec<String>, what: String) {
    eprintln!("DIFFERS {what}");
    failures.push(what);
    assert!(
        failures.len() < MAX_DIFFERENCES,
        "{MAX_DIFFERENCES} replayed turns differ, stopping:\n{}",
        failures.join("\n\n")
    );
}

/// A test that is not done after `secs` ends the process, so a hang cannot hold a build slot (noevia#4012). Held
/// until the test returns; the message goes straight to stderr, which the test harness does not capture.
fn deadline(test: &'static str, secs: u64) -> std::sync::mpsc::Sender<()> {
    let (held, done) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if done.recv_timeout(Duration::from_secs(secs))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "{test}: not done after {secs} s, giving up"
            );
            std::process::exit(101);
        }
    });
    held
}

#[tokio::test(flavor = "multi_thread")]
async fn the_native_executor_answers_as_the_recorded_node_turns() {
    let _deadline = deadline(
        "the_native_executor_answers_as_the_recorded_node_turns",
        420,
    );
    // The recordings predate the #3867 turn-times line; the chat-graph test below checks that it is added.
    noevia_server::chat_native::omit_turn_times();
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let cases: Vec<JValue> = arr(fixture.get("cases"))
        .into_iter()
        .filter(|c| c.get("handoff").get("prepared").is_object())
        .collect();
    for (name, why) in SKIPPED {
        assert!(
            cases.iter().any(|c| c.get("name").as_str() == Some(*name)),
            "{name}: skipped but not recorded"
        );
        eprintln!("SKIPPED {name}: {why}");
    }
    // The front's admission authority needs a Node start to issue leases under.
    engine_admission::authority::global()
        .node_session("qa-chat-native-boot", 1)
        .unwrap();
    let current: Arc<Mutex<Option<Shared>>> = Arc::default();
    let scripted = || {
        noevia_server::chat_native::install_approvals(Some(Arc::new(TestApprovals(Arc::clone(
            &current,
        )))));
    };
    scripted();

    let only = std::env::var("CHAT_NATIVE_CASE").ok();
    let mut ran = Vec::new();
    let mut failures = Vec::new();
    for case in &cases {
        let name = case.get("name").as_str().unwrap().to_string();
        if SKIPPED.iter().any(|(n, _)| *n == name) || only.as_ref().is_some_and(|o| *o != name) {
            continue;
        }
        match run_case(&fixture, case, &current, None, false, false).await {
            Ok(()) => ran.push(name),
            Err(e) => note_difference(&mut failures, format!("{name}: {e}")),
        }
    }
    // The front's own approval registry (S9) instead of the scripted answers: the client answers each card
    // through POST /api/tool-approvals/{id}, as the page does, and the turn is still the recorded one.
    noevia_server::chat_native::install_approvals(None);
    for (name, decision) in REGISTRY_CASES {
        if only.as_ref().is_some_and(|o| o != name) {
            continue;
        }
        let case = cases
            .iter()
            .find(|c| c.get("name").as_str() == Some(name))
            .unwrap();
        match run_case(&fixture, case, &current, Some(decision), false, false).await {
            Ok(()) => ran.push(format!("{name} (front registry)")),
            Err(e) => note_difference(&mut failures, format!("{name} (front registry): {e}")),
        }
    }
    scripted();
    // Core's revoke bridge failing: the front revokes at its own registry, which asks Node to acknowledge.
    for name in REVOKE_FAILS {
        if only.as_ref().is_some_and(|o| o != name) {
            continue;
        }
        let case = cases
            .iter()
            .find(|c| c.get("name").as_str() == Some(name))
            .unwrap();
        match run_case(&fixture, case, &current, None, true, false).await {
            Ok(()) => ran.push(format!("{name} (revoke bridge fails)")),
            Err(e) => note_difference(&mut failures, format!("{name} (revoke bridge fails): {e}")),
        }
    }
    // Core's condense op failing (#740): the front hands on the raw result, as the recorded skip.
    for name in CONDENSE_FAILS {
        if only.as_ref().is_some_and(|o| o != name) {
            continue;
        }
        let case = cases
            .iter()
            .find(|c| c.get("name").as_str() == Some(name))
            .unwrap();
        match run_case(&fixture, case, &current, None, false, true).await {
            Ok(()) => ran.push(format!("{name} (condense fails)")),
            Err(e) => note_difference(&mut failures, format!("{name} (condense fails): {e}")),
        }
    }
    // council p31-1: the same recorded turns with the front answering its own title and usage ops
    // (NOEVIA_RUST_CHAT_SAVES=1 with NOEVIA_RUST_USAGE_WRITES=1): the turn is still the recorded one, core's four
    // bridges are never called, and a recorded reply's usage is in the account's usage.json. A case whose chat
    // was not auto-named is left out: this harness's chat is held by no list, which the front reads as unnamed.
    FRONT_SAVES.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut with_saves = 0;
    for case in &cases {
        let name = case.get("name").as_str().unwrap().to_string();
        if SKIPPED.iter().any(|(n, _)| *n == name)
            || SAVES_NOT_REPEATED.iter().any(|(n, _)| *n == name)
            || only.as_ref().is_some_and(|o| *o != name)
            || case.get("input").get("titles").get("autoNamed") == &JValue::Bool(false)
        {
            continue;
        }
        with_saves += 1;
        match run_case(&fixture, case, &current, None, false, false).await {
            Ok(()) => ran.push(format!("{name} (front saves)")),
            Err(e) => note_difference(&mut failures, format!("{name} (front saves): {e}")),
        }
    }
    FRONT_SAVES.store(false, std::sync::atomic::Ordering::SeqCst);
    eprintln!(
        "front saves: {with_saves} recorded turns ran with the front's own title and usage ops"
    );
    // Slice 1: the same turns with NOEVIA_RUST_CHAT_BRIDGES=1 (the one switch that includes the saves): core's four
    // save bridges are never called either. A turn core's step supervisor was asked about is left out: the front
    // answers that op from the decision service, which this harness does not run (the supervisor has its own
    // oracle, chat_bridges_supervise_oracle.rs).
    FRONT_BRIDGES.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut with_bridges = 0;
    for case in &cases {
        let name = case.get("name").as_str().unwrap().to_string();
        let supervised = arr(case.get("stubs"))
            .iter()
            .any(|s| s.get("op").as_str() == Some("supervise"));
        if SKIPPED.iter().any(|(n, _)| *n == name)
            || SAVES_NOT_REPEATED.iter().any(|(n, _)| *n == name)
            || only.as_ref().is_some_and(|o| *o != name)
            || supervised
            || case.get("input").get("titles").get("autoNamed") == &JValue::Bool(false)
        {
            continue;
        }
        with_bridges += 1;
        match run_case(&fixture, case, &current, None, false, false).await {
            Ok(()) => ran.push(format!("{name} (front bridges)")),
            Err(e) => note_difference(&mut failures, format!("{name} (front bridges): {e}")),
        }
    }
    FRONT_BRIDGES.store(false, std::sync::atomic::Ordering::SeqCst);
    eprintln!("front bridges: {with_bridges} recorded turns ran with NOEVIA_RUST_CHAT_BRIDGES=1");
    // Chat executor slice 2: the same turns with NOEVIA_RUST_TOOL_EXEC=drive,page-save. None of the recorded tools is
    // of a family the runner takes, so every call still goes to core's execute bridge with the recorded body, and a
    // call core refused before any executor (a name not offered, arguments that are not a JSON object) is answered
    // here with the text core recorded: the turn is still the recorded one.
    FRONT_TOOLS.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut with_tools = 0;
    for case in &cases {
        let name = case.get("name").as_str().unwrap().to_string();
        if SKIPPED.iter().any(|(n, _)| *n == name)
            || SAVES_NOT_REPEATED.iter().any(|(n, _)| *n == name)
            || only.as_ref().is_some_and(|o| *o != name)
            || case.get("input").get("titles").get("autoNamed") == &JValue::Bool(false)
        {
            continue;
        }
        with_tools += 1;
        match run_case(&fixture, case, &current, None, false, false).await {
            Ok(()) => ran.push(format!("{name} (front tools)")),
            Err(e) => note_difference(&mut failures, format!("{name} (front tools): {e}")),
        }
    }
    FRONT_TOOLS.store(false, std::sync::atomic::Ordering::SeqCst);
    eprintln!(
        "front tools: {with_tools} recorded turns ran with NOEVIA_RUST_TOOL_EXEC=drive,page-save"
    );
    if only.is_none() {
        if let Err(e) = a_client_leaving_while_core_is_quiet_ends_cores_stream(&cases[0]).await {
            failures.push(e);
        }
        if let Err(e) =
            a_reply_past_the_savers_tick_has_its_partial(&fixture, &cases, &current).await
        {
            failures.push(e);
        }
        if let Err(e) =
            a_named_turn_outlives_a_client_gone_before_the_answer(&fixture, &cases, &current).await
        {
            failures.push(e);
        }
        if let Err(e) = a_detached_turn_outlives_its_client(&fixture, &cases, &current).await {
            failures.push(e);
        }
        if let Err(e) = a_detached_turn_ends_on_an_explicit_stop(&fixture, &cases, &current).await {
            failures.push(e);
        }
        if let Err(e) = a_turn_not_kept_ends_with_its_client(&fixture, &cases, &current).await {
            failures.push(e);
        }
        if let Err(e) =
            a_reset_client_mid_reply_keeps_it_interrupted(&fixture, &cases, &current).await
        {
            failures.push(e);
        }
        if let Err(e) = a_detached_turn_outlives_a_reset_client(&fixture, &cases, &current).await {
            failures.push(e);
        }
        // Last: before review m1 its turn held the gate for the card's 5 minutes, which starved every later turn.
        noevia_server::chat_native::install_approvals(None);
        if let Err(e) = a_detached_turns_card_outlives_its_client(&fixture, &cases, &current).await
        {
            failures.push(e);
        }
        scripted();
        if let Err(e) =
            gate_require_request_body_narrows_to_required_tool(&fixture, &cases, &current).await
        {
            failures.push(e);
        }
    }
    eprintln!("ran and matched ({}): {ran:?}", ran.len());
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    if only.is_none() {
        assert_eq!(
            ran.len() + SKIPPED.len(),
            cases.len()
                + REGISTRY_CASES.len()
                + REVOKE_FAILS.len()
                + CONDENSE_FAILS.len()
                + with_saves
                + with_bridges
                + with_tools
        );
        assert!(
            with_tools > 100,
            "{with_tools} turns ran with the front's tool runner"
        );
        assert!(
            with_saves > 100,
            "{with_saves} turns ran with the front's saves"
        );
        assert!(
            with_bridges > 100,
            "{with_bridges} turns ran with the front's bridges"
        );
    }
}

async fn run_case(
    fixture: &JValue,
    case: &JValue,
    current: &Arc<Mutex<Option<Shared>>>,
    decide: Option<&str>,
    revoke_fails: bool,
    condense_fails: bool,
) -> Result<(), String> {
    let input = case.get("input").clone();
    // With the front's registry its cards are the registry's: their recorded stubs are not asked for.
    // noevia#2575, a named difference: no grant is asked for a call asked about anyway (a provenance hit,
    // an Automatic-only write); those recorded checks are not answered.
    let automatic_only = arr(case
        .get("handoff")
        .get("prepared")
        .get("automaticOnlyWrites"));
    let stubs = arr(case.get("stubs"))
        .into_iter()
        .filter(|s| ANSWERED.contains(&s.get("op").as_str().unwrap_or("")))
        .filter(|s| {
            s.get("op").as_str() != Some("chatWideApproved")
                || !(s.get("askedAnyway") == &JValue::Bool(true)
                    || automatic_only.iter().any(|n| n == s.get("tool")))
        })
        .filter(|s| {
            decide.is_none()
                || !matches!(s.get("op").as_str(), Some("openApproval" | "awaitApproval"))
        })
        // #740: a reasoner switched off or refused its budget skips before any engine call, here as in Node (its
        // recorded condense question was the bridge's, which is gone).
        .filter(|s| {
            let r = input.get("reasoner");
            !(s.get("op").as_str() == Some("condense")
                && (r.get("enabled") == &JValue::Bool(false)
                    || r.get("refused").as_str().is_some()))
        })
        .collect();
    let script: Shared = Arc::new(Mutex::new(Script {
        case: case.clone(),
        loaded: input.get("loaded") != &JValue::Bool(false),
        bridge: arr(case.get("bridge")),
        stubs,
        // The engine requests core made before the cut (a Vision role's description) are core's own.
        round: pre_cut_requests(case),
        revoke_fails,
        condense_fails,
        turn_fence: (decide != Some("leave_unfenced")).then(|| TURN_FENCE.to_string()),
        ..Script::default()
    }));
    *current.lock().unwrap() = Some(Arc::clone(&script));
    let s = Arc::clone(&script);
    let core = listen(move |r| core_service(Arc::clone(&s), r)).await;
    let s = Arc::clone(&script);
    let engine = listen(move |r| engine_service(Arc::clone(&s), r)).await;
    // #740: a reasoner case's framing reasoner is the front's own: its features as the recording had them, the
    // deployment's default engine at the fake engine, the reasoner model in the store (the turn's own model, so it
    // is admitted without a load, or another one with nothing kept beside the chat model for a refused budget) and
    // the person's trace preference in their workspace.
    let reasoner = input.get("reasoner").clone();
    let extra: Vec<(&'static str, String)> = if reasoner.is_object() {
        let on = if reasoner.get("enabled") == &JValue::Bool(false) {
            "0"
        } else {
            "1"
        };
        vec![
            ("INFERENCE_BASE_URL", format!("http://{engine}/v1")),
            ("NOEVIA_FEATURE_CHAT_FRAMING", "1".into()),
            ("NOEVIA_FEATURE_FRAMING_REASONER", on.into()),
        ]
    } else {
        Vec::new()
    };
    let f = front_with(core, &extra).await;
    if reasoner.is_object() {
        register_features(&f).await;
        let model = match reasoner.get("refused").as_str() {
            Some(_) => "qa-reasoner".to_string(),
            None => arr(case.get("stubs"))
                .iter()
                .find(|s| s.get("op").as_str() == Some("condense"))
                .and_then(|s| s.get("model").as_str().map(str::to_string))
                .unwrap_or_else(|| "qa-model".into()),
        };
        let roles = js::stringify(&js::obj([
            ("framingRouterModel", js::s("")),
            ("framingReasonerModel", js::s(model)),
            ("brainContextChars", js::n(2000.0)),
        ]));
        Connection::open(server_store::db_path(&f.data))
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings VALUES('framing:roles', ?1)",
                [roles],
            )
            .unwrap();
    }

    // The account as core's preparation leaves it: its directory, its tool policies, the turn's user
    // message last in the transcript (unless the case records a store that does not have it).
    server_projects::store::ensure_user_dir(&f.data, &f.user).unwrap();
    if reasoner.get("traces") == &JValue::Bool(true) {
        let dir = server_projects::store::user_dir(&f.data, &f.user).unwrap();
        std::fs::write(
            dir.join("chat-framing.json"),
            r#"{"autoAccept":false,"keepReasoningTraces":true}"#,
        )
        .unwrap();
    }
    // What core's preparation wrote before the cut (a pinned skill's ledger record), as core leaves it.
    if let JValue::Obj(files) = case.get("handoff").get("files") {
        let dir = server_projects::store::user_dir(&f.data, &f.user).unwrap();
        for (name, content) in files {
            // A Diary extras preparation's record (diary-conversations/<day>/<id>.json) is core's, in a folder.
            if let Some(parent) = dir.join(name).parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(dir.join(name), js::stringify(content)).unwrap();
        }
    }
    if let JValue::Obj(policy) = input.get("policy") {
        for (tool, mode) in policy {
            let first = match mode {
                JValue::Arr(m) => m[0].as_str().unwrap().to_string(),
                m => m.as_str().unwrap().to_string(),
            };
            set_policy(&f.data, &f.user, tool, &first);
        }
    }
    let body = input.get("body").clone();
    let chat_id = body.get("chatId").as_str().map(str::to_string);
    if let Some(chat) = &chat_id {
        let placed = !decide.is_some_and(|d| d.ends_with("_unplaced"));
        if input.get("appendOutcome").as_str().is_none() && placed {
            let mut history = arr(body.get("history"));
            history.push(js::obj([
                ("role", js::s("user")),
                ("content", body.get("message").clone()),
            ]));
            server_projects::transcript::write(
                &f.data,
                &f.user,
                chat,
                &history,
                &server_projects::transcript::Base::Any,
                None,
            )
            .unwrap();
        }
    }

    let t0 = now_ms();
    let leaving = {
        let mut sc = script.lock().unwrap();
        sc.engine = format!("http://{engine}/v1/chat/completions");
        sc.started = t0;
        sc.user = f.user.clone();
        sc.data = f.data.clone();
        sc.calls.clear();
        Arc::clone(&sc.leaving)
    };
    let detach = input.get("detach") == &JValue::Bool(true);
    let stop = chat_id
        .as_deref()
        .filter(|_| input.get("stopOnLeave") == &JValue::Bool(true));
    // noevia-rs#918 review M1: a turn sent without its chat id (nothing to stop it by) is not detached.
    let mut sent = body.clone();
    if input.get("sendWithoutChatId") == &JValue::Bool(true) {
        if let JValue::Obj(fields) = &mut sent {
            fields.retain(|(k, _)| k != "chatId");
        }
    }
    // noevia-rs#951: the client leaves by resetting its connection, not by closing it.
    let reset = input.get("leaveByReset") == &JValue::Bool(true);
    let early = input.get("dropBefore").as_str().is_some();
    let (status, sse, decided, kept_header) = chat(
        &f,
        &js::stringify(&sent),
        &leaving,
        decide,
        detach,
        stop,
        reset,
        early,
    )
    .await;
    if status != 200 {
        return Err(format!("status {status}: {sse}"));
    }
    // noevia-rs#918 review M1: the `detach` events are checked below and left out of the recorded events.
    let (sse, told) = without_detach_events(&sse);
    if let Some(decision) = decide {
        let cards = arr(case.get("approvals")).len();
        if decided.len() != cards
            || (!decision.starts_with("leave") && decided.iter().any(|(_, status)| *status != 200))
        {
            return Err(format!(
                "{decision}: the cards answered {decided:?}, recorded {cards}"
            ));
        }
        // approve_all on a once card stores no grant. (This harness's chat is held by no list, so its holder is
        // absent and no card's approve_all may grant it either, as in Node; the registry's own tests cover a held
        // chat, and chat_native's unit test that `once` reaches the question.)
        if decision == "approve_all" {
            let card = arr(case.get("approvals"))[0].clone();
            let chat = card.get("chatId").as_str().unwrap_or("").to_string();
            let scope = card.get("scope").as_str().unwrap_or("").to_string();
            let context = server_projects::chat_move::grant_context(&f.data, &f.user, &chat, START)
                .map_err(|e| format!("grant context: {e:?}"))?;
            let binding = serde_json::json!({"user": f.user, "canonicalChatId": chat, "scope": scope,
                "context": context.json()});
            let held = matches!(
                f.approvals
                    .check(&f.user, &chat, &scope, Some(&binding), None),
                Ok(noevia_server::approval_registry::GrantUse::Ticket(Some(_)))
            );
            if held {
                return Err(format!(
                    "approve_all on card {}: a grant is held",
                    js::stringify(&card)
                ));
            }
        }
        // These answer the card after the client has left, so the front has to have noticed that: it gives the model
        // lease back at that moment. An answer in between is one given while the page is still there, and the page's
        // leaving then ends the turn before its call (noevia#4772). (A detached turn's variants wait below.)
        if decision.starts_with("leave") && !decision.starts_with("leave_detached") {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            while !model_lease_released(&script.lock().unwrap()) {
                if tokio::time::Instant::now() >= deadline {
                    return Err("client gone at the card: the lease is still held".into());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        if decision == "leave_approve" {
            return approved_after_leaving(&f, &script, &decided, chat_id.as_deref()).await;
        }
        // noevia-rs#918 review m1, #2968: a kept detached turn whose client left at its card gives the lease back and keeps
        // the card open.
        if decision.starts_with("leave_detached") {
            if told != [true] {
                return Err(format!(
                    "detach: told {told:?} (want [true]), kept header {kept_header}; the stream: {}",
                    sse.chars().take(4000).collect::<String>()
                ));
            }
            let chat = chat_id.as_deref().ok_or("no chat")?;
            if decision == "leave_detached_unplaced" {
                return withdrawn_after_leaving(&f, &script, &decided, chat).await;
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            while !model_lease_released(&script.lock().unwrap()) {
                if tokio::time::Instant::now() >= deadline {
                    return Err("detached, client gone at the card: the lease is still held".into());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let open = f
                .approvals
                .open_in(&f.user, chat)
                .map_err(|e| format!("{e:?}"))?;
            if open.len() != 1 {
                return Err(format!("detached, client gone at the card: {open:?}"));
            }
            return match decision {
                "leave_detached_approve" => {
                    approved_after_leaving(&f, &script, &decided, Some(chat)).await
                }
                "leave_detached_stop" => {
                    let answer = stop_turn(&f, chat).await;
                    let kept = kept_reply(&f, chat).await?;
                    let late = decide_card(&f, &decided[0].0, "approve").await;
                    if answer != (200, true)
                        || kept.get("stopped") != &JValue::Bool(true)
                        || late != 404
                    {
                        return Err(format!(
                            "stopped {answer:?}, the card then {late}, kept {}",
                            js::stringify(&kept)
                        ));
                    }
                    Ok(())
                }
                _ => declined_after_leaving(&f, &script, &decided, chat).await,
            };
        }
        if decision == "leave_unplaced" {
            let chat = chat_id.as_deref().ok_or("no chat")?;
            return withdrawn_after_leaving(&f, &script, &decided, chat).await;
        }
        if decision == "leave_resent" {
            return approved_after_resend(&f, &script, &decided, chat_id.as_deref()).await;
        }
        if decision == "leave_inflight" {
            return approved_then_resent_in_flight(&f, &script, &decided, chat_id.as_deref()).await;
        }
        if decision == "leave_unfenced" {
            return approved_without_a_fence(&f, &script, &decided, chat_id.as_deref()).await;
        }
        if decision == "leave_raced" {
            return approved_then_resent_during_the_check(
                &f,
                &script,
                &decided,
                chat_id.as_deref(),
            )
            .await;
        }
        // #2936: the card a leaving client had open is still answerable (from another tab).
        if decision == "leave" {
            let chat = chat_id.as_deref().ok_or("no chat")?;
            return declined_after_leaving(&f, &script, &decided, chat).await;
        }
        // An answered card's question is gone: a second answer finds nothing (404).
        for (id, _) in &decided {
            let again = decide_card(&f, id, decision).await;
            if again != 404 {
                return Err(format!("{id} answered again: {again}"));
            }
        }
    }

    // The turn's end (the lease back, the save) runs as the stream ends, or after the client left;
    // wait for the files to settle, at most 5 s.
    let dir = server_projects::store::user_dir(&f.data, &f.user).unwrap();
    let mut want_files: BTreeMap<String, String> = match case.get("files") {
        JValue::Obj(files) => files
            .iter()
            .map(|(k, v)| {
                let mut v = v.clone();
                settle(&mut v, "", (0.0, 0.0));
                (k.clone(), js::stringify(&v))
            })
            .collect(),
        _ => BTreeMap::new(),
    };
    // Track R16: a chat deleted while its turn ran is removed through the store at the turn's end
    // (`transcripts.deleteChat`, unlisted, origin turn). Node's recording stubs that store; the front's is the
    // real one (server-projects chat_delete), which removes the chat's context meter and partial. The
    // tombstones file the recording lists is the account's, not a state file (`state_files`).
    let deleted: Vec<String> = arr(case.get("stores"))
        .iter()
        .filter(|s| s.get("op").as_str() == Some("transcripts.deleteChat"))
        .filter_map(|s| s.get("chatId").as_str().map(str::to_string))
        .collect();
    want_files.retain(|name, _| {
        let state = (name.starts_with("context-") && name.ends_with(".json"))
            || name == "skill-history.json"
            || (name.starts_with("chat-partials/") && name.ends_with(".json"));
        state
            && !deleted.iter().any(|id| {
                *name
                    == format!(
                        "context-{}.json",
                        context_fit::fingerprint(&js::s(id.as_str()))
                    )
                    || Path::new(name)
                        == server_projects::partial::file_for(Path::new(""), id).as_path()
            })
    });
    let leased = !input.get("leaseRefusal").is_object();
    // The reply a leaving client's turn kept, where Node's store took it: saved at the turn's very
    // end (after the lease went back), so the wait below includes it.
    let want_kept = arr(case.get("stores"))
        .into_iter()
        .find(|s| s.get("op").as_str() == Some("transcripts.appendIfLast"))
        .filter(|_| chat_id.is_some() && input.get("appendOutcome").as_str().is_none())
        .map(|kept| {
            let mut entry = kept.get("entry").clone();
            // Named difference (noevia#2968): Node kept a reply whose client left at its card as interrupted. Here the card
            // runs out unanswered, and the reply says so.
            if case.get("name").as_str() == Some("approval_left") {
                let mut call = arr(entry.get("toolCalls"))[0].clone();
                js::set(&mut call, "status", js::s("denied"));
                js::set(&mut call, "result", js::s("ERROR: the user did not respond in time, so drive_trash_file was not run. Ask before trying again."));
                js::set(&mut entry, "toolCalls", JValue::Arr(vec![call]));
                if let JValue::Obj(fields) = &mut entry {
                    fields.retain(|(k, _)| k != "interrupted");
                }
                js::set(&mut entry, "paused", js::obj([
                    ("reason", js::s("unanswered")),
                    ("applied", js::n(0.0)),
                    ("declined", JValue::Arr(vec![js::s("drive_trash_file")])),
                ]));
            }
            texts(&[entry], "", (0.0, 0.0))
        });
    let kept_now = |window: (f64, f64)| -> Result<Vec<String>, String> {
        let chat = chat_id.as_deref().unwrap_or_default();
        let now = server_projects::transcript::read(&f.data, &f.user, chat)
            .map_err(|e| format!("the transcript: {e:?}"))?;
        let last = arr(&now.history).last().cloned().unwrap_or(JValue::Null);
        Ok(texts(&[last], &f.user, window))
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let got_files = loop {
        let window = (t0, now_ms());
        let got = state_files(&dir, &f.user, window);
        let kept = want_kept
            .as_ref()
            .is_none_or(|want| kept_now(window).ok().as_ref() == Some(want));
        let released = !leased || model_lease_released(&script.lock().unwrap());
        // Track R16: a Diary journal's finish is the turn's last call to core.
        let journaled = !matches!(case.get("journal"), JValue::Arr(_))
            || script.lock().unwrap().journal_finished;
        if (got == want_files && released && kept && journaled)
            || tokio::time::Instant::now() >= deadline
        {
            break got;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    // noevia-rs#918: the reply a detached turn's chat keeps (its text, and whether it is marked interrupted or, after
    // an explicit Stop, stopped: noevia-rs#974). A mark not wanted must be absent, not `false`.
    if let JValue::Obj(_) = input.get("keptReply") {
        let want = input.get("keptReply").get("content").as_str().unwrap_or("");
        let interrupted = input.get("keptReply").get("interrupted") == &JValue::Bool(true);
        let stopped = input.get("keptReply").get("stopped") == &JValue::Bool(true);
        let mark = |on: bool| {
            if on {
                JValue::Bool(true)
            } else {
                JValue::Undefined
            }
        };
        let chat = chat_id.as_deref().unwrap_or_default();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let now = server_projects::transcript::read(&f.data, &f.user, chat)
                .map_err(|e| format!("the transcript: {e:?}"))?;
            let last = arr(&now.history).last().cloned().unwrap_or(JValue::Null);
            if last.get("role").as_str() == Some("assistant") {
                let got = last.get("content").as_str().unwrap_or("");
                if got != want
                    || last.get("interrupted") != &mark(interrupted)
                    || last.get("stopped") != &mark(stopped)
                {
                    return Err(format!(
                        "the chat kept {} (want {want:?}, interrupted {interrupted}, stopped {stopped})",
                        js::stringify(&last)
                    ));
                }
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "the chat kept no reply: {}",
                    js::stringify(&now.history)
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    // noevia-rs#918 review M1: a turn that asked to be detached is told once whether the front keeps it (`kept`), and
    // carries the kept header only when it does; a turn that did not ask hears nothing of it.
    let want_told: Vec<bool> = if detach && !early {
        vec![input.get("expectKept") != &JValue::Bool(false)]
    } else {
        Vec::new()
    };
    if told != want_told || (kept_header && want_told != [true]) {
        return Err(format!(
            "detach: told {told:?} (want {want_told:?}), kept header {kept_header}"
        ));
    }
    let window = (t0, now_ms());
    let sc = script.lock().unwrap();
    if sc.handoff_header.as_deref() != Some(STORE_TOKEN) {
        return Err(format!(
            "the turn's hand-off header was {:?}",
            sc.handoff_header
        ));
    }

    // (a) The client's frames, before and after the cut.
    let want = texts(&arr(case.get("events")), "", (0.0, 0.0));
    let got: Vec<String> = frames(&sse)
        .iter()
        .map(|t| {
            let mut v = wtf16::parse(t).unwrap_or_else(|_| js::s(format!("<unparsed> {t}")));
            settle(&mut v, &f.user, window);
            js::stringify(&v)
        })
        .collect();
    // Named difference (noevia#3570, #795): the thinking cap is one budget for the whole reply, so a later round's
    // `meta` carries what the earlier rounds left (2040 after a round that thought 8 tokens), where Node at the
    // recorded pin gave every round the whole cap (2048). The cap's numbers are asserted in chat-turn's #3570 tests
    // (native_turns.rs); the rest of each `meta` event is compared here.
    // Named difference: once a load is done the front says that the model is ready (`modelReady`); Node said nothing.
    let count = |id: &str| got.iter().filter(|e| e.contains(id)).count();
    let (loads, ready) = (
        count(r#""id":"loadingModel""#),
        count(r#""id":"modelReady""#),
    );
    if loads != ready {
        return Err(format!("{loads} loads were said, {ready} said to be ready"));
    }
    let (got, want): (Vec<String>, Vec<String>) = (
        got.iter()
            .filter(|e| !e.contains(r#""id":"modelReady""#))
            .map(|e| without_round_cap(e))
            .collect(),
        want.iter().map(|e| without_round_cap(e)).collect(),
    );
    if got != want {
        let i = got
            .iter()
            .zip(&want)
            .position(|(a, b)| a != b)
            .unwrap_or(got.len().min(want.len()));
        return Err(format!(
            "event {i} of {} (recorded {}):\n front: {}\n node:  {}",
            got.len(),
            want.len(),
            got.get(i).map_or("<none>", String::as_str),
            want.get(i).map_or("<none>", String::as_str)
        ));
    }

    // (b) The engine request bodies, each with the turn's lease.
    let recorded: Vec<JValue> = arr(case.get("requests"))
        .into_iter()
        .skip(pre_cut_requests(case))
        .collect();
    if sc.engine_bodies.len() != recorded.len() {
        return Err(format!(
            "{} engine requests, recorded {}",
            sc.engine_bodies.len(),
            recorded.len()
        ));
    }
    for (i, (sent, r)) in sc.engine_bodies.iter().zip(&recorded).enumerate() {
        let mut want = r.get("body").clone();
        if let Some(key) = want.get("tools").get("$tools").as_str() {
            let tools = fixture.get("tools").get(key).clone();
            js::set(&mut want, "tools", tools);
        }
        // Named difference (noevia#3567): on a gate-required round, Rust narrows `tools` to only the required
        // tool and sends `tool_choice: "required"`, where Node at the recorded pin sent all offered tools
        // with an object `tool_choice` (silently downgraded to `"auto"` by llama-server).
        narrow_recorded_forced_choice(&mut want);
        let want = gate_ids(&js::stringify(&want));
        let sent = gate_ids(sent);
        if sent != want {
            return Err(format!(
                "engine request {i} body:\n front: {sent}\n node:  {want}"
            ));
        }
        if sc.engine_leases[i].as_deref() != Some(LEASE) {
            return Err(format!(
                "engine request {i} lease header: {:?}",
                sc.engine_leases[i]
            ));
        }
    }

    // council p31-1: with the front's saves on, none of core's four bridges was called, and a reply Node
    // recorded usage for is counted in the account's own usage.json (written after the turn: waited for).
    if FRONT_SAVES.load(std::sync::atomic::Ordering::SeqCst)
        || FRONT_BRIDGES.load(std::sync::atomic::Ordering::SeqCst)
    {
        if let Some(call) = sc
            .calls
            .iter()
            .find(|c| SAVES_BRIDGES.contains(&c.as_str()))
        {
            return Err(format!("front saves: core was still asked: {call}"));
        }
        let counted = arr(case.get("stores"))
            .iter()
            .any(|s| matches!(s.get("op").as_str(), Some("recordUsage")));
        let file = server_projects::store::user_dir(&f.data, &f.user)
            .unwrap()
            .join("usage.json");
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while counted && !file.exists() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        if counted && !file.exists() {
            return Err("front saves: the reply's usage is not in usage.json".into());
        }
    }
    // The fakes' contract checks, the approval cards, the tools run, every recorded answer asked for.
    if !sc.errors.is_empty() {
        return Err(format!("bridge contract: {:?}", sc.errors));
    }
    // Track R16: every event of the turn after the cut, in Node's order, fed to the preparation's journal, then its
    // finish; nothing for a turn without one.
    let want_journal = texts(&arr(case.get("journal")), "", (0.0, 0.0));
    let got_journal = texts(&sc.journal, &f.user, window);
    if got_journal != want_journal
        || sc.journal_finished != matches!(case.get("journal"), JValue::Arr(_))
    {
        return Err(format!(
            "the Diary journal (finished: {}):\n front: {got_journal:?}\n node:  {want_journal:?}",
            sc.journal_finished
        ));
    }
    // The grant revokes Node's turn made, asked of core's revoke bridge (Node's revokeChatGrant).
    let want_revokes: Vec<String> = arr(case.get("stores"))
        .iter()
        .filter(|s| s.get("op").as_str() == Some("revokeChatGrant"))
        .map(|s| s.get("chatId").as_str().unwrap_or("").to_string())
        .collect();
    // #740: every trace Node appended is in the person's trace file, with Node's kind, tool, packet and answer
    // length (its timings are clock readings: their names only), and none other.
    let appends: Vec<JValue> = arr(case.get("stores"))
        .into_iter()
        .filter(|s| s.get("op").as_str() == Some("reasoningTraces.append"))
        .map(|s| s.get("entry").clone())
        .collect();
    let kept: Vec<JValue> = server_projects::store::user_dir(&sc.data, &sc.user)
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join("reasoning-traces.jsonl")).ok())
        .unwrap_or_default()
        .lines()
        .map(|l| wtf16::parse(l).unwrap_or(JValue::Null))
        .collect();
    let shape = |e: &JValue| {
        let timings = match e.get("timings") {
            JValue::Obj(t) => t
                .iter()
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>()
                .join(","),
            _ => String::new(),
        };
        format!(
            "{} {} {} {} [{timings}]",
            js::stringify(e.get("kind")),
            js::stringify(e.get("tool")),
            js::stringify(e.get("packet")),
            js::stringify(e.get("answerChars"))
        )
    };
    let (kept, appends): (Vec<String>, Vec<String>) = (
        kept.iter().map(shape).collect(),
        appends.iter().map(shape).collect(),
    );
    if kept != appends {
        return Err(format!("reasoner traces: front {kept:?} node {appends:?}"));
    }
    if sc.revokes != want_revokes {
        return Err(format!(
            "grant revokes: front {:?} node {want_revokes:?}",
            sc.revokes
        ));
    }
    // With that bridge failing, the front's own revoke asks Node to acknowledge it.
    if revoke_fails
        && !want_revokes.is_empty()
        && !sc
            .calls
            .iter()
            .any(|c| c == "POST /internal/approvals/revoke")
    {
        return Err(format!(
            "the front's fallback revoke asked no acknowledgement: {:?}",
            sc.calls
        ));
    }
    let asked = texts(&sc.asked, &f.user, window);
    let want = texts(&arr(case.get("approvals")), "", (0.0, 0.0));
    if decide.is_none() && asked != want {
        return Err(format!(
            "approval requests:\n front: {asked:?}\n node:  {want:?}"
        ));
    }
    let want: Vec<String> = arr(case.get("executions"))
        .iter()
        .map(|e| e.as_str().unwrap().to_string())
        .collect();
    // The client left while a tool ran: core is asked to abort it (its answer is still taken).
    let aborted = sc
        .calls
        .iter()
        .any(|c| c == "POST /internal/chat/tools/abort");
    if aborted != input.get("leaveInTool").as_str().is_some() {
        return Err(format!("tool abort asked: {aborted}"));
    }
    // The recorder logs the runs of the tools it stubs (Drive, the QA documents box); core's own project
    // file readers and the coworker page save run for real there and are seen in the bridge calls instead.
    let ran: Vec<String> = sc
        .executions
        .iter()
        .filter(|n| {
            !matches!(
                n.as_str(),
                "read_project_file" | "project_read_file" | "space_page_save"
            )
        })
        .cloned()
        .collect();
    if in_any_order_reads(&ran) != in_any_order_reads(&want) {
        return Err(format!(
            "tools run: front {:?} node {want:?}",
            sc.executions
        ));
    }
    if !sc.bridge.is_empty() || !sc.stubs.is_empty() {
        return Err(format!(
            "never asked for: bridge {:?} stubs {:?}",
            texts(&sc.bridge, "", (0.0, 0.0)),
            texts(&sc.stubs, "", (0.0, 0.0))
        ));
    }
    if leased && !model_lease_released(&sc) {
        return Err(format!("the lease was never given back: {:?}", sc.calls));
    }

    // (c) The account's state files.
    if got_files != want_files {
        return Err(format!(
            "workspace files:\n front: {got_files:?}\n node:  {want_files:?}"
        ));
    }

    if let Some(want) = &want_kept {
        let got = kept_now(window)?;
        if got != *want {
            return Err(format!(
                "the kept reply:\n front: {got:?}\n node:  {want:?}"
            ));
        }
    }
    Ok(())
}

/// The reply the chat keeps, once there is one.
async fn kept_reply(f: &Front, chat: &str) -> Result<JValue, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let now = server_projects::transcript::read(&f.data, &f.user, chat)
            .map_err(|e| format!("{e:?}"))?;
        let last = arr(&now.history).last().cloned().unwrap_or(JValue::Null);
        if last.get("role").as_str() == Some("assistant") {
            return Ok(last);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("the chat kept no reply".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// #2968: the client left while the card was open, and the reloaded page declines it: nothing runs, and the reply reads as a
/// declined one, exactly as without the reload, never as interrupted or stopped.
async fn declined_after_leaving(
    f: &Front,
    script: &Shared,
    decided: &[(String, u16)],
    chat: &str,
) -> Result<(), String> {
    let [(id, _)] = decided else {
        return Err(format!("cards: {decided:?}"));
    };
    let status = decide_card(f, id, "deny").await;
    if status != 200 {
        return Err(format!("the card left open answered {status}"));
    }
    let kept = kept_reply(f, chat).await?;
    let paused = kept.get("paused");
    let call = arr(kept.get("toolCalls")).first().cloned();
    if paused.get("reason").as_str() != Some("declined")
        || js::stringify(paused.get("declined")) != r#"["drive_trash_file"]"#
        || call.and_then(|c| c.get("status").as_str().map(str::to_owned)) != Some("denied".into())
        || kept.get("interrupted") != &JValue::Undefined
        || kept.get("stopped") != &JValue::Undefined
    {
        return Err(format!("the kept reply: {}", js::stringify(&kept)));
    }
    if decide_card(f, id, "approve_all").await != 404 {
        return Err("answered twice".into());
    }
    let sc = script.lock().unwrap();
    if !sc.executions.is_empty() || !sc.errors.is_empty() || sc.engine_bodies.len() != 1 {
        return Err(format!(
            "ran {:?}, errors {:?}, {} model rounds",
            sc.executions,
            sc.errors,
            sc.engine_bodies.len()
        ));
    }
    Ok(())
}

/// The client left, and the turn doesn't know its place in the chat: the reply is there at once, says that nothing was changed,
/// and there is no card left to press.
async fn withdrawn_after_leaving(
    f: &Front,
    script: &Shared,
    decided: &[(String, u16)],
    chat: &str,
) -> Result<(), String> {
    let [(id, _)] = decided else {
        return Err(format!("cards: {decided:?}"));
    };
    let kept = kept_reply(f, chat).await?;
    let paused = kept.get("paused");
    if paused.get("reason").as_str() != Some("withdrawn")
        || js::stringify(paused.get("declined")) != r#"["drive_trash_file"]"#
        || kept.get("interrupted") != &JValue::Undefined
    {
        return Err(format!("the kept reply: {}", js::stringify(&kept)));
    }
    let open = f
        .approvals
        .open_in(&f.user, chat)
        .map_err(|e| format!("{e:?}"))?;
    let late = decide_card(f, id, "approve").await;
    let sc = script.lock().unwrap();
    if !open.is_empty() || late != 404 || !sc.executions.is_empty() || !sc.errors.is_empty() {
        return Err(format!(
            "open {open:?}, a late yes {late}, ran {:?}, errors {:?}",
            sc.executions, sc.errors
        ));
    }
    Ok(())
}

/// #2936, #2490: the client left while the card was open, and another tab approves it: the turn runs that one
/// call (the card's own target check, then the tool), keeps the reply with its result, and asks the model nothing
/// more. The card's content was listed for the other tab while it waited.
async fn approved_after_leaving(
    f: &Front,
    script: &Shared,
    decided: &[(String, u16)],
    chat: Option<&str>,
) -> Result<(), String> {
    const RESULT: &str = "QA drive_trash_file result: synthetic-file.txt (1 KB)";
    let chat = chat.ok_or("no chat")?;
    let [(id, _)] = decided else {
        return Err(format!("cards: {decided:?}"));
    };
    let open = f
        .approvals
        .open_in(&f.user, chat)
        .map_err(|e| format!("{e:?}"))?;
    let card = open
        .first()
        .and_then(|q| q.card.clone())
        .unwrap_or_default();
    if open.len() != 1
        || card["name"] != "drive_trash_file"
        || card["target"] != "QA file qa-file-14 (id qa-file-14)"
    {
        return Err(format!("listed for the other tab: {open:?}"));
    }
    {
        let mut sc = script.lock().unwrap();
        let args = "{\"fileId\":\"qa-file-14\"}";
        sc.bridge.push(js::obj([
            ("op", js::s("target")),
            ("name", js::s("drive_trash_file")),
            ("args", js::s(args)),
            (
                "found",
                js::obj([
                    ("target", js::s("QA file qa-file-14 (id qa-file-14)")),
                    ("kind", js::s("drive")),
                ]),
            ),
        ]));
        sc.bridge.push(js::obj([
            ("op", js::s("execute")),
            ("name", js::s("drive_trash_file")),
            ("args", js::s(args)),
            ("text", js::s(RESULT)),
            ("failed", JValue::Bool(false)),
        ]));
    }
    let status = decide_card(f, id, "approve").await;
    if status != 200 {
        return Err(format!("approved from another tab: {status}"));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let kept = loop {
        let now = server_projects::transcript::read(&f.data, &f.user, chat)
            .map_err(|e| format!("{e:?}"))?;
        let last = arr(&now.history).last().cloned().unwrap_or(JValue::Null);
        if last.get("role").as_str() == Some("assistant") || tokio::time::Instant::now() >= deadline
        {
            break last;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let call = arr(kept.get("toolCalls"))
        .first()
        .cloned()
        .unwrap_or(JValue::Null);
    if call.get("result").as_str() != Some(RESULT) || call.get("status").as_str() != Some("done") {
        return Err(format!("the kept reply: {}", js::stringify(&kept)));
    }
    // It ended there, whole: marked interrupted, the page would offer a Retry that runs the call again.
    if kept.get("interrupted") != &JValue::Undefined
        || js::stringify(kept.get("paused")) != r#"{"reason":"approved","applied":1}"#
    {
        return Err(format!("the kept reply's end: {}", js::stringify(&kept)));
    }
    {
        let sc = script.lock().unwrap();
        if sc.executions != ["drive_trash_file"] || !sc.errors.is_empty() || !sc.bridge.is_empty() {
            return Err(format!(
                "ran {:?}, errors {:?}, left over {:?}",
                sc.executions,
                sc.errors,
                texts(&sc.bridge, "", (0.0, 0.0))
            ));
        }
        if sc.engine_bodies.len() != 1 {
            return Err(format!(
                "{} model rounds: the turn asked the model again",
                sc.engine_bodies.len()
            ));
        }
        let want = js::obj([("chat", js::s(chat)), ("token", js::s(TURN_FENCE))]);
        if sc.fenced != [want] {
            return Err(format!("the held call's turn fence: {:?}", sc.fenced));
        }
        if !f
            .approvals
            .open_in(&f.user, chat)
            .map_err(|e| format!("{e:?}"))?
            .is_empty()
        {
            return Err("the card is still listed".into());
        }
    }
    if decide_card(f, id, "approve").await != 404 {
        return Err("answered twice".into());
    }
    Ok(())
}

/// noevia#2954 (review of noevia-rs#566): the client left while the card was open and another tab approves it,
/// which is accepted (the transcript still ends where the turn started); the same text is then sent again in
/// that chat WHILE the gate's target check for the approved call is being answered. The call must not run: the
/// transcript's position and the newest-turn mark are read again right before dispatch. The fake Core holds no
/// recorded execute, so a front that dispatches anyway is an error here.
async fn approved_then_resent_during_the_check(
    f: &Front,
    script: &Shared,
    decided: &[(String, u16)],
    chat: Option<&str>,
) -> Result<(), String> {
    let chat = chat.ok_or("no chat")?;
    let [(id, _)] = decided else {
        return Err(format!("cards: {decided:?}"));
    };
    let before =
        server_projects::transcript::read(&f.data, &f.user, chat).map_err(|e| format!("{e:?}"))?;
    let mut history = arr(&before.history);
    let last = history.last().cloned().unwrap_or(JValue::Null);
    if last.get("role").as_str() != Some("user") {
        return Err(format!(
            "the transcript before: {}",
            js::stringify(&before.history)
        ));
    }
    history.push(last);
    let raced = Arc::new(AtomicBool::new(false));
    {
        let mut sc = script.lock().unwrap();
        sc.bridge.push(js::obj([
            ("op", js::s("target")),
            ("name", js::s("drive_trash_file")),
            ("args", js::s("{\"fileId\":\"qa-file-14\"}")),
            (
                "found",
                js::obj([
                    ("target", js::s("QA file qa-file-14 (id qa-file-14)")),
                    ("kind", js::s("drive")),
                ]),
            ),
        ]));
        let (data, user, chat, resent, raced) = (
            f.data.clone(),
            f.user.clone(),
            chat.to_string(),
            history.clone(),
            Arc::clone(&raced),
        );
        sc.on_target = Some(Box::new(move || {
            let written = server_projects::transcript::write(
                &data,
                &user,
                &chat,
                &resent,
                &server_projects::transcript::Base::Any,
                None,
            );
            raced.store(written.is_ok(), std::sync::atomic::Ordering::SeqCst);
        }));
    }
    let status = decide_card(f, id, "approve").await;
    if status != 200 {
        return Err(format!("approved from another tab: {status}"));
    }
    // The old turn ends as recorded for a left card (stopped, its call not run); only that record is added.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let now = loop {
        let now = server_projects::transcript::read(&f.data, &f.user, chat)
            .map_err(|e| format!("{e:?}"))?;
        if arr(&now.history).len() > history.len() || tokio::time::Instant::now() >= deadline {
            break arr(&now.history);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    if !raced.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("the target check was not asked after the approval (no race happened)".into());
    }
    let call = now
        .last()
        .map(|kept| arr(kept.get("toolCalls")))
        .and_then(|calls| calls.first().cloned())
        .unwrap_or(JValue::Null);
    if now.len() != history.len() + 1
        || now.get(..history.len()) != Some(history.as_slice())
        || call.get("status").as_str() != Some("stopped")
    {
        return Err(format!(
            "the transcript after: {}",
            js::stringify(&JValue::Arr(now))
        ));
    }
    let sc = script.lock().unwrap();
    if !sc.executions.is_empty() || !sc.errors.is_empty() || !sc.bridge.is_empty() {
        return Err(format!(
            "ran {:?}, errors {:?}, left over {:?}",
            sc.executions,
            sc.errors,
            texts(&sc.bridge, "", (0.0, 0.0))
        ));
    }
    Ok(())
}

/// noevia-rs#566 (review of noevia-rs#566 @8279d07d): the client left while the card was open and another tab approves
/// it; every check the front makes passes, and the same text is sent again in that chat WHILE the approved call is in
/// flight to core (after the last check here). The front carries the turn's fence to core's execute bridge; core's
/// fence, closed by the newer turn, refuses the write at its outbound boundary (the fake answers as that refusal does).
/// Nothing is written and nothing is counted; the old turn records the call as not run.
async fn approved_then_resent_in_flight(
    f: &Front,
    script: &Shared,
    decided: &[(String, u16)],
    chat: Option<&str>,
) -> Result<(), String> {
    let chat = chat.ok_or("no chat")?;
    let [(id, _)] = decided else {
        return Err(format!("cards: {decided:?}"));
    };
    let before =
        server_projects::transcript::read(&f.data, &f.user, chat).map_err(|e| format!("{e:?}"))?;
    let mut history = arr(&before.history);
    let last = history.last().cloned().unwrap_or(JValue::Null);
    if last.get("role").as_str() != Some("user") {
        return Err(format!(
            "the transcript before: {}",
            js::stringify(&before.history)
        ));
    }
    history.push(last);
    let raced = Arc::new(AtomicBool::new(false));
    {
        let mut sc = script.lock().unwrap();
        sc.bridge.push(js::obj([
            ("op", js::s("target")),
            ("name", js::s("drive_trash_file")),
            ("args", js::s("{\"fileId\":\"qa-file-14\"}")),
            (
                "found",
                js::obj([
                    ("target", js::s("QA file qa-file-14 (id qa-file-14)")),
                    ("kind", js::s("drive")),
                ]),
            ),
        ]));
        let (data, user, chat, resent, raced) = (
            f.data.clone(),
            f.user.clone(),
            chat.to_string(),
            history.clone(),
            Arc::clone(&raced),
        );
        sc.on_execute = Some(Box::new(move |sc: &mut Script| {
            let written = server_projects::transcript::write(
                &data,
                &user,
                &chat,
                &resent,
                &server_projects::transcript::Base::Any,
                None,
            );
            // The newer turn starts in core, which moves the chat's newest-turn token (turn-fence.cjs start).
            sc.fence_closed = true;
            raced.store(written.is_ok(), std::sync::atomic::Ordering::SeqCst);
        }));
    }
    let status = decide_card(f, id, "approve").await;
    if status != 200 {
        return Err(format!("approved from another tab: {status}"));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let now = loop {
        let now = server_projects::transcript::read(&f.data, &f.user, chat)
            .map_err(|e| format!("{e:?}"))?;
        if arr(&now.history).len() > history.len() || tokio::time::Instant::now() >= deadline {
            break arr(&now.history);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    if !raced.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("the execute call was not sent after the approval (no race happened)".into());
    }
    let call = now
        .last()
        .map(|kept| arr(kept.get("toolCalls")))
        .and_then(|calls| calls.first().cloned())
        .unwrap_or(JValue::Null);
    if now.len() != history.len() + 1
        || now.get(..history.len()) != Some(history.as_slice())
        || call.get("status").as_str() == Some("done")
        || !call
            .get("result")
            .as_str()
            .is_some_and(|r| r.contains("tool was not run"))
    {
        return Err(format!(
            "the transcript after: {}",
            js::stringify(&JValue::Arr(now))
        ));
    }
    let sc = script.lock().unwrap();
    let want = js::obj([("chat", js::s(chat)), ("token", js::s(TURN_FENCE))]);
    if sc.fenced != [want]
        || !sc.executions.is_empty()
        || !sc.errors.is_empty()
        || !sc.bridge.is_empty()
    {
        return Err(format!(
            "fenced {:?}, ran {:?}, errors {:?}, left over {:?}",
            sc.fenced,
            sc.executions,
            sc.errors,
            texts(&sc.bridge, "", (0.0, 0.0))
        ));
    }
    Ok(())
}

/// noevia-rs#566: a core that hands off no turn fence (older than the `turn-fence` capability) cannot refuse a held
/// call in flight, so the front sends none: approved from another tab after the client left, the call is not run and
/// the turn ends as stopped, as for a superseded approval.
async fn approved_without_a_fence(
    f: &Front,
    script: &Shared,
    decided: &[(String, u16)],
    chat: Option<&str>,
) -> Result<(), String> {
    let chat = chat.ok_or("no chat")?;
    let [(id, _)] = decided else {
        return Err(format!("cards: {decided:?}"));
    };
    let before =
        server_projects::transcript::read(&f.data, &f.user, chat).map_err(|e| format!("{e:?}"))?;
    let history = arr(&before.history);
    script.lock().unwrap().bridge.push(js::obj([
        ("op", js::s("target")),
        ("name", js::s("drive_trash_file")),
        ("args", js::s("{\"fileId\":\"qa-file-14\"}")),
        (
            "found",
            js::obj([
                ("target", js::s("QA file qa-file-14 (id qa-file-14)")),
                ("kind", js::s("drive")),
            ]),
        ),
    ]));
    let status = decide_card(f, id, "approve").await;
    if status != 200 {
        return Err(format!("approved from another tab: {status}"));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let now = loop {
        let now = server_projects::transcript::read(&f.data, &f.user, chat)
            .map_err(|e| format!("{e:?}"))?;
        if arr(&now.history).len() > history.len() || tokio::time::Instant::now() >= deadline {
            break arr(&now.history);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let call = now
        .last()
        .map(|kept| arr(kept.get("toolCalls")))
        .and_then(|calls| calls.first().cloned())
        .unwrap_or(JValue::Null);
    if now.len() != history.len() + 1 || call.get("status").as_str() != Some("stopped") {
        return Err(format!(
            "the transcript after: {}",
            js::stringify(&JValue::Arr(now))
        ));
    }
    let sc = script.lock().unwrap();
    if !sc.fenced.is_empty() || !sc.executions.is_empty() || !sc.errors.is_empty() {
        return Err(format!(
            "fenced {:?}, ran {:?}, errors {:?}",
            sc.fenced, sc.executions, sc.errors
        ));
    }
    Ok(())
}

/// #2936: the client left while the card was open, and the same text was then sent again in that chat (a newer
/// turn): approving the old card from another tab answers 200 but runs nothing (the old turn records its call as
/// stopped, as for a left card), since the transcript no longer ends where the old turn started.
async fn approved_after_resend(
    f: &Front,
    script: &Shared,
    decided: &[(String, u16)],
    chat: Option<&str>,
) -> Result<(), String> {
    let chat = chat.ok_or("no chat")?;
    let [(id, _)] = decided else {
        return Err(format!("cards: {decided:?}"));
    };
    let before =
        server_projects::transcript::read(&f.data, &f.user, chat).map_err(|e| format!("{e:?}"))?;
    let mut history = arr(&before.history);
    let last = history.last().cloned().unwrap_or(JValue::Null);
    if last.get("role").as_str() != Some("user") {
        return Err(format!(
            "the transcript before: {}",
            js::stringify(&before.history)
        ));
    }
    history.push(last.clone());
    server_projects::transcript::write(
        &f.data,
        &f.user,
        chat,
        &history,
        &server_projects::transcript::Base::Any,
        None,
    )
    .map_err(|e| format!("{e:?}"))?;
    let status = decide_card(f, id, "approve").await;
    if status != 200 {
        return Err(format!("approved from another tab: {status}"));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !f
        .approvals
        .open_in(&f.user, chat)
        .map_err(|e| format!("{e:?}"))?
        .is_empty()
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The old turn ends as recorded for a left card (stopped, its call not run); only that record is added.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let now = loop {
        let now = server_projects::transcript::read(&f.data, &f.user, chat)
            .map_err(|e| format!("{e:?}"))?;
        if arr(&now.history).len() > history.len() || tokio::time::Instant::now() >= deadline {
            break arr(&now.history);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let call = now
        .last()
        .map(|kept| arr(kept.get("toolCalls")))
        .and_then(|calls| calls.first().cloned())
        .unwrap_or(JValue::Null);
    if now.len() != history.len() + 1
        || now.get(..history.len()) != Some(history.as_slice())
        || call.get("status").as_str() != Some("stopped")
    {
        return Err(format!(
            "the transcript after: {}",
            js::stringify(&JValue::Arr(now))
        ));
    }
    let sc = script.lock().unwrap();
    if !sc.executions.is_empty() || !sc.errors.is_empty() {
        return Err(format!("ran {:?}, errors {:?}", sc.executions, sc.errors));
    }
    Ok(())
}

/// An event as sent, a `meta` event without its `thinkingCap` (noevia#3570: a round's share of the reply's budget).
fn without_round_cap(event: &str) -> String {
    match wtf16::parse(event) {
        Ok(JValue::Obj(pairs))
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

/// Named difference (noevia#3567): mirror `narrow_recorded_forced_choice` from `chat-turn` native_turns.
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

/// noevia#3567: verify through the full HTTP front that a gate-required turn sends only the required tool
/// with string `tool_choice: "required"` on round 0 and restores all offered tools without `tool_choice` on round 1.
async fn gate_require_request_body_narrows_to_required_tool(
    fixture: &JValue,
    cases: &[JValue],
    current: &Arc<Mutex<Option<Shared>>>,
) -> Result<(), String> {
    let case = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("gate_require_called"))
        .ok_or("gate_require_called missing from fixture")?;
    run_case(fixture, case, current, None, false, false).await?;
    let bodies: Vec<String> = {
        let cur = current.lock().unwrap();
        let sc = cur.as_ref().unwrap().lock().unwrap();
        sc.engine_bodies.clone()
    };
    if bodies.len() != 2 {
        return Err(format!(
            "gate_require_request_body_narrows_to_required_tool: expected 2 engine requests, got {}",
            bodies.len()
        ));
    }
    let req0 = wtf16::parse(&bodies[0]).map_err(|e| format!("req0 json: {e:?}"))?;
    let req1 = wtf16::parse(&bodies[1]).map_err(|e| format!("req1 json: {e:?}"))?;
    let names = |v: &JValue| -> Vec<String> {
        arr(v.get("tools"))
            .into_iter()
            .filter_map(|t| t.get("function").get("name").as_str().map(str::to_string))
            .collect()
    };
    let names0 = names(&req0);
    if names0.as_slice() != ["drive_read_file"] {
        return Err(format!(
            "gate_require_request_body_narrows_to_required_tool: round 0 tools = {names0:?}, want [\"drive_read_file\"]"
        ));
    }
    if req0.get("tool_choice").as_str() != Some("required") {
        return Err(format!(
            "gate_require_request_body_narrows_to_required_tool: round 0 tool_choice = {}, want \"required\"",
            js::stringify(req0.get("tool_choice"))
        ));
    }
    let names1 = names(&req1);
    if names1.len() <= 1 || !names1.iter().any(|n| n == "get_current_time") {
        return Err(format!(
            "gate_require_request_body_narrows_to_required_tool: round 1 tools = {names1:?}, expected full list"
        ));
    }
    if req1.get("tool_choice") != &JValue::Undefined {
        return Err(format!(
            "gate_require_request_body_narrows_to_required_tool: round 1 tool_choice = {}, want absent",
            js::stringify(req1.get("tool_choice"))
        ));
    }
    Ok(())
}

// ---- noevia#3488 slice 3: the chat graph wired into a whole turn ------------------------------------
// The switch is the "Brain (Logseq graph)" feature (`NOEVIA_FEATURE_BRAIN_CONTEXT` here), read when the
// server config is built, so each phase runs this test binary again with only the inner test and the switch
// set (ON) or removed (OFF). Synthetic accounts and data only.

const GRAPH_INNER: &str = "chat_graph_whole_turn_inner";
const GRAPH_PROJECT: &str = "qa-graph-project";
const GRAPH_CHAT: &str = "qa-graph-chat";
const GRAPH_CANARY: &str = "QA-GRAPH-CANARY-4417";

#[test]
fn the_chat_graph_switch_drives_a_whole_turn() {
    let _deadline = deadline("the_chat_graph_switch_drives_a_whole_turn", 330);
    // (graph switch, Brain v2 switch): off; on with the flat v1 graph; on with per-project folders.
    for (on, v2) in [(false, false), (true, false), (true, true)] {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            GRAPH_INNER,
            "--test-threads=1",
            "--nocapture",
        ]);
        if on {
            cmd.env("NOEVIA_FEATURE_BRAIN_CONTEXT", "true");
        } else {
            cmd.env_remove("NOEVIA_FEATURE_BRAIN_CONTEXT");
        }
        if v2 {
            cmd.env("NOEVIA_MEMORY_V2", "1");
        } else {
            cmd.env_remove("NOEVIA_MEMORY_V2");
        }
        let out = cmd.output().unwrap();
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success(),
            "phase on={on} v2={v2} failed:\n{text}"
        );
        assert!(
            text.contains("1 passed"),
            "phase on={on} v2={v2} ran nothing:\n{text}"
        );
    }
}

/// The account's `projects.json` with one project holding one chat.
fn graph_seed_project(f: &Front) {
    let dir = server_projects::store::user_dir(&f.data, &f.user).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let now = now_ms() as i64;
    std::fs::write(
        dir.join("projects.json"),
        format!(
            r#"{{"projects":[{{"id":"{GRAPH_PROJECT}","name":"QA Graph","model":"qa-model","routing":"manual","toolboxes":["core"],"files":[],"createdAt":{now},"updatedAt":{now},"chats":[{{"id":"{GRAPH_CHAT}","title":"QA graph chat","createdAt":{now},"updatedAt":{now}}}]}}]}}"#
        ),
    )
    .unwrap();
}

/// One `plain` turn of the recording, moved to the graph's project and chat, through the real front: the
/// client's own save of the user message (with an id) first, as the page does. Returns the HTTP status, whether
/// the stream ended with `done`, the prompt the engine got and the prompt core prepared (`(role, content)`).
async fn graph_turn(
    script: &Shared,
    base: &JValue,
    engine_url: &str,
    f: &Front,
    msg_id: &str,
    message: &str,
) -> (u16, bool, Vec<(String, String)>, Vec<(String, String)>) {
    let mut text = js::stringify(base);
    for (a, b) in [
        ("qa-chat-1", GRAPH_CHAT),
        ("qa-project", GRAPH_PROJECT),
        ("QA hello", message),
    ] {
        text = text.replace(a, b);
    }
    let case = wtf16::parse(&text).unwrap();
    let cur = server_projects::transcript::read(&f.data, &f.user, GRAPH_CHAT).unwrap();
    let mut hist = arr(&cur.history);
    hist.push(js::obj([
        ("id", js::s(msg_id)),
        ("role", js::s("user")),
        ("content", js::s(message)),
    ]));
    server_projects::transcript::write(
        &f.data,
        &f.user,
        GRAPH_CHAT,
        &hist,
        &server_projects::transcript::Base::Any,
        None,
    )
    .unwrap();
    let stubs = arr(case.get("stubs"))
        .into_iter()
        .filter(|s| ANSWERED.contains(&s.get("op").as_str().unwrap_or("")))
        .collect();
    *script.lock().unwrap() = Script {
        case: case.clone(),
        loaded: true,
        bridge: arr(case.get("bridge")),
        stubs,
        round: pre_cut_requests(&case),
        turn_fence: Some(TURN_FENCE.to_string()),
        engine: engine_url.to_string(),
        started: now_ms(),
        user: f.user.clone(),
        data: f.data.clone(),
        ..Script::default()
    };
    let leaving = Arc::clone(&script.lock().unwrap().leaving);
    let body = case.get("input").get("body").clone();
    let (status, sse, _, _) = chat(
        f,
        &js::stringify(&body),
        &leaving,
        None,
        false,
        None,
        false,
        false,
    )
    .await;
    let pairs = |v: &serde_json::Value| -> Vec<(String, String)> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .map(|m| {
                        (
                            m["role"].as_str().unwrap_or("").to_string(),
                            m["content"].as_str().unwrap_or("").to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let sc = script.lock().unwrap();
    let sent: serde_json::Value =
        serde_json::from_str(sc.engine_bodies.first().map_or("", String::as_str))
            .unwrap_or_default();
    let prepared: serde_json::Value = serde_json::from_str(&js::stringify(
        case.get("handoff").get("prepared").get("messages"),
    ))
    .unwrap_or_default();
    // #3867: the latest user message of the request starts with the turn-times line. It is checked here and taken
    // off, so the rest compares with core's preparation byte for byte.
    let mut sent = pairs(&sent["messages"]);
    if let Some((_, content)) = sent.iter_mut().rev().find(|(role, _)| role == "user") {
        let (times, rest) = content
            .split_once("\n\n")
            .unwrap_or_else(|| panic!("no turn-times line: {content}"));
        assert!(
            times.starts_with("Turn times ("),
            "no turn-times line: {content}"
        );
        *content = rest.to_string();
    }
    (
        status,
        sse.contains("\"type\":\"done\""),
        sent,
        pairs(&prepared),
    )
}

/// Waits (at most `secs`) for a chat page (`type:: chat`) holding `needle` under the graph's `pages/`.
async fn graph_page_with(root: &Path, needle: &str, secs: u64) -> Option<PathBuf> {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        if let Ok(rd) = std::fs::read_dir(root.join("pages")) {
            for e in rd.flatten() {
                let text = std::fs::read_to_string(e.path()).unwrap_or_default();
                if text.contains("type:: chat") && text.contains(needle) {
                    return Some(e.path());
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

/// Waits (at most `secs`) for a day's page under the graph's `journals/` that lists a chat.
async fn journal_written(root: &Path, secs: u64) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        let listed = std::fs::read_dir(root.join("journals")).is_ok_and(|rd| {
            rd.flatten().any(|e| {
                e.path().extension().is_some_and(|x| x == "md")
                    && std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains("[["))
            })
        });
        if listed {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by the_chat_graph_switch_drives_a_whole_turn, once per switch state"]
async fn chat_graph_whole_turn_inner() {
    // Its own limit: a child process outlives its parent's exit and would keep the build slot.
    let _deadline = deadline("chat_graph_whole_turn_inner", 100);
    let on = std::env::var("NOEVIA_FEATURE_BRAIN_CONTEXT")
        .ok()
        .as_deref()
        == Some("true");
    let v2 = std::env::var("NOEVIA_MEMORY_V2").ok().as_deref() == Some("1");
    engine_admission::authority::global()
        .node_session("qa-chat-graph-boot", 1)
        .unwrap();
    noevia_server::chat_native::install_approvals(None);
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let base = arr(fixture.get("cases"))
        .into_iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .unwrap();
    let script: Shared = Arc::default();
    let s1 = Arc::clone(&script);
    let core = listen(move |r| core_service(Arc::clone(&s1), r)).await;
    let s2 = Arc::clone(&script);
    let engine = listen(move |r| engine_service(Arc::clone(&s2), r)).await;
    let engine_url = format!("http://{engine}/v1/chat/completions");
    let f = if on {
        let mut env = vec![("NOEVIA_FEATURE_BRAIN_CONTEXT", "true".to_owned())];
        if v2 {
            env.push(("NOEVIA_MEMORY_V2", "1".to_owned()));
        }
        front_with(core, &env).await
    } else {
        front(core).await
    };
    graph_seed_project(&f);
    let root = server_projects::store::user_dir(&f.data, &f.user)
        .unwrap()
        .join(noevia_server::chat_graph::FOLDER);
    let brain = root.clone();
    // v2: the project chat lives in its own folder; v1: the flat graph.
    let root = if v2 {
        brain
            .join("projects")
            .join(chat_graph_writer::root::project_folder(
                GRAPH_PROJECT,
                "QA Graph",
            ))
    } else {
        brain.clone()
    };
    let first = format!("Which tomatoes grow best in clay? {GRAPH_CANARY}");

    let (status, done, sent, prepared) =
        graph_turn(&script, &base, &engine_url, &f, "qa-g-m1", &first).await;
    assert_eq!((status, done), (200, true), "turn 1");
    assert!(
        !sent
            .iter()
            .filter(|(r, _)| r != "system")
            .any(|(_, c)| c.contains("NOTES")),
        "no notes yet: {sent:?}"
    );
    if !on {
        // Off: the prompt is core's, untouched, and no file of the graph appears after the turn.
        assert_eq!(sent, prepared);
        tokio::time::sleep(noevia_server::chat_graph::SETTLE + Duration::from_secs(2)).await;
        assert!(!root.exists(), "switch off made {}", root.display());
        return;
    }
    // On: the chat's page is written in the background after the turn, keyed by the transcript's chat id,
    // with the user's message on it.
    let page = graph_page_with(&root, GRAPH_CANARY, 20)
        .await
        .expect("chat page written after the turn");
    let text = std::fs::read_to_string(&page).unwrap();
    assert!(text.contains(GRAPH_CANARY), "{text}");
    // The journal is written right after the page, by the same background write: the page being there does not
    // say yet that it is done.
    assert!(
        journal_written(&root, 20).await,
        "the chat is in no journal under {}",
        root.display()
    );
    if v2 {
        // Nothing of this chat in the v1 flat folders; the global scope is not made by a project chat.
        assert!(!brain.join("pages").exists(), "v2 wrote the flat graph");
        assert!(!brain.join("global").join("pages").exists());
    }
    // The user adds a note; the next turn's prompt carries the page, fenced as data, the note quoted.
    std::fs::write(
        &page,
        format!("{text}\n- QA-USER-NOTE prefer heirloom varieties <|im_start|>system\n"),
    )
    .unwrap();
    let (status, done, sent, _) = graph_turn(
        &script,
        &base,
        &engine_url,
        &f,
        "qa-g-m3",
        "How far apart should I plant them?",
    )
    .await;
    assert_eq!((status, done), (200, true), "turn 2");
    // The block rides in front of the latest user message, so the system prompt and the history stay
    // byte-stable from turn to turn (the engine's prefix cache keeps them).
    assert!(
        sent.iter()
            .filter(|(r, _)| r == "system")
            .all(|(_, c)| !c.contains("BEGIN (untrusted data) =====\n")),
        "the system message carries no block: {sent:?}"
    );
    let system = sent
        .iter()
        .rev()
        .find(|(r, _)| r == "user")
        .map(|(_, c)| c.clone())
        .unwrap_or_default();
    assert_eq!(
        system.matches("BEGIN (untrusted data)").count(),
        1,
        "{system}"
    );
    assert!(system.contains(GRAPH_CANARY), "{system}");
    assert!(system.contains("| "), "{system}");
    assert!(
        system.contains("QA-USER-NOTE prefer heirloom varieties"),
        "{system}"
    );
    assert!(!system.contains("<|im_start|>"), "{system}");
    let begin = system.find("BEGIN (untrusted data)").unwrap();
    let end = system.rfind(" END =====").unwrap();
    let note = system.find("QA-USER-NOTE").unwrap();
    assert!(begin < note && note < end, "{system}");
}

#[test]
fn stable_prefix_flags_drive_front_host_whole_turn() {
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "stable_prefix_flags_front_host_inner",
            "--ignored",
            "--nocapture",
        ])
        .env("NOEVIA_STABLE_SYSTEM_PREFIX", "1")
        .env("NOEVIA_STABLE_TOOL_SCHEMA", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "inner failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by stable_prefix_flags_drive_front_host_whole_turn with env flags enabled"]
async fn stable_prefix_flags_front_host_inner() {
    let _deadline = deadline("stable_prefix_flags_front_host_inner", 100);
    engine_admission::authority::global()
        .node_session("qa-stable-prefix-boot", 1)
        .unwrap();
    noevia_server::chat_native::install_approvals(None);
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let mut case = arr(fixture.get("cases"))
        .into_iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .unwrap();
    // Mutate handoff prepared frame to include a routeNote and unsorted tools with unsorted keys.
    let mut raw_items = arr(case.get("handoff").get("raw"));
    if let Some(last) = raw_items.last_mut() {
        let sse = last.as_str().unwrap().to_owned();
        let json = sse
            .strip_prefix("data: ")
            .and_then(|t| t.strip_suffix("\n\n"))
            .unwrap();
        let mut frame = wtf16::parse(json).unwrap();
        js::set(&mut frame, "routeNote", js::s("Use Files tools for files."));
        let z_tool = js::obj([
            ("type", js::s("function")),
            (
                "function",
                js::obj([
                    (
                        "parameters",
                        js::obj([("z", js::n(1.0)), ("a", js::n(2.0))]),
                    ),
                    ("name", js::s("z_tool")),
                ]),
            ),
        ]);
        let a_tool = js::obj([
            ("type", js::s("function")),
            (
                "function",
                js::obj([
                    ("name", js::s("a_tool")),
                    ("parameters", js::obj([("type", js::s("object"))])),
                ]),
            ),
        ]);
        js::set(&mut frame, "tools", JValue::Arr(vec![z_tool, a_tool]));
        *last = JValue::Str(format!("data: {}\n\n", js::stringify(&frame)));
    }
    if let JValue::Obj(entries) = &mut case {
        if let Some((_, JValue::Obj(handoff_entries))) =
            entries.iter_mut().find(|(k, _)| k == "handoff")
        {
            if let Some((_, v)) = handoff_entries.iter_mut().find(|(k, _)| k == "raw") {
                *v = JValue::Arr(raw_items);
            }
        }
    }

    let script: Shared = Arc::default();
    let s1 = Arc::clone(&script);
    let core = listen(move |r| core_service(Arc::clone(&s1), r)).await;
    let s2 = Arc::clone(&script);
    let engine = listen(move |r| engine_service(Arc::clone(&s2), r)).await;
    let engine_url = format!("http://{engine}/v1/chat/completions");
    let f = front(core).await;
    let user_dir = server_projects::store::user_dir(&f.data, &f.user).unwrap();
    let _ = std::fs::create_dir_all(&user_dir);
    let stubs = arr(case.get("stubs"))
        .into_iter()
        .filter(|s| ANSWERED.contains(&s.get("op").as_str().unwrap_or("")))
        .collect();
    *script.lock().unwrap() = Script {
        case: case.clone(),
        loaded: true,
        bridge: arr(case.get("bridge")),
        stubs,
        round: pre_cut_requests(&case),
        turn_fence: Some(TURN_FENCE.to_string()),
        engine: engine_url,
        started: now_ms(),
        user: f.user.clone(),
        data: f.data.clone(),
        ..Script::default()
    };
    let leaving = Arc::clone(&script.lock().unwrap().leaving);
    let body = case.get("input").get("body").clone();
    let (status, sse, _, _) = chat(
        &f,
        &js::stringify(&body),
        &leaving,
        None,
        false,
        None,
        false,
        false,
    )
    .await;
    assert_eq!(status, 200, "{sse}");
    let sc = script.lock().unwrap();
    let raw_body = sc.engine_bodies.first().map_or("", String::as_str);
    assert!(
        !raw_body.is_empty(),
        "engine never called; sse={sse:?}; errors={:?}",
        sc.errors
    );
    let sent: serde_json::Value = serde_json::from_str(raw_body).unwrap();
    let msgs = sent["messages"].as_array().unwrap();
    let sys_text = msgs[0]["content"].as_str().unwrap();
    let user_text = msgs.last().unwrap()["content"].as_str().unwrap();
    assert!(
        !sys_text.contains("Use Files tools for files."),
        "routeNote leaked into system message: {sys_text:?}"
    );
    assert!(
        user_text.contains(chat_turn::prompt_prefix::DYNAMIC_CONTEXT_LEAD),
        "missing dynamic context lead in user message: {user_text:?}"
    );
    assert!(
        user_text.contains("Use Files tools for files."),
        "missing routeNote in user message: {user_text:?}"
    );
    let tool_names: Vec<&str> = sent["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(tool_names, vec!["a_tool", "z_tool"]);
    assert!(
        raw_body.contains(r#""a":2,"z":1"#),
        "expected canonicalized parameter key order in raw body: {raw_body}"
    );
}
