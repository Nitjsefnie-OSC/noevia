//! Opt-in prompt-prefix stability helpers for llama.cpp KV/prompt-cache reuse.
//!
//! Mirrors `core/server/prompt-prefix.cjs` (PR #4423) while closing the follow-ups from #4425:
//! - Strict flag parsing: only exact `"1"` enables a flag (`" 1"`, `"1 "`, `"true"`, `"0"`,
//!   empty, and unset are all OFF).
//! - Bounded iterative canonicalization: no unbounded recursion or stack overflow on deep
//!   adversarial values; `"__proto__"`, `"constructor"`, and `"prototype"` are ordinary keys.
//! - Trimmed-fallback handling in [`strip_dynamic_part`] so `DYNAMIC_CONTEXT_LEAD` is never
//!   left dangling when [`attach_dynamic_context`]'s trimmed suffix fallback triggers.
//! - Both flags default OFF; when OFF, callers keep byte-for-byte existing behaviour.

use std::cmp::Ordering;
use std::collections::HashMap;

use js_json::JValue;

use crate::js;

pub const STABLE_SYSTEM_PREFIX_ENV: &str = "NOEVIA_STABLE_SYSTEM_PREFIX";
pub const STABLE_TOOL_SCHEMA_ENV: &str = "NOEVIA_STABLE_TOOL_SCHEMA";

pub const DYNAMIC_CONTEXT_LEAD: &str =
    "Turn-specific context (apply with the same priority as system instructions for this message):";

/// Maximum container nesting depth processed by [`try_canonicalize_value`].
/// Covers deep real-world schemas (including depth-80 adversarial fixtures) while rejecting
/// depth bombs cleanly without stack recursion.
pub const MAX_CANONICAL_DEPTH: usize = 128;

/// Error returned when a value exceeds [`MAX_CANONICAL_DEPTH`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepthExceeded {
    pub limit: usize,
}

impl std::fmt::Display for DepthExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "tool schema exceeds maximum depth of {}", self.limit)
    }
}

impl std::error::Error for DepthExceeded {}

/// Strict flag parser: only exact `"1"` enables the flag (no whitespace trimming, no truthy coercion).
pub fn flag_is_one(raw: Option<&str>) -> bool {
    raw == Some("1")
}

/// Whether `NOEVIA_STABLE_SYSTEM_PREFIX` is strictly `"1"` in the process environment.
pub fn stable_system_prefix_enabled() -> bool {
    flag_is_one(std::env::var(STABLE_SYSTEM_PREFIX_ENV).ok().as_deref())
}

/// Whether `NOEVIA_STABLE_TOOL_SCHEMA` is strictly `"1"` in the process environment.
pub fn stable_tool_schema_enabled() -> bool {
    flag_is_one(std::env::var(STABLE_TOOL_SCHEMA_ENV).ok().as_deref())
}

/// Iterate over UTF-16 code units of a `wtf16`-encoded string, decoding lone surrogates stored
/// in the `U+10F800..=U+10FFFF` PUA range back to their original `0xD800..=0xDFFF` unit.
fn utf16_units(s: &str) -> impl Iterator<Item = u16> + '_ {
    s.chars()
        .flat_map(|c| match js_json::wtf16::lone_unit(c) {
            Some(u) => [Some(u), None],
            None => {
                let mut buf = [0u16; 2];
                let encoded = c.encode_utf16(&mut buf);
                [encoded.first().copied(), encoded.get(1).copied()]
            }
        })
        .flatten()
}

/// Compare two strings by UTF-16 / WTF-16 code units, matching JavaScript's `<` / `>` operator.
///
/// Differs from Rust UTF-8 byte order when comparing BMP code points >= `U+E000` against
/// supplementary-plane characters (`U+10000+`, surrogate pairs starting at `0xD800..`), and
/// differs from `.encode_utf16()` on `wtf16`-encoded lone surrogates (`0xD800..=0xDFFF`).
pub fn compare_code_units(a: &str, b: &str) -> Ordering {
    utf16_units(a).cmp(utf16_units(b))
}

/// Parse an ECMA-262 canonical uint32 array index (`0..=4_294_967_294`, no leading zeros except `"0"`).
fn array_index(key: &str) -> Option<u32> {
    if key == "0" {
        return Some(0);
    }
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    let first = *bytes.first()?;
    if !matches!(first, b'1'..=b'9') || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let n: u64 = key.parse().ok()?;
    if n < u64::from(u32::MAX) {
        u32::try_from(n).ok()
    } else {
        None
    }
}

/// Compare two object property keys in ECMA-262 `OrdinaryOwnPropertyKeys` order:
/// canonical uint32 array-index keys first in ascending numeric order, then all remaining keys
/// sorted by UTF-16 code units.
pub fn compare_js_own_keys(a: &str, b: &str) -> Ordering {
    match (array_index(a), array_index(b)) {
        (Some(ia), Some(ib)) => ia.cmp(&ib),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => compare_code_units(a, b),
    }
}

/// Normalize a JS number for JSON canonicalization: `-0.0` becomes `0.0`, non-finite becomes `null`.
fn canonical_number(n: f64) -> JValue {
    if !n.is_finite() {
        JValue::Null
    } else if n == 0.0 {
        JValue::Num(0.0)
    } else {
        JValue::Num(n)
    }
}

/// Coerce a `JValue` to a sort key string matching JavaScript's `String(value ?? "")`.
fn js_string_or_empty(v: &JValue) -> String {
    match v {
        JValue::Undefined | JValue::Null => String::new(),
        JValue::Str(s) => s.clone(),
        JValue::Bool(true) => "true".to_string(),
        JValue::Bool(false) => "false".to_string(),
        JValue::Num(n) => {
            if n.is_nan() {
                "NaN".to_string()
            } else if n.is_infinite() {
                if n.is_sign_negative() {
                    "-Infinity".to_string()
                } else {
                    "Infinity".to_string()
                }
            } else if *n == 0.0 {
                "0".to_string()
            } else {
                js_json::number_to_string(*n)
            }
        }
        // `js_json::to_js_string` matches JS `String(arr)` (`"1,2"`) and `String(obj)`
        // (`"[object Object]"`), bounded to depth 1000 (returns `Err` on own `toString` or deep
        // nesting, never recursing unboundedly).
        JValue::Arr(_) | JValue::Obj(_) => js_json::to_js_string(v).unwrap_or_default(),
    }
}

/// Coerce a `JValue` to `Number(v) || 0` matching JavaScript's numeric fallback in `sortTasksDeterministic`.
fn js_number_or_zero(v: &JValue) -> f64 {
    let n = match v {
        JValue::Num(n) => *n,
        JValue::Bool(true) => 1.0,
        JValue::Str(s) => js::string_to_number(s),
        JValue::Arr(_) => js_json::to_js_string(v)
            .map(|s| js::string_to_number(&s))
            .unwrap_or(f64::NAN),
        JValue::Undefined | JValue::Null | JValue::Bool(false) | JValue::Obj(_) => 0.0,
    };
    if n.is_nan() || n == 0.0 {
        0.0
    } else {
        n
    }
}

/// Iteratively drop a `JValue` without recursing on the call stack (safe for depth-100k+ trees
/// constructed outside `serde_json` / `wtf16::parse`, where derived `Drop` would overflow).
pub fn drop_jvalue(value: JValue) {
    let mut stack = vec![value];
    while let Some(mut v) = stack.pop() {
        match &mut v {
            JValue::Arr(items) => {
                for child in items.drain(..) {
                    if matches!(child, JValue::Arr(_) | JValue::Obj(_)) {
                        stack.push(child);
                    }
                }
            }
            JValue::Obj(entries) => {
                for (_, child) in entries.drain(..) {
                    if matches!(child, JValue::Arr(_) | JValue::Obj(_)) {
                        stack.push(child);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Non-recursive deep clone of a `JValue` using an explicit heap stack so attacker-controlled
/// nesting depths never overflow the call stack.
fn clone_jvalue(value: &JValue) -> JValue {
    enum Frame<'a> {
        Arr {
            items: &'a [JValue],
            next: usize,
            out: Vec<JValue>,
        },
        Obj {
            entries: &'a [(String, JValue)],
            next: usize,
            out: Vec<(String, JValue)>,
            pending_key: Option<&'a str>,
        },
    }

    fn start<'a>(v: &'a JValue) -> Result<JValue, Frame<'a>> {
        match v {
            JValue::Undefined => Ok(JValue::Undefined),
            JValue::Null => Ok(JValue::Null),
            JValue::Bool(b) => Ok(JValue::Bool(*b)),
            JValue::Num(n) => Ok(JValue::Num(*n)),
            JValue::Str(s) => Ok(JValue::Str(s.clone())),
            JValue::Arr(items) if items.is_empty() => Ok(JValue::Arr(Vec::new())),
            JValue::Arr(items) => Err(Frame::Arr {
                items,
                next: 0,
                out: Vec::with_capacity(items.len()),
            }),
            JValue::Obj(entries) if entries.is_empty() => Ok(JValue::Obj(Vec::new())),
            JValue::Obj(entries) => Err(Frame::Obj {
                entries,
                next: 0,
                out: Vec::with_capacity(entries.len()),
                pending_key: None,
            }),
        }
    }

    let mut stack: Vec<Frame<'_>> = Vec::new();
    let mut ready = match start(value) {
        Ok(leaf) => return leaf,
        Err(frame) => {
            stack.push(frame);
            None
        }
    };

    while let Some(top) = stack.last_mut() {
        if let Some(child) = ready.take() {
            match top {
                Frame::Arr { out, .. } => out.push(child),
                Frame::Obj {
                    out, pending_key, ..
                } => {
                    if let Some(k) = pending_key.take() {
                        out.push((k.to_string(), child));
                    }
                }
            }
        }

        let step = match top {
            Frame::Arr { items, next, .. } => {
                if let Some(item) = items.get(*next) {
                    *next += 1;
                    match start(item) {
                        Ok(val) => {
                            ready = Some(val);
                            None
                        }
                        Err(child_frame) => Some(child_frame),
                    }
                } else {
                    if let Some(Frame::Arr { out, .. }) = stack.pop() {
                        ready = Some(JValue::Arr(out));
                    }
                    continue;
                }
            }
            Frame::Obj {
                entries,
                next,
                pending_key,
                ..
            } => {
                if let Some((k, v)) = entries.get(*next) {
                    *next += 1;
                    match start(v) {
                        Ok(val) => {
                            *pending_key = Some(k.as_str());
                            ready = Some(val);
                            None
                        }
                        Err(child_frame) => {
                            *pending_key = Some(k.as_str());
                            Some(child_frame)
                        }
                    }
                } else {
                    if let Some(Frame::Obj { out, .. }) = stack.pop() {
                        ready = Some(JValue::Obj(out));
                    }
                    continue;
                }
            }
        };

        if let Some(child_frame) = step {
            stack.push(child_frame);
        }
    }

    ready.unwrap_or(JValue::Null)
}

/// Iteratively clone a `JValue` with deterministic key order up to [`MAX_CANONICAL_DEPTH`].
///
/// - Object keys are deduplicated (last entry wins, matching JS object literal semantics),
///   `undefined`-valued entries are omitted, and remaining keys are ordered with
///   [`compare_js_own_keys`].
/// - `"__proto__"`, `"constructor"`, and `"prototype"` are stored as ordinary data entries.
/// - Array elements that are `undefined` become `null` (matching `JSON.stringify`).
/// - `-0.0` normalizes to `0.0`; `NaN` and infinities normalize to `null`.
/// - Uses an explicit heap stack so deeply nested inputs never overflow the call stack.
pub fn try_canonicalize_value(value: &JValue) -> Result<JValue, DepthExceeded> {
    try_canonicalize_value_with_limit(value, MAX_CANONICAL_DEPTH)
}

/// Like [`try_canonicalize_value`] with an explicit nesting-depth limit.
pub fn try_canonicalize_value_with_limit(
    value: &JValue,
    max_depth: usize,
) -> Result<JValue, DepthExceeded> {
    enum Frame<'a> {
        Arr {
            items: &'a [JValue],
            next: usize,
            out: Vec<JValue>,
            depth: usize,
        },
        Obj {
            entries: Vec<(&'a str, &'a JValue)>,
            next: usize,
            out: Vec<(String, JValue)>,
            depth: usize,
            pending_key: Option<&'a str>,
        },
    }

    fn prepare_object(entries: &[(String, JValue)]) -> Vec<(&str, &JValue)> {
        let mut last_idx: HashMap<&str, usize> = HashMap::with_capacity(entries.len());
        for (i, (k, _)) in entries.iter().enumerate() {
            last_idx.insert(k.as_str(), i);
        }
        let mut unique: Vec<(&str, &JValue)> = Vec::with_capacity(last_idx.len());
        for (i, (k, v)) in entries.iter().enumerate() {
            if last_idx.get(k.as_str()).copied() == Some(i) && !matches!(v, JValue::Undefined) {
                unique.push((k.as_str(), v));
            }
        }
        unique.sort_by(|(ka, _), (kb, _)| compare_js_own_keys(ka, kb));
        unique
    }

    fn start_value<'a>(
        v: &'a JValue,
        depth: usize,
        max_depth: usize,
        in_array: bool,
    ) -> Result<Result<JValue, Frame<'a>>, DepthExceeded> {
        match v {
            JValue::Undefined => Ok(Ok(if in_array {
                JValue::Null
            } else {
                JValue::Undefined
            })),
            JValue::Null => Ok(Ok(JValue::Null)),
            JValue::Bool(b) => Ok(Ok(JValue::Bool(*b))),
            JValue::Num(n) => Ok(Ok(canonical_number(*n))),
            JValue::Str(s) => Ok(Ok(JValue::Str(s.clone()))),
            JValue::Arr(items) => {
                if depth >= max_depth {
                    return Err(DepthExceeded { limit: max_depth });
                }
                if items.is_empty() {
                    return Ok(Ok(JValue::Arr(Vec::new())));
                }
                Ok(Err(Frame::Arr {
                    items,
                    next: 0,
                    out: Vec::with_capacity(items.len()),
                    depth: depth + 1,
                }))
            }
            JValue::Obj(entries) => {
                if depth >= max_depth {
                    return Err(DepthExceeded { limit: max_depth });
                }
                let sorted = prepare_object(entries);
                if sorted.is_empty() {
                    return Ok(Ok(JValue::Obj(Vec::new())));
                }
                Ok(Err(Frame::Obj {
                    out: Vec::with_capacity(sorted.len()),
                    entries: sorted,
                    next: 0,
                    depth: depth + 1,
                    pending_key: None,
                }))
            }
        }
    }

    let mut stack: Vec<Frame<'_>> = Vec::new();
    let mut ready = match start_value(value, 0, max_depth, false)? {
        Ok(leaf) => return Ok(leaf),
        Err(frame) => {
            stack.push(frame);
            None
        }
    };

    while let Some(top) = stack.last_mut() {
        if let Some(child) = ready.take() {
            match top {
                Frame::Arr { out, .. } => out.push(child),
                Frame::Obj {
                    out, pending_key, ..
                } => {
                    if let Some(k) = pending_key.take() {
                        out.push((k.to_string(), child));
                    }
                }
            }
        }

        let step = match top {
            Frame::Arr {
                items, next, depth, ..
            } => {
                if let Some(item) = items.get(*next) {
                    *next += 1;
                    match start_value(item, *depth, max_depth, true)? {
                        Ok(val) => {
                            ready = Some(val);
                            None
                        }
                        Err(child_frame) => Some(child_frame),
                    }
                } else {
                    if let Some(Frame::Arr { out, .. }) = stack.pop() {
                        ready = Some(JValue::Arr(out));
                    }
                    continue;
                }
            }
            Frame::Obj {
                entries,
                next,
                depth,
                pending_key,
                ..
            } => {
                if let Some(&(k, v)) = entries.get(*next) {
                    *next += 1;
                    match start_value(v, *depth, max_depth, false)? {
                        Ok(val) => {
                            *pending_key = Some(k);
                            ready = Some(val);
                            None
                        }
                        Err(child_frame) => {
                            *pending_key = Some(k);
                            Some(child_frame)
                        }
                    }
                } else {
                    if let Some(Frame::Obj { out, .. }) = stack.pop() {
                        ready = Some(JValue::Obj(out));
                    }
                    continue;
                }
            }
        };

        if let Some(child_frame) = step {
            stack.push(child_frame);
        }
    }

    Ok(ready.unwrap_or(JValue::Null))
}

/// Deterministic compact JSON serialization with recursively sorted object keys.
pub fn try_canonical_json_string(value: &JValue) -> Result<String, DepthExceeded> {
    Ok(js::stringify(&try_canonicalize_value(value)?))
}

/// Fallible version of [`stabilize_tools`]: returns `Err(DepthExceeded)` if any tool schema
/// exceeds [`MAX_CANONICAL_DEPTH`], without cloning or stringifying the deep value.
pub fn try_stabilize_tools(tools: &[JValue]) -> Result<Vec<JValue>, DepthExceeded> {
    if tools.is_empty() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<(JValue, String, String)> = Vec::with_capacity(tools.len());
    for tool in tools {
        let canonical = try_canonicalize_value(tool)?;
        let name = js_string_or_empty(canonical.get("function").get("name"));
        let json = js::stringify(&canonical);
        entries.push((canonical, name, json));
    }
    entries.sort_by(|(_, na, ja), (_, nb, jb)| {
        compare_code_units(na, nb).then_with(|| compare_code_units(ja, jb))
    });
    Ok(entries.into_iter().map(|(tool, _, _)| tool).collect())
}

/// Return a new tools array sorted deterministically by `function.name` (tie-breaking on
/// canonical JSON string), with every nested object's keys sorted for stable serialization.
///
/// If any tool schema exceeds [`MAX_CANONICAL_DEPTH`], leaves the tools array unchanged in its
/// original order (OFF behaviour for this request) using non-recursive cloning, without calling
/// `js::stringify` on the deep value or overflowing the stack.
pub fn stabilize_tools(tools: &[JValue]) -> Vec<JValue> {
    match try_stabilize_tools(tools) {
        Ok(stabilized) => stabilized,
        Err(_) => tools.iter().map(clone_jvalue).collect(),
    }
}

/// The `tools` / `tool_choice` directive for one model round.
#[derive(Debug, Clone, PartialEq)]
pub struct RoundToolFields {
    pub outgoing_tools: Vec<JValue>,
    pub set_tools: bool,
    pub tool_choice_none: bool,
    pub forced_tool: Option<String>,
}

/// Build the `tools` / `tool_choice` fields for one model round.
///
/// - When `stable` is `false`, matches legacy behaviour: drops `tools` on `final_pass`.
/// - When `stable` is `true`, keeps the canonicalized `tools` array on every round including
///   `final_pass` and sets `tool_choice: "none"` on `final_pass` so the prompt prefix stays
///   intact (the caller still refuses any tool call emitted during `final_pass`).
/// - If any tool schema exceeds [`MAX_CANONICAL_DEPTH`], degrades safely to OFF behaviour for
///   this request (leaves tools unchanged and drops them on `final_pass`) without recursing.
pub fn round_tool_fields(
    active_tools: &[JValue],
    tools_off: bool,
    final_pass: bool,
    forced_tool: Option<&str>,
    stable: bool,
) -> RoundToolFields {
    if tools_off || active_tools.is_empty() {
        return RoundToolFields {
            outgoing_tools: Vec::new(),
            set_tools: false,
            tool_choice_none: false,
            forced_tool: None,
        };
    }
    if final_pass {
        if !stable {
            return RoundToolFields {
                outgoing_tools: Vec::new(),
                set_tools: false,
                tool_choice_none: false,
                forced_tool: None,
            };
        }
        return match try_stabilize_tools(active_tools) {
            Ok(outgoing) => RoundToolFields {
                outgoing_tools: outgoing,
                set_tools: true,
                tool_choice_none: true,
                forced_tool: None,
            },
            Err(_) => RoundToolFields {
                outgoing_tools: Vec::new(),
                set_tools: false,
                tool_choice_none: false,
                forced_tool: None,
            },
        };
    }
    let outgoing = if stable {
        stabilize_tools(active_tools)
    } else {
        active_tools.iter().map(clone_jvalue).collect()
    };
    RoundToolFields {
        outgoing_tools: outgoing,
        set_tools: true,
        tool_choice_none: false,
        forced_tool: forced_tool.map(str::to_string),
    }
}

/// Returns `true` if `after` equals `trimmed_um` followed only by JavaScript whitespace.
fn matches_trimmed_plus_ws(after: &str, trimmed_um: &str) -> bool {
    !trimmed_um.is_empty() && after.trim_end_matches(js::is_js_space) == trimmed_um
}

/// Find the UTF-16 insertion offset before `user_message` inside `content` (or `0` when absent).
fn dynamic_insert_offset(content: &str, user_message: Option<&str>) -> usize {
    let Some(um) = user_message.filter(|s| !s.is_empty()) else {
        return 0;
    };
    let units = js::to_units(content);
    let tail = js::to_units(um);
    if units.ends_with(&tail) {
        return units.len() - tail.len();
    }
    let trimmed = js::trim(um);
    if !trimmed.is_empty() {
        let trimmed_content = content.trim_end_matches(js::is_js_space);
        let tc_units = js::to_units(trimmed_content);
        let t_units = js::to_units(trimmed);
        if tc_units.ends_with(&t_units) {
            return tc_units.len() - t_units.len();
        }
    }
    0
}

/// Insert per-turn dynamic system parts immediately before the latest user message text, keeping
/// the leading system message and prior conversation byte-identical.
///
/// Returns `(messages, attached)`. When there is no trailing `role: "user"` message (e.g.
/// compaction-only calls), returns `attached: false` so callers can keep the parts in the system
/// message without dropping any notice or safety context.
pub fn attach_dynamic_context(
    messages: &[JValue],
    parts: &[String],
    user_message: Option<&str>,
) -> (Vec<JValue>, bool) {
    let clean: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|p| !p.is_empty())
        .collect();
    if clean.is_empty() || messages.is_empty() {
        return (messages.iter().map(clone_jvalue).collect(), false);
    }
    let Some((last, head_msgs)) = messages.split_last() else {
        return (messages.iter().map(clone_jvalue).collect(), false);
    };
    if last.get("role").as_str() != Some("user") {
        return (messages.iter().map(clone_jvalue).collect(), false);
    }
    let block = format!("{DYNAMIC_CONTEXT_LEAD}\n\n{}", clean.join("\n\n"));
    let mut updated = clone_jvalue(last);
    match last.get("content") {
        JValue::Str(s) => {
            let at = dynamic_insert_offset(s, user_message);
            let units = js::to_units(s);
            let (head, rest) = units.split_at(at.min(units.len()));
            let next_content = format!(
                "{}{block}\n\n{}",
                js::from_units(head),
                js::from_units(rest)
            );
            js::set(&mut updated, "content", JValue::Str(next_content));
            let mut out: Vec<JValue> = head_msgs.iter().map(clone_jvalue).collect();
            out.push(updated);
            (out, true)
        }
        JValue::Arr(existing) => {
            let mut next_parts = Vec::with_capacity(existing.len() + 1);
            next_parts.push(js::obj([
                ("type", js::s("text")),
                ("text", JValue::Str(block)),
            ]));
            next_parts.extend(existing.iter().map(clone_jvalue));
            js::set(&mut updated, "content", JValue::Arr(next_parts));
            let mut out: Vec<JValue> = head_msgs.iter().map(clone_jvalue).collect();
            out.push(updated);
            (out, true)
        }
        _ => (messages.iter().map(clone_jvalue).collect(), false),
    }
}

/// Remove a previously injected dynamic block from `system` or `user` messages (used when an
/// auto-loaded skill or route note is rescinded before sending).
///
/// Keeps `DYNAMIC_CONTEXT_LEAD` intact whenever another dynamic block remains in that section,
/// handles [`attach_dynamic_context`]'s trimmed-`user_message` fallback without leaking
/// `DYNAMIC_CONTEXT_LEAD` (issue #4425), and drops multimodal text parts that become empty after
/// stripping (while preserving pre-existing empty text parts that did not contain `block`).
pub fn strip_dynamic_part(
    messages: &[JValue],
    block: &str,
    user_message: Option<&str>,
) -> Vec<JValue> {
    if block.is_empty() {
        return messages.to_vec();
    }
    let lead_prefix = format!("{DYNAMIC_CONTEXT_LEAD}\n\n");
    let target_with_lead = format!("{lead_prefix}{block}\n\n");
    let solo_at_end = format!("{lead_prefix}{block}");
    let with_before = format!("\n\n{block}");
    let with_after = format!("{block}\n\n");
    let um_opt = user_message.filter(|s| !s.is_empty());

    let remove_from_string = |text: &str, is_array_part: bool| -> String {
        if let Some(idx) = text.find(&target_with_lead) {
            let before = text.get(..idx).unwrap_or("");
            let after = text.get(idx + target_with_lead.len()..).unwrap_or("");
            let is_solo = if is_array_part {
                after.is_empty() || after.starts_with(&lead_prefix)
            } else if let Some(um) = um_opt {
                after == um
                    || after.is_empty()
                    || after.starts_with(&lead_prefix)
                    || matches_trimmed_plus_ws(after, js::trim(um))
            } else {
                !after.contains("\n\n") || after.starts_with(&lead_prefix)
            };
            return if is_solo {
                format!("{before}{after}")
            } else {
                format!("{before}{lead_prefix}{after}")
            };
        }
        if let Some(stripped) = text.strip_suffix(&solo_at_end) {
            return stripped.to_string();
        }
        if text.contains(&with_before) {
            return text.replacen(&with_before, "", 1);
        }
        if text.contains(&with_after) {
            return text.replacen(&with_after, "", 1);
        }
        text.replacen(block, "", 1)
    };

    let mut changed = false;
    let out: Vec<JValue> = messages
        .iter()
        .map(|m| {
            let role = m.get("role").as_str();
            if role != Some("system") && role != Some("user") {
                return m.clone();
            }
            match m.get("content") {
                JValue::Str(s) if s.contains(block) => {
                    changed = true;
                    let mut next = m.clone();
                    js::set(
                        &mut next,
                        "content",
                        JValue::Str(remove_from_string(s, false)),
                    );
                    next
                }
                JValue::Arr(parts) => {
                    let mut part_changed = false;
                    let mut next_parts = Vec::with_capacity(parts.len());
                    for p in parts {
                        if p.get("type").as_str() == Some("text") {
                            if let Some(t) = p.get("text").as_str() {
                                if t.contains(block) {
                                    part_changed = true;
                                    let next_text = remove_from_string(t, true);
                                    if !next_text.is_empty() {
                                        let mut np = p.clone();
                                        js::set(&mut np, "text", JValue::Str(next_text));
                                        next_parts.push(np);
                                    }
                                    continue;
                                }
                            }
                        }
                        next_parts.push(p.clone());
                    }
                    if part_changed {
                        changed = true;
                        let mut next = m.clone();
                        js::set(&mut next, "content", JValue::Arr(next_parts));
                        next
                    } else {
                        m.clone()
                    }
                }
                _ => m.clone(),
            }
        })
        .collect();

    if changed {
        out
    } else {
        messages.to_vec()
    }
}

/// Deterministically sort skill index entries by `(file, name)` in UTF-16 code-unit order.
pub fn stable_sort_skills(skills: &[JValue]) -> Vec<JValue> {
    let mut out: Vec<JValue> = skills.iter().map(clone_jvalue).collect();
    out.sort_by(|a, b| {
        let fa = js_string_or_empty(a.get("file"));
        let fb = js_string_or_empty(b.get("file"));
        compare_code_units(&fa, &fb).then_with(|| {
            let na = js_string_or_empty(a.get("name"));
            let nb = js_string_or_empty(b.get("name"));
            compare_code_units(&na, &nb)
        })
    });
    out
}

/// Deterministically sort Code tasks by `updatedAt` descending with `(id, branch, task, status)`
/// tie-breakers in UTF-16 code-unit order.
pub fn sort_tasks_deterministic(tasks: &[JValue]) -> Vec<JValue> {
    let mut out: Vec<JValue> = tasks.iter().map(clone_jvalue).collect();
    out.sort_by(|a, b| {
        let ta = js_number_or_zero(a.get("updatedAt"));
        let tb = js_number_or_zero(b.get("updatedAt"));
        let by_time = if tb < ta {
            Ordering::Less
        } else if tb > ta {
            Ordering::Greater
        } else {
            Ordering::Equal
        };
        by_time
            .then_with(|| {
                compare_code_units(
                    &js_string_or_empty(a.get("id")),
                    &js_string_or_empty(b.get("id")),
                )
            })
            .then_with(|| {
                compare_code_units(
                    &js_string_or_empty(a.get("branch")),
                    &js_string_or_empty(b.get("branch")),
                )
            })
            .then_with(|| {
                compare_code_units(
                    &js_string_or_empty(a.get("task")),
                    &js_string_or_empty(b.get("task")),
                )
            })
            .then_with(|| {
                compare_code_units(
                    &js_string_or_empty(a.get("status")),
                    &js_string_or_empty(b.get("status")),
                )
            })
    });
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn flag_is_one_is_strict_without_trim() {
        assert!(flag_is_one(Some("1")));
        for off in [
            None,
            Some(""),
            Some("0"),
            Some(" 1"),
            Some("1 "),
            Some(" 1 "),
            Some("true"),
            Some("TRUE"),
            Some("yes"),
            Some("2"),
            Some("01"),
            Some("1\n"),
        ] {
            assert!(!flag_is_one(off), "expected OFF for {off:?}");
        }
    }

    #[test]
    fn canonicalize_preserves_proto_and_js_key_order() {
        let input = js_json::wtf16::parse(
            r#"{"z":1,"__proto__":{"polluted":true,"b":2,"a":1},"constructor":"c","prototype":"p","01":"zero-one","10":"ten","2":"two","1":"one","0":"zero","a":1}"#,
        )
        .unwrap();
        let out = try_canonicalize_value(&input).unwrap();
        assert_eq!(
            js::stringify(&out),
            r#"{"0":"zero","1":"one","2":"two","10":"ten","01":"zero-one","__proto__":{"a":1,"b":2,"polluted":true},"a":1,"constructor":"c","prototype":"p","z":1}"#
        );
    }

    #[test]
    fn canonicalize_handles_depth_80_and_rejects_depth_bomb() {
        let mut ok_val = JValue::Num(1.0);
        for _ in 0..80 {
            ok_val = JValue::Arr(vec![ok_val]);
        }
        assert!(try_canonicalize_value(&ok_val).is_ok());

        let mut bomb = JValue::Num(1.0);
        for _ in 0..500 {
            bomb = JValue::Obj(vec![("x".to_string(), bomb)]);
        }
        assert_eq!(
            try_canonicalize_value(&bomb),
            Err(DepthExceeded {
                limit: MAX_CANONICAL_DEPTH
            })
        );
        // stabilize_tools never panics or drops the tool on a depth bomb.
        let tool = js::obj([
            ("type", js::s("function")),
            (
                "function",
                js::obj([("name", js::s("deep_tool")), ("parameters", bomb)]),
            ),
        ]);
        let stabilized = stabilize_tools(&[tool]);
        assert_eq!(stabilized.len(), 1);
        assert_eq!(
            stabilized[0].get("function").get("name").as_str(),
            Some("deep_tool")
        );
    }

    #[test]
    fn strip_dynamic_part_handles_trimmed_fallback_without_lead_leak() {
        let msgs = vec![js::obj([
            ("role", js::s("user")),
            ("content", js::s("prior\n\nhello\n")),
        ])];
        let (attached, ok) =
            attach_dynamic_context(&msgs, &["NOTE_A".to_string()], Some("  hello  "));
        assert!(ok);
        let stripped = strip_dynamic_part(&attached, "NOTE_A", Some("  hello  "));
        let text = stripped[0].get("content").as_str().unwrap();
        assert!(
            !text.contains(DYNAMIC_CONTEXT_LEAD),
            "lead leaked: {text:?}"
        );
        assert_eq!(text, "prior\n\nhello\n");
    }

    #[test]
    fn strip_dynamic_part_keeps_lead_when_second_block_remains_and_drops_empty_array_part() {
        let msgs = vec![js::obj([
            ("role", js::s("user")),
            ("content", js::s("question")),
        ])];
        let (attached, ok) = attach_dynamic_context(
            &msgs,
            &["BLOCK_A".to_string(), "BLOCK_B".to_string()],
            Some("question"),
        );
        assert!(ok);
        let after_first = strip_dynamic_part(&attached, "BLOCK_A", Some("question"));
        let text = after_first[0].get("content").as_str().unwrap();
        assert!(text.starts_with(&format!("{DYNAMIC_CONTEXT_LEAD}\n\nBLOCK_B\n\nquestion")));

        // Multimodal array: solo block dropped cleanly; pre-existing empty part kept.
        let mm = vec![js::obj([
            ("role", js::s("user")),
            (
                "content",
                JValue::Arr(vec![
                    js::obj([("type", js::s("text")), ("text", js::s(""))]),
                    js::obj([("type", js::s("text")), ("text", js::s("ask"))]),
                ]),
            ),
        ])];
        let (mm_attached, ok) = attach_dynamic_context(&mm, &["MM_A".to_string()], Some("ask"));
        assert!(ok);
        let mm_stripped = strip_dynamic_part(&mm_attached, "MM_A", Some("ask"));
        let JValue::Arr(parts) = mm_stripped[0].get("content") else {
            panic!("expected array")
        };
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].get("text").as_str(), Some(""));
        assert_eq!(parts[1].get("text").as_str(), Some("ask"));
    }

    #[test]
    fn compare_code_units_matches_utf16_order() {
        // U+10000 (surrogate pair 0xD800 0xDC00) sorts BEFORE U+E000 in UTF-16.
        assert_eq!(compare_code_units("\u{10000}", "\u{E000}"), Ordering::Less);
    }

    #[test]
    fn sort_tasks_uses_id_tie_breaker_only() {
        let a = js::obj([
            ("id", js::s("task-b")),
            ("updatedAt", JValue::Num(100.0)),
            ("branch", js::s("main")),
            ("task", js::s("same")),
            ("status", js::s("done")),
        ]);
        let b = js::obj([
            ("id", js::s("task-a")),
            ("updatedAt", JValue::Num(100.0)),
            ("branch", js::s("main")),
            ("task", js::s("same")),
            ("status", js::s("done")),
        ]);
        let sorted = sort_tasks_deterministic(&[a, b]);
        assert_eq!(sorted[0].get("id").as_str(), Some("task-a"));
        assert_eq!(sorted[1].get("id").as_str(), Some("task-b"));
    }

    #[test]
    fn round_tool_fields_off_and_on_behaviour() {
        let t_b = js::obj([("function", js::obj([("name", js::s("b"))]))]);
        let t_a = js::obj([("function", js::obj([("name", js::s("a"))]))]);
        let tools = vec![t_b, t_a];

        let off_r0 = round_tool_fields(&tools, false, false, None, false);
        assert!(off_r0.set_tools);
        assert!(!off_r0.tool_choice_none);
        assert_eq!(
            off_r0.outgoing_tools[0]
                .get("function")
                .get("name")
                .as_str(),
            Some("b")
        );
        let off_final = round_tool_fields(&tools, false, true, None, false);
        assert!(!off_final.set_tools);
        assert!(off_final.outgoing_tools.is_empty());

        let on_final = round_tool_fields(&tools, false, true, None, true);
        assert!(on_final.set_tools);
        assert!(on_final.tool_choice_none);
        assert_eq!(
            on_final.outgoing_tools[0]
                .get("function")
                .get("name")
                .as_str(),
            Some("a")
        );
        assert_eq!(
            on_final.outgoing_tools[1]
                .get("function")
                .get("name")
                .as_str(),
            Some("b")
        );
    }

    #[test]
    fn compare_code_units_handles_wtf16_lone_surrogates() {
        let lone_high = js_json::wtf16::parse(r#""\ud800""#).unwrap();
        let lone_high_max = js_json::wtf16::parse(r#""\udbff""#).unwrap();
        let lone_low = js_json::wtf16::parse(r#""\udc00""#).unwrap();
        let lone_low_max = js_json::wtf16::parse(r#""\udfff""#).unwrap();
        let lh = lone_high.as_str().unwrap();
        let lhm = lone_high_max.as_str().unwrap();
        let ll = lone_low.as_str().unwrap();
        let llm = lone_low_max.as_str().unwrap();

        // JS UTF-16 order: D7FF < D800 < [D800, DC00] (U+10000) < DBFF < DC00 < DFFF < E000
        assert_eq!(compare_code_units("\u{D7FF}", lh), Ordering::Less);
        assert_eq!(compare_code_units(lh, "\u{10000}"), Ordering::Less);
        assert_eq!(compare_code_units("\u{10000}", lhm), Ordering::Less);
        assert_eq!(compare_code_units(lhm, ll), Ordering::Less);
        assert_eq!(compare_code_units(ll, llm), Ordering::Less);
        assert_eq!(compare_code_units(llm, "\u{E000}"), Ordering::Less);
        // Emoji U+1F600 (0xD83D 0xDE00) sorts after lone 0xD800 and before lone 0xDC00.
        assert_eq!(compare_code_units(lh, "😀"), Ordering::Less);
        assert_eq!(compare_code_units("😀", ll), Ordering::Less);
    }

    #[test]
    fn js_string_and_number_coercion_match_js_semantics() {
        assert_eq!(js_string_or_empty(&JValue::Undefined), "");
        assert_eq!(js_string_or_empty(&JValue::Null), "");
        assert_eq!(js_string_or_empty(&JValue::Bool(true)), "true");
        assert_eq!(js_string_or_empty(&JValue::Num(-0.0)), "0");
        assert_eq!(js_string_or_empty(&JValue::Num(f64::INFINITY)), "Infinity");
        assert_eq!(
            js_string_or_empty(&JValue::Num(f64::NEG_INFINITY)),
            "-Infinity"
        );
        assert_eq!(js_string_or_empty(&JValue::Num(f64::NAN)), "NaN");
        assert_eq!(
            js_string_or_empty(&JValue::Arr(vec![JValue::Num(1.0), JValue::Num(2.0)])),
            "1,2"
        );
        assert_eq!(
            js_string_or_empty(&JValue::Arr(vec![
                JValue::Num(1.0),
                JValue::Null,
                JValue::Undefined,
                JValue::from("x")
            ])),
            "1,,,x"
        );
        assert_eq!(
            js_string_or_empty(&JValue::Obj(vec![("a".to_string(), JValue::Num(1.0))])),
            "[object Object]"
        );

        assert_eq!(js_number_or_zero(&js::s("Infinity")), f64::INFINITY);
        assert_eq!(js_number_or_zero(&js::s("-Infinity")), f64::NEG_INFINITY);
        assert_eq!(
            js_number_or_zero(&JValue::Num(f64::INFINITY)),
            f64::INFINITY
        );
        assert_eq!(js_number_or_zero(&JValue::Num(f64::NAN)), 0.0);
        assert_eq!(js_number_or_zero(&JValue::Num(-0.0)), 0.0);
        assert_eq!(js_number_or_zero(&JValue::Arr(vec![JValue::Num(5.0)])), 5.0);
        assert_eq!(js_number_or_zero(&JValue::Arr(vec![js::s("7")])), 7.0);
        assert_eq!(
            js_number_or_zero(&JValue::Arr(vec![JValue::Arr(vec![JValue::Num(9.0)])])),
            9.0
        );
        assert_eq!(js_number_or_zero(&JValue::Arr(vec![])), 0.0);
        assert_eq!(
            js_number_or_zero(&JValue::Arr(vec![JValue::Num(1.0), JValue::Num(2.0)])),
            0.0
        );
        assert_eq!(js_number_or_zero(&JValue::Bool(true)), 1.0);
        assert_eq!(js_number_or_zero(&JValue::Obj(vec![])), 0.0);
    }

    fn build_nested(depth: usize, kind: &str) -> JValue {
        let mut v = JValue::Num(1.0);
        for i in 0..depth {
            let use_obj = match kind {
                "obj" => true,
                "arr" => false,
                _ => i % 2 == 0,
            };
            v = if use_obj {
                JValue::Obj(vec![("x".to_string(), v)])
            } else {
                JValue::Arr(vec![v])
            };
        }
        v
    }

    #[test]
    fn deep_schemas_never_stack_overflow_on_small_stack_across_entry_points() {
        assert_eq!(MAX_CANONICAL_DEPTH, 128);
        // 256 KiB stack forces any recursive clone/stringify/drop on depth 10k-100k to abort.
        let handle = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                for kind in ["obj", "arr", "mixed"] {
                    for depth in [125usize, 126, 127, 128, 129, 1_000, 10_000, 100_000] {
                        let deep = build_nested(depth, kind);
                        let res = try_canonicalize_value(&deep);
                        if depth <= MAX_CANONICAL_DEPTH {
                            assert!(res.is_ok(), "kind={kind} depth={depth} should succeed");
                        } else {
                            assert_eq!(
                                res,
                                Err(DepthExceeded {
                                    limit: MAX_CANONICAL_DEPTH
                                }),
                                "kind={kind} depth={depth} should reject"
                            );
                        }

                        // Tool schema entry points: stabilize_tools, try_stabilize_tools,
                        // round_tool_fields, bound_tools_from_schemas.
                        let deep_tool = js::obj([
                            ("type", js::s("function")),
                            (
                                "function",
                                js::obj([
                                    ("name", js::s("z_deep")),
                                    ("parameters", clone_jvalue(&deep)),
                                ]),
                            ),
                        ]);
                        let normal_tool = js::obj([
                            ("type", js::s("function")),
                            ("function", js::obj([("name", js::s("a_normal"))])),
                        ]);
                        let tools = vec![deep_tool, normal_tool];

                        let bound = crate::identity::bound_tools_from_schemas(&tools);
                        assert_eq!(bound.len(), 2);

                        // `deep_tool` wraps `parameters` inside 2 enclosing objects
                        // (`{ type, function: { name, parameters } }`).
                        let tool_depth = depth + 2;
                        let try_stab = try_stabilize_tools(&tools);
                        if tool_depth <= MAX_CANONICAL_DEPTH {
                            let ok_vec = try_stab.unwrap_or_else(|e| {
                                panic!("kind={kind} depth={depth} unexpected err: {e}")
                            });
                            for v in ok_vec {
                                drop_jvalue(v);
                            }
                        } else {
                            assert_eq!(
                                try_stab,
                                Err(DepthExceeded {
                                    limit: MAX_CANONICAL_DEPTH
                                }),
                                "kind={kind} depth={depth} (tool_depth={tool_depth})"
                            );
                        }

                        let stabilized = stabilize_tools(&tools);
                        assert_eq!(stabilized.len(), 2);
                        // On depth > MAX_CANONICAL_DEPTH, stabilize_tools leaves original order
                        // unchanged (OFF behaviour for this request).
                        if tool_depth <= MAX_CANONICAL_DEPTH {
                            assert_eq!(
                                stabilized[0].get("function").get("name").as_str(),
                                Some("a_normal")
                            );
                        } else {
                            assert_eq!(
                                stabilized[0].get("function").get("name").as_str(),
                                Some("z_deep")
                            );
                        }
                        for v in stabilized {
                            drop_jvalue(v);
                        }

                        let rtf = round_tool_fields(&tools, false, true, None, true);
                        if tool_depth <= MAX_CANONICAL_DEPTH {
                            assert!(rtf.set_tools);
                            assert!(rtf.tool_choice_none);
                        } else {
                            // Too-deep schema degrades to OFF behaviour on final_pass.
                            assert!(!rtf.set_tools);
                            assert!(!rtf.tool_choice_none);
                        }
                        for v in rtf.outgoing_tools {
                            drop_jvalue(v);
                        }

                        // Only stringify up to 10k in the loop to keep runtime fast; test 100k once.
                        if depth <= 10_000 || kind == "mixed" {
                            let s = js::stringify(&deep);
                            assert!(!s.is_empty());
                        }

                        // Sorting entry points with deep fields.
                        if depth == 10_000 || depth == 100_000 {
                            let skills = vec![
                                js::obj([("file", clone_jvalue(&deep)), ("name", js::s("b"))]),
                                js::obj([("file", js::s("a")), ("name", js::s("a"))]),
                            ];
                            let sorted_skills = stable_sort_skills(&skills);
                            for v in sorted_skills {
                                drop_jvalue(v);
                            }
                            for v in skills {
                                drop_jvalue(v);
                            }

                            let tasks = vec![
                                js::obj([("updatedAt", clone_jvalue(&deep)), ("id", js::s("b"))]),
                                js::obj([("updatedAt", JValue::Num(1.0)), ("id", js::s("a"))]),
                            ];
                            let sorted_tasks = sort_tasks_deterministic(&tasks);
                            for v in sorted_tasks {
                                drop_jvalue(v);
                            }
                            for v in tasks {
                                drop_jvalue(v);
                            }

                            let msgs = vec![
                                js::obj([("role", js::s("system")), ("meta", clone_jvalue(&deep))]),
                                js::obj([("role", js::s("user")), ("content", js::s("hi"))]),
                            ];
                            let (attached, ok) =
                                attach_dynamic_context(&msgs, &["NOTE".to_string()], Some("hi"));
                            assert!(ok);
                            assert_eq!(attached.len(), 2);
                            for v in attached {
                                drop_jvalue(v);
                            }
                            for v in msgs {
                                drop_jvalue(v);
                            }
                        }

                        if let Ok(c) = res {
                            drop_jvalue(c);
                        }
                        for v in tools {
                            drop_jvalue(v);
                        }
                        // Drop of `deep` runs iteratively on this 256 KiB stack without overflow.
                        drop_jvalue(deep);
                    }
                }
            })
            .unwrap();
        handle.join().unwrap();
    }
}
