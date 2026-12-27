//! The private protocol between `noevia-server` (web) and the CLI runner (`bins/cli-runner`),
//! subscription sign-in slice 1 (plan 2026-12-04 §D; contract `2026-12-04-cli-runner-contract.md`).
//!
//! - [`Cli`]: the official programs the runner may start (`claude`, `agy`, `freebuff`, `codex`).
//! - [`Capability`]: what web signs for every request, `{userId, op, cli, req, nonce, exp}` under an
//!   HMAC-SHA256 key the runner makes at each start ([`sign`], [`verify`]). The runner takes the account
//!   only from a capability that verifies, never from anything else in a request. `req` is the digest of
//!   the request it was signed for ([`Request::digest`]: the login, the input, the turn), and the runner
//!   takes each `nonce` once.
//! - [`Request`] / [`Answer`] / [`Event`]: one JSON line each over the runner's Unix socket.
//! - [`sign_in_url`]: the `https` sign-in URL allowlist (contract §6).
//!
//! Nothing here reads, stores or forwards a CLI credential: the runner only starts the programs and
//! reads their own status output.

pub mod models;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The capability key's length in bytes (a fresh random key each time the runner starts).
pub const KEY_LEN: usize = 32;
/// The longest a capability may live (web signs 30 s; the runner refuses anything longer).
pub const MAX_CAP_MS: i64 = 60 * 1000;
/// The largest request line the runner reads: a `turn` whose prompt is [`MAX_TURN_PROMPT`] bytes still fits when every
/// byte is JSON-escaped (`\u00XX`, 6 bytes), so the prompt cap is measured on the prompt itself, never on its encoding.
pub const MAX_REQUEST_LINE: usize = 6 * MAX_TURN_PROMPT + 16 * 1024;
/// The longest prompt a `turn` carries (the sidecar takes 200 KiB; the request line must still fit after JSON escaping).
pub const MAX_TURN_PROMPT: usize = 160 * 1024;
/// An `input` body over this many bytes is refused (contract §5.2: 413 `too_large`).
pub const MAX_INPUT_BYTES: usize = 4 * 1024;
/// The replay buffer of one login's PTY output (contract §5.1).
pub const REPLAY_BYTES: usize = 64 * 1024;
/// A login PTY's life (contract §4, §9).
pub const LOGIN_TTL_MS: i64 = 10 * 60 * 1000;

/// One of the official programs. Anything else is 404 (contract §0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Cli {
    Claude,
    Agy,
    Freebuff,
    /// OpenAI's `codex`, signed in with the person's own ChatGPT account (device code). Sign-in only, no turns yet.
    Codex,
}

impl Cli {
    pub const ALL: [Cli; 4] = [Cli::Claude, Cli::Agy, Cli::Freebuff, Cli::Codex];

    /// The path segment (lower case, exact).
    pub fn parse(segment: &str) -> Option<Cli> {
        match segment {
            "claude" => Some(Cli::Claude),
            "agy" => Some(Cli::Agy),
            "freebuff" => Some(Cli::Freebuff),
            "codex" => Some(Cli::Codex),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Cli::Claude => "claude",
            Cli::Agy => "agy",
            Cli::Freebuff => "freebuff",
            Cli::Codex => "codex",
        }
    }
}

/// The runner's operations (plan §D "Ops").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// The caller's cached status, every cli (or one).
    Status,
    /// Re-read one cli's status from its own command (at most once per 10 s).
    Refresh,
    /// Start the cli's own login in a PTY.
    Login,
    /// Attach to a login's events (the answer line is followed by event lines).
    Events,
    Input,
    Resize,
    Cancel,
    /// The cli's own logout, then its home is deleted.
    Logout,
    /// Account deletion: every login cancelled, every home deleted, the uid retired.
    Wipe,
    /// Slice 3a: one owner-started turn through the account's sidecar (claude only). The answer line is followed by
    /// [`TurnLine`]s until `End`.
    Turn,
    /// Cancels the account's running turn (no-op when none runs).
    TurnCancel,
}

/// What web signs. `user_id` is the Noevia account id; the runner never takes it from anywhere else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    #[serde(rename = "userId")]
    pub user_id: String,
    pub op: Op,
    pub cli: Option<Cli>,
    /// The request this was signed for ([`Request::digest`]).
    pub req: String,
    /// 32 lower-case hex characters, new for every request: the runner takes each once.
    pub nonce: String,
    /// Expiry, epoch milliseconds.
    pub exp: i64,
}

impl Capability {
    /// The capability for exactly `req`, asked by `user_id`. `None`: `req` names no operation.
    pub fn for_request(
        user_id: &str,
        req: &Request,
        nonce: [u8; 16],
        exp: i64,
    ) -> Option<Capability> {
        Some(Capability {
            user_id: user_id.to_owned(),
            op: req.op?,
            cli: req.cli,
            req: req.digest(),
            nonce: hex(&nonce),
            exp,
        })
    }

    /// Whether this was signed for `req`.
    pub fn covers(&self, req: &Request) -> bool {
        Some(self.op) == req.op && self.cli == req.cli && self.req == req.digest()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapError {
    /// Not `<payload>.<mac>`, or the payload is not a capability.
    Malformed,
    /// The MAC does not match (forged, or signed under another start's key).
    BadMac,
    Expired,
    /// Lives longer than [`MAX_CAP_MS`].
    TooLong,
}

fn mac_of(key: &[u8], payload: &[u8]) -> Option<Hmac<Sha256>> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).ok()?;
    mac.update(b"noevia-cli-runner/v1\n");
    mac.update(payload);
    Some(mac)
}

/// `<base64url(json)>.<base64url(hmac)>`.
pub fn sign(key: &[u8], cap: &Capability) -> Option<String> {
    let payload = serde_json::to_vec(cap).ok()?;
    let mac = mac_of(key, &payload)?.finalize().into_bytes();
    Some(format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(&payload),
        URL_SAFE_NO_PAD.encode(mac)
    ))
}

/// The capability in `token` if its MAC verifies under `key` (constant time) and it is current.
pub fn verify(key: &[u8], token: &str, now_ms: i64) -> Result<Capability, CapError> {
    let (p, m) = token.split_once('.').ok_or(CapError::Malformed)?;
    let payload = URL_SAFE_NO_PAD
        .decode(p.as_bytes())
        .map_err(|_| CapError::Malformed)?;
    let tag = URL_SAFE_NO_PAD
        .decode(m.as_bytes())
        .map_err(|_| CapError::Malformed)?;
    let mac = mac_of(key, &payload).ok_or(CapError::Malformed)?;
    mac.verify_slice(&tag).map_err(|_| CapError::BadMac)?;
    let cap: Capability = serde_json::from_slice(&payload).map_err(|_| CapError::Malformed)?;
    let nonce_ok = cap.nonce.len() == 32 && cap.nonce.bytes().all(|b| b.is_ascii_hexdigit());
    if cap.user_id.is_empty() || !nonce_ok {
        return Err(CapError::Malformed);
    }
    if cap.exp < now_ms {
        return Err(CapError::Expired);
    }
    if cap.exp - now_ms > MAX_CAP_MS {
        return Err(CapError::TooLong);
    }
    Ok(cap)
}

/// One request line. Only `cap` says who is asking; everything else must be what the capability was signed for.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub cap: String,
    pub op: Option<Op>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<Cli>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_id: Option<String>,
    /// `events`: resume after this event id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    /// `input`: the bytes for the PTY, as typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
    /// `turn`: what the owner asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnRequest>,
    /// `turn_cancel`: cancel only this turn (the id the `turn` answer carried); a cancel for a turn that already ended
    /// does nothing, so it can never stop the next one. Without it, whatever turn the account runs now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<u64>,
}

impl Request {
    /// The SHA-256 (hex) of everything the request says but `cap`: each field that is there, by name, with the lengths
    /// of its name and value in front, so no two requests read the same.
    pub fn digest(&self) -> String {
        // Named one by one: a field added to the request does not compile until it is part of the digest.
        let Request {
            cap: _,
            op,
            cli,
            login_id,
            after,
            d,
            cols,
            rows,
            turn,
            turn_id,
        } = self;
        let mut sha = Sha256::new();
        let mut field = |name: &str, value: Option<&[u8]>| {
            if let Some(value) = value {
                for part in [name.as_bytes(), value] {
                    sha.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
                    sha.update(part);
                }
            }
        };
        let op = op.and_then(|op| serde_json::to_vec(&op).ok());
        field("op", op.as_deref());
        field("cli", cli.map(|c| c.as_str().as_bytes()));
        field("loginId", login_id.as_deref().map(str::as_bytes));
        field(
            "after",
            after.map(u64::to_be_bytes).as_ref().map(|b| &b[..]),
        );
        field("d", d.as_deref().map(str::as_bytes));
        field("cols", cols.map(u16::to_be_bytes).as_ref().map(|b| &b[..]));
        field("rows", rows.map(u16::to_be_bytes).as_ref().map(|b| &b[..]));
        if let Some(TurnRequest {
            prompt,
            model,
            effort,
        }) = turn
        {
            field("prompt", Some(prompt.as_bytes()));
            field("model", model.as_deref().map(str::as_bytes));
            field("effort", effort.as_deref().map(str::as_bytes));
        }
        field(
            "turnId",
            turn_id.map(u64::to_be_bytes).as_ref().map(|b| &b[..]),
        );
        hex(&sha.finalize())
    }
}

/// One owner-started turn. `prompt` is what the owner sent (at most [`MAX_TURN_PROMPT`] bytes); `model` and `effort`
/// are the CLI's own names, checked again by the sidecar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnRequest {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl TurnRequest {
    /// The runner's own checks (the sidecar repeats them).
    pub fn is_valid(&self) -> bool {
        // A model name starts with a letter or digit (never `-`: it reaches the CLI's options).
        let name = |s: &str, max: usize| {
            s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
                && s.len() <= max
                && s.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'.' | b'_' | b':' | b'-' | b'[' | b']')
                })
        };
        !self.prompt.is_empty()
            && self.prompt.len() <= MAX_TURN_PROMPT
            && self.model.as_deref().is_none_or(|m| name(m, 80))
            && self
                .effort
                .as_deref()
                .is_none_or(|e| matches!(e, "low" | "medium" | "high" | "xhigh" | "max"))
    }
}

/// One line after a `turn` answer: a relayed sidecar event (`{"t":"turn","ev":{"type":…}}`), then `End`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum TurnLine {
    Turn { ev: serde_json::Value },
    End,
}

/// What the runner reports about one cli for one account. `email` is the cli's own status output,
/// unmasked: web masks it (`server_chatgpt_status::mask_email`) before anything leaves the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    pub cli: Cli,
    pub installed: bool,
    pub version: Option<String>,
    /// `checking`, `not_installed`, `signed_out`, `signed_in`, `needs_attention`, `unavailable`, `unknown`.
    pub state: String,
    pub plan: Option<String>,
    pub email: Option<String>,
    pub checked_at: Option<i64>,
    pub login_id: Option<String>,
    /// Whether this runner can run owner-started turns for this CLI. A runner from before the field says no, so a web
    /// front newer than the runner image never offers a turn the runner would refuse.
    #[serde(default)]
    pub turns: bool,
    /// The models the program itself offered this account, where only the program can say (agy, in a session's own
    /// answer). `None`: not known yet, or a runner from before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<models::Model>>,
}

/// The runner's refusals (web maps each to the contract's status and code).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// Unsigned, forged, expired, or op/cli not the capability's.
    Forbidden,
    /// Unknown login, or another account's (never told apart).
    NotFound,
    BadRequest,
    LoginInProgress,
    NotInstalled,
    TerminalOnly,
    LoginEnded,
    TooLarge,
    /// Admission refused (memory or process caps), or a turn already runs for this account.
    Busy,
    Internal,
    /// Slice 3a: the turn cannot reach its provider (no egress configured).
    Unavailable,
    /// The runner has just started and is still reading its CLIs' versions.
    Starting,
}

/// Why a CLI's own logout did not confirm revoking the sign-in at the provider (#4110).
/// Never carries CLI stdout/stderr, HTTP bodies, or any token text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevokeFailure {
    /// The CLI's logout exited non-zero, was killed by signal, or returned an ACP error/EOF.
    Failed,
    /// The CLI's logout did not finish within the runner's logout timeout.
    TimedOut,
    /// The CLI binary was missing/not executable or could not be spawned (or has no automated logout).
    Unavailable,
}

/// The first line the runner writes for every request.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Refusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<Facts>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// `turn`: this turn's id, for a `turn_cancel` that must stop this turn only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<u64>,
    /// `logout` / `wipe` (#4110): whether every local CLI sign-in had its remote revoke confirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke_confirmed: Option<bool>,
    /// `logout` (#4110): why remote revoke was not confirmed when `revoke_confirmed == Some(false)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke_failure: Option<RevokeFailure>,
    /// `wipe` (#4110): which CLIs had local homes whose remote revoke was not confirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unconfirmed_revokes: Option<Vec<Cli>>,
}

impl Answer {
    pub fn ok() -> Self {
        Answer {
            ok: true,
            ..Answer::default()
        }
    }

    pub fn refused(r: Refusal) -> Self {
        Answer {
            ok: false,
            refusal: Some(r),
            ..Answer::default()
        }
    }
}

/// `exit` reasons (contract §5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitReason {
    Done,
    Cancelled,
    Timeout,
    Error,
}

/// One login event line, after the `events` answer. `id` is the login's own sequence (1, 2, …),
/// one more for every event of any kind. `End` closes the stream and has no id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Event {
    Out {
        id: u64,
        d: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replay: bool,
    },
    Url {
        id: u64,
        href: String,
        host: String,
    },
    Exit {
        id: u64,
        code: i32,
        reason: ExitReason,
    },
    /// Web nests the §2 provider object built from these facts (`{"t":"status","provider":{…}}`).
    Status {
        id: u64,
        facts: Facts,
    },
    End,
}

impl Event {
    pub fn id(&self) -> Option<u64> {
        match self {
            Event::Out { id, .. }
            | Event::Url { id, .. }
            | Event::Exit { id, .. }
            | Event::Status { id, .. } => Some(*id),
            Event::End => None,
        }
    }

    /// The same event under another id (a replay sends kept events under fresh ids).
    pub fn with_id(&self, new: u64) -> Event {
        let mut e = self.clone();
        match &mut e {
            Event::Out { id, .. }
            | Event::Url { id, .. }
            | Event::Exit { id, .. }
            | Event::Status { id, .. } => *id = new,
            Event::End => {}
        }
        e
    }
}

/// Contract §6: the only hosts a sign-in URL may have.
pub const SIGN_IN_HOSTS: [&str; 5] = [
    "claude.ai",
    "platform.claude.com",
    "console.anthropic.com",
    "accounts.google.com",
    // codex `login --device-auth`: https://auth.openai.com/codex/device (codex-rs login/src/device_code_auth.rs).
    "auth.openai.com",
];

/// Every allowlisted `https` sign-in URL in `text`, as `(href, host)`, in order. A URL is a run of
/// non-space, non-control characters starting at `https://`; its host must be exactly one of
/// [`SIGN_IN_HOSTS`] (no user info, no port but 443).
pub fn sign_in_url(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("https://") {
        let tail = rest.get(at..).unwrap_or_default();
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || c.is_control() || c == '"' || c == '\'' || c == '<' || c == '>'
            })
            .unwrap_or(tail.len());
        let candidate = tail.get(..end).unwrap_or_default();
        if let Some(host) = allowed_host(candidate) {
            out.push((candidate.to_owned(), host));
        }
        rest = tail.get(end.max(1)..).unwrap_or_default();
    }
    out
}

/// The URL's host when it is an allowlisted `https` sign-in URL.
pub fn allowed_host(href: &str) -> Option<String> {
    if href.len() > 4096 {
        return None;
    }
    let url = url::Url::parse(href).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.port().is_some_and(|p| p != 443) {
        return None;
    }
    let host = url.host_str()?;
    SIGN_IN_HOSTS.contains(&host).then(|| host.to_owned())
}

/// A login id: `lg_` and 32 lower-case hex characters.
pub fn is_login_id(s: &str) -> bool {
    s.len() == 35
        && s.starts_with("lg_")
        && s.bytes()
            .skip(3)
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn cap(exp: i64) -> Capability {
        Capability {
            user_id: "u1".into(),
            op: Op::Login,
            cli: Some(Cli::Claude),
            req: login_request().digest(),
            nonce: "0123456789abcdef0123456789abcdef".into(),
            exp,
        }
    }

    fn login_request() -> Request {
        Request {
            op: Some(Op::Login),
            cli: Some(Cli::Claude),
            ..Request::default()
        }
    }

    /// Every field of a request is part of what was signed, and none can stand in for another.
    #[test]
    fn a_capability_covers_only_the_request_it_was_signed_for() {
        let turn = |prompt: &str, model: Option<&str>| {
            Some(TurnRequest {
                prompt: prompt.into(),
                model: model.map(str::to_owned),
                effort: None,
            })
        };
        let base = login_request();
        let variants = [
            base.clone(),
            Request {
                op: Some(Op::Logout),
                ..base.clone()
            },
            Request {
                cli: Some(Cli::Codex),
                ..base.clone()
            },
            Request {
                login_id: Some("lg_a".into()),
                ..base.clone()
            },
            Request {
                login_id: Some("lg_b".into()),
                ..base.clone()
            },
            Request {
                after: Some(7),
                ..base.clone()
            },
            Request {
                d: Some("lg_a".into()),
                ..base.clone()
            },
            Request {
                d: Some("x".into()),
                ..base.clone()
            },
            Request {
                cols: Some(80),
                ..base.clone()
            },
            Request {
                rows: Some(80),
                ..base.clone()
            },
            Request {
                turn: turn("hi", None),
                ..base.clone()
            },
            Request {
                turn: turn("ho", None),
                ..base.clone()
            },
            Request {
                turn: turn("hi", Some("m")),
                ..base.clone()
            },
            Request {
                turn_id: Some(7),
                ..base.clone()
            },
        ];
        for (i, signed) in variants.iter().enumerate() {
            let cap = Capability::for_request("u1", signed, [3; 16], 10_000).unwrap();
            for (j, sent) in variants.iter().enumerate() {
                assert_eq!(cap.covers(sent), i == j, "{signed:?} / {sent:?}");
            }
            // What travels is what was signed, whatever its text holds.
            let line = serde_json::to_string(&Request {
                cap: "c".into(),
                ..signed.clone()
            })
            .unwrap();
            assert!(cap.covers(&serde_json::from_str(&line).unwrap()), "{line}");
        }
        assert!(Capability::for_request("u1", &Request::default(), [3; 16], 1).is_none());
    }

    #[test]
    fn a_capability_lives_a_minute_at_most_and_needs_its_one_time_value() {
        let key = [7u8; KEY_LEN];
        let at = |exp, nonce: &str| {
            let cap = Capability {
                nonce: nonce.into(),
                ..cap(exp)
            };
            verify(&key, &sign(&key, &cap).unwrap(), 10_000).map(|_| ())
        };
        let nonce = cap(0).nonce;
        assert_eq!(at(70_000, &nonce), Ok(()));
        assert_eq!(at(70_001, &nonce), Err(CapError::TooLong));
        for bad in ["", "short", "zz23456789abcdef0123456789abcdef"] {
            assert_eq!(at(70_000, bad), Err(CapError::Malformed), "{bad}");
        }
    }

    #[test]
    fn a_signed_capability_verifies_and_a_forged_one_does_not() {
        let key = [7u8; KEY_LEN];
        let t = sign(&key, &cap(10_000)).unwrap();
        assert_eq!(verify(&key, &t, 9_000).unwrap(), cap(10_000));
        // Another key (another start, or a guess).
        assert_eq!(verify(&[8u8; KEY_LEN], &t, 9_000), Err(CapError::BadMac));
        // The payload changed to another account, MAC kept.
        let (_, m) = t.split_once('.').unwrap();
        let mut other = cap(10_000);
        other.user_id = "u2".into();
        let p = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&other).unwrap());
        assert_eq!(
            verify(&key, &format!("{p}.{m}"), 9_000),
            Err(CapError::BadMac)
        );
        assert_eq!(verify(&key, "", 9_000), Err(CapError::Malformed));
        assert_eq!(verify(&key, "abc", 9_000), Err(CapError::Malformed));
        assert_eq!(verify(&key, &t, 10_001), Err(CapError::Expired));
        let long = sign(&key, &cap(10_000 + MAX_CAP_MS + 1)).unwrap();
        assert_eq!(verify(&key, &long, 10_000), Err(CapError::TooLong));
    }

    #[test]
    fn codex_is_a_cli_segment() {
        assert_eq!(Cli::parse("codex"), Some(Cli::Codex));
        assert_eq!(Cli::Codex.as_str(), "codex");
        assert_eq!(Cli::parse("Codex"), None);
        assert!(Cli::ALL.contains(&Cli::Codex));
    }

    #[test]
    fn only_allowlisted_https_hosts_are_sign_in_urls() {
        let text = "Open https://claude.ai/oauth/authorize?code=true&state=x then\r\n\
                    http://claude.ai/x https://evil.example.com/p https://claude.ai.evil.com/ \
                    https://user@claude.ai/ https://claude.ai:8443/ \x1b[1mhttps://accounts.google.com/o/oauth2/auth?x=1\x1b[0m";
        let got = sign_in_url(text);
        assert_eq!(
            got,
            vec![
                (
                    "https://claude.ai/oauth/authorize?code=true&state=x".to_owned(),
                    "claude.ai".to_owned()
                ),
                (
                    "https://accounts.google.com/o/oauth2/auth?x=1".to_owned(),
                    "accounts.google.com".to_owned()
                ),
            ]
        );
        for h in SIGN_IN_HOSTS {
            assert!(allowed_host(&format!("https://{h}/a")).is_some(), "{h}");
        }
        assert!(allowed_host("https://anthropic.com/").is_none());
        assert!(allowed_host("https://openai.com/").is_none());
        assert!(allowed_host("https://auth.openai.com.evil.example/").is_none());
    }

    #[test]
    fn login_ids_are_lg_and_32_hex() {
        assert!(is_login_id("lg_0123456789abcdef0123456789abcdef"));
        assert!(!is_login_id("lg_0123456789ABCDEF0123456789abcdef"));
        assert!(!is_login_id("lg_0123"));
        assert!(!is_login_id("xx_0123456789abcdef0123456789abcdef"));
    }

    #[test]
    fn events_serialize_with_their_kind_tag() {
        let e = Event::Url {
            id: 3,
            href: "https://claude.ai/x".into(),
            host: "claude.ai".into(),
        };
        let s = serde_json::to_string(&e).unwrap();
        assert_eq!(
            s,
            r#"{"t":"url","id":3,"href":"https://claude.ai/x","host":"claude.ai"}"#
        );
        assert_eq!(e.with_id(9).id(), Some(9));
        let o = serde_json::to_string(&Event::Out {
            id: 1,
            d: "x".into(),
            replay: false,
        })
        .unwrap();
        assert_eq!(o, r#"{"t":"out","id":1,"d":"x"}"#);
    }
}
