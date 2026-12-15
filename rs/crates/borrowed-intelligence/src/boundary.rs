//! The outgoing request boundary (BORROWED-INTELLIGENCE.md: "Enforce consent before sending
//! context, attachments, tool results or retries").
//!
//! Every attempt, first send, retry and fallback alike, goes through [`Borrower::dispatch`], and
//! nothing else can reach the transport:
//!
//! 1. the feature flag is on (default OFF), and the request was prepared by this borrower;
//! 2. the attempt names a registered endpoint ([`Registry`]); the address, provider, intermediary
//!    and model come from the registry, never from the caller;
//! 3. the token verifies (MAC, canonical encoding, window);
//! 4. the grant binds exactly that endpoint id, provider, intermediary and model, and this
//!    request's account, project and purpose;
//! 5. the packet is compiled from the grant's categories only, is scanned in full, and is not empty;
//! 6. the final bytes hold none of the withheld text;
//! 7. a non-consuming ledger look refuses early, before any connection;
//! 8. the connection is opened, **then** the send gate is taken and the ledger admits the use
//!    (not revoked, not expired, `once` not consumed, state durable) and the bytes are written,
//!    all under the gate, which a revocation also needs. A revoke that wins the gate stops the
//!    send with nothing written; one that comes later waits for the write.
//!
//! Any refusal stops before bytes are written. [`Borrower::run`] chains attempts, each with its own
//! grant (a grant is used once per run, even a `window` one), and ends on the local path when none
//! succeeds, in particular on a quota refusal.
//!
//! The registry accepts loopback addresses only: 1F is built on a mock endpoint and cannot reach a
//! real provider whatever an endpoint says.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::grant::{valid_ident, verify, BorrowGrant, BorrowKey, GrantError, MAX_IDENT_LEN};
use crate::ledger::{Ledger, LedgerError};
use crate::packet::{compile, BorrowRequest, Packet, Policy};

/// The feature flag. Off unless the host constructs it on; `Default` is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flag(bool);

impl Flag {
    pub const OFF: Flag = Flag(false);
    pub const ON: Flag = Flag(true);

    pub fn is_on(self) -> bool {
        self.0
    }
}

/// Where a model is served, as the host's trusted configuration says: the endpoint id the grant
/// names, the actual provider, the intermediary if any, the model, and the address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub id: String,
    pub provider: String,
    pub intermediary: String,
    pub model: String,
    pub addr: SocketAddr,
}

/// The trusted table of endpoints. An attempt names an id; everything else about where the bytes
/// go is read from here. Only loopback addresses can be registered in this build.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    endpoints: HashMap<String, Endpoint>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, e: Endpoint) -> Result<(), String> {
        if !e.addr.ip().is_loopback() {
            return Err("only loopback endpoints can be registered in the mock-only build".into());
        }
        let ident_ok = |s: &str| !s.is_empty() && s.len() <= MAX_IDENT_LEN;
        if ![&e.id, &e.provider, &e.intermediary, &e.model]
            .iter()
            .all(|s| ident_ok(s))
        {
            return Err("endpoint fields must be non-empty identifiers".into());
        }
        if self.endpoints.contains_key(&e.id) {
            return Err("endpoint id is already registered".into());
        }
        self.endpoints.insert(e.id.clone(), e);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Endpoint> {
        self.endpoints.get(id)
    }
}

/// One try: a registered endpoint id and the token that authorises it. `Debug` hides the token.
#[derive(Clone)]
pub struct Attempt {
    pub endpoint_id: String,
    pub token: String,
}

impl std::fmt::Debug for Attempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attempt")
            .field("endpoint_id", &self.endpoint_id)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    FeatureOff,
    /// The prepared request belongs to another borrower.
    WrongBorrower,
    UnknownEndpoint,
    Grant(GrantError),
    Ledger(LedgerError),
    /// The grant does not bind this field of the request or endpoint.
    Mismatch(&'static str),
    /// The policy has no Diary project id, so the Diary-project rule would be off. Nothing is sent.
    PolicyIncomplete,
    /// The grant or the request names the Diary project. A grant for it is never honoured.
    DiaryProject,
    /// Nothing the grant allows is left to send.
    EmptyPacket,
    /// A denied text was too large to scan for.
    ScanIncomplete,
    /// Withheld text found in the outgoing bytes; nothing was sent.
    DeniedDataInWire,
    /// This grant already served an attempt in this run.
    GrantReusedInRun,
    Transport(String),
    /// The run's time budget was spent before this attempt could start.
    RunDeadline,
    /// The remote answered with an error status.
    Remote(u16),
    /// The remote refused for quota (429).
    Quota,
}

impl Refusal {
    pub fn code(&self) -> String {
        match self {
            Refusal::FeatureOff => "feature_off".into(),
            Refusal::WrongBorrower => "wrong_borrower".into(),
            Refusal::UnknownEndpoint => "unknown_endpoint".into(),
            Refusal::Grant(e) => format!("grant:{}", e.reason()),
            Refusal::Ledger(e) => format!("ledger:{}", e.reason()),
            Refusal::Mismatch(f) => format!("mismatch:{f}"),
            Refusal::PolicyIncomplete => "policy_incomplete".into(),
            Refusal::DiaryProject => "diary_project".into(),
            Refusal::EmptyPacket => "empty_packet".into(),
            Refusal::ScanIncomplete => "scan_incomplete".into(),
            Refusal::DeniedDataInWire => "denied_data_in_wire".into(),
            Refusal::GrantReusedInRun => "grant_reused_in_run".into(),
            Refusal::Transport(_) => "transport".into(),
            Refusal::RunDeadline => "run_deadline".into(),
            Refusal::Remote(s) => format!("remote:{s}"),
            Refusal::Quota => "quota".into(),
        }
    }
}

/// A tool call the remote model proposed. Only ever data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReply {
    pub text: String,
    /// Proposals only, and private to the crate: the one function that reads them is
    /// [`crate::tools::handle_proposals`], which refuses every one. A context grant gives them no
    /// authority.
    pub(crate) proposed_tools: Vec<ToolCall>,
}

impl RemoteReply {
    pub fn proposed_tool_count(&self) -> usize {
        self.proposed_tools.len()
    }
}

/// Decision metadata: who, what and why, never a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub at: u64,
    pub attempt: usize,
    pub provider: String,
    pub intermediary: String,
    pub model: String,
    pub purpose: String,
    /// Items in the packet whose bytes were written, or started to be written, to the remote:
    /// the same count whether the remote then answered, refused (503, 429) or timed out. 0 only
    /// when nothing left the machine (a refusal before the write, a failed connect).
    pub sent_items: usize,
    pub withheld_items: usize,
    pub verdict: String,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Outcome {
    Remote {
        reply: RemoteReply,
        decisions: Vec<Decision>,
    },
    /// Every remote attempt was refused or failed; the local path answered.
    Local {
        text: String,
        reason: String,
        decisions: Vec<Decision>,
    },
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Outcome::Remote { reply, decisions } => f
                .debug_struct("Remote")
                .field("reply_len", &reply.text.len())
                .field("decisions", decisions)
                .finish(),
            Outcome::Local {
                text,
                reason,
                decisions,
            } => f
                .debug_struct("Local")
                .field("text_len", &text.len())
                .field("reason", reason)
                .field("decisions", decisions)
                .finish(),
        }
    }
}

/// The local model path. It receives the full request: nothing here leaves the machine.
pub trait LocalPath {
    fn continue_locally(&self, req: &BorrowRequest) -> String;
}

/// The connection layer, replaceable so a test can hold a connect or a write open. The default is
/// [`TcpTransport`].
pub trait Transport: Send + Sync {
    fn connect(&self, addr: &SocketAddr) -> Result<Box<dyn Conn>, String>;
}

pub trait Conn: Send {
    fn write_request(&mut self, body: &[u8]) -> Result<(), String>;
    /// The status code and body of the reply.
    fn read_reply(&mut self) -> Result<(u16, String), String>;
    /// A time this connection must not outlast, whatever its own deadlines are: the end of a
    /// [`Borrower::run`]'s time budget. The default ignores it.
    fn set_deadline(&mut self, _by: Instant) {}
}

/// The whole request (head and body) must be written within this time. A per-write timeout alone
/// would let a remote that drains a few bytes before each timeout hold the send, and with it the
/// revocation gate, for as long as it likes.
pub const SEND_DEADLINE: Duration = Duration::from_secs(30);
/// One write call waits at most this long, so the deadline is checked often.
const WRITE_STEP: Duration = Duration::from_secs(1);
/// The whole reply (status, head and body) must be read within this time, for the same reason: a
/// remote that sends one byte every few seconds stays under any per-read timeout, and would hold
/// `send`, and with it the local fallback in `run`, for as long as it likes.
pub const REPLY_DEADLINE: Duration = Duration::from_secs(30);
const READ_STEP: Duration = Duration::from_secs(1);
/// Time for a whole [`Borrower::run`], every attempt together (connect, write and reply). Without
/// it N attempts could take N times the per-attempt limits before the local fallback began.
pub const RUN_BUDGET: Duration = Duration::from_secs(60);
/// The most reply bytes read.
const MAX_REPLY_BYTES: usize = 1 << 20;

/// Reads until end of stream or `cap` bytes, giving up when `deadline` has passed. Before each
/// read `before_read` is told how long that read may wait (never past the deadline).
fn read_by<R: Read>(
    r: &mut R,
    cap: usize,
    deadline: Instant,
    mut before_read: impl FnMut(Duration) -> std::io::Result<()>,
    complete: impl Fn(&[u8]) -> bool,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    while out.len() < cap {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("reply deadline exceeded".into());
        }
        before_read(left.min(READ_STEP).max(Duration::from_millis(1)))
            .map_err(|e| e.kind().to_string())?;
        let want = buf.len().min(cap - out.len());
        match r.read(buf.get_mut(..want).unwrap_or_default()) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(buf.get(..n).unwrap_or_default());
                if complete(&out) {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e.kind().to_string()),
        }
    }
    Ok(out)
}

/// Where the head of an HTTP reply ends (the offset of the body) and its `Content-Length`, once
/// the whole head has arrived.
fn reply_head(raw: &[u8]) -> Option<(usize, Option<usize>)> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(raw.get(..end)?);
    let length = head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<usize>().ok())
            .flatten()
    });
    Some((end + 4, length))
}

/// Whether the reply is whole: a `Content-Length` body that has fully arrived. A reply without one
/// is read to the end of the stream, as before.
fn reply_complete(raw: &[u8]) -> bool {
    matches!(reply_head(raw), Some((body, Some(n))) if raw.len() >= body.saturating_add(n))
}

/// Writes all of `data`, giving up when `deadline` has passed.
fn write_by(w: &mut impl Write, data: &[u8], deadline: Instant) -> Result<(), String> {
    let mut rest = data;
    while !rest.is_empty() {
        if Instant::now() >= deadline {
            return Err("send deadline exceeded".into());
        }
        match w.write(rest) {
            Ok(0) => return Err("connection closed".into()),
            Ok(n) => rest = rest.get(n..).unwrap_or_default(),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e.kind().to_string()),
        }
    }
    Ok(())
}

/// Plain TCP to a loopback address; it refuses any other address itself as well.
pub struct TcpTransport;

struct TcpConn {
    s: TcpStream,
    /// The end of the run's time budget, when the borrower set one.
    limit: Option<Instant>,
}

impl TcpConn {
    /// `by`, or the run's limit if that comes first.
    fn within(&self, by: Instant) -> Instant {
        self.limit.map_or(by, |l| l.min(by))
    }
}

impl Transport for TcpTransport {
    fn connect(&self, addr: &SocketAddr) -> Result<Box<dyn Conn>, String> {
        if !addr.ip().is_loopback() {
            return Err("not loopback".into());
        }
        let t = |e: std::io::Error| e.kind().to_string();
        let s = TcpStream::connect_timeout(addr, Duration::from_secs(3)).map_err(t)?;
        s.set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(t)?;
        s.set_write_timeout(Some(WRITE_STEP)).map_err(t)?;
        Ok(Box::new(TcpConn { s, limit: None }))
    }
}

impl Conn for TcpConn {
    /// A minimal HTTP/1.1 POST. No credentials, no cookies and no grant token travel with it.
    fn write_request(&mut self, body: &[u8]) -> Result<(), String> {
        let t = |e: std::io::Error| e.kind().to_string();
        let head = format!(
            "POST /v1/borrow HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let deadline = self.within(Instant::now() + SEND_DEADLINE);
        write_by(&mut self.s, head.as_bytes(), deadline)?;
        write_by(&mut self.s, body, deadline)?;
        self.s.flush().map_err(t)
    }

    fn read_reply(&mut self) -> Result<(u16, String), String> {
        self.read_reply_by(self.within(Instant::now() + REPLY_DEADLINE))
    }

    fn set_deadline(&mut self, by: Instant) {
        self.limit = Some(by);
    }
}

impl TcpConn {
    fn read_reply_by(&mut self, deadline: Instant) -> Result<(u16, String), String> {
        let stream = &self.s;
        let raw = read_by(
            &mut &*stream,
            MAX_REPLY_BYTES,
            deadline,
            |d| stream.set_read_timeout(Some(d)),
            reply_complete,
        )?;
        let text = String::from_utf8_lossy(&raw);
        let status: u16 = text
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| "bad status line".to_owned())?;
        // The body is what follows the head, cut at `Content-Length` when there is one.
        let body = reply_head(&raw)
            .map(|(at, length)| {
                let rest = raw.get(at..).unwrap_or_default();
                let rest = length.map_or(rest, |n| rest.get(..n).unwrap_or(rest));
                String::from_utf8_lossy(rest).into_owned()
            })
            .unwrap_or_default();
        Ok((status, body))
    }
}

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    })
}

static NEXT_BORROWER: AtomicU64 = AtomicU64::new(1);

pub struct Borrower {
    id: u64,
    flag: Flag,
    key: BorrowKey,
    ledger: Arc<Ledger>,
    policy: Policy,
    clock: Clock,
    registry: Registry,
    transport: Arc<dyn Transport>,
    run_budget: Duration,
}

/// A request that passed every check but the ledger, held until [`Borrower::dispatch`] so a
/// revocation in between still cancels it. It can only be dispatched by the borrower that made it.
pub struct Prepared {
    borrower: u64,
    grant: BorrowGrant,
    packet: Packet,
    endpoint: Endpoint,
    purpose: String,
}

impl Prepared {
    pub fn packet(&self) -> &Packet {
        &self.packet
    }

    pub fn grant_nonce(&self) -> &str {
        &self.grant.nonce
    }
}

impl Borrower {
    pub fn new(
        flag: Flag,
        key: BorrowKey,
        ledger: Arc<Ledger>,
        policy: Policy,
        clock: Clock,
        registry: Registry,
    ) -> Self {
        Self::build(
            flag,
            key,
            ledger,
            policy,
            clock,
            registry,
            Arc::new(TcpTransport),
        )
    }

    /// A borrower over a replaceable [`Transport`]. Test-only: a transport receives the endpoint
    /// address and could send anywhere, so production code can only build the loopback-only one.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_transport(
        flag: Flag,
        key: BorrowKey,
        ledger: Arc<Ledger>,
        policy: Policy,
        clock: Clock,
        registry: Registry,
        transport: Arc<dyn Transport>,
    ) -> Self {
        Self::build(flag, key, ledger, policy, clock, registry, transport)
    }

    fn build(
        flag: Flag,
        key: BorrowKey,
        ledger: Arc<Ledger>,
        policy: Policy,
        clock: Clock,
        registry: Registry,
        transport: Arc<dyn Transport>,
    ) -> Self {
        Self {
            id: NEXT_BORROWER.fetch_add(1, Ordering::SeqCst),
            flag,
            key,
            ledger,
            policy,
            clock,
            registry,
            transport,
            run_budget: RUN_BUDGET,
        }
    }

    /// The time budget of one [`Borrower::run`], all attempts together ([`RUN_BUDGET`] by default).
    #[must_use]
    pub fn with_run_budget(mut self, budget: Duration) -> Self {
        self.run_budget = budget;
        self
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Everything up to, but not including, the ledger step.
    pub fn prepare(&self, req: &BorrowRequest, attempt: &Attempt) -> Result<Prepared, Refusal> {
        if !self.flag.is_on() {
            return Err(Refusal::FeatureOff);
        }
        let e = self
            .registry
            .get(&attempt.endpoint_id)
            .ok_or(Refusal::UnknownEndpoint)?;
        let grant =
            verify(&self.key, attempt.token.as_bytes(), self.now()).map_err(Refusal::Grant)?;
        // The Diary project is never lent out, whatever the grant says and however the items are
        // labelled: an item filter alone would leave a grant naming it half-honoured.
        // The id must be a plain identifier, like a grant's project: an id that kept a trailing
        // newline or a space from a file or an environment variable could never equal a real
        // project id, and would switch the rule off without a sound.
        if !valid_ident(&self.policy.diary_project_id) {
            return Err(Refusal::PolicyIncomplete);
        }
        if self.policy.is_diary_project(&grant.project)
            || self.policy.is_diary_project(&req.project)
        {
            return Err(Refusal::DiaryProject);
        }
        for (field, ok) in [
            ("endpoint", grant.endpoint == e.id),
            ("provider", grant.provider == e.provider),
            ("intermediary", grant.intermediary == e.intermediary),
            ("model", grant.model == e.model),
            ("account", grant.account == req.account),
            ("project", grant.project == req.project),
            ("purpose", grant.purpose == req.purpose),
        ] {
            if !ok {
                return Err(Refusal::Mismatch(field));
            }
        }
        let packet = compile(req, &grant, &self.policy);
        if packet.scan_incomplete() {
            return Err(Refusal::ScanIncomplete);
        }
        if packet.items.is_empty() {
            return Err(Refusal::EmptyPacket);
        }
        Ok(Prepared {
            borrower: self.id,
            grant,
            packet,
            endpoint: e.clone(),
            purpose: req.purpose.clone(),
        })
    }

    /// Consumes the grant and sends, or refuses without writing a byte.
    pub fn dispatch(&self, p: Prepared) -> Result<RemoteReply, Refusal> {
        self.dispatch_traced(p, &mut false, None)
    }

    /// [`Borrower::dispatch`], also telling whether any byte was, or began to be, written to the
    /// remote (`wrote`), whatever happened after: the audit record needs it.
    /// `limit` is the end of the run's time budget, if this dispatch is part of a run.
    fn dispatch_traced(
        &self,
        p: Prepared,
        wrote: &mut bool,
        limit: Option<Instant>,
    ) -> Result<RemoteReply, Refusal> {
        if p.borrower != self.id {
            return Err(Refusal::WrongBorrower);
        }
        if !self.flag.is_on() {
            return Err(Refusal::FeatureOff);
        }
        let wire = p.packet.wire(&p.endpoint.model, &p.purpose);
        if p.packet.leaks_into(&wire) {
            return Err(Refusal::DeniedDataInWire);
        }
        // Refuse early, with no connection, what the ledger would refuse anyway.
        self.ledger
            .check(&p.grant, self.now())
            .map_err(Refusal::Ledger)?;
        let mut conn = self
            .transport
            .connect(&p.endpoint.addr)
            .map_err(Refusal::Transport)?;
        if let Some(l) = limit {
            conn.set_deadline(l);
        }
        {
            // From the authoritative check to the end of the write, a revocation cannot interleave.
            let _gate = self.ledger.send_gate();
            self.ledger
                .consume(&p.grant, self.now())
                .map_err(Refusal::Ledger)?;
            *wrote = true;
            conn.write_request(&wire).map_err(Refusal::Transport)?;
        }
        let (status, body) = conn.read_reply().map_err(Refusal::Transport)?;
        match status {
            200 => parse_reply(&body),
            429 => Err(Refusal::Quota),
            other => Err(Refusal::Remote(other)),
        }
    }

    /// One authorised attempt: [`Borrower::prepare`] then [`Borrower::dispatch`].
    pub fn send(&self, req: &BorrowRequest, attempt: &Attempt) -> Result<RemoteReply, Refusal> {
        self.dispatch(self.prepare(req, attempt)?)
    }

    /// The attempts in order (first send, retries, fallbacks), each with its own grant: a grant
    /// serves one attempt per run, a `window` grant included, so a retry or fallback is always a
    /// fresh decision. The first reply wins. When none succeeds, the local path continues the work.
    pub fn run(&self, req: &BorrowRequest, attempts: &[Attempt], local: &dyn LocalPath) -> Outcome {
        let mut decisions = Vec::new();
        let mut last = Refusal::FeatureOff;
        let mut used: HashSet<String> = HashSet::new();
        let limit = Instant::now() + self.run_budget;
        if attempts.is_empty() {
            last = Refusal::Grant(GrantError::NotAGrant);
        }
        for (i, a) in attempts.iter().enumerate() {
            let mut counts = (0, 0);
            let mut wrote = false;
            let result = self.prepare(req, a).and_then(|p| {
                if Instant::now() >= limit {
                    return Err(Refusal::RunDeadline);
                }
                counts = (p.packet.items.len(), p.packet.withheld.len());
                if !used.insert(p.grant.nonce.clone()) {
                    return Err(Refusal::GrantReusedInRun);
                }
                self.dispatch_traced(p, &mut wrote, Some(limit))
            });
            let (provider, intermediary, model) = match self.registry.get(&a.endpoint_id) {
                Some(e) => (e.provider.clone(), e.intermediary.clone(), e.model.clone()),
                None => (String::new(), String::new(), String::new()),
            };
            decisions.push(Decision {
                at: self.now(),
                attempt: i,
                provider,
                intermediary,
                model,
                purpose: req.purpose.clone(),
                sent_items: if wrote { counts.0 } else { 0 },
                withheld_items: counts.1,
                verdict: match &result {
                    Ok(_) => "sent".to_owned(),
                    Err(r) => r.code(),
                },
            });
            match result {
                Ok(reply) => return Outcome::Remote { reply, decisions },
                Err(r) => last = r,
            }
        }
        Outcome::Local {
            text: local.continue_locally(req),
            reason: last.code(),
            decisions,
        }
    }
}

fn parse_reply(body: &str) -> Result<RemoteReply, Refusal> {
    let v: Value =
        serde_json::from_str(body).map_err(|_| Refusal::Transport("reply is not JSON".into()))?;
    let text = v
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let proposed_tools = v
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|c| ToolCall {
                    name: c
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    arguments: c.get("arguments").map(Value::to_string).unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(RemoteReply {
        text,
        proposed_tools,
    })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod deadline_tests {
    use super::*;

    /// Takes one byte per call after a pause, as a remote that drains just enough to keep each
    /// write call from timing out.
    struct Drip(usize);
    impl Write for Drip {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_millis(20));
            self.0 += 1;
            Ok(b.len().min(1))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Never takes a byte: every call times out.
    struct Stuck;
    impl Write for Stuck {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_millis(5));
            Err(std::io::ErrorKind::TimedOut.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_slow_drip_cannot_hold_the_send_past_the_deadline() {
        let big = vec![b'x'; 1 << 20];
        let t = Instant::now();
        let mut w = Drip(0);
        let r = write_by(&mut w, &big, Instant::now() + Duration::from_millis(300));
        assert_eq!(r, Err("send deadline exceeded".to_owned()));
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "took {:?}",
            t.elapsed()
        );
        assert!(w.0 > 0, "it did drip");
    }

    /// Yields one byte per call after a pause, as a remote that drips its reply.
    struct SlowReader(usize);
    impl Read for SlowReader {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_millis(20));
            self.0 += 1;
            if let Some(first) = b.first_mut() {
                *first = b'x';
            }
            Ok(b.len().min(1))
        }
    }

    #[test]
    fn a_reply_that_drips_hits_the_overall_deadline() {
        let mut r = SlowReader(0);
        let t = Instant::now();
        let out = read_by(
            &mut r,
            1 << 20,
            Instant::now() + Duration::from_millis(150),
            |_| Ok(()),
            |_| false,
        );
        assert_eq!(out, Err("reply deadline exceeded".to_owned()));
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "took {:?}",
            t.elapsed()
        );
        assert!(r.0 > 0, "it did drip");
    }

    #[test]
    fn a_normal_reply_is_read_whole_and_the_cap_holds() {
        let data = vec![b'a'; 20_000];
        let out = read_by(
            &mut data.as_slice(),
            1 << 20,
            Instant::now() + Duration::from_secs(5),
            |_| Ok(()),
            |_| false,
        )
        .unwrap();
        assert_eq!(out.len(), 20_000);
        let capped = read_by(
            &mut data.as_slice(),
            100,
            Instant::now() + Duration::from_secs(5),
            |_| Ok(()),
            |_| false,
        )
        .unwrap();
        assert_eq!(capped.len(), 100);
    }

    #[test]
    fn a_tcp_reply_dripped_one_byte_at_a_time_is_cut_at_the_deadline() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            for b in b"HTTP/1.1 200 OK\r\n\r\n{}".iter() {
                if s.write_all(&[*b]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(400));
            }
        });
        let mut c = TcpConn {
            s: TcpStream::connect(addr).unwrap(),
            limit: None,
        };
        let t = Instant::now();
        let r = c.read_reply_by(Instant::now() + Duration::from_millis(1500));
        assert_eq!(r, Err("reply deadline exceeded".to_owned()));
        assert!(
            t.elapsed() < Duration::from_secs(4),
            "took {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn a_reply_with_content_length_is_whole_at_its_last_byte() {
        let head =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\ncontent-length: 5\r\n\r\n";
        let mut raw = head.to_vec();
        assert!(!reply_complete(&raw));
        raw.extend_from_slice(b"12");
        assert!(!reply_complete(&raw));
        raw.extend_from_slice(b"345");
        assert!(reply_complete(&raw));
        // No Content-Length: only the end of the stream completes it.
        assert!(!reply_complete(b"HTTP/1.1 200 OK\r\n\r\nbody"));
        assert!(!reply_complete(b"HTTP/1.1 200 OK\r\nContent-Len"));
    }

    #[test]
    fn a_complete_reply_on_an_open_socket_is_returned_at_once() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .unwrap();
            std::thread::sleep(Duration::from_secs(10)); // keeps the socket open
        });
        let mut c = TcpConn {
            s: TcpStream::connect(addr).unwrap(),
            limit: None,
        };
        let t = Instant::now();
        let r = c.read_reply_by(Instant::now() + Duration::from_secs(8));
        assert_eq!(r, Ok((200, "{}".to_owned())));
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "took {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn a_connection_never_outlasts_the_runs_limit() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (_s, _) = l.accept().unwrap();
            std::thread::sleep(Duration::from_secs(10));
        });
        let mut c = TcpConn {
            s: TcpStream::connect(addr).unwrap(),
            limit: None,
        };
        c.set_deadline(Instant::now() + Duration::from_millis(600));
        let t = Instant::now();
        let r = c.read_reply();
        assert_eq!(r, Err("reply deadline exceeded".to_owned()));
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "took {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn a_stuck_remote_hits_the_deadline_and_a_normal_write_completes() {
        let r = write_by(
            &mut Stuck,
            b"data",
            Instant::now() + Duration::from_millis(100),
        );
        assert_eq!(r, Err("send deadline exceeded".to_owned()));
        let mut out = Vec::new();
        write_by(&mut out, b"hello", Instant::now() + Duration::from_secs(5)).unwrap();
        assert_eq!(out, b"hello");
    }
}
