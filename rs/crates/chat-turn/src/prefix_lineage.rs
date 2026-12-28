//! Opt-in content-addressed prefix-lineage fingerprinting & self-verifying prefix-stability
//! telemetry for `chat-turn`.
//!
//! Strictly opt-in behind `NOEVIA_PREFIX_LINEAGE_LOG=1` (OFF by default) and unconditionally
//! disabled on Diary turns (fail-closed across `FrontHost::diary_turn`, `diary_journal`, Diary
//! space/project/chat/chat_key identifiers, `Host::chat_used_diary`, and mid-turn Diary tool
//! calls).
//!
//! Design goals:
//! - Pure observational telemetry ONLY: never mutates request payloads, never blocks or alters
//!   turns (including Novie's turns).
//! - Zero cross-turn / cross-account global state: each [`PrefixLineageTracker`] lives strictly
//!   inside a single turn.
//! - Content-addressed prefix chain per LLM request:
//!   - `system_hash`: domain-separated SipHash-2-4 digest of leading `role == "system"` messages.
//!   - `tools_hash`: domain-separated SipHash-2-4 digest of the exact `tools` slice as sent to the
//!     engine (preserving tool order and JSON key order so silent prefix-busts are caught).
//!   - `msg_chain`: capped at [`MAX_TRACKED_MESSAGES`] (`512`), where
//!     `prefix_id[i] = H(prefix_id[i - 1] || i || H(msg_i))` using bounded iterative traversal
//!     ([`MAX_HASH_DEPTH`], [`MAX_NODES_PER_MESSAGE`], [`MAX_BYTES_PER_MESSAGE`]) so oversized
//!     multimodal/base64 payloads or adversarial deep trees never stall or overflow the stack.
//! - Metadata-only logging: [`PrefixLineageReport::format_log_line`] emits ONLY opaque 16-hex-char
//!   64-bit hashes, integer counts, and a static bust classification — never prompt text, tool
//!   schemas, user content, or secrets.

use js_json::JValue;

use crate::prepared::Prepared;
use crate::prompt_prefix;

/// Opt-in environment variable name (strictly `"1"` enables; everything else is OFF).
pub const PREFIX_LINEAGE_LOG_ENV: &str = "NOEVIA_PREFIX_LINEAGE_LOG";

/// Maximum number of messages tracked in the per-turn content-addressed prefix chain.
pub const MAX_TRACKED_MESSAGES: usize = 512;

/// Maximum container nesting depth walked while fingerprinting a JSON value.
pub const MAX_HASH_DEPTH: usize = 64;

/// Maximum JSON value nodes walked per individual message.
pub const MAX_NODES_PER_MESSAGE: usize = 4_096;

/// Maximum raw string bytes hashed per individual message (oversized strings use bounded
/// head + middle + tail sampling plus exact byte length).
pub const MAX_BYTES_PER_MESSAGE: usize = 64 * 1024;

/// Maximum tool definitions walked in a single `tools` slice (exact `tools.len()` is always hashed).
pub const MAX_TRACKED_TOOLS: usize = 512;

/// Maximum JSON value nodes walked across an entire `tools` slice.
pub const MAX_TOOLS_HASH_NODES: usize = 32_768;

/// Maximum raw string bytes hashed across an entire `tools` slice.
pub const MAX_TOOLS_HASH_BYTES: usize = 256 * 1024;

/// Maximum bytes sampled from a single oversized string (split evenly across head, middle, tail).
const MAX_OVERSIZED_STRING_SAMPLE: usize = 12 * 1024;

/// Domain-separated SipHash-2-4 key pairs (pure Rust, zero external deps, zero global state).
const KEY_SYSTEM: (u64, u64) = (0x7072_6566_6978_7379, 0x7374_656d_5f76_3101);
const KEY_TOOLS: (u64, u64) = (0x7072_6566_6978_746f, 0x6f6c_735f_7631_0202);
const KEY_MSG: (u64, u64) = (0x7072_6566_6978_6d73, 0x675f_6861_7368_0303);
const KEY_CHAIN: (u64, u64) = (0x7072_6566_6978_6368, 0x6169_6e5f_7631_0404);
const CHAIN_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

const DOMAIN_SYSTEM: &[u8] = b"noevia.prefix_lineage.system.v1";
const DOMAIN_TOOLS: &[u8] = b"noevia.prefix_lineage.tools.v1";
const DOMAIN_MSG: &[u8] = b"noevia.prefix_lineage.msg.v1";
const DOMAIN_CHAIN: &[u8] = b"noevia.prefix_lineage.chain.v1";

const TAG_UNDEFINED: u8 = 0x00;
const TAG_NULL: u8 = 0x01;
const TAG_BOOL: u8 = 0x02;
const TAG_NUM: u8 = 0x03;
const TAG_STR: u8 = 0x04;
const TAG_ARR: u8 = 0x05;
const TAG_OBJ: u8 = 0x06;
const TAG_KEY: u8 = 0x10;
const TAG_END_ARR: u8 = 0x11;
const TAG_END_OBJ: u8 = 0x12;
const TAG_DEPTH_CAP: u8 = 0xFD;
const TAG_NODE_CAP: u8 = 0xFE;
const TAG_TRUNCATED: u8 = 0xFF;

/// Strict opt-in flag parser: returns `true` ONLY for exact `Some("1")`.
#[must_use]
pub fn flag_is_one(raw: Option<&str>) -> bool {
    prompt_prefix::flag_is_one(raw)
}

/// Whether `NOEVIA_PREFIX_LINEAGE_LOG` is strictly `"1"` in the current process environment.
#[must_use]
pub fn prefix_lineage_log_enabled() -> bool {
    flag_is_one(std::env::var(PREFIX_LINEAGE_LOG_ENV).ok().as_deref())
}

/// Classification of what invalidated the KV/prompt prefix between consecutive LLM rounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BustKind {
    None,
    System,
    Tools,
    History,
    Multiple,
}

impl BustKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::System => "system",
            Self::Tools => "tools",
            Self::History => "history",
            Self::Multiple => "multiple",
        }
    }
}

/// Per-round observational prefix-stability report produced by
/// [`PrefixLineageTracker::observe_request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefixLineageReport {
    /// 0-indexed LLM request observation within this turn.
    pub round: u32,
    /// Total messages in the current outgoing request.
    pub msg_count: usize,
    /// Total messages in the previous outgoing request (`0` on round 0).
    pub prev_msg_count: usize,
    /// Longest matching prefix of `msg_chain` shared with the previous request (`0` on round 0).
    pub shared_prefix_msgs: usize,
    /// Domain-separated 64-bit hash of the leading system message(s).
    pub system_hash: u64,
    /// Domain-separated 64-bit hash of the outgoing `tools` schema slice.
    pub tools_hash: u64,
    /// Tip of the content-addressed message prefix chain (`0` when `messages` is empty).
    pub prefix_hash: u64,
    /// Whether the leading system prompt changed compared to the previous round.
    pub system_changed: bool,
    /// Whether the outgoing tool schemas changed compared to the previous round.
    pub tools_changed: bool,
    /// Whether any prior non-system message in history was mutated or truncated.
    pub history_mutated: bool,
    /// `true` iff any prefix-busting change occurred (`bust_kind != BustKind::None`).
    pub prefix_busted: bool,
    /// Categorized cause of any detected prefix bust.
    pub bust_kind: BustKind,
}

impl PrefixLineageReport {
    /// Format a compact, metadata-only telemetry line containing strictly opaque 16-hex-char
    /// hashes, integer counts, and a static bust classification.
    ///
    /// Provably contains zero prompt text, tool schemas, user content, or secrets.
    #[must_use]
    pub fn format_log_line(&self) -> String {
        format!(
            "[prefix-lineage] round={} msgs={} shared={} prev_msgs={} sys={:016x} tools={:016x} prefix_hash={:016x} bust={}",
            self.round,
            self.msg_count,
            self.shared_prefix_msgs,
            self.prev_msg_count,
            self.system_hash,
            self.tools_hash,
            self.prefix_hash,
            self.bust_kind.as_str(),
        )
    }
}

#[derive(Debug, Clone)]
struct PrevRound {
    system_hash: u64,
    tools_hash: u64,
    msg_count: usize,
    sys_count: usize,
    msg_chain: Vec<u64>,
    non_sys_hashes: Vec<u64>,
}

/// Per-turn, bounded, content-addressed prefix-lineage tracker.
///
/// Holds zero global state; instantiate fresh for each eligible non-Diary turn.
#[derive(Debug, Clone, Default)]
pub struct PrefixLineageTracker {
    next_round: u32,
    prev: Option<PrevRound>,
}

impl PrefixLineageTracker {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_round: 0,
            prev: None,
        }
    }

    /// Observe one outgoing LLM request (`messages` and `tools` as sent to the engine) and
    /// compare its content-addressed prefix lineage against the previous round in this turn.
    pub fn observe_request(
        &mut self,
        messages: &[JValue],
        tools: &[JValue],
    ) -> PrefixLineageReport {
        let round = self.next_round;
        self.next_round = self.next_round.saturating_add(1);

        let sys_count = messages
            .iter()
            .take_while(|m| m.get("role").as_str() == Some("system"))
            .count();
        let tracked = messages.len().min(MAX_TRACKED_MESSAGES);
        let tracked_sys = sys_count.min(tracked);

        let mut msg_chain = Vec::with_capacity(tracked);
        let mut non_sys_hashes = Vec::with_capacity(tracked.saturating_sub(tracked_sys));
        let mut sys_hasher = SipHash24::with_domain(KEY_SYSTEM, DOMAIN_SYSTEM);
        sys_hasher.write_u64(sys_count as u64);

        let mut running_prefix = CHAIN_SEED;
        for (idx, msg) in messages.iter().take(tracked).enumerate() {
            let msg_hash = hash_message(msg);
            if idx < tracked_sys {
                sys_hasher.write_u64(idx as u64);
                sys_hasher.write_u64(msg_hash);
            } else {
                non_sys_hashes.push(msg_hash);
            }
            running_prefix = hash_chain_step(running_prefix, idx, msg_hash);
            msg_chain.push(running_prefix);
        }
        if sys_count > tracked_sys {
            sys_hasher.write(&[TAG_TRUNCATED]);
        }

        let system_hash = sys_hasher.finish();
        let tools_hash = hash_tools(tools);
        let prefix_hash = msg_chain.last().copied().unwrap_or(0);
        let msg_count = messages.len();

        let report = match self.prev.as_ref() {
            None => PrefixLineageReport {
                round,
                msg_count,
                prev_msg_count: 0,
                shared_prefix_msgs: 0,
                system_hash,
                tools_hash,
                prefix_hash,
                system_changed: false,
                tools_changed: false,
                history_mutated: false,
                prefix_busted: false,
                bust_kind: BustKind::None,
            },
            Some(prev) => {
                let shared_prefix_msgs = prev
                    .msg_chain
                    .iter()
                    .zip(msg_chain.iter())
                    .take_while(|(a, b)| a == b)
                    .count();
                let system_changed = system_hash != prev.system_hash;
                let tools_changed = tools_hash != prev.tools_hash;

                let prev_non_sys_len = prev.msg_count.saturating_sub(prev.sys_count);
                let cur_non_sys_len = msg_count.saturating_sub(sys_count);
                let non_sys_mutated = cur_non_sys_len < prev_non_sys_len
                    || prev
                        .non_sys_hashes
                        .iter()
                        .zip(non_sys_hashes.iter())
                        .any(|(a, b)| a != b);
                let history_mutated = non_sys_mutated
                    || (!system_changed && shared_prefix_msgs < prev.msg_chain.len());

                let causes =
                    u8::from(system_changed) + u8::from(tools_changed) + u8::from(history_mutated);
                let bust_kind = match causes {
                    0 => BustKind::None,
                    1 if system_changed => BustKind::System,
                    1 if tools_changed => BustKind::Tools,
                    1 => BustKind::History,
                    _ => BustKind::Multiple,
                };

                PrefixLineageReport {
                    round,
                    msg_count,
                    prev_msg_count: prev.msg_count,
                    shared_prefix_msgs,
                    system_hash,
                    tools_hash,
                    prefix_hash,
                    system_changed,
                    tools_changed,
                    history_mutated,
                    prefix_busted: bust_kind != BustKind::None,
                    bust_kind,
                }
            }
        };

        self.prev = Some(PrevRound {
            system_hash,
            tools_hash,
            msg_count,
            sys_count,
            msg_chain,
            non_sys_hashes,
        });

        report
    }
}

/// Fail-closed Diary isolation helpers mirroring `policy_leaves::diary_scope` and
/// `chat_prepare::retrieval::diary_project` with zero additional Cargo dependencies.
fn is_unicode_whitespace(c: char) -> bool {
    matches!(
        c as u32,
        0x0009..=0x000D
            | 0x0020
            | 0x0085
            | 0x00A0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
    )
}

fn is_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFF8
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

fn normalise_diary_id(s: &str) -> String {
    let cleaned: String = s.chars().filter(|&c| !is_invisible(c)).collect();
    let trimmed = cleaned.trim_matches(is_unicode_whitespace);
    let mut out = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        let folded = match c as u32 {
            u @ 0xFF01..=0xFF5E => char::from_u32(u - 0xFEE0).unwrap_or(c),
            _ => c,
        };
        if folded == '\u{0130}' {
            out.push('i');
        } else {
            for lc in folded.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

/// Fail-closed check for a Diary space identifier (`diary`, `Diary-notes`, fullwidth/invisible
/// lookalikes, etc.).
#[must_use]
pub fn is_diary_space(s: &str) -> bool {
    normalise_diary_id(s).starts_with("diary")
}

/// Fail-closed check for a Diary chat ID or chat key (`diary`, `diary-...`, `diary_...`,
/// `diary:...`).
#[must_use]
pub fn is_diary_chat_id(s: &str) -> bool {
    let n = normalise_diary_id(s);
    n == "diary" || n.starts_with("diary-") || n.starts_with("diary_") || n.starts_with("diary:")
}

/// Fail-closed check for a Diary project ID (`cowork-diary-extras`,
/// `cowork-chat-context-diary[-_]*`, or `diary*`).
#[must_use]
pub fn is_diary_project_id(s: &str) -> bool {
    let n = normalise_diary_id(s);
    n == "cowork-diary-extras"
        || n.starts_with("cowork-chat-context-diary-")
        || n.starts_with("cowork-chat-context-diary_")
        || n.starts_with("diary")
}

/// Fail-closed check for a Diary tool name (`diary`, `diary_*`, `diary-*`, `noevia_diary*`,
/// `noevia-diary*` in any `__` / `.` / `/` / `:` segment).
#[must_use]
pub fn is_diary_tool_name(name: &str) -> bool {
    let norm = normalise_diary_id(name);
    norm.split("__")
        .flat_map(|part| part.split(['.', '/', ':']))
        .any(|seg| {
            let seg = seg.trim_matches(is_unicode_whitespace);
            seg == "diary"
                || seg.starts_with("diary_")
                || seg.starts_with("diary-")
                || seg.starts_with("noevia_diary")
                || seg.starts_with("noevia-diary")
        })
}

/// Defense-in-depth fail-closed Diary check over a [`Prepared`] turn frame:
/// returns `true` if `diary_journal`, `space_id`, `project_id`, `title.list_id`, `chat_id`,
/// `chat_key`, `context_id`, `title.chat_id`, or `gate_tool` identifies a Diary turn.
#[must_use]
pub fn is_diary_prepared(p: &Prepared) -> bool {
    p.diary_journal.is_some()
        || p.space_id.as_deref().is_some_and(is_diary_space)
        || p.project_id.as_deref().is_some_and(is_diary_project_id)
        || p.title.list_id.as_deref().is_some_and(is_diary_project_id)
        || p.chat_id.as_deref().is_some_and(is_diary_chat_id)
        || p.chat_key.as_deref().is_some_and(is_diary_chat_id)
        || p.context_id
            .as_deref()
            .is_some_and(|id| is_diary_chat_id(id) || is_diary_space(id) || is_diary_project_id(id))
        || (!p.title.chat_id.is_empty() && is_diary_chat_id(&p.title.chat_id))
        || p.gate_tool.as_deref().is_some_and(is_diary_tool_name)
}

/// Extract a tool/function name from a tool-call or tool-use entry across OpenAI, Anthropic,
/// and legacy/camelCase shapes (`name`, `toolName`, `tool_name`, `function.name`).
fn entry_tool_name(entry: &JValue) -> Option<&str> {
    entry
        .get("name")
        .as_str()
        .or_else(|| entry.get("toolName").as_str())
        .or_else(|| entry.get("tool_name").as_str())
        .or_else(|| entry.get("function").get("name").as_str())
}

/// Fail-closed check matching `chat_graph::diary_tool_in`: returns `true` if any message in
/// `messages` records a Diary tool call, tool invocation, function call, `tool_use` block, or
/// tool result (including legacy `function_call`, camelCase `toolCalls`/`toolInvocations`, and
/// structured `content` arrays). Fails closed (`true`) if nesting exceeds [`MAX_HASH_DEPTH`].
#[must_use]
pub fn messages_contain_diary_tool(messages: &[JValue]) -> bool {
    let mut stack: Vec<(&JValue, usize)> = Vec::with_capacity(messages.len().min(64));
    for msg in messages {
        stack.push((msg, 0));
    }
    while let Some((val, depth)) = stack.pop() {
        if depth > MAX_HASH_DEPTH {
            return true;
        }
        match val {
            JValue::Arr(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            JValue::Obj(fields) => {
                let role = val.get("role").as_str();
                if matches!(role, Some("tool" | "function"))
                    && entry_tool_name(val).is_some_and(is_diary_tool_name)
                {
                    return true;
                }
                if matches!(
                    val.get("type").as_str(),
                    Some(
                        "tool_use"
                            | "tool-use"
                            | "tool_call"
                            | "tool-call"
                            | "function_call"
                            | "tool_result"
                    )
                ) && entry_tool_name(val).is_some_and(is_diary_tool_name)
                {
                    return true;
                }
                for (k, v) in fields {
                    match k.as_str() {
                        "function_call" | "functionCall" => {
                            if entry_tool_name(v).is_some_and(is_diary_tool_name) {
                                return true;
                            }
                        }
                        "tool_calls" | "toolCalls" | "toolInvocations" | "content" => {
                            if let JValue::Arr(items) = v {
                                if items
                                    .iter()
                                    .any(|c| entry_tool_name(c).is_some_and(is_diary_tool_name))
                                {
                                    return true;
                                }
                            }
                        }
                        _ => {}
                    }
                    if matches!(v, JValue::Arr(_) | JValue::Obj(_)) {
                        stack.push((v, depth + 1));
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn hash_message(msg: &JValue) -> u64 {
    let mut h = SipHash24::with_domain(KEY_MSG, DOMAIN_MSG);
    let mut node_budget = MAX_NODES_PER_MESSAGE;
    let mut byte_budget = MAX_BYTES_PER_MESSAGE;
    hash_jvalue(
        &mut h,
        msg,
        MAX_HASH_DEPTH,
        &mut node_budget,
        &mut byte_budget,
    );
    h.finish()
}

fn hash_tools(tools: &[JValue]) -> u64 {
    let mut h = SipHash24::with_domain(KEY_TOOLS, DOMAIN_TOOLS);
    h.write_u64(tools.len() as u64);
    let mut node_budget = MAX_TOOLS_HASH_NODES;
    let mut byte_budget = MAX_TOOLS_HASH_BYTES;
    for (idx, tool) in tools.iter().take(MAX_TRACKED_TOOLS).enumerate() {
        h.write_u64(idx as u64);
        hash_jvalue(
            &mut h,
            tool,
            MAX_HASH_DEPTH,
            &mut node_budget,
            &mut byte_budget,
        );
    }
    if tools.len() > MAX_TRACKED_TOOLS {
        h.write(&[TAG_TRUNCATED]);
    }
    h.finish()
}

fn hash_chain_step(prev_prefix: u64, idx: usize, msg_hash: u64) -> u64 {
    let mut h = SipHash24::with_domain(KEY_CHAIN, DOMAIN_CHAIN);
    h.write_u64(prev_prefix);
    h.write_u64(idx as u64);
    h.write_u64(msg_hash);
    h.finish()
}

enum WalkItem<'a> {
    /// `(value, depth, in_array)`: `Undefined` inside an array hashes identically to `Null`
    /// to match `js-json` wire `"null"` serialization.
    Val(&'a JValue, usize, bool),
    Key(&'a str),
    EndArr(usize),
    EndObj(usize),
    Truncated,
}

/// Iteratively hash a `JValue` preserving exact array order and object key order (omitting
/// `Undefined` object entries and hashing array `Undefined` as `Null` to match wire JSON),
/// strictly bounded in depth, nodes, auxiliary stack size (`O(node_budget)`), and bytes.
fn hash_jvalue(
    h: &mut SipHash24,
    root: &JValue,
    depth_limit: usize,
    node_budget: &mut usize,
    byte_budget: &mut usize,
) {
    if *node_budget == 0 {
        h.write(&[TAG_NODE_CAP]);
        return;
    }
    *node_budget -= 1;

    let mut stack = Vec::with_capacity(32);
    stack.push(WalkItem::Val(root, 0, false));

    while let Some(item) = stack.pop() {
        match item {
            WalkItem::Key(key) => {
                h.write(&[TAG_KEY]);
                write_bounded_bytes(h, key.as_bytes(), byte_budget);
            }
            WalkItem::EndArr(len) => {
                h.write(&[TAG_END_ARR]);
                h.write_u64(len as u64);
            }
            WalkItem::EndObj(len) => {
                h.write(&[TAG_END_OBJ]);
                h.write_u64(len as u64);
            }
            WalkItem::Truncated => {
                h.write(&[TAG_TRUNCATED]);
            }
            WalkItem::Val(val, depth, in_array) => match val {
                JValue::Undefined => {
                    h.write(&[if in_array { TAG_NULL } else { TAG_UNDEFINED }]);
                }
                JValue::Null => h.write(&[TAG_NULL]),
                JValue::Bool(b) => {
                    h.write(&[TAG_BOOL, u8::from(*b)]);
                }
                JValue::Num(n) => {
                    if !n.is_finite() {
                        h.write(&[TAG_NULL]);
                    } else {
                        let canon = if *n == 0.0 { 0.0_f64 } else { *n };
                        h.write(&[TAG_NUM]);
                        h.write(&canon.to_bits().to_le_bytes());
                    }
                }
                JValue::Str(s) => {
                    h.write(&[TAG_STR]);
                    write_bounded_bytes(h, s.as_bytes(), byte_budget);
                }
                JValue::Arr(items) => {
                    h.write(&[TAG_ARR]);
                    h.write_u64(items.len() as u64);
                    if depth >= depth_limit {
                        h.write(&[TAG_DEPTH_CAP]);
                    } else {
                        stack.push(WalkItem::EndArr(items.len()));
                        let take = items.len().min(*node_budget);
                        *node_budget -= take;
                        if take < items.len() {
                            stack.push(WalkItem::Truncated);
                        }
                        if let Some(slice) = items.get(..take) {
                            for child in slice.iter().rev() {
                                stack.push(WalkItem::Val(child, depth + 1, true));
                            }
                        }
                    }
                }
                JValue::Obj(entries) => {
                    let defined_count = entries
                        .iter()
                        .filter(|(_, v)| !matches!(v, JValue::Undefined))
                        .count();
                    h.write(&[TAG_OBJ]);
                    h.write_u64(defined_count as u64);
                    if depth >= depth_limit {
                        h.write(&[TAG_DEPTH_CAP]);
                    } else {
                        stack.push(WalkItem::EndObj(defined_count));
                        let take = defined_count.min(*node_budget);
                        *node_budget -= take;
                        if take < defined_count {
                            stack.push(WalkItem::Truncated);
                        }
                        let mut kept: Vec<(&str, &JValue)> = Vec::with_capacity(take);
                        for (k, v) in entries {
                            if matches!(v, JValue::Undefined) {
                                continue;
                            }
                            if kept.len() >= take {
                                break;
                            }
                            kept.push((k.as_str(), v));
                        }
                        for (k, v) in kept.into_iter().rev() {
                            stack.push(WalkItem::Val(v, depth + 1, false));
                            stack.push(WalkItem::Key(k));
                        }
                    }
                }
            },
        }
    }
}

fn write_bounded_bytes(h: &mut SipHash24, bytes: &[u8], byte_budget: &mut usize) {
    h.write_u64(bytes.len() as u64);
    if bytes.is_empty() {
        h.write(&[0]);
        return;
    }
    if *byte_budget == 0 {
        h.write(&[2]);
        return;
    }
    if bytes.len() <= *byte_budget {
        h.write(&[0]);
        h.write(bytes);
        *byte_budget -= bytes.len();
    } else {
        h.write(&[1]);
        let sample_total = (*byte_budget).min(MAX_OVERSIZED_STRING_SAMPLE);
        let chunk = (sample_total / 3).max(1).min(bytes.len());
        if let Some(head) = bytes.get(..chunk) {
            h.write(head);
        }
        let mid_start = bytes.len().saturating_sub(chunk) / 2;
        let mid_end = mid_start.saturating_add(chunk).min(bytes.len());
        if let Some(mid) = bytes.get(mid_start..mid_end) {
            h.write(mid);
        }
        let tail_start = bytes.len().saturating_sub(chunk);
        if let Some(tail) = bytes.get(tail_start..) {
            h.write(tail);
        }
        *byte_budget = byte_budget.saturating_sub(sample_total);
    }
}

/// Standard SipHash-2-4 (Aumasson & Bernstein) in pure safe Rust.
struct SipHash24 {
    v0: u64,
    v1: u64,
    v2: u64,
    v3: u64,
    tail: u64,
    tail_len: usize,
    total_len: usize,
}

impl SipHash24 {
    const fn new(k0: u64, k1: u64) -> Self {
        Self {
            v0: k0 ^ 0x736f_6d65_7073_6575,
            v1: k1 ^ 0x646f_7261_6e64_6f6d,
            v2: k0 ^ 0x6c79_6765_6e65_7261,
            v3: k1 ^ 0x7465_6462_7974_6573,
            tail: 0,
            tail_len: 0,
            total_len: 0,
        }
    }

    fn with_domain(keys: (u64, u64), domain: &[u8]) -> Self {
        let mut h = Self::new(keys.0, keys.1);
        h.write_u64(domain.len() as u64);
        h.write(domain);
        h
    }

    #[inline]
    fn sipround(&mut self) {
        self.v0 = self.v0.wrapping_add(self.v1);
        self.v1 = self.v1.rotate_left(13);
        self.v1 ^= self.v0;
        self.v0 = self.v0.rotate_left(32);
        self.v2 = self.v2.wrapping_add(self.v3);
        self.v3 = self.v3.rotate_left(16);
        self.v3 ^= self.v2;
        self.v0 = self.v0.wrapping_add(self.v3);
        self.v3 = self.v3.rotate_left(21);
        self.v3 ^= self.v0;
        self.v2 = self.v2.wrapping_add(self.v1);
        self.v1 = self.v1.rotate_left(17);
        self.v1 ^= self.v2;
        self.v2 = self.v2.rotate_left(32);
    }

    #[inline]
    fn compress(&mut self, m: u64) {
        self.v3 ^= m;
        self.sipround();
        self.sipround();
        self.v0 ^= m;
    }

    fn write_u64(&mut self, n: u64) {
        self.write(&n.to_le_bytes());
    }

    fn write(&mut self, data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len());
        let mut iter = data.iter();
        if self.tail_len > 0 {
            while self.tail_len < 8 {
                let Some(&b) = iter.next() else {
                    return;
                };
                self.tail |= u64::from(b) << (self.tail_len * 8);
                self.tail_len += 1;
            }
            let block = self.tail;
            self.tail = 0;
            self.tail_len = 0;
            self.compress(block);
        }
        let (chunks, rem) = iter.as_slice().as_chunks::<8>();
        for &chunk in chunks {
            self.compress(u64::from_le_bytes(chunk));
        }
        for &b in rem {
            self.tail |= u64::from(b) << (self.tail_len * 8);
            self.tail_len += 1;
        }
    }

    fn finish(mut self) -> u64 {
        let b = ((self.total_len as u64) << 56) | self.tail;
        self.compress(b);
        self.v2 ^= 0xff;
        self.sipround();
        self.sipround();
        self.sipround();
        self.sipround();
        self.v0 ^ self.v1 ^ self.v2 ^ self.v3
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
    use crate::js;

    fn sys_msg(text: &str) -> JValue {
        js::obj([("role", js::s("system")), ("content", js::s(text))])
    }

    fn user_msg(text: &str) -> JValue {
        js::obj([("role", js::s("user")), ("content", js::s(text))])
    }

    fn asst_tool_msg(call_id: &str, name: &str, args: &str) -> JValue {
        js::obj([
            ("role", js::s("assistant")),
            ("content", JValue::Null),
            (
                "tool_calls",
                JValue::Arr(vec![js::obj([
                    ("id", js::s(call_id)),
                    ("type", js::s("function")),
                    (
                        "function",
                        js::obj([("name", js::s(name)), ("arguments", js::s(args))]),
                    ),
                ])]),
            ),
        ])
    }

    fn tool_msg(call_id: &str, text: &str) -> JValue {
        js::obj([
            ("role", js::s("tool")),
            ("tool_call_id", js::s(call_id)),
            ("content", js::s(text)),
        ])
    }

    fn tool_def(name: &str, desc: &str) -> JValue {
        js::obj([
            ("type", js::s("function")),
            (
                "function",
                js::obj([
                    ("name", js::s(name)),
                    ("description", js::s(desc)),
                    (
                        "parameters",
                        js::obj([
                            ("type", js::s("object")),
                            (
                                "properties",
                                js::obj([(
                                    "q",
                                    js::obj([("type", js::s("string")), ("minLength", js::n(1.0))]),
                                )]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ])
    }

    #[test]
    fn strict_env_flag_parsing_only_accepts_exact_one() {
        assert!(flag_is_one(Some("1")));
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("true"),
            Some("yes"),
            Some("on"),
            Some(" 1"),
            Some("1 "),
            Some(" 1 "),
            Some("2"),
        ] {
            assert!(!flag_is_one(off), "expected OFF for {off:?}");
        }
    }

    #[test]
    fn append_only_multi_round_turn_reports_zero_busts() {
        let mut tracker = PrefixLineageTracker::new();
        let tools = vec![
            tool_def("web_search", "Search the web"),
            tool_def("read_file", "Read a file"),
        ];

        // Round 0
        let msgs0 = vec![sys_msg("Stable system prompt."), user_msg("Find status")];
        let r0 = tracker.observe_request(&msgs0, &tools);
        assert_eq!(r0.round, 0);
        assert_eq!(r0.msg_count, 2);
        assert_eq!(r0.prev_msg_count, 0);
        assert_eq!(r0.shared_prefix_msgs, 0);
        assert!(!r0.prefix_busted);
        assert_eq!(r0.bust_kind, BustKind::None);

        // Round 1: append assistant tool_call + tool result
        let mut msgs1 = msgs0.clone();
        msgs1.push(asst_tool_msg("c1", "web_search", r#"{"q":"status"}"#));
        msgs1.push(tool_msg("c1", "status: green"));
        let r1 = tracker.observe_request(&msgs1, &tools);
        assert_eq!(r1.round, 1);
        assert_eq!(r1.msg_count, 4);
        assert_eq!(r1.prev_msg_count, 2);
        assert_eq!(r1.shared_prefix_msgs, 2);
        assert_eq!(r1.system_hash, r0.system_hash);
        assert_eq!(r1.tools_hash, r0.tools_hash);
        assert!(!r1.system_changed);
        assert!(!r1.tools_changed);
        assert!(!r1.history_mutated);
        assert!(!r1.prefix_busted);
        assert_eq!(r1.bust_kind, BustKind::None);

        // Round 2: append another assistant + tool exchange
        let mut msgs2 = msgs1.clone();
        msgs2.push(asst_tool_msg("c2", "read_file", r#"{"q":"README"}"#));
        msgs2.push(tool_msg("c2", "readme content"));
        let r2 = tracker.observe_request(&msgs2, &tools);
        assert_eq!(r2.round, 2);
        assert_eq!(r2.msg_count, 6);
        assert_eq!(r2.prev_msg_count, 4);
        assert_eq!(r2.shared_prefix_msgs, 4);
        assert!(!r2.prefix_busted);
        assert_eq!(r2.bust_kind, BustKind::None);
    }

    #[test]
    fn detects_system_prompt_timestamp_mutation() {
        let mut tracker = PrefixLineageTracker::new();
        let tools = vec![tool_def("web_search", "Search")];

        let r0 = tracker.observe_request(
            &[
                sys_msg("You are a helper. Current time: 10:00:00"),
                user_msg("Hi"),
            ],
            &tools,
        );
        assert!(!r0.prefix_busted);

        let r1 = tracker.observe_request(
            &[
                sys_msg("You are a helper. Current time: 10:00:05"),
                user_msg("Hi"),
                asst_tool_msg("c1", "web_search", r#"{"q":"x"}"#),
                tool_msg("c1", "ok"),
            ],
            &tools,
        );
        assert!(r1.system_changed);
        assert!(!r1.tools_changed);
        assert!(!r1.history_mutated);
        assert!(r1.prefix_busted);
        assert_eq!(r1.bust_kind, BustKind::System);
        assert_eq!(r1.shared_prefix_msgs, 0);
        assert_ne!(r1.system_hash, r0.system_hash);
        assert_eq!(r1.tools_hash, r0.tools_hash);
    }

    #[test]
    fn detects_tools_reorder_drop_change_and_key_order_drift() {
        let msgs0 = vec![sys_msg("System"), user_msg("Hello")];
        let msgs1 = vec![
            sys_msg("System"),
            user_msg("Hello"),
            asst_tool_msg("c1", "alpha", "{}"),
            tool_msg("c1", "ok"),
        ];

        // 1. Reordering tools
        let mut t = PrefixLineageTracker::new();
        let a = tool_def("alpha", "First");
        let b = tool_def("beta", "Second");
        t.observe_request(&msgs0, &[a.clone(), b.clone()]);
        let r = t.observe_request(&msgs1, &[b.clone(), a.clone()]);
        assert_eq!(r.bust_kind, BustKind::Tools);
        assert!(r.tools_changed && r.prefix_busted && !r.system_changed && !r.history_mutated);
        assert_eq!(r.shared_prefix_msgs, 2);

        // 2. Dropping tools (e.g. final_pass with stable_tool_schema OFF)
        let mut t = PrefixLineageTracker::new();
        t.observe_request(&msgs0, std::slice::from_ref(&a));
        let r = t.observe_request(&msgs1, &[]);
        assert_eq!(r.bust_kind, BustKind::Tools);
        assert!(r.tools_changed && r.prefix_busted);

        // 3. Changing tool schema description
        let mut t = PrefixLineageTracker::new();
        t.observe_request(&msgs0, std::slice::from_ref(&a));
        let r = t.observe_request(&msgs1, &[tool_def("alpha", "First updated")]);
        assert_eq!(r.bust_kind, BustKind::Tools);
        assert!(r.tools_changed && r.prefix_busted);

        // 4. Key-order drift inside a tool schema object
        let mut t = PrefixLineageTracker::new();
        let k1 = js::obj([("name", js::s("alpha")), ("description", js::s("same"))]);
        let k2 = js::obj([("description", js::s("same")), ("name", js::s("alpha"))]);
        t.observe_request(&msgs0, &[k1]);
        let r = t.observe_request(&msgs1, &[k2]);
        assert_eq!(r.bust_kind, BustKind::Tools);
        assert!(r.tools_changed && r.prefix_busted);
    }

    #[test]
    fn detects_history_mutation_with_exact_shared_prefix_index() {
        let mut tracker = PrefixLineageTracker::new();
        let tools = vec![tool_def("web_search", "Search")];

        let r0 = tracker.observe_request(
            &[
                sys_msg("System"),
                user_msg("Turn 1"),
                asst_tool_msg("c1", "web_search", r#"{"q":"a"}"#),
                tool_msg("c1", "original tool output"),
            ],
            &tools,
        );
        assert!(!r0.prefix_busted);

        // Mutate message at index 2 (indices 0 and 1 stay identical -> shared_prefix_msgs == 2)
        let r1 = tracker.observe_request(
            &[
                sys_msg("System"),
                user_msg("Turn 1"),
                asst_tool_msg("c1", "web_search", r#"{"q":"mutated"}"#),
                tool_msg("c1", "original tool output"),
                user_msg("Followup"),
            ],
            &tools,
        );
        assert!(!r1.system_changed);
        assert!(!r1.tools_changed);
        assert!(r1.history_mutated);
        assert!(r1.prefix_busted);
        assert_eq!(r1.bust_kind, BustKind::History);
        assert_eq!(r1.shared_prefix_msgs, 2);
        assert_eq!(r1.prev_msg_count, 4);
    }

    #[test]
    fn detects_combined_system_and_tools_mutation_as_multiple() {
        let mut tracker = PrefixLineageTracker::new();
        let a = tool_def("alpha", "First");
        let b = tool_def("beta", "Second");

        tracker.observe_request(
            &[sys_msg("Sys v1"), user_msg("Hello")],
            std::slice::from_ref(&a),
        );
        let r1 = tracker.observe_request(&[sys_msg("Sys v2"), user_msg("Hello")], &[a, b]);
        assert!(r1.system_changed);
        assert!(r1.tools_changed);
        assert!(!r1.history_mutated);
        assert!(r1.prefix_busted);
        assert_eq!(r1.bust_kind, BustKind::Multiple);
    }

    #[test]
    fn bounded_on_oversized_messages_deep_nesting_and_over_512_messages() {
        // 1. Oversized > 256 KiB message payloads stay fast and panic-free.
        let mut tracker = PrefixLineageTracker::new();
        let huge_a = "A".repeat(300 * 1024);
        let mut huge_b = huge_a.clone();
        huge_b.push('Z');
        let r0 = tracker.observe_request(&[sys_msg("Sys"), user_msg(&huge_a)], &[]);
        assert!(!r0.prefix_busted);
        let r1 =
            tracker.observe_request(&[sys_msg("Sys"), user_msg(&huge_a), user_msg("next")], &[]);
        assert_eq!(r1.bust_kind, BustKind::None);
        assert_eq!(r1.shared_prefix_msgs, 2);
        let r2 =
            tracker.observe_request(&[sys_msg("Sys"), user_msg(&huge_b), user_msg("next")], &[]);
        assert_eq!(r2.bust_kind, BustKind::History);
        assert_eq!(r2.shared_prefix_msgs, 1);

        // 2. Deeply nested JSON (depth 200 > MAX_HASH_DEPTH=64) never overflows stack.
        let mut deep = js::s("leaf");
        for _ in 0..200 {
            deep = JValue::Arr(vec![deep]);
        }
        let mut deep_tracker = PrefixLineageTracker::new();
        let rd = deep_tracker.observe_request(&[sys_msg("Sys"), deep.clone()], &[deep.clone()]);
        assert_eq!(rd.bust_kind, BustKind::None);
        prompt_prefix::drop_jvalue(deep);

        // 3. > 512 messages stay capped at MAX_TRACKED_MESSAGES with no false alarm on append.
        let mut big_msgs: Vec<JValue> = Vec::with_capacity(520);
        big_msgs.push(sys_msg("Sys"));
        for i in 0..515 {
            big_msgs.push(user_msg(&format!("msg-{i}")));
        }
        let mut big_tracker = PrefixLineageTracker::new();
        let rb0 = big_tracker.observe_request(&big_msgs, &[]);
        assert_eq!(rb0.msg_count, 516);
        assert_eq!(rb0.bust_kind, BustKind::None);

        big_msgs.push(user_msg("msg-515"));
        let rb1 = big_tracker.observe_request(&big_msgs, &[]);
        assert_eq!(rb1.msg_count, 517);
        assert_eq!(rb1.prev_msg_count, 516);
        assert_eq!(rb1.shared_prefix_msgs, MAX_TRACKED_MESSAGES);
        assert_eq!(rb1.bust_kind, BustKind::None);
        assert!(!rb1.prefix_busted);
    }

    #[test]
    fn format_log_line_never_leaks_prompt_tool_or_secret_canaries() {
        let canaries = [
            "CANARY_SYS_SECRET_9f8e7d",
            "CANARY_TOOL_SECRET_1a2b3c",
            "CANARY_USER_SECRET_4d5e6f",
            "CANARY_ASST_SECRET_7a8b9c",
            "sk-live-secret-token-xyz",
        ];
        let mut tracker = PrefixLineageTracker::new();
        let tools = vec![tool_def(
            "canary_tool",
            "Contains CANARY_TOOL_SECRET_1a2b3c and sk-live-secret-token-xyz",
        )];
        let r0 = tracker.observe_request(
            &[
                sys_msg("System CANARY_SYS_SECRET_9f8e7d"),
                user_msg("User CANARY_USER_SECRET_4d5e6f"),
                asst_tool_msg(
                    "c1",
                    "canary_tool",
                    r#"{"secret":"CANARY_ASST_SECRET_7a8b9c"}"#,
                ),
            ],
            &tools,
        );
        let line0 = r0.format_log_line();
        assert!(line0.starts_with("[prefix-lineage] round=0 "));
        assert!(line0.contains("msgs=3 shared=0 prev_msgs=0"));
        assert!(
            line0.contains(&format!("prefix_hash={:016x}", r0.prefix_hash)),
            "expected prefix_hash in {line0}"
        );
        assert!(line0.ends_with("bust=none"));
        for canary in canaries {
            assert!(!line0.contains(canary), "leaked canary {canary} in {line0}");
        }

        let r1 = tracker.observe_request(
            &[
                sys_msg("System CANARY_SYS_SECRET_9f8e7d mutated"),
                user_msg("User CANARY_USER_SECRET_4d5e6f"),
            ],
            &[],
        );
        let line1 = r1.format_log_line();
        assert!(line1.starts_with("[prefix-lineage] round=1 "));
        assert!(
            line1.contains(&format!("prefix_hash={:016x}", r1.prefix_hash)),
            "expected prefix_hash in {line1}"
        );
        assert!(line1.ends_with("bust=multiple"));
        for canary in canaries {
            assert!(!line1.contains(canary), "leaked canary {canary} in {line1}");
        }
    }

    #[test]
    fn diary_isolation_helpers_fail_closed_on_all_variants() {
        for space in [
            "diary",
            "Diary",
            "DIARY-notes",
            "\u{200B}Diary",
            "ＤＩＡＲＹ",
        ] {
            assert!(is_diary_space(space), "expected diary space for {space:?}");
        }
        assert!(!is_diary_space("general"));
        assert!(!is_diary_space("coding"));

        for chat in ["diary", "diary-123", "diary_abc", "diary:today", "DIARY-9"] {
            assert!(is_diary_chat_id(chat), "expected diary chat for {chat:?}");
        }
        assert!(!is_diary_chat_id("chat-123"));
        assert!(!is_diary_chat_id("diarynotes"));

        for proj in [
            "cowork-diary-extras",
            "cowork-chat-context-diary-1",
            "cowork-chat-context-diary_2",
            "diary-project",
        ] {
            assert!(
                is_diary_project_id(proj),
                "expected diary project for {proj:?}"
            );
        }
        assert!(!is_diary_project_id("project-general"));

        for tool in [
            "diary",
            "diary_read_today",
            "diary-write",
            "mcp__noevia_diary__read",
            "noevia-diary:list",
        ] {
            assert!(is_diary_tool_name(tool), "expected diary tool for {tool:?}");
        }
        assert!(!is_diary_tool_name("web_search"));
        assert!(!is_diary_tool_name("diaryx_read"));

        assert!(messages_contain_diary_tool(&[asst_tool_msg(
            "c1",
            "diary_read_today",
            "{}"
        )]));
        assert!(messages_contain_diary_tool(&[js::obj([
            ("role", js::s("tool")),
            ("name", js::s("mcp__noevia_diary__read")),
            ("content", js::s("redacted")),
        ])]));
        // Legacy function_call shape
        assert!(messages_contain_diary_tool(&[js::obj([
            ("role", js::s("assistant")),
            (
                "function_call",
                js::obj([
                    ("name", js::s("diary_read_today")),
                    ("arguments", js::s("{}")),
                ]),
            ),
        ])]));
        // camelCase toolCalls and toolInvocations shapes
        assert!(messages_contain_diary_tool(&[js::obj([
            ("role", js::s("assistant")),
            (
                "toolCalls",
                JValue::Arr(vec![js::obj([("toolName", js::s("diary_read_month"))])]),
            ),
        ])]));
        assert!(messages_contain_diary_tool(&[js::obj([
            ("role", js::s("assistant")),
            (
                "toolInvocations",
                JValue::Arr(vec![js::obj([("toolName", js::s("noevia-diary:list"))])]),
            ),
        ])]));
        // Structured content array tool_use block
        assert!(messages_contain_diary_tool(&[js::obj([
            ("role", js::s("assistant")),
            (
                "content",
                JValue::Arr(vec![js::obj([
                    ("type", js::s("tool_use")),
                    ("id", js::s("tu_1")),
                    ("name", js::s("diary_read_today")),
                    ("input", JValue::Obj(Vec::new())),
                ])]),
            ),
        ])]));
        // Deep nesting (> MAX_HASH_DEPTH) fails closed as Diary
        let mut deep = js::s("ok");
        for _ in 0..(MAX_HASH_DEPTH + 4) {
            deep = JValue::Arr(vec![deep]);
        }
        assert!(messages_contain_diary_tool(std::slice::from_ref(&deep)));
        prompt_prefix::drop_jvalue(deep);

        // Plain user text mentioning "diary" must NOT false-positive
        assert!(!messages_contain_diary_tool(&[
            sys_msg("System"),
            user_msg("Tell me about my day and diary apps"),
            js::obj([
                ("role", js::s("user")),
                (
                    "content",
                    JValue::Arr(vec![js::obj([
                        ("type", js::s("text")),
                        ("text", js::s("I like writing in a diary")),
                    ])]),
                ),
            ]),
            asst_tool_msg("c1", "web_search", r#"{"q":"weather"}"#),
        ]));
    }

    #[test]
    fn array_undefined_matches_null_wire_serialization_and_wide_deep_stays_bounded() {
        // L3: JValue::Undefined inside JValue::Arr serializes as "null" in js-json.
        let msg_undef = js::obj([
            ("role", js::s("user")),
            (
                "content",
                JValue::Arr(vec![js::s("a"), JValue::Undefined, js::n(1.0)]),
            ),
            ("omitted", JValue::Undefined),
        ]);
        let msg_null = js::obj([
            ("role", js::s("user")),
            (
                "content",
                JValue::Arr(vec![js::s("a"), JValue::Null, js::n(1.0)]),
            ),
        ]);
        let mut t1 = PrefixLineageTracker::new();
        let mut t2 = PrefixLineageTracker::new();
        let r1 = t1.observe_request(&[msg_undef], &[]);
        let r2 = t2.observe_request(&[msg_null], &[]);
        assert_eq!(r1.prefix_hash, r2.prefix_hash);

        // L1: wide+deep nested array tree stays bounded without excessive stack growth.
        let mut wide_deep = JValue::Arr((0..256).map(|i| js::n(f64::from(i))).collect());
        for _ in 0..32 {
            let mut row = Vec::with_capacity(64);
            row.push(wide_deep);
            for j in 0..63 {
                row.push(js::n(f64::from(j)));
            }
            wide_deep = JValue::Arr(row);
        }
        let mut t = PrefixLineageTracker::new();
        let rw0 = t.observe_request(&[sys_msg("Sys"), wide_deep.clone()], &[]);
        let rw1 = t.observe_request(&[sys_msg("Sys"), wide_deep.clone(), user_msg("ok")], &[]);
        assert_eq!(rw0.bust_kind, BustKind::None);
        assert_eq!(rw1.bust_kind, BustKind::None);
        assert_eq!(rw1.shared_prefix_msgs, 2);
        prompt_prefix::drop_jvalue(wide_deep);
    }
}
