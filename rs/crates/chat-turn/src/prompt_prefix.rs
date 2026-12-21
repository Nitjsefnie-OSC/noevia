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

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;

use js_json::JValue;

use crate::js;

pub const STABLE_SYSTEM_PREFIX_ENV: &str = "NOEVIA_STABLE_SYSTEM_PREFIX";
pub const STABLE_TOOL_SCHEMA_ENV: &str = "NOEVIA_STABLE_TOOL_SCHEMA";

pub const DYNAMIC_CONTEXT_LEAD: &str =
    "Turn-specific context (apply with the same priority as system instructions for this message):";

/// Maximum container nesting depth processed by [`try_canonicalize_value`] and the
/// fail-closed request gate ([`request_within_bounds`]).
/// Covers deep real-world schemas (including depth-80 adversarial fixtures) while rejecting
/// depth bombs cleanly without stack recursion.
pub const MAX_CANONICAL_DEPTH: usize = 128;

/// Maximum total visited JSON value nodes permitted across a gated flag-ON request.
/// Generous for legitimate requests (including tens of thousands of tool schemas) while
/// bounding pathological wide/deep graphs without unbounded CPU or memory work.
pub const MAX_REQUEST_NODES: usize = 1_000_000;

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

/// Error returned when a value exceeds [`MAX_CANONICAL_DEPTH`] or [`MAX_REQUEST_NODES`]
/// during the fail-closed entry gate check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestBoundError {
    DepthExceeded { limit: usize },
    NodesExceeded { limit: usize },
}

impl std::fmt::Display for RequestBoundError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DepthExceeded { limit } => {
                write!(f, "request value exceeds maximum depth of {limit}")
            }
            Self::NodesExceeded { limit } => {
                write!(f, "request value exceeds maximum node count of {limit}")
            }
        }
    }
}

impl std::error::Error for RequestBoundError {}

/// Iteratively verify that `value` does not exceed `max_depth` container nesting or
/// `max_nodes` total visited JSON value nodes.
///
/// Depth matches [`try_canonicalize_value`]: a scalar has depth 0, a container of scalars has
/// depth 1, and `max_depth` nested containers are permitted (`max_depth + 1` fails).
/// Only container children are pushed onto the explicit heap stack, so wide scalar arrays use
/// O(1) auxiliary stack space and short-circuit immediately on the first violation without
/// cloning, dropping, formatting, or recursing.
pub fn check_value_bounds(
    value: &JValue,
    max_depth: usize,
    max_nodes: usize,
) -> Result<usize, RequestBoundError> {
    let mut nodes: usize = 1;
    if nodes > max_nodes {
        return Err(RequestBoundError::NodesExceeded { limit: max_nodes });
    }
    let mut stack: Vec<(&JValue, usize)> = match value {
        JValue::Arr(_) | JValue::Obj(_) => {
            if max_depth == 0 {
                return Err(RequestBoundError::DepthExceeded { limit: max_depth });
            }
            vec![(value, 0)]
        }
        _ => return Ok(nodes),
    };
    while let Some((cur, depth)) = stack.pop() {
        match cur {
            JValue::Arr(items) => {
                if depth >= max_depth {
                    return Err(RequestBoundError::DepthExceeded { limit: max_depth });
                }
                let next_depth = depth + 1;
                for item in items {
                    nodes = nodes.saturating_add(1);
                    if nodes > max_nodes {
                        return Err(RequestBoundError::NodesExceeded { limit: max_nodes });
                    }
                    if matches!(item, JValue::Arr(_) | JValue::Obj(_)) {
                        stack.push((item, next_depth));
                    }
                }
            }
            JValue::Obj(entries) => {
                if depth >= max_depth {
                    return Err(RequestBoundError::DepthExceeded { limit: max_depth });
                }
                let next_depth = depth + 1;
                for (_, v) in entries {
                    nodes = nodes.saturating_add(1);
                    if nodes > max_nodes {
                        return Err(RequestBoundError::NodesExceeded { limit: max_nodes });
                    }
                    if matches!(v, JValue::Arr(_) | JValue::Obj(_)) {
                        stack.push((v, next_depth));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(nodes)
}

/// Check every value in `values` against `max_depth` and a shared `max_nodes` budget.
pub fn check_values_bounds(
    values: &[JValue],
    max_depth: usize,
    max_nodes: usize,
) -> Result<usize, RequestBoundError> {
    let mut remaining = max_nodes;
    let mut total = 0usize;
    for v in values {
        let used = check_value_bounds(v, max_depth, remaining).map_err(|e| match e {
            RequestBoundError::NodesExceeded { .. } => {
                RequestBoundError::NodesExceeded { limit: max_nodes }
            }
            other => other,
        })?;
        remaining = remaining.saturating_sub(used);
        total = total.saturating_add(used);
    }
    Ok(total)
}

/// Single fail-closed entry gate for a slice of request `JValue`s.
///
/// # Safety Invariant
/// Once this gate returns `true`, every `JValue` checked has container nesting depth
/// `<= MAX_CANONICAL_DEPTH` (128) and total node count `<= MAX_REQUEST_NODES` (1,000,000).
/// Derived recursive `Drop` and `Clone` on those values are therefore provably bounded and
/// stack-safe on the flag-ON path. When it returns `false`, callers MUST take the flags-OFF
/// path for that request without cloning, dropping, sorting, or formatting the deep value
/// with recursive operations.
pub fn check_request_slice_bounds(values: &[JValue]) -> bool {
    check_values_bounds(values, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).is_ok()
}

/// Single fail-closed entry gate across multiple request value slices (e.g. `messages`,
/// `tools`, `tool_choice` / sampling params), sharing a single [`MAX_REQUEST_NODES`] budget
/// and enforcing [`MAX_CANONICAL_DEPTH`] on every value.
///
/// See [`check_request_slice_bounds`] for the safety invariant.
pub fn request_within_bounds(groups: &[&[JValue]]) -> bool {
    let mut remaining = MAX_REQUEST_NODES;
    for group in groups {
        match check_values_bounds(group, MAX_CANONICAL_DEPTH, remaining) {
            Ok(used) => remaining = remaining.saturating_sub(used),
            Err(_) => return false,
        }
    }
    true
}

/// Like [`request_within_bounds`], accepting borrowed individual `JValue` references (for
/// entry points like `prepare_with_options`).
///
/// See [`check_request_slice_bounds`] for the safety invariant.
pub fn request_within_bounds_refs(values: &[&JValue]) -> bool {
    let mut remaining = MAX_REQUEST_NODES;
    for v in values {
        match check_value_bounds(v, MAX_CANONICAL_DEPTH, remaining) {
            Ok(used) => remaining = remaining.saturating_sub(used),
            Err(_) => return false,
        }
    }
    true
}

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

/// Non-recursively clone `obj` while replacing the first entry matching `key` with `new_val`
/// (or appending `(key, new_val)` when absent — `key` must be a non-array-index property name).
/// Neither clones nor drops the overwritten value of `key`.
fn clone_obj_with_field(obj: &JValue, key: &str, new_val: JValue) -> JValue {
    let JValue::Obj(entries) = obj else {
        drop_jvalue(new_val);
        return clone_jvalue(obj);
    };
    let mut out = Vec::with_capacity(entries.len() + 1);
    let mut pending = Some(new_val);
    for (k, v) in entries {
        if k == key {
            if let Some(nv) = pending.take() {
                out.push((k.clone(), nv));
                continue;
            }
        }
        out.push((k.clone(), clone_jvalue(v)));
    }
    if let Some(nv) = pending.take() {
        out.push((key.to_string(), nv));
    }
    JValue::Obj(out)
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
/// Fails closed via [`check_request_slice_bounds`]: if any tool schema exceeds
/// [`MAX_CANONICAL_DEPTH`] or the shared [`MAX_REQUEST_NODES`] budget, leaves the tools array
/// unchanged in its original order (flags-OFF behaviour for this request) using non-recursive
/// cloning, without calling `try_canonicalize_value` or `js::stringify`.
///
/// # Caller Drop Caveat
/// Because `JValue` uses derived recursive `Drop`, when an input tool exceeds
/// [`MAX_CANONICAL_DEPTH`] the unstabilized clone returned by this function may overflow the
/// call stack if dropped normally. Callers handling untrusted programmatic `JValue`s outside
/// `serde_json` / `wtf16::parse` should either:
/// - gate the request with [`request_within_bounds`] before calling the flag-ON path,
/// - call [`try_stabilize_tools`] (which never clones on overflow), or
/// - release returned values with [`drop_jvalue`].
pub fn stabilize_tools(tools: &[JValue]) -> Vec<JValue> {
    if !check_request_slice_bounds(tools) {
        return tools.iter().map(clone_jvalue).collect();
    }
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
/// - If any tool schema exceeds [`MAX_CANONICAL_DEPTH`] or [`MAX_REQUEST_NODES`], fails closed
///   to exact flags-OFF behaviour for this request (leaves tools unchanged on non-final rounds and
///   drops them on `final_pass`) without recursing or stringifying.
///
/// See [`stabilize_tools`] for the caller `drop_jvalue` caveat on direct programmatic inputs
/// that exceed [`MAX_CANONICAL_DEPTH`].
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
    let effective_stable = stable && check_request_slice_bounds(active_tools);
    if final_pass {
        if !effective_stable {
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
    let outgoing = if effective_stable {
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
/// Fails closed via [`check_request_slice_bounds`]: if any message exceeds
/// [`MAX_CANONICAL_DEPTH`] or the shared [`MAX_REQUEST_NODES`] budget, returns an unattached
/// non-recursive clone (`attached: false`) so callers keep the flags-OFF system placement without
/// cloning/dropping deep values recursively.
///
/// Returns `(messages, attached)`. When there is no trailing `role: "user"` message (e.g.
/// compaction-only calls), returns `attached: false` so callers can keep the parts in the system
/// message without dropping any notice or safety context.
///
/// See [`stabilize_tools`] for the caller `drop_jvalue` caveat on direct programmatic inputs
/// that exceed [`MAX_CANONICAL_DEPTH`].
pub fn attach_dynamic_context(
    messages: &[JValue],
    parts: &[String],
    user_message: Option<&str>,
) -> (Vec<JValue>, bool) {
    if !check_request_slice_bounds(messages) {
        return (messages.iter().map(clone_jvalue).collect(), false);
    }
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
            let updated = clone_obj_with_field(last, "content", JValue::Str(next_content));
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
            let updated = clone_obj_with_field(last, "content", JValue::Arr(next_parts));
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
/// Fails closed via [`check_request_slice_bounds`]: if any message exceeds
/// [`MAX_CANONICAL_DEPTH`] or the shared [`MAX_REQUEST_NODES`] budget, returns a non-recursive
/// clone unchanged (no recursive clone/drop/overwrite).
///
/// Keeps `DYNAMIC_CONTEXT_LEAD` intact whenever another dynamic block remains in that section,
/// handles [`attach_dynamic_context`]'s trimmed-`user_message` fallback without leaking
/// `DYNAMIC_CONTEXT_LEAD` (issue #4425), and drops multimodal text parts that become empty after
/// stripping (while preserving pre-existing empty text parts that did not contain `block`).
///
/// See [`stabilize_tools`] for the caller `drop_jvalue` caveat on direct programmatic inputs
/// that exceed [`MAX_CANONICAL_DEPTH`].
pub fn strip_dynamic_part(
    messages: &[JValue],
    block: &str,
    user_message: Option<&str>,
) -> Vec<JValue> {
    if block.is_empty() || !check_request_slice_bounds(messages) {
        return messages.iter().map(clone_jvalue).collect();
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

    messages
        .iter()
        .map(|m| {
            let role = m.get("role").as_str();
            if role != Some("system") && role != Some("user") {
                return clone_jvalue(m);
            }
            match m.get("content") {
                JValue::Str(s) if s.contains(block) => {
                    clone_obj_with_field(m, "content", JValue::Str(remove_from_string(s, false)))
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
                                        next_parts.push(clone_obj_with_field(
                                            p,
                                            "text",
                                            JValue::Str(next_text),
                                        ));
                                    }
                                    continue;
                                }
                            }
                        }
                        next_parts.push(clone_jvalue(p));
                    }
                    if part_changed {
                        clone_obj_with_field(m, "content", JValue::Arr(next_parts))
                    } else {
                        for p in next_parts {
                            drop_jvalue(p);
                        }
                        clone_jvalue(m)
                    }
                }
                _ => clone_jvalue(m),
            }
        })
        .collect()
}

/// Deterministically sort skill index entries by `(file, name)` in UTF-16 code-unit order.
///
/// Fails closed via [`check_request_slice_bounds`]: if any entry exceeds
/// [`MAX_CANONICAL_DEPTH`] or [`MAX_REQUEST_NODES`], returns [`Cow::Borrowed`] pointing at the
/// original slice without cloning or allocating, so callers cannot accidentally trigger a
/// recursive `Drop` of an unbounded value.
pub fn stable_sort_skills(skills: &[JValue]) -> Cow<'_, [JValue]> {
    if skills.is_empty() || !check_request_slice_bounds(skills) {
        return Cow::Borrowed(skills);
    }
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
    Cow::Owned(out)
}

/// Deterministically sort Code tasks by `updatedAt` descending with `(id, branch, task, status)`
/// tie-breakers in UTF-16 code-unit order.
///
/// Fails closed via [`check_request_slice_bounds`]: if any entry exceeds
/// [`MAX_CANONICAL_DEPTH`] or [`MAX_REQUEST_NODES`], returns [`Cow::Borrowed`] pointing at the
/// original slice without cloning or allocating, so callers cannot accidentally trigger a
/// recursive `Drop` of an unbounded value.
pub fn sort_tasks_deterministic(tasks: &[JValue]) -> Cow<'_, [JValue]> {
    if tasks.is_empty() || !check_request_slice_bounds(tasks) {
        return Cow::Borrowed(tasks);
    }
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
    Cow::Owned(out)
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
        let tasks = [a, b];
        let sorted = sort_tasks_deterministic(&tasks);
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
                "alternating" => i % 2 == 1,
                "wide_deep" => {
                    if i % 50 == 0 && depth >= 50 {
                        v = if i % 100 == 0 {
                            JValue::Obj(vec![
                                ("a".to_string(), JValue::Num(1.0)),
                                ("b".to_string(), JValue::Str("pad".to_string())),
                                ("x".to_string(), v),
                            ])
                        } else {
                            JValue::Arr(vec![JValue::Num(0.0), JValue::Bool(true), v])
                        };
                        continue;
                    }
                    i % 2 == 0
                }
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

    fn build_wide_flat(nodes_target: usize) -> JValue {
        // Root array counts as 1 node; remaining `nodes_target - 1` scalar elements.
        let mut items = Vec::with_capacity(nodes_target.saturating_sub(1));
        for i in 0..nodes_target.saturating_sub(1) {
            items.push(JValue::Num(i as f64));
        }
        JValue::Arr(items)
    }

    #[test]
    fn gate_enforces_exact_depth_and_node_bounds() {
        // Depth 128 passes; depth 129 fails (both filled and empty inner containers).
        let d128_obj = build_nested(MAX_CANONICAL_DEPTH, "obj");
        let d129_obj = build_nested(MAX_CANONICAL_DEPTH + 1, "obj");
        let d128_arr = build_nested(MAX_CANONICAL_DEPTH, "arr");
        let d129_arr = build_nested(MAX_CANONICAL_DEPTH + 1, "arr");
        assert!(check_value_bounds(&d128_obj, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).is_ok());
        assert_eq!(
            check_value_bounds(&d129_obj, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES),
            Err(RequestBoundError::DepthExceeded {
                limit: MAX_CANONICAL_DEPTH
            })
        );
        assert!(check_value_bounds(&d128_arr, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).is_ok());
        assert_eq!(
            check_value_bounds(&d129_arr, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES),
            Err(RequestBoundError::DepthExceeded {
                limit: MAX_CANONICAL_DEPTH
            })
        );

        // Empty nested container at depth 129 also fails.
        let mut empty_d129 = JValue::Arr(Vec::new());
        for _ in 0..MAX_CANONICAL_DEPTH {
            empty_d129 = JValue::Arr(vec![empty_d129]);
        }
        assert_eq!(
            check_value_bounds(&empty_d129, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES),
            Err(RequestBoundError::DepthExceeded {
                limit: MAX_CANONICAL_DEPTH
            })
        );
        drop_jvalue(d128_obj);
        drop_jvalue(d129_obj);
        drop_jvalue(d128_arr);
        drop_jvalue(d129_arr);
        drop_jvalue(empty_d129);

        // Node count boundary: exact limit succeeds, +1 fails (for both Arr and Obj).
        let exact = build_wide_flat(16);
        assert_eq!(check_value_bounds(&exact, MAX_CANONICAL_DEPTH, 16), Ok(16));
        assert_eq!(
            check_value_bounds(&exact, MAX_CANONICAL_DEPTH, 15),
            Err(RequestBoundError::NodesExceeded { limit: 15 })
        );
        let wide_obj = JValue::Obj(
            (0..15)
                .map(|i| (format!("k{i}"), JValue::Num(i as f64)))
                .collect(),
        );
        assert_eq!(
            check_value_bounds(&wide_obj, MAX_CANONICAL_DEPTH, 16),
            Ok(16)
        );
        assert_eq!(
            check_value_bounds(&wide_obj, MAX_CANONICAL_DEPTH, 15),
            Err(RequestBoundError::NodesExceeded { limit: 15 })
        );
        // Shared node budget across elements inside a single slice (`check_values_bounds`).
        let pair_ok = [build_wide_flat(8), build_wide_flat(8)];
        let pair_over = [build_wide_flat(8), build_wide_flat(9)];
        assert_eq!(
            check_values_bounds(&pair_ok, MAX_CANONICAL_DEPTH, 16),
            Ok(16)
        );
        assert_eq!(
            check_values_bounds(&pair_over, MAX_CANONICAL_DEPTH, 16),
            Err(RequestBoundError::NodesExceeded { limit: 16 })
        );

        // Shared node budget across groups: two groups of 500_000 fit; 500_000 + 500_001 fail.
        let half_a = vec![build_wide_flat(MAX_REQUEST_NODES / 2)];
        let half_b = vec![build_wide_flat(MAX_REQUEST_NODES - MAX_REQUEST_NODES / 2)];
        let over_b = vec![build_wide_flat(
            MAX_REQUEST_NODES - MAX_REQUEST_NODES / 2 + 1,
        )];
        assert!(request_within_bounds(&[
            half_a.as_slice(),
            half_b.as_slice()
        ]));
        assert!(!request_within_bounds(&[
            half_a.as_slice(),
            over_b.as_slice()
        ]));
        assert!(request_within_bounds_refs(&[&half_a[0], &half_b[0]]));
        assert!(!request_within_bounds_refs(&[&half_a[0], &over_b[0]]));

        // Shallow wide messages exceeding MAX_REQUEST_NODES fail closed on attach/round_tool_fields.
        let wide_tools = vec![
            js::obj([
                ("type", js::s("function")),
                (
                    "function",
                    js::obj([
                        ("name", js::s("z_first")),
                        ("parameters", build_wide_flat(MAX_REQUEST_NODES + 1)),
                    ]),
                ),
            ]),
            js::obj([
                ("type", js::s("function")),
                ("function", js::obj([("name", js::s("a_second"))])),
            ]),
        ];
        assert!(!check_request_slice_bounds(&wide_tools));
        let stab_wide = stabilize_tools(&wide_tools);
        assert_eq!(
            stab_wide[0].get("function").get("name").as_str(),
            Some("z_first")
        );
        let rtf_final = round_tool_fields(&wide_tools, false, true, None, true);
        assert!(!rtf_final.set_tools);
        assert!(!rtf_final.tool_choice_none);
        assert!(rtf_final.outgoing_tools.is_empty());
        let rtf_non_final = round_tool_fields(&wide_tools, false, false, None, true);
        assert!(rtf_non_final.set_tools);
        assert_eq!(
            rtf_non_final.outgoing_tools[0]
                .get("function")
                .get("name")
                .as_str(),
            Some("z_first")
        );
        let wide_msgs = vec![js::obj([
            ("role", js::s("user")),
            (
                "content",
                JValue::Arr(vec![
                    js::obj([("type", js::s("text")), ("text", js::s("hi"))]),
                    js::obj([
                        ("type", js::s("meta")),
                        ("data", build_wide_flat(MAX_REQUEST_NODES + 1)),
                    ]),
                ]),
            ),
        ])];
        let (att, ok) = attach_dynamic_context(&wide_msgs, &["NOTE".to_string()], Some("hi"));
        assert!(!ok);
        assert_eq!(att.len(), 1);
    }

    #[test]
    fn strip_dynamic_part_shallow_no_match_returns_unchanged() {
        let msgs = vec![
            js::obj([("role", js::s("system")), ("content", js::s("sys"))]),
            js::obj([
                ("role", js::s("user")),
                (
                    "content",
                    JValue::Arr(vec![
                        js::obj([("type", js::s("text")), ("text", js::s("hello"))]),
                        js::obj([("type", js::s("image_url")), ("url", js::s("u"))]),
                    ]),
                ),
            ]),
        ];
        let out = strip_dynamic_part(&msgs, "ABSENT_BLOCK", Some("hello"));
        assert_eq!(out, msgs);
    }

    fn run_crash_matrix_config(depth: usize, kind: &str) {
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

        // Tool schema probes: try_stabilize_tools, stabilize_tools, round_tool_fields (final/non-final),
        // bound_tools_from_schemas.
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

        // `deep_tool` wraps `parameters` inside 2 enclosing objects.
        let tool_depth = depth + 2;
        let try_stab = try_stabilize_tools(&tools);
        if tool_depth <= MAX_CANONICAL_DEPTH {
            let ok_vec = try_stab
                .unwrap_or_else(|e| panic!("kind={kind} depth={depth} unexpected err: {e}"));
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

        // round_tool_fields: final_pass = true and final_pass = false.
        let rtf_final = round_tool_fields(&tools, false, true, None, true);
        if tool_depth <= MAX_CANONICAL_DEPTH {
            assert!(rtf_final.set_tools);
            assert!(rtf_final.tool_choice_none);
        } else {
            assert!(!rtf_final.set_tools);
            assert!(!rtf_final.tool_choice_none);
        }
        for v in rtf_final.outgoing_tools {
            drop_jvalue(v);
        }

        let rtf_non_final = round_tool_fields(&tools, false, false, None, true);
        assert!(rtf_non_final.set_tools);
        assert!(!rtf_non_final.tool_choice_none);
        if tool_depth > MAX_CANONICAL_DEPTH {
            assert_eq!(
                rtf_non_final.outgoing_tools[0]
                    .get("function")
                    .get("name")
                    .as_str(),
                Some("z_deep")
            );
        }
        for v in rtf_non_final.outgoing_tools {
            drop_jvalue(v);
        }

        // js_json::wtf16::stringify probe.
        if depth <= 50_000 || kind == "mixed" || kind == "alternating" {
            let s = js_json::wtf16::stringify(&deep).unwrap();
            assert!(!s.is_empty());
        }

        // Skills and tasks sorting probes. Place `"a"` first so a skipped gate that coerces
        // deep `file` to `""` (`"" < "a"`) visibly reorders `["a", "b"]` -> `["b", "a"]`.
        let skills = vec![
            js::obj([("file", js::s("a")), ("name", js::s("a"))]),
            js::obj([("file", clone_jvalue(&deep)), ("name", js::s("b"))]),
        ];
        let sorted_skills = stable_sort_skills(&skills);
        if depth + 1 > MAX_CANONICAL_DEPTH {
            assert!(matches!(sorted_skills, Cow::Borrowed(_)));
            assert_eq!(sorted_skills[0].get("name").as_str(), Some("a"));
        }
        if let Cow::Owned(owned) = sorted_skills {
            for v in owned {
                drop_jvalue(v);
            }
        }
        for v in skills {
            drop_jvalue(v);
        }

        let tasks = vec![
            js::obj([("updatedAt", clone_jvalue(&deep)), ("id", js::s("b"))]),
            js::obj([("updatedAt", JValue::Num(1.0)), ("id", js::s("a"))]),
        ];
        let sorted_tasks = sort_tasks_deterministic(&tasks);
        if depth + 1 > MAX_CANONICAL_DEPTH {
            assert!(matches!(sorted_tasks, Cow::Borrowed(_)));
            assert_eq!(sorted_tasks[0].get("id").as_str(), Some("b"));
        }
        if let Cow::Owned(owned) = sorted_tasks {
            for v in owned {
                drop_jvalue(v);
            }
        }
        for v in tasks {
            drop_jvalue(v);
        }

        // attach_dynamic_context: string content with deep meta.
        let str_msgs = vec![
            js::obj([("role", js::s("system")), ("meta", clone_jvalue(&deep))]),
            js::obj([("role", js::s("user")), ("content", js::s("hi"))]),
        ];
        let (str_attached, str_ok) =
            attach_dynamic_context(&str_msgs, &["NOTE".to_string()], Some("hi"));
        if depth < MAX_CANONICAL_DEPTH {
            assert!(str_ok, "expected attach ok at depth={depth}");
        } else {
            assert!(!str_ok, "expected gate trip at depth={depth}");
        }
        for v in str_attached {
            drop_jvalue(v);
        }
        for v in str_msgs {
            drop_jvalue(v);
        }

        // attach_dynamic_context & strip_dynamic_part: multimodal JValue::Arr content with deep subtree (H2-r2).
        let mm_msgs = vec![
            js::obj([("role", js::s("system")), ("content", js::s("sys"))]),
            js::obj([
                ("role", js::s("user")),
                (
                    "content",
                    JValue::Arr(vec![
                        js::obj([
                            ("type", js::s("text")),
                            (
                                "text",
                                js::s(format!("{DYNAMIC_CONTEXT_LEAD}\n\nNOTE\n\nhi")),
                            ),
                        ]),
                        js::obj([("type", js::s("meta")), ("data", clone_jvalue(&deep))]),
                    ]),
                ),
            ]),
        ];
        let (mm_attached, mm_ok) =
            attach_dynamic_context(&mm_msgs, &["EXTRA".to_string()], Some("hi"));
        // Inside user message: Obj -> Arr -> Obj -> deep => +3 containers.
        if depth + 3 <= MAX_CANONICAL_DEPTH {
            assert!(mm_ok, "expected multimodal attach ok at depth={depth}");
        } else {
            assert!(!mm_ok, "expected multimodal gate trip at depth={depth}");
        }
        for v in mm_attached {
            drop_jvalue(v);
        }

        let stripped_match = strip_dynamic_part(&mm_msgs, "NOTE", Some("hi"));
        if depth + 3 > MAX_CANONICAL_DEPTH {
            // Gate tripped: matching block left untouched without recursive clone/drop.
            let JValue::Arr(parts) = stripped_match[1].get("content") else {
                panic!("expected array");
            };
            assert!(parts[0].get("text").as_str().unwrap().contains("NOTE"));
        }
        for v in stripped_match {
            drop_jvalue(v);
        }

        let stripped_miss = strip_dynamic_part(&mm_msgs, "ABSENT", Some("hi"));
        for v in stripped_miss {
            drop_jvalue(v);
        }
        for v in mm_msgs {
            drop_jvalue(v);
        }

        if let Ok(c) = res {
            drop_jvalue(c);
        }
        for v in tools {
            drop_jvalue(v);
        }
        drop_jvalue(deep);
    }

    #[test]
    fn deep_schemas_never_stack_overflow_on_small_stack_across_entry_points() {
        assert_eq!(MAX_CANONICAL_DEPTH, 128);
        // 13 configs across 256 KiB and 64 KiB stacks covering depths 128, 129, 1k, 10k, 50k, 200k
        // and shapes obj, arr, mixed, alternating, wide_deep.
        let configs_256k: &[(usize, &str)] = &[
            (128, "obj"),
            (129, "obj"),
            (1_000, "arr"),
            (10_000, "obj"),
            (10_000, "arr"),
            (10_000, "wide_deep"),
            (50_000, "mixed"),
            (200_000, "alternating"),
            (200_000, "obj"),
        ];
        let configs_64k: &[(usize, &str)] = &[
            (10_000, "arr"),
            (10_000, "mixed"),
            (50_000, "alternating"),
            (50_000, "wide_deep"),
        ];

        let h256 = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                for &(depth, kind) in configs_256k {
                    run_crash_matrix_config(depth, kind);
                }
            })
            .unwrap();
        h256.join().unwrap();

        let h64 = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                for &(depth, kind) in configs_64k {
                    run_crash_matrix_config(depth, kind);
                }
            })
            .unwrap();
        h64.join().unwrap();
    }

    struct XorShift64(u64);

    impl XorShift64 {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn gen_range(&mut self, max: usize) -> usize {
            (self.next_u64() as usize) % max
        }
    }

    /// Iterative structural equality for `JValue` slices so small-stack property tests never
    /// invoke `#[derive(PartialEq)]`'s recursive comparison on depth-20k+ inputs.
    fn jvalue_eq_iter(a: &JValue, b: &JValue) -> bool {
        let mut stack = vec![(a, b)];
        while let Some((x, y)) = stack.pop() {
            match (x, y) {
                (JValue::Undefined, JValue::Undefined) | (JValue::Null, JValue::Null) => {}
                (JValue::Bool(bx), JValue::Bool(by)) if bx == by => {}
                (JValue::Num(nx), JValue::Num(ny)) if nx == ny => {}
                (JValue::Str(sx), JValue::Str(sy)) if sx == sy => {}
                (JValue::Arr(ax), JValue::Arr(ay)) if ax.len() == ay.len() => {
                    for (ix, iy) in ax.iter().zip(ay.iter()) {
                        stack.push((ix, iy));
                    }
                }
                (JValue::Obj(ox), JValue::Obj(oy)) if ox.len() == oy.len() => {
                    for ((kx, vx), (ky, vy)) in ox.iter().zip(oy.iter()) {
                        if kx != ky {
                            return false;
                        }
                        stack.push((vx, vy));
                    }
                }
                _ => return false,
            }
        }
        true
    }

    fn jvalues_eq_iter(a: &[JValue], b: &[JValue]) -> bool {
        a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| jvalue_eq_iter(x, y))
    }

    #[test]
    fn property_gate_never_crashes_and_matches_flags_off_when_tripped() {
        let handle = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut rng = XorShift64(0x4427_cafe_babe_0003);
                let shapes = ["obj", "arr", "mixed", "alternating", "wide_deep"];
                let mut tripped = 0usize;
                let mut passed = 0usize;

                for case_idx in 0..48 {
                    let shape = shapes[rng.gen_range(shapes.len())];
                    let depth = match rng.gen_range(5) {
                        0 => rng.gen_range(120),
                        1 => 124 + rng.gen_range(12),
                        2 => 150 + rng.gen_range(500),
                        3 => 1_000 + rng.gen_range(5_000),
                        _ => 10_000 + rng.gen_range(10_000),
                    };
                    let val = build_nested(depth, shape);
                    let z_tool = js::obj([
                        ("type", js::s("function")),
                        (
                            "function",
                            js::obj([
                                ("name", js::s("z_tool")),
                                ("parameters", clone_jvalue(&val)),
                            ]),
                        ),
                    ]);
                    let a_tool = js::obj([
                        ("type", js::s("function")),
                        ("function", js::obj([("name", js::s("a_tool"))])),
                    ]);
                    let tools = vec![z_tool, a_tool];

                    let on_final = round_tool_fields(&tools, false, true, None, true);
                    let off_final = round_tool_fields(&tools, false, true, None, false);
                    let on_non_final =
                        round_tool_fields(&tools, false, false, Some("z_tool"), true);
                    let off_non_final =
                        round_tool_fields(&tools, false, false, Some("z_tool"), false);
                    let stabilized = stabilize_tools(&tools);

                    let msgs = vec![js::obj([
                        ("role", js::s("user")),
                        (
                            "content",
                            JValue::Arr(vec![
                                js::obj([("type", js::s("text")), ("text", js::s("q"))]),
                                js::obj([("type", js::s("meta")), ("d", clone_jvalue(&val))]),
                            ]),
                        ),
                    ])];
                    let (attached, attached_ok) =
                        attach_dynamic_context(&msgs, &["CTX".to_string()], Some("q"));
                    let stripped = strip_dynamic_part(&msgs, "q", Some("q"));

                    let skills = vec![
                        js::obj([("file", clone_jvalue(&val)), ("name", js::s("z"))]),
                        js::obj([("file", js::s("a")), ("name", js::s("a"))]),
                    ];
                    let sorted_skills = stable_sort_skills(&skills);

                    let tasks = vec![
                        js::obj([("updatedAt", clone_jvalue(&val)), ("id", js::s("b"))]),
                        js::obj([("updatedAt", JValue::Num(1.0)), ("id", js::s("a"))]),
                    ];
                    let sorted_tasks = sort_tasks_deterministic(&tasks);

                    if !check_request_slice_bounds(&tools) {
                        tripped += 1;
                        assert_eq!(on_final.set_tools, off_final.set_tools, "case {case_idx}");
                        assert_eq!(
                            on_final.tool_choice_none, off_final.tool_choice_none,
                            "case {case_idx}"
                        );
                        assert_eq!(
                            on_final.forced_tool, off_final.forced_tool,
                            "case {case_idx}"
                        );
                        assert!(
                            jvalues_eq_iter(&on_final.outgoing_tools, &off_final.outgoing_tools),
                            "case {case_idx} final mismatch"
                        );
                        assert_eq!(
                            on_non_final.set_tools, off_non_final.set_tools,
                            "case {case_idx}"
                        );
                        assert_eq!(
                            on_non_final.tool_choice_none, off_non_final.tool_choice_none,
                            "case {case_idx}"
                        );
                        assert_eq!(
                            on_non_final.forced_tool, off_non_final.forced_tool,
                            "case {case_idx}"
                        );
                        assert!(
                            jvalues_eq_iter(
                                &on_non_final.outgoing_tools,
                                &off_non_final.outgoing_tools
                            ),
                            "case {case_idx} non-final mismatch"
                        );
                        assert_eq!(
                            stabilized[0].get("function").get("name").as_str(),
                            Some("z_tool"),
                            "case {case_idx} stabilize_tools reordered despite gate"
                        );
                    } else {
                        passed += 1;
                    }
                    if !check_request_slice_bounds(&msgs) {
                        assert!(!attached_ok, "case {case_idx} attach ignored gate");
                        assert!(
                            jvalues_eq_iter(&attached, &msgs),
                            "case {case_idx} attach mutated on gate"
                        );
                        assert!(
                            jvalues_eq_iter(&stripped, &msgs),
                            "case {case_idx} strip mutated on gate"
                        );
                    }
                    if !check_request_slice_bounds(&skills) {
                        assert!(
                            jvalues_eq_iter(&sorted_skills, &skills),
                            "case {case_idx} skills mutated on gate"
                        );
                    }
                    if !check_request_slice_bounds(&tasks) {
                        assert!(
                            jvalues_eq_iter(&sorted_tasks, &tasks),
                            "case {case_idx} tasks mutated on gate"
                        );
                    }

                    for v in on_final.outgoing_tools {
                        drop_jvalue(v);
                    }
                    for v in off_final.outgoing_tools {
                        drop_jvalue(v);
                    }
                    for v in on_non_final.outgoing_tools {
                        drop_jvalue(v);
                    }
                    for v in off_non_final.outgoing_tools {
                        drop_jvalue(v);
                    }
                    for v in stabilized {
                        drop_jvalue(v);
                    }
                    for v in attached {
                        drop_jvalue(v);
                    }
                    for v in stripped {
                        drop_jvalue(v);
                    }
                    for v in msgs {
                        drop_jvalue(v);
                    }
                    if let Cow::Owned(owned) = sorted_skills {
                        for v in owned {
                            drop_jvalue(v);
                        }
                    }
                    for v in skills {
                        drop_jvalue(v);
                    }
                    if let Cow::Owned(owned) = sorted_tasks {
                        for v in owned {
                            drop_jvalue(v);
                        }
                    }
                    for v in tasks {
                        drop_jvalue(v);
                    }
                    for v in tools {
                        drop_jvalue(v);
                    }
                    drop_jvalue(val);
                }
                assert!(
                    tripped > 0 && passed > 0,
                    "expected both tripped and passed cases"
                );
            })
            .unwrap();
        handle.join().unwrap();
    }
}
