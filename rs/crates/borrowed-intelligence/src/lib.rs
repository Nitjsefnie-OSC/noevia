//! Borrowed intelligence, v4 buildout 1F (Routing + security), on a MOCK remote endpoint only.
//!
//! Design: `Noevia-Goal-And-Architecture/sources/BORROWED-INTELLIGENCE.md` (owner idea and endorsed
//! design, 2026-12-11) and BUILDOUTS.md section 1F. This crate is a library that nothing in the
//! front calls, behind a [`Flag`] that is off by default; it adds no switch and changes no switch
//! inventory. Wiring it into the server, and any setting that turns it on, needs separate security
//! approval.
//!
//! - [`grant`]: the signed grant, after the egress proxy's `ngr1` grants.
//! - [`ledger`]: single-use consumption and revocation, persisted across restarts.
//! - [`packet`]: the per-request allowlisted context packet; Diary and held Brain data never enter.
//! - [`boundary`]: the one path to the transport, with the checks on every attempt.
//! - [`tools`]: context access never executes a tool.
//! - `mock` (feature `testing`): the loopback endpoint.
#![forbid(unsafe_code)]

pub mod boundary;
pub mod grant;
pub mod ledger;
#[cfg(feature = "testing")]
pub mod mock;
pub mod packet;
pub mod tools;

pub use boundary::{
    system_clock, Attempt, Borrower, Conn, Decision, Endpoint, Flag, LocalPath, Outcome, Prepared,
    Refusal, Registry, RemoteReply, TcpTransport, ToolCall, Transport,
};
pub use grant::{
    canonical_payload, mint, nonce_from, verify, BorrowGrant, BorrowKey, Category, GrantError,
    Usage, BORROW_KEY_LABEL, DIRECT, GRANT_PREFIX, MAX_CLOCK_SKEW_MS, MAX_LIFETIME_MS,
};
pub use ledger::{FileStore, Ledger, LedgerError, Persist, Scope};
pub use packet::{
    compile, credential_values, looks_like_credential, normalize, BorrowRequest, ContextItem,
    Origin, Packet, Policy, Source, Withheld, WithheldReason, MAX_SCAN_CHARS,
};
pub use tools::{handle_proposals, ToolAuthority, ToolExecutor, ToolVerdict};
