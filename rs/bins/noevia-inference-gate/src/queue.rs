//! Request classes, tickets and the queue endpoint of the gate.
//!
//! Every request that may wait for the chat slot carries a class (`x-noevia-class: user | agent |
//! background`) and may carry a ticket (`x-noevia-ticket`, an opaque id of at most 64 characters of
//! `[A-Za-z0-9_-]`) by which its place in the queue is read back with `GET /internal/queue?ticket=`.
//! `GET /internal/queue` answers for the whole queue (counts only, every lane).
//!
//! Credentials are bound to a lane: `user` is honoured only with `INFERENCE_GATE_USER_TOKEN` in
//! `x-noevia-class-token`, `agent` with `INFERENCE_GATE_AGENT_TOKEN` (or the user token). A lane
//! whose token is not set cannot be asked for in a header; the request is served as the default
//! class (`INFERENCE_GATE_DEFAULT_CLASS`, `background` unless set). The secrets are never logged.
//! `INFERENCE_GATE_HERMES_AGENT_TOKEN` is the Hermes instance's own agent credential: the agent
//! ceiling and the people-waiting count, like the agent token, but its own secret (revoked by
//! unsetting it alone) and logged as `hermes-agent`.
//!
//! Background work yields to people two ways. The gate itself: while a `user` request waits, a
//! `background` request does not ride along on the loaded model, it queues behind them. And an agent
//! that runs many steps polls the web server's `GET /api/inference/queue`: `userWaiting > 0` means a
//! person is queued (only the gate's `user` credential makes one, so it cannot be forged by an
//! agent), so pause before the next generation. `waiting` counts every lane and is for display.
//! Routing background work to a CPU engine is not part of this queue.

use crate::{respond, Gate};
use axum::http::HeaderMap;
use axum::response::Response;
use inference_admission::{valid_ticket, ArrivalMeta, Priority};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(crate) const CLASS_HEADER: &str = "x-noevia-class";
pub(crate) const CLASS_TOKEN_HEADER: &str = "x-noevia-class-token";
pub(crate) const TICKET_HEADER: &str = "x-noevia-ticket";

/// The one value of header `name`: `None` when absent, repeated or not text.
pub(crate) fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    value.to_str().ok()
}

pub(crate) fn token_matches(given: &str, token: &str) -> bool {
    use subtle::ConstantTimeEq;
    let a = Sha256::digest(given.as_bytes());
    let b = Sha256::digest(token.as_bytes());
    a.as_slice().ct_eq(b.as_slice()).into()
}

/// The credential a request carries. Only its label is ever logged, never the secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Lane {
    /// The web server's chat turns (`INFERENCE_GATE_USER_TOKEN`).
    User,
    /// Agents (`INFERENCE_GATE_AGENT_TOKEN`).
    Agent,
    /// The Hermes instance (`INFERENCE_GATE_HERMES_AGENT_TOKEN`).
    HermesAgent,
    /// No credential, a wrong one, two of them, or one whose lane is not configured.
    Unproven,
}

impl Lane {
    /// The label in log lines.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Lane::User => "user",
            Lane::Agent => "agent",
            Lane::HermesAgent => "hermes-agent",
            Lane::Unproven => "none",
        }
    }

    /// The highest class the credential allows.
    fn ceiling(self) -> Priority {
        match self {
            Lane::User => Priority::User,
            Lane::Agent | Lane::HermesAgent => Priority::Agent,
            Lane::Unproven => Priority::Background,
        }
    }
}

/// Which configured secret `x-noevia-class-token` matches: the first of `tokens` (in order; an
/// unset one never matches), each compared in constant time.
pub(crate) fn lane_of(headers: &HeaderMap, tokens: &[(Lane, Option<&str>)]) -> Lane {
    let Some(given) = single(headers, CLASS_TOKEN_HEADER) else {
        return Lane::Unproven;
    };
    tokens
        .iter()
        .find(|(_, token)| token.is_some_and(|t| token_matches(given, t)))
        .map_or(Lane::Unproven, |(lane, _)| *lane)
}

/// The class a request is served as: what it asks for (`default` when it names none, or names
/// something that is not exactly one class word), never more than its credential allows. The user
/// token allows `user`, the agent and Hermes agent tokens `agent`; a request without a credential,
/// with a wrong one, or for a lane whose token is not configured is `background`, whatever it asks
/// for and whatever the default class is. Two class or two token headers are ambiguous: the
/// default class, still capped by the credential.
pub(crate) fn class_for(headers: &HeaderMap, default: Priority, lane: Lane) -> Priority {
    if lane == Lane::Unproven {
        return Priority::Background;
    }
    let asked = single(headers, CLASS_HEADER)
        .and_then(Priority::parse)
        .unwrap_or(default);
    asked.min(lane.ceiling())
}

/// [`class_for`] with the user and agent credentials only.
#[cfg(test)]
pub(crate) fn class_of(
    headers: &HeaderMap,
    default: Priority,
    user_token: Option<&str>,
    agent_token: Option<&str>,
) -> Priority {
    let tokens = [(Lane::User, user_token), (Lane::Agent, agent_token)];
    class_for(headers, default, lane_of(headers, &tokens))
}

/// The lane of a request, by the gate's configured secrets.
pub(crate) fn lane_of_request(gate: &Gate, headers: &HeaderMap) -> Lane {
    let cfg = &gate.cfg;
    lane_of(
        headers,
        &[
            (Lane::User, cfg.user_token.as_deref()),
            (Lane::Agent, cfg.agent_token.as_deref()),
            (Lane::HermesAgent, cfg.hermes_agent_token.as_deref()),
        ],
    )
}

/// The explicit `x-noevia-class` priority the caller requested, if valid.
pub(crate) fn explicit_class_of(headers: &HeaderMap) -> Option<Priority> {
    single(headers, CLASS_HEADER).and_then(Priority::parse)
}

/// Whether a caller is restricted by `INFERENCE_GATE_AUTOMATED_NO_LOAD`.
///
/// - A live `Priority::User` lease (`lease_class == Some(Priority::User)`) is always interactive.
/// - Explicitly sending `x-noevia-class: background` restricts the caller even with a user/Hermes
///   token (so a user-token holder downgrading a background job cannot evict the active GPU model).
/// - Authenticated `Lane::User` and `Lane::HermesAgent` are interactive; `Lane::Agent` and
///   `Lane::Unproven` (without a live `User` lease) are restricted as automated.
pub(crate) fn is_automated_no_load_caller(
    lane: Lane,
    explicit_class: Option<Priority>,
    lease_class: Option<Priority>,
) -> bool {
    if lease_class == Some(Priority::User) {
        return false;
    }
    if explicit_class == Some(Priority::Background) {
        return true;
    }
    matches!(lane, Lane::Agent | Lane::Unproven)
}

/// The ticket a request carries, when it is a valid one (an invalid one is ignored).
pub(crate) fn ticket_of(headers: &HeaderMap) -> Option<String> {
    single(headers, TICKET_HEADER)
        .filter(|t| valid_ticket(t))
        .map(str::to_owned)
}

/// Summary of SSE events parsed from a single streamed frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScanResult {
    /// At least one non-empty `delta.content`, `delta.reasoning_content`, `delta.reasoning` or
    /// `text` was seen in this frame.
    pub(crate) saw_token: bool,
    /// Number of SSE `data:` chunks carrying non-empty content/reasoning/text in this frame.
    pub(crate) token_chunks: u64,
    /// Whether the stream is currently inside an open `tool_calls` delta after this frame
    /// (entered on a non-empty `delta.tool_calls` array, cleared on a non-empty `finish_reason`
    /// or `[DONE]`).
    pub(crate) in_tool_call: bool,
    /// Whether a non-empty `finish_reason` was observed on any choice in this frame.
    pub(crate) saw_finish_reason: bool,
    /// Whether `data: [DONE]` was observed in this frame.
    pub(crate) saw_done: bool,
}

/// Finds real answer tokens and tracks open `tool_calls` deltas in a server-sent-event stream,
/// across frames, using bounded memory (`MAX_LINE`). Bytes are buffered up to a line end; a
/// `data:` line (with or without the space after the colon) is read as JSON and counts as a token
/// when a choice carries a non-empty `delta.content`, `delta.reasoning_content`, `delta.reasoning`
/// or `text`. A role-only chunk, an empty delta, a comment line or `[DONE]` does not.
#[derive(Default)]
pub(crate) struct TokenScanner {
    line: Vec<u8>,
    overflow: bool,
    in_tool_call: bool,
}

/// A longer line than this is not scanned (it is dropped to its end).
const MAX_LINE: usize = 256 * 1024;

#[derive(Default)]
struct PayloadInfo {
    has_token: bool,
    opens_tool_call: bool,
    has_finish_reason: bool,
}

fn inspect_payload(payload: &[u8]) -> PayloadInfo {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(payload) else {
        return PayloadInfo::default();
    };
    let text =
        |x: Option<&serde_json::Value>| x.and_then(|s| s.as_str()).is_some_and(|s| !s.is_empty());
    let mut info = PayloadInfo::default();
    if let Some(choices) = v.get("choices").and_then(|c| c.as_array()) {
        for choice in choices {
            let delta = choice.get("delta");
            if text(delta.and_then(|d| d.get("content")))
                || text(delta.and_then(|d| d.get("reasoning_content")))
                || text(delta.and_then(|d| d.get("reasoning")))
                || text(choice.get("text"))
            {
                info.has_token = true;
            }
            if delta
                .and_then(|d| d.get("tool_calls"))
                .and_then(|tc| tc.as_array())
                .is_some_and(|arr| !arr.is_empty())
            {
                info.opens_tool_call = true;
            }
            if text(choice.get("finish_reason")) {
                info.has_finish_reason = true;
            }
        }
    }
    info
}

impl TokenScanner {
    /// Feeds the next frame and returns detailed token and `tool_calls` state.
    pub(crate) fn feed_scan(&mut self, chunk: &[u8]) -> ScanResult {
        let mut out = ScanResult::default();
        for piece in chunk.split_inclusive(|b| *b == b'\n') {
            let ends = piece.last() == Some(&b'\n');
            if !self.overflow {
                // Never past the cap, whatever the frame's size: a line that would not fit is dropped.
                if self.line.len().saturating_add(piece.len()) > MAX_LINE {
                    self.overflow = true;
                    self.line.clear();
                } else {
                    self.line.extend_from_slice(piece);
                }
            }
            if !ends {
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let overflowed = std::mem::replace(&mut self.overflow, false);
            if overflowed {
                continue;
            }
            let line = line.strip_suffix(b"\n").unwrap_or(&line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some(rest) = line.strip_prefix(b"data:") else {
                continue;
            };
            let payload = rest.strip_prefix(b" ").unwrap_or(rest);
            if payload.trim_ascii() == b"[DONE]" {
                self.in_tool_call = false;
                out.saw_done = true;
                continue;
            }
            let info = inspect_payload(payload);
            if info.has_token {
                out.saw_token = true;
                out.token_chunks = out.token_chunks.saturating_add(1);
            }
            if info.opens_tool_call {
                self.in_tool_call = true;
            }
            if info.has_finish_reason {
                self.in_tool_call = false;
                out.saw_finish_reason = true;
            }
        }
        out.in_tool_call = self.in_tool_call;
        out
    }

    /// Feeds the next frame; true once a token has been seen in what has arrived so far.
    #[cfg(test)]
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> bool {
        self.feed_scan(chunk).saw_token
    }
}

/// Class and ticket of a request.
pub(crate) fn meta_of(gate: &Gate, headers: &HeaderMap) -> ArrivalMeta {
    meta_for(gate, headers, lane_of_request(gate, headers))
}

/// Class and ticket of a request whose lane is already known.
pub(crate) fn meta_for(gate: &Gate, headers: &HeaderMap, lane: Lane) -> ArrivalMeta {
    ArrivalMeta {
        class: class_for(headers, gate.cfg.default_class, lane),
        ticket: ticket_of(headers),
        hold_exempt: hold_exempt(gate, headers),
    }
}

/// Whether the caller names itself (`X-Noevia-Client`) as one of `GATE_OWNER_HOLD_EXEMPT_CLIENTS`. The
/// name is the caller's own word, and nothing checks it. That is accepted: a person who waits still goes
/// before it. A false name gains only what every client has with the hold switched off: a free slot on the
/// model that is loaded. It is forwarded with `autoload=false`, so it loads nothing. The owner's own slot is out of its reach only with
/// `INFERENCE_GATE_RESERVE_USER_SLOT` on. A caller without a name is `relay`, which the setting refuses.
pub(crate) fn hold_exempt(gate: &Gate, headers: &HeaderMap) -> bool {
    gate.cfg
        .hold_exempt_clients
        .contains(&crate::client_label(headers))
}

fn not_found() -> Response {
    respond::json(
        404,
        &serde_json::json!({ "error": { "code": "not_found", "message": "No such ticket.", "type": "gate_error", "retryable": false } }),
    )
}

/// The ticket named by a query string (`ticket=<id>`), if any.
fn ticket_param(query: Option<&str>) -> Option<&str> {
    query?
        .split('&')
        .find_map(|pair| pair.strip_prefix("ticket="))
}

/// Who may read the queue: the holder of the gate's admin (service) token when one is set,
/// otherwise only a gate that listens on loopback. Counts and positions are not for anyone who
/// can merely reach the port.
fn may_read(gate: &Gate, headers: &HeaderMap) -> bool {
    if gate.cfg.admin_token.is_some() {
        gate.admin(headers)
    } else {
        gate.cfg.listen.ip().is_loopback()
    }
}

/// `GET /internal/queue[?ticket=<id>]`.
pub(crate) fn queue_endpoint(
    gate: &Arc<Gate>,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Response {
    if !may_read(gate, headers) {
        return respond::json(
            403,
            &serde_json::json!({ "error": { "code": "admin_required", "message": "The queue needs the gate's service token.", "type": "gate_error", "retryable": false } }),
        );
    }
    let now = gate.now();
    let updated_at = unix_ms();
    let inner = gate.lock();
    match ticket_param(query) {
        None => {
            let q = inner.sched.queue_status(now);
            respond::json(
                200,
                &serde_json::json!({
                    "waiting": q.waiting,
                    "userWaiting": q.user_waiting,
                    "running": q.running,
                    "swapping": q.swapping,
                    "etaS": eta_seconds(q.eta_ms),
                    "ownerHold": q.owner_hold,
                    "ownerHoldRemainingS": q.owner_hold_remaining_ms.div_ceil(1000),
                    "updatedAt": updated_at,
                }),
            )
        }
        Some(ticket) if !valid_ticket(ticket) => not_found(),
        Some(ticket) => {
            if let Some(w) = inner.sched.waiter_status(now, ticket) {
                return respond::json(
                    200,
                    &serde_json::json!({
                        "state": w.state,
                        "position": w.position,
                        "etaS": eta_seconds(w.eta_ms),
                        "lane": w.lane.as_str(),
                        "updatedAt": updated_at,
                    }),
                );
            }
            if inner.prefill.contains(ticket) {
                return respond::json(
                    200,
                    &serde_json::json!({
                        "state": "prefill",
                        "position": 0,
                        "etaS": serde_json::Value::Null,
                        "lane": serde_json::Value::Null,
                        "updatedAt": updated_at,
                    }),
                );
            }
            not_found()
        }
    }
}

/// `GET /gate/v1/user-waiting`: how many people are queued, and nothing else.
pub(crate) const USER_WAITING_PATH: &str = "/gate/v1/user-waiting";

/// Most requests the people-waiting endpoint answers per second, per reader (the shared agent
/// credential, the Hermes agent credential, the admin token): a fast-polling reader cannot use up
/// another reader's answers.
const USER_WAITING_PER_SECOND: u32 = 20;

/// The one number an agent needs to yield to a person. It is read with the AGENT lane's own
/// credential (`x-noevia-class-token`), or with the admin token, so an agent never holds the admin
/// token to ask it. The body is `{"userWaiting": <count>}` and nothing else: no ids, clients,
/// prompts or models. No credential is a 401; any other credential (the user lane's included) is a
/// 403, and the endpoint is not part of the admin surface. Rate limited: past the limit, a 429.
pub(crate) fn user_waiting_endpoint(gate: &Arc<Gate>, headers: &HeaderMap) -> Response {
    let now = match admit_reader(gate, headers) {
        Ok(now) => now,
        Err(refused) => return *refused,
    };
    let waiting = gate.lock().sched.queue_status(now).user_waiting;
    number(serde_json::json!({ "userWaiting": waiting }))
}

/// `GET /gate/v1/user-active`: whether a person is using the models, and nothing else.
pub(crate) const USER_ACTIVE_PATH: &str = "/gate/v1/user-active";

/// What a sandboxed agent needs to free the GPU for its owner: a person who is being answered is
/// not "waiting". Same readers and rate window as [`user_waiting_endpoint`]; the body is
/// `{"userActive": <bool>}`.
pub(crate) fn user_active_endpoint(gate: &Arc<Gate>, headers: &HeaderMap) -> Response {
    let now = match admit_reader(gate, headers) {
        Ok(now) => now,
        Err(refused) => return *refused,
    };
    let active = gate.lock().sched.owner_busy(now);
    let mut response =
        crate::identity::signed_json(gate, headers, &serde_json::json!({ "userActive": active }));
    response.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn number(body: serde_json::Value) -> Response {
    let mut response = respond::json(200, &body);
    response.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

/// Check the reader's credential and rate window; `Ok` is the gate's time of this read.
fn admit_reader(gate: &Arc<Gate>, headers: &HeaderMap) -> Result<u64, Box<Response>> {
    let refuse = |status: u16, code: &str, message: &str| {
        Box::new(respond::json(
            status,
            &serde_json::json!({ "error": { "code": code, "message": message, "type": "gate_error", "retryable": status == 429 } }),
        ))
    };
    let given = single(headers, CLASS_TOKEN_HEADER);
    let admin = gate.admin(headers);
    if given.is_none() && !admin {
        return Err(refuse(
            401,
            "token_required",
            "This endpoint needs the agent token.",
        ));
    }
    let lane = if given.is_some() {
        lane_of_request(gate, headers)
    } else {
        Lane::Unproven
    };
    // The reader's own rate window.
    let reader = match lane {
        Lane::Agent => 0,
        Lane::HermesAgent => 1,
        Lane::User | Lane::Unproven if admin => 2,
        Lane::User | Lane::Unproven => {
            return Err(refuse(
                403,
                "forbidden",
                "This token may not read this endpoint.",
            ));
        }
    };
    let now = gate.now();
    let mut inner = gate.lock();
    let Some(window) = inner.uw_windows.get_mut(reader) else {
        return Err(refuse(
            403,
            "forbidden",
            "This token may not read this endpoint.",
        ));
    };
    if now.saturating_sub(window.0) >= 1000 {
        *window = (now, 0);
    }
    if window.1 >= USER_WAITING_PER_SECOND {
        drop(inner);
        let mut response = refuse(
            429,
            "rate_limited",
            "Too many requests; ask again in a second.",
        );
        response
            .headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("1"));
        return Err(response);
    }
    window.1 += 1;
    Ok(now)
}

/// Seconds, rounded up, or `null`.
fn eta_seconds(ms: Option<u64>) -> serde_json::Value {
    match ms {
        Some(ms) => serde_json::Value::from(ms.div_ceil(1000)),
        None => serde_json::Value::Null,
    }
}

pub(crate) fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    const U: Option<&str> = Some("user-token");
    const A: Option<&str> = Some("agent-token");

    fn ask(class: Option<&str>, token: Option<&str>, default: Priority) -> Priority {
        let mut pairs = Vec::new();
        if let Some(c) = class {
            pairs.push((CLASS_HEADER, c));
        }
        if let Some(t) = token {
            pairs.push((CLASS_TOKEN_HEADER, t));
        }
        class_of(&headers(&pairs), default, U, A)
    }

    #[test]
    fn class_words_are_exact_and_case_insensitive() {
        let bg = Priority::Background;
        assert_eq!(ask(Some("user"), Some("user-token"), bg), Priority::User);
        assert_eq!(ask(Some("USER"), Some("user-token"), bg), Priority::User);
        assert_eq!(ask(Some("AGENT"), Some("user-token"), bg), Priority::Agent);
        // Not exactly a class word: the default (here agent), capped by the credential.
        for bad in ["", "admin", "user ", " user", "users", "user,agent"] {
            assert_eq!(
                ask(Some(bad), Some("user-token"), Priority::Agent),
                Priority::Agent,
                "{bad:?}"
            );
        }
        // Two class headers are ambiguous: the default.
        let twice = headers(&[
            (CLASS_HEADER, "user"),
            (CLASS_HEADER, "user"),
            (CLASS_TOKEN_HEADER, "user-token"),
        ]);
        assert_eq!(class_of(&twice, Priority::Agent, U, A), Priority::Agent);
    }

    #[test]
    fn unauthenticated_is_background_whatever_the_default_class_is() {
        for default in [Priority::Background, Priority::Agent, Priority::User] {
            assert_eq!(ask(None, None, default), Priority::Background);
            assert_eq!(ask(Some("user"), None, default), Priority::Background);
            assert_eq!(
                ask(Some("agent"), Some("nope"), default),
                Priority::Background
            );
            // No tokens configured at all: nobody is authenticated.
            let h = headers(&[(CLASS_HEADER, "user"), (CLASS_TOKEN_HEADER, "user-token")]);
            assert_eq!(class_of(&h, default, None, None), Priority::Background);
        }
    }

    #[test]
    fn lanes_are_bound_to_their_credential() {
        let bg = Priority::Background;
        assert_eq!(ask(Some("user"), Some("user-token"), bg), Priority::User);
        assert_eq!(ask(Some("agent"), Some("agent-token"), bg), Priority::Agent);
        assert_eq!(ask(Some("agent"), Some("user-token"), bg), Priority::Agent);
        // The agent credential never reaches the user lane: it is capped at agent.
        assert_eq!(ask(Some("user"), Some("agent-token"), bg), Priority::Agent);
        // No class word: the default, capped by the credential.
        assert_eq!(
            ask(None, Some("user-token"), Priority::User),
            Priority::User
        );
        assert_eq!(
            ask(None, Some("agent-token"), Priority::User),
            Priority::Agent
        );
        assert_eq!(ask(None, Some("user-token"), bg), bg);
        // A lane without a configured token cannot be reached with any value.
        let h = headers(&[(CLASS_HEADER, "user"), (CLASS_TOKEN_HEADER, "user-token")]);
        assert_eq!(class_of(&h, bg, None, A), bg);
        // Background asked for needs nothing but a credential and changes nothing.
        assert_eq!(
            ask(Some("background"), Some("user-token"), Priority::User),
            bg
        );
        // Two token headers are ambiguous: unauthenticated.
        let twice = headers(&[
            (CLASS_HEADER, "user"),
            (CLASS_TOKEN_HEADER, "user-token"),
            (CLASS_TOKEN_HEADER, "user-token"),
        ]);
        assert_eq!(class_of(&twice, bg, U, A), bg);
    }

    #[test]
    fn only_a_real_answer_token_ends_the_prefill() {
        let mut yes = TokenScanner::default();
        assert!(yes.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n"));
        // `data:` without the space, reasoning text, a plain `text` choice.
        for line in [
            "data:{\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\r\n",
            "data: {\"choices\":[{\"text\":\"Hi\"}]}\n",
        ] {
            assert!(TokenScanner::default().feed(line.as_bytes()), "{line}");
        }
        for line in [
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n",
            ": keep-alive\n\n",
            "event: ping\ndata: {}\n\n",
            "data: [DONE]\n\n",
            "data: {not json\n",
            "",
        ] {
            assert!(!TokenScanner::default().feed(line.as_bytes()), "{line}");
        }
    }

    #[test]
    fn a_token_split_across_frames_is_found_once_its_line_is_complete() {
        let mut s = TokenScanner::default();
        let whole: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n";
        let newline = whole.iter().position(|b| *b == b'\n').unwrap();
        let mut found_at = None;
        for (i, piece) in whole.chunks(7).enumerate() {
            let end = ((i + 1) * 7).min(whole.len());
            if s.feed(piece) {
                found_at = Some(end);
                break;
            }
        }
        let end = found_at.expect("the split token was found");
        assert!(
            end > newline,
            "not before its line was complete ({end} <= {newline})"
        );
    }

    #[test]
    fn the_scanner_buffer_never_passes_its_cap() {
        let mut s = TokenScanner::default();
        // Frames without a newline, each fitting alone but not together.
        let big = vec![b'x'; 200 * 1024];
        assert!(!s.feed(&big));
        assert!(s.line.len() <= MAX_LINE);
        assert!(!s.feed(&big));
        assert!(
            s.line.len() <= MAX_LINE,
            "dropped, not overshot: {}",
            s.line.len()
        );
        // The overlong line ends at its newline and the next one is read normally.
        let token = b"\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n";
        assert!(s.feed(token));
        assert!(s.line.len() <= MAX_LINE);
    }

    #[test]
    fn scanner_tracks_tool_calls_finish_and_done_across_frames() {
        let mut s = TokenScanner::default();
        let r1 = s.feed_scan(
            b"data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n",
        );
        assert!(r1.in_tool_call);
        assert!(!r1.saw_finish_reason);
        assert_eq!(r1.token_chunks, 0);

        let r2 = s.feed_scan(
            b"data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"hi\\\"}\"}}]}}]}\n\n",
        );
        assert!(r2.in_tool_call);
        assert!(!r2.saw_finish_reason);

        let r3 = s.feed_scan(
            b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        );
        assert!(!r3.in_tool_call);
        assert!(r3.saw_finish_reason);
        assert!(!r3.saw_done);

        let r4 = s.feed_scan(b"data: [DONE]\n\n");
        assert!(!r4.in_tool_call);
        assert!(r4.saw_done);
    }

    #[test]
    fn tickets_must_be_opaque_short_ids() {
        assert_eq!(
            ticket_of(&headers(&[(TICKET_HEADER, "abc_123-X")])).as_deref(),
            Some("abc_123-X")
        );
        assert_eq!(ticket_of(&headers(&[(TICKET_HEADER, "a b")])), None);
        assert_eq!(
            ticket_of(&headers(&[(TICKET_HEADER, &"a".repeat(65))])),
            None
        );
        assert_eq!(ticket_of(&headers(&[])), None);
    }

    #[test]
    fn ticket_query_parameter() {
        assert_eq!(ticket_param(None), None);
        assert_eq!(ticket_param(Some("")), None);
        assert_eq!(ticket_param(Some("ticket=abc")), Some("abc"));
        assert_eq!(ticket_param(Some("x=1&ticket=abc")), Some("abc"));
    }

    #[test]
    fn eta_is_whole_seconds_rounded_up_or_null() {
        assert_eq!(eta_seconds(None), serde_json::Value::Null);
        assert_eq!(eta_seconds(Some(0)), serde_json::json!(0));
        assert_eq!(eta_seconds(Some(1)), serde_json::json!(1));
        assert_eq!(eta_seconds(Some(2_500)), serde_json::json!(3));
    }

    #[test]
    fn the_hermes_agent_token_is_its_own_lane_with_the_agent_ceiling() {
        const G: Option<&str> = Some("hermes-agent-token");
        let all = [(Lane::User, U), (Lane::Agent, A), (Lane::HermesAgent, G)];
        let lane = |pairs: &[(&str, &str)]| lane_of(&headers(pairs), &all);
        let asks_user = [
            (CLASS_HEADER, "user"),
            (CLASS_TOKEN_HEADER, "hermes-agent-token"),
        ];
        assert_eq!(lane(&asks_user), Lane::HermesAgent);
        assert_eq!(Lane::HermesAgent.label(), "hermes-agent");
        assert_eq!(
            class_for(
                &headers(&asks_user),
                Priority::Background,
                Lane::HermesAgent
            ),
            Priority::Agent
        );
        // Revoked (unset): the same request is unproven, so background.
        let revoked = lane_of(&headers(&asks_user), &[(Lane::User, U), (Lane::Agent, A)]);
        assert_eq!(revoked, Lane::Unproven);
        assert_eq!(
            class_for(&headers(&asks_user), Priority::User, revoked),
            Priority::Background
        );
        // The other lanes are unchanged; two token headers are ambiguous.
        assert_eq!(lane(&[(CLASS_TOKEN_HEADER, "user-token")]), Lane::User);
        assert_eq!(lane(&[(CLASS_TOKEN_HEADER, "agent-token")]), Lane::Agent);
        let twice = [
            (CLASS_TOKEN_HEADER, "hermes-agent-token"),
            (CLASS_TOKEN_HEADER, "hermes-agent-token"),
        ];
        assert_eq!(lane(&twice), Lane::Unproven);
    }
}
