//! The outgoing request boundary (BORROWED-INTELLIGENCE.md: "Enforce consent before sending
//! context, attachments, tool results or retries").
//!
//! Every attempt, first send, retry and fallback alike, goes through [`Borrower::dispatch`], and
//! nothing else can reach the transport:
//!
//! 1. the feature flag is on (default OFF);
//! 2. the token verifies (MAC, canonical encoding, window);
//! 3. the grant binds exactly this endpoint's provider, intermediary and model, and this request's
//!    account, project and purpose;
//! 4. the packet is compiled from the grant's categories only, and is not empty;
//! 5. the final bytes hold none of the withheld text;
//! 6. the ledger admits the use (not revoked, not expired, `once` not yet consumed), atomically;
//! 7. a last revocation check, then the bytes are written.
//!
//! Any refusal stops before a socket is opened. [`Borrower::run`] chains attempts, each with its
//! own grant, and ends on the local path when none succeeds, in particular on a quota refusal.
//!
//! The transport connects to a loopback address only: 1F is built on a mock endpoint and cannot
//! reach a real provider whatever the endpoint says.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::grant::{verify, BorrowGrant, BorrowKey, GrantError};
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

/// Where a model is served: the actual provider, the intermediary if any, the model, and the
/// address. Shown to the owner as is; the grant must match it field for field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub provider: String,
    pub intermediary: String,
    pub model: String,
    pub addr: SocketAddr,
}

/// One try: an endpoint and the token that authorises it.
#[derive(Debug, Clone)]
pub struct Attempt {
    pub endpoint: Endpoint,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    FeatureOff,
    Grant(GrantError),
    Ledger(LedgerError),
    /// The grant does not bind this field of the request or endpoint.
    Mismatch(&'static str),
    /// Nothing the grant allows is left to send.
    EmptyPacket,
    /// Withheld text found in the outgoing bytes; nothing was sent.
    DeniedDataInWire,
    /// Revoked after consumption but before the write.
    CancelledBeforeSend,
    /// The mock-only build refuses any non-loopback address.
    NotLoopback,
    Transport(String),
    /// The remote answered with an error status.
    Remote(u16),
    /// The remote refused for quota (429).
    Quota,
}

impl Refusal {
    pub fn code(&self) -> String {
        match self {
            Refusal::FeatureOff => "feature_off".into(),
            Refusal::Grant(e) => format!("grant:{}", e.reason()),
            Refusal::Ledger(e) => format!("ledger:{}", e.reason()),
            Refusal::Mismatch(f) => format!("mismatch:{f}"),
            Refusal::EmptyPacket => "empty_packet".into(),
            Refusal::DeniedDataInWire => "denied_data_in_wire".into(),
            Refusal::CancelledBeforeSend => "cancelled_before_send".into(),
            Refusal::NotLoopback => "not_loopback".into(),
            Refusal::Transport(_) => "transport".into(),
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
    /// Proposals only. A context grant gives them no authority; see [`crate::tools`].
    pub proposed_tools: Vec<ToolCall>,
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
    pub sent_items: usize,
    pub withheld_items: usize,
    pub verdict: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

/// The local model path. It receives the full request: nothing here leaves the machine.
pub trait LocalPath {
    fn continue_locally(&self, req: &BorrowRequest) -> String;
}

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub struct Borrower {
    flag: Flag,
    key: BorrowKey,
    ledger: Arc<Ledger>,
    policy: Policy,
    clock: Clock,
}

/// A request that passed every check but the ledger, held until [`Borrower::dispatch`] so a
/// revocation in between still cancels it.
pub struct Prepared {
    grant: BorrowGrant,
    packet: Packet,
    endpoint: Endpoint,
    purpose: String,
}

impl Prepared {
    pub fn packet(&self) -> &Packet {
        &self.packet
    }
}

pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    })
}

impl Borrower {
    pub fn new(
        flag: Flag,
        key: BorrowKey,
        ledger: Arc<Ledger>,
        policy: Policy,
        clock: Clock,
    ) -> Self {
        Self {
            flag,
            key,
            ledger,
            policy,
            clock,
        }
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Everything up to, but not including, the ledger step.
    pub fn prepare(&self, req: &BorrowRequest, attempt: &Attempt) -> Result<Prepared, Refusal> {
        if !self.flag.is_on() {
            return Err(Refusal::FeatureOff);
        }
        if !attempt.endpoint.addr.ip().is_loopback() {
            return Err(Refusal::NotLoopback);
        }
        let grant =
            verify(&self.key, attempt.token.as_bytes(), self.now()).map_err(Refusal::Grant)?;
        let e = &attempt.endpoint;
        for (field, ok) in [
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
        if packet.items.is_empty() {
            return Err(Refusal::EmptyPacket);
        }
        Ok(Prepared {
            grant,
            packet,
            endpoint: e.clone(),
            purpose: req.purpose.clone(),
        })
    }

    /// Consumes the grant and sends, or refuses without a connection.
    pub fn dispatch(&self, p: Prepared) -> Result<RemoteReply, Refusal> {
        let wire = p.packet.wire(&p.endpoint.model, &p.purpose);
        if p.packet.leaks_into(&wire) {
            return Err(Refusal::DeniedDataInWire);
        }
        self.ledger
            .consume(&p.grant, self.now())
            .map_err(Refusal::Ledger)?;
        if self.ledger.is_revoked(&p.grant) {
            return Err(Refusal::CancelledBeforeSend);
        }
        post(&p.endpoint.addr, &wire)
    }

    /// One authorised attempt: [`Borrower::prepare`] then [`Borrower::dispatch`].
    pub fn send(&self, req: &BorrowRequest, attempt: &Attempt) -> Result<RemoteReply, Refusal> {
        self.dispatch(self.prepare(req, attempt)?)
    }

    /// The attempts in order (first send, retries, fallbacks), each with its own grant. The first
    /// reply wins. When none succeeds, the local path continues the work.
    pub fn run(&self, req: &BorrowRequest, attempts: &[Attempt], local: &dyn LocalPath) -> Outcome {
        let mut decisions = Vec::new();
        let mut last = Refusal::FeatureOff;
        if attempts.is_empty() {
            last = Refusal::Grant(GrantError::NotAGrant);
        }
        for (i, a) in attempts.iter().enumerate() {
            let prepared = self.prepare(req, a);
            let (sent, withheld) = match &prepared {
                Ok(p) => (p.packet.items.len(), p.packet.withheld.len()),
                Err(_) => (0, 0),
            };
            let result = prepared.and_then(|p| self.dispatch(p));
            let verdict = match &result {
                Ok(_) => "sent".to_owned(),
                Err(r) => r.code(),
            };
            decisions.push(Decision {
                at: self.now(),
                attempt: i,
                provider: a.endpoint.provider.clone(),
                intermediary: a.endpoint.intermediary.clone(),
                model: a.endpoint.model.clone(),
                purpose: req.purpose.clone(),
                sent_items: if result.is_ok() { sent } else { 0 },
                withheld_items: withheld,
                verdict,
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

/// A minimal HTTP/1.1 POST. No credentials, no cookies and no grant token travel with it.
fn post(addr: &SocketAddr, body: &[u8]) -> Result<RemoteReply, Refusal> {
    let t = |e: std::io::Error| Refusal::Transport(e.kind().to_string());
    let mut s = TcpStream::connect_timeout(addr, Duration::from_secs(3)).map_err(t)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(t)?;
    s.set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(t)?;
    let head = format!(
        "POST /v1/borrow HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).map_err(t)?;
    s.write_all(body).map_err(t)?;
    let mut raw = Vec::new();
    s.take(1 << 20).read_to_end(&mut raw).map_err(t)?;
    let text = String::from_utf8_lossy(&raw);
    let status: u16 = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| Refusal::Transport("bad status line".into()))?;
    let body_text = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    match status {
        200 => parse_reply(body_text),
        429 => Err(Refusal::Quota),
        other => Err(Refusal::Remote(other)),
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
