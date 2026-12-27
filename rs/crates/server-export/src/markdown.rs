//! Actual core965 `chatMarkdown` policy for explicitly admitted plain-data values.
//! No parser, clock, filesystem, history ownership, or HTTP route lives here.
use chrono::{Datelike, NaiveDate, Timelike, Utc};
use js_json::JValue;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

// Per [`render`] call, and per message in the export, which renders one message at a time ([`message`]).
pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_NODES: usize = 1_000_000;
pub const MAX_DEPTH: usize = 32;
pub const MAX_RENDER_BYTES: usize = 32 * 1024 * 1024;
/// Arrays nested in a used field (`title`, `content`, a tool `name`) that `String()` joins. The
/// parsed JSON is shallower than this; it bounds the recursion for any hand-made value.
pub const MAX_COERCE_DEPTH: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Limit,
    Allocation,
    /// An admitted operation would throw Node TypeError.
    Type,
    /// A numeric Date lies outside ECMAScript TimeClip's range (Node RangeError).
    Date,
    /// Date form/year outside this library's explicitly supported admission.
    UnsupportedDate,
    /// A manually constructed object has duplicate keys (not canonical parsed JValue).
    UnsupportedInput,
}

/// The text of one message in the export ([`message`]).
pub const MAX_MESSAGE_BYTES: usize = 20 * 1024 * 1024;

struct Budget {
    nodes: usize,
    bytes: usize,
    most_bytes: usize,
}
impl Budget {
    fn of(most_bytes: usize) -> Self {
        Budget {
            nodes: 2,
            bytes: 0,
            most_bytes,
        }
    }
    fn nodes(&mut self, n: usize) -> Result<(), Error> {
        self.nodes = self.nodes.checked_add(n).ok_or(Error::Limit)?;
        if self.nodes > MAX_NODES {
            return Err(Error::Limit);
        }
        Ok(())
    }
    fn bytes(&mut self, n: usize) -> Result<(), Error> {
        self.bytes = self.bytes.checked_add(n).ok_or(Error::Limit)?;
        if self.bytes > self.most_bytes {
            return Err(Error::Limit);
        }
        Ok(())
    }
}
// Charge all siblings before reserving any per-object key set. Across a recursive path,
// sets cannot reserve more keys than the global node budget, including refused input.
fn preflight(v: &JValue, depth: usize, budget: &mut Budget) -> Result<(), Error> {
    if depth > MAX_DEPTH {
        return Err(Error::Limit);
    }
    match v {
        JValue::Str(s) => budget.bytes(s.len())?,
        JValue::Arr(items) => {
            budget.nodes(items.len())?;
            for item in items {
                preflight(item, depth + 1, budget)?;
            }
        }
        JValue::Obj(items) => {
            budget.nodes(items.len())?;
            let mut keys = HashSet::new();
            keys.try_reserve(items.len())
                .map_err(|_| Error::Allocation)?;
            for (key, item) in items {
                budget.bytes(key.len())?;
                if !keys.insert(key.as_str()) {
                    return Err(Error::UnsupportedInput);
                }
                preflight(item, depth + 1, budget)?;
            }
        }
        _ => {}
    }
    Ok(())
}
struct Buffer(String);
impl Buffer {
    fn new() -> Self {
        Self(String::new())
    }
    fn push(&mut self, s: &str) -> Result<(), Error> {
        let len = self.0.len().checked_add(s.len()).ok_or(Error::Limit)?;
        if len > MAX_RENDER_BYTES {
            return Err(Error::Limit);
        }
        if len > self.0.capacity() {
            // Bounded geometric growth: total copied bytes are linear, tiny chats do
            // not retain a maximum-sized buffer, and every growth is fallible.
            let mut target = self.0.capacity().max(64);
            while target < len {
                target = target
                    .checked_mul(2)
                    .ok_or(Error::Limit)?
                    .min(MAX_RENDER_BYTES);
            }
            self.0
                .try_reserve_exact(target.checked_sub(self.0.len()).ok_or(Error::Limit)?)
                .map_err(|_| Error::Allocation)?;
        }
        self.0.push_str(s);
        Ok(())
    }
    fn clear(&mut self) {
        self.0.clear();
    }
}
// String-hint ToPrimitive for plain JSON data. Inherited Object.toString is callable
// even when an own valueOf is not; unlike js-json::to_js_string, do not refuse that case.
fn coerce(v: &JValue, out: &mut Buffer) -> Result<(), Error> {
    coerce_at(v, out, 0)
}
fn coerce_at(v: &JValue, out: &mut Buffer, depth: usize) -> Result<(), Error> {
    if depth > MAX_COERCE_DEPTH {
        return Err(Error::Limit);
    }
    match v {
        JValue::Undefined => out.push("undefined"),
        JValue::Null => out.push("null"),
        JValue::Bool(b) => out.push(if *b { "true" } else { "false" }),
        // Existing Number::toString implementation uses only fixed scalar-sized temporaries.
        JValue::Num(n) => out.push(&js_json::number_to_string(*n)),
        JValue::Str(s) => out.push(s),
        JValue::Obj(items) => {
            if items.iter().any(|(key, _)| key == "toString") {
                return Err(Error::Type);
            }
            out.push("[object Object]")
        }
        JValue::Arr(items) => {
            for (i, item) in items.iter().enumerate() {
                if i != 0 {
                    out.push(",")?;
                }
                if !item.is_nullish() {
                    coerce_at(item, out, depth + 1)?;
                }
            }
            Ok(())
        }
    }
}
fn is_space(c: char) -> bool {
    u16::try_from(u32::from(c)).is_ok_and(policy_leaves::is_js_space)
}
fn digits(s: &str) -> Option<u32> {
    s.bytes().try_fold(0u32, |n, b| {
        if !b.is_ascii_digit() {
            return None;
        }
        n.checked_mul(10)?.checked_add(u32::from(b - b'0'))
    })
}
fn canonical_millis(s: &str) -> Option<i64> {
    if s.len() != 24 || !s.is_ascii() {
        return None;
    }
    for (i, expected) in [
        (4, "-"),
        (7, "-"),
        (10, "T"),
        (13, ":"),
        (16, ":"),
        (19, "."),
        (23, "Z"),
    ] {
        if s.get(i..i + 1)? != expected {
            return None;
        }
    }
    let year = i32::try_from(digits(s.get(0..4)?)?).ok()?;
    let date = NaiveDate::from_ymd_opt(year, digits(s.get(5..7)?)?, digits(s.get(8..10)?)?)?;
    let time = date.and_hms_milli_opt(
        digits(s.get(11..13)?)?,
        digits(s.get(14..16)?)?,
        digits(s.get(17..19)?)?,
        digits(s.get(20..23)?)?,
    )?;
    Some(time.and_utc().timestamp_millis())
}
fn put_digits(out: &mut [u8], mut n: u32) -> Result<(), Error> {
    for b in out.iter_mut().rev() {
        *b = b'0' + u8::try_from(n % 10).map_err(|_| Error::UnsupportedDate)?;
        n /= 10;
    }
    if n != 0 {
        return Err(Error::UnsupportedDate);
    }
    Ok(())
}
fn iso(v: &JValue) -> Result<[u8; 24], Error> {
    let ms = match v {
        JValue::Num(n) => {
            if !n.is_finite() || n.abs() > 8_640_000_000_000_000.0 {
                return Err(Error::Date);
            }
            n.trunc() as i64 // TimeClip truncates toward zero; range above fits i64.
        }
        JValue::Bool(true) => 1,
        JValue::Str(s) => canonical_millis(s).ok_or(Error::UnsupportedDate)?,
        _ => return Err(Error::UnsupportedDate),
    };
    let date = chrono::DateTime::<Utc>::from_timestamp_millis(ms).ok_or(Error::UnsupportedDate)?;
    let year = u32::try_from(date.year()).map_err(|_| Error::UnsupportedDate)?;
    if year > 9999 {
        return Err(Error::UnsupportedDate);
    }
    let mut out = *b"0000-00-00T00:00:00.000Z";
    for (start, end, n) in [
        (0, 4, year),
        (5, 7, date.month()),
        (8, 10, date.day()),
        (11, 13, date.hour()),
        (14, 16, date.minute()),
        (17, 19, date.second()),
        (20, 23, date.timestamp_subsec_millis()),
    ] {
        put_digits(out.get_mut(start..end).ok_or(Error::UnsupportedDate)?, n)?;
    }
    Ok(out)
}

/// Render actual admitted Node conversation Markdown. Entire input, including ignored
/// fields/roles, is preflight-bounded before any formatting. See README for date refusals.
/// This is the workspace export's admission; the single-chat download uses [`render_as_node`].
pub fn render(chat: &JValue, history: &JValue) -> Result<String, Error> {
    let mut budget = Budget::of(MAX_INPUT_BYTES);
    preflight(chat, 0, &mut budget)?;
    preflight(history, 0, &mut budget)?;
    write(chat, history, admitted_date)
}

fn admitted_date(v: &JValue) -> Result<String, Error> {
    std::str::from_utf8(&iso(v)?)
        .map(str::to_owned)
        .map_err(|_| Error::UnsupportedDate)
}

/// The start of [`render`]'s text, before the first message.
pub fn head(chat: &JValue) -> Result<String, Error> {
    preflight(chat, 0, &mut Budget::of(MAX_INPUT_BYTES))?;
    let mut out = Buffer::new();
    write_head(chat, admitted_date, &mut out)?;
    Ok(out.0)
}

/// What [`render`] writes for one message of a history, within the same bounds but [`MAX_MESSAGE_BYTES`].
pub fn message(message: &JValue) -> Result<String, Error> {
    preflight(message, 1, &mut Budget::of(MAX_MESSAGE_BYTES))?;
    let mut out = Buffer::new();
    write_message(message, &mut out, &mut Buffer::new())?;
    Ok(out.0)
}

/// Core's `chatMarkdown` for a parsed chat and history, as the single-chat download answers it:
/// only the fields it reads are walked (an ignored field may be any shape or depth), `updatedAt`
/// is `new Date(x).toISOString()` over the whole Date range (extended years and every string
/// `Date.parse` takes, see [`crate::js_date`]), and the output stays bounded. `Date` is Node's
/// RangeError, `Type` its TypeError; both are its 500.
pub fn render_as_node(chat: &JValue, history: &JValue) -> Result<String, Error> {
    write(chat, history, |v| {
        crate::js_date::time_value(v)
            .map(crate::js_date::iso)
            .map_err(|e| match e {
                crate::js_date::Error::Invalid => Error::Date,
                crate::js_date::Error::Type => Error::Type,
            })
    })
}

/// Case-insensitive ASCII prefix match on byte slices.
fn starts_with_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(needle))
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':')
}

fn is_valid_tool_name(name: &str) -> bool {
    const MAX_NAME: usize = 64;
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name.bytes().all(is_ident_byte)
        && name
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn skip_hspace(b: &[u8], mut i: usize) -> usize {
    while matches!(b.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    i
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while matches!(b.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        i += 1;
    }
    i
}

fn line_end_offset(b: &[u8], from: usize) -> usize {
    b.get(from..)
        .and_then(|s| s.iter().position(|&c| c == b'\n'))
        .map_or(b.len(), |rel| from + rel)
}

/// Checks whether the line starting at `line_start` is a CommonMark fence opener/closer.
/// Returns `Some((fence_char, run_len, is_valid_close, line_end))`.
fn parse_fence_line(b: &[u8], line_start: usize) -> Option<(u8, usize, bool, usize)> {
    let mut j = line_start;
    while j < line_start + 3 && b.get(j) == Some(&b' ') {
        j += 1;
    }
    let &f = b.get(j).filter(|&&c| c == b'`' || c == b'~')?;
    let run = b.get(j..)?.iter().take_while(|&&c| c == f).count();
    if run < 3 {
        return None;
    }
    let after = j + run;
    let end = line_end_offset(b, after);
    let tail = b.get(after..end).unwrap_or_default();
    let tail_no_cr = tail.strip_suffix(b"\r").unwrap_or(tail);
    let only_ws = tail_no_cr.iter().all(|&c| c == b' ' || c == b'\t');
    // CommonMark §4.5: an opening backtick fence info string cannot contain backticks
    // (so single-line ```` ```code``` ```` at column 0 is an inline code span, not a fence).
    if f == b'`' && !only_ws && tail_no_cr.contains(&b'`') {
        return None;
    }
    Some((f, run, only_ws, end))
}

/// Finds `needle` (ASCII case-insensitive) starting at `from`, skipping any CommonMark fenced
/// code blocks so a closing tag inside a later code block never closes an earlier markup tag.
fn find_closing_outside_fence(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= b.len() {
        return None;
    }
    let mut i = from;
    let mut at_line_start = false;
    let mut fence: Option<(u8, usize)> = None;
    while i < b.len() {
        if at_line_start {
            if let Some((f, run, only_ws, line_end)) = parse_fence_line(b, i) {
                match fence {
                    None => {
                        fence = Some((f, run));
                        i = line_end;
                        at_line_start = false;
                        continue;
                    }
                    Some((open, len)) if open == f && run >= len && only_ws => {
                        fence = None;
                        i = line_end;
                        at_line_start = false;
                        continue;
                    }
                    _ => {}
                }
            }
            at_line_start = false;
        }
        if b.get(i) == Some(&b'\n') {
            at_line_start = true;
            i += 1;
            continue;
        }
        if fence.is_none() && starts_with_ci(b.get(i..).unwrap_or_default(), needle) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Finds the end offset (exclusive) of a balanced JSON object/array starting at `start` (`{` or `[`),
/// respecting JSON string literals and escapes. Returns `None` if truncated before closing.
fn find_json_end(b: &[u8], start: usize) -> Option<usize> {
    let open = *b.get(start)?;
    if open != b'{' && open != b'[' {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    let mut i = start;
    while let Some(&c) = b.get(i) {
        if in_str {
            if escape {
                escape = false;
            } else if c == b'\\' {
                escape = true;
            } else if c == b'"' {
                in_str = false;
            }
        } else {
            match c {
                b'"' => in_str = true,
                b'{' | b'[' => depth += 1,
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(i + 1);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Finds the end offset of a truncated unclosed block: stops before the next blank line
/// (`\n\n` or `\r\n\r\n` or whitespace-only line) if plain prose follows, or consumes to `b.len()`.
fn truncated_block_end(b: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < b.len() {
        if b.get(i) == Some(&b'\n') {
            let mut j = i + 1;
            while matches!(b.get(j), Some(b' ' | b'\t' | b'\r')) {
                j += 1;
            }
            if b.get(j) == Some(&b'\n') {
                return i;
            }
        }
        i += 1;
    }
    b.len()
}

/// Parses a JSON tool-call payload with `js_json::parse` and reads ONLY top-level `"name"`
/// (or `"function"."name"`), never scanning inside `"arguments"` so argument values cannot leak.
fn extract_json_tool_name(slice: &str) -> Option<String> {
    let trimmed = slice.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    let parsed = js_json::parse(trimmed).ok()?;
    let obj = match &parsed {
        JValue::Obj(_) => &parsed,
        JValue::Arr(items) => items.first()?,
        _ => return None,
    };
    let name = obj
        .get("name")
        .as_str()
        .or_else(|| obj.get("function").get("name").as_str())?;
    is_valid_tool_name(name).then(|| name.to_owned())
}

/// Extracts a tool name from `<function=name>`, `<function name="...">`, Gemma `call:name{`,
/// or top-level JSON `"name"` via `js_json::parse`.
fn extract_tool_name_from_inner(inner: &str) -> Option<String> {
    let b = inner.as_bytes();
    let s = skip_ws(b, 0);
    let rest = inner.get(s..)?;
    let rb = rest.as_bytes();

    // `<function=name...`
    if starts_with_ci(rb, b"<function=") {
        let name_start = b"<function=".len();
        let len = rb
            .get(name_start..)?
            .iter()
            .take(64)
            .take_while(|&&c| is_ident_byte(c))
            .count();
        if let Some(name) = rest
            .get(name_start..name_start + len)
            .filter(|n| is_valid_tool_name(n))
        {
            return Some(name.to_owned());
        }
    }
    // `<function name="...">`
    if starts_with_ci(rb, b"<function") && matches!(rb.get(b"<function".len()), Some(b' ' | b'\t'))
    {
        let mut k = skip_hspace(rb, b"<function".len());
        if starts_with_ci(rb.get(k..).unwrap_or_default(), b"name=") {
            k += b"name=".len();
            let quote = rb.get(k).copied().filter(|&q| q == b'"' || q == b'\'');
            if quote.is_some() {
                k += 1;
            }
            let len = rb
                .get(k..)?
                .iter()
                .take(64)
                .take_while(|&&c| is_ident_byte(c))
                .count();
            if let Some(name) = rest.get(k..k + len).filter(|n| is_valid_tool_name(n)) {
                return Some(name.to_owned());
            }
        }
    }
    // Gemma 4: `call:name{...}`
    if let Some(after_call) = rest.strip_prefix("call:") {
        let len = after_call
            .as_bytes()
            .iter()
            .take(64)
            .take_while(|&&c| is_ident_byte(c))
            .count();
        if let Some(name) = after_call.get(..len).filter(|n| is_valid_tool_name(n)) {
            return Some(name.to_owned());
        }
    }
    // JSON object / array (only top-level `"name"`, never `"arguments"`)
    if matches!(rb.first(), Some(b'{' | b'[')) {
        if let Some(end) = find_json_end(rb, 0) {
            if let Some(name) = rest.get(..end).and_then(extract_json_tool_name) {
                return Some(name);
            }
        }
    }
    // Python-tag style: `func_name(...)`
    let ident_len = rb
        .iter()
        .take(64)
        .take_while(|&&c| is_ident_byte(c))
        .count();
    if ident_len > 0 && rb.get(ident_len) == Some(&b'(') {
        if let Some(name) = rest.get(..ident_len).filter(|n| is_valid_tool_name(n)) {
            return Some(name.to_owned());
        }
    }
    None
}

enum MarkupReplacement {
    ToolCall(Option<String>),
    ToolResult,
}

fn known_export_markers() -> Vec<String> {
    [
        "<tool_call>",
        "<|tool_call>",
        "<|tool_call|>",
        "<function_call>",
        "[TOOL_CALLS]",
        "<|python_tag|>",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Checks whether a CommonMark inline backtick run of length `run` starting at `open_start`
/// has a matching closing run of exact length `run` before a blank line (LF or CRLF) or EOF.
/// Uses `no_close_before` to stay strictly linear O(n) even on adversarial unmatched backticks.
fn find_inline_code_close(
    b: &[u8],
    open_start: usize,
    run: usize,
    no_close_before: &mut HashMap<usize, usize>,
) -> Option<usize> {
    let search_start = open_start + run;
    if no_close_before
        .get(&run)
        .is_some_and(|&until| open_start < until)
    {
        return None;
    }
    let mut i = search_start;
    let mut blank_line_check = false;
    while let Some(&ch) = b.get(i) {
        if ch == b'\n' {
            if blank_line_check {
                no_close_before.insert(run, i);
                return None;
            }
            blank_line_check = true;
            i += 1;
            continue;
        }
        if ch == b'\r' {
            i += 1;
            continue;
        }
        if blank_line_check && (ch == b' ' || ch == b'\t') {
            i += 1;
            continue;
        }
        blank_line_check = false;
        if ch == b'`' {
            let close_run = b
                .get(i..)
                .map_or(0, |s| s.iter().take_while(|&&c| c == b'`').count());
            if close_run == run {
                return Some(i + close_run);
            }
            i += close_run;
            continue;
        }
        i += 1;
    }
    no_close_before.insert(run, b.len());
    None
}

/// Matches a raw internal tool-call or echoed tool-result markup block starting at byte offset `i`
/// in `text`, distinguishing real call markup from prose mentions (reusing `chat_template_caps::markup`).
/// True when the interior of a closed `<tool_call>` / `<|tool_call|>` / `<function_call>` /
/// `<|tool_call>` pair contains actual structured tool-call syntax rather than prose mentioning
/// the tags (e.g. "Models wrap calls in <tool_call> tags... close with </tool_call>.").
fn closed_pair_is_call(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    let tb = trimmed.as_bytes();
    if starts_with_ci(tb, b"<function=")
        || starts_with_ci(tb, b"<function ")
        || starts_with_ci(tb, b"<parameter")
        || starts_with_ci(tb, b"<invoke")
        || starts_with_ci(tb, b"call:")
    {
        return true;
    }
    if matches!(tb.first(), Some(b'{' | b'[')) {
        return extract_json_tool_name(trimmed).is_some() || find_json_end(tb, 0).is_some();
    }
    false
}

/// True when the interior of a closed `<|python_tag|>...` pair contains call syntax (`{...}`,
/// `[...]`, or `func_name(...)`) rather than prose.
fn closed_python_tag_is_call(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    let tb = trimmed.as_bytes();
    if matches!(tb.first(), Some(b'{' | b'[')) {
        return true;
    }
    let ident_len = tb
        .iter()
        .take(64)
        .take_while(|&&c| is_ident_byte(c))
        .count();
    ident_len > 0 && tb.get(ident_len) == Some(&b'(')
}

/// True when the interior of a closed `<tool_response>` / `[TOOL_RESULTS]` pair holds structured
/// tool output (JSON `{`/`[` or XML `<`) rather than prose mentioning the tags.
fn closed_pair_is_result(inner: &str) -> bool {
    let trimmed = inner.trim();
    matches!(trimmed.as_bytes().first(), Some(b'{' | b'[' | b'<'))
}

/// True when the interior of a closed `<function=x>...</function>` or `<function name="x">...</function>`
/// pair is a real tool call (empty body, `<parameter`, `<arg`, or JSON `{`/`[`), not prose.
fn closed_function_pair_is_call(block: &str) -> bool {
    let b = block.as_bytes();
    let line_end = line_end_offset(b, 0);
    let Some(gt) = b
        .get(..line_end)
        .and_then(|s| s.iter().position(|&c| c == b'>'))
    else {
        return false;
    };
    let inner = block.get(gt + 1..).unwrap_or_default().trim();
    if inner.is_empty() {
        return true;
    }
    let ib = inner.as_bytes();
    starts_with_ci(ib, b"<parameter")
        || starts_with_ci(ib, b"<arg")
        || matches!(ib.first(), Some(b'{' | b'['))
}

fn match_raw_tool_markup(
    text: &str,
    i: usize,
    markers: &[String],
) -> Option<(usize, MarkupReplacement)> {
    let b = text.as_bytes();
    let rest_b = b.get(i..)?;
    let rest = text.get(i..)?;

    // 1. Echoed raw tool-result blocks (`<tool_response>...</tool_response>`, `[TOOL_RESULTS]...[/TOOL_RESULTS]`).
    if starts_with_ci(rest_b, b"<tool_response>") {
        let inner_start = i + b"<tool_response>".len();
        if let Some(close) = find_closing_outside_fence(b, inner_start, b"</tool_response>") {
            let inner = text.get(inner_start..close).unwrap_or_default();
            if closed_pair_is_result(inner) {
                return Some((
                    close + b"</tool_response>".len(),
                    MarkupReplacement::ToolResult,
                ));
            }
            return None;
        }
        let s = skip_ws(b, inner_start);
        if s == b.len() || matches!(b.get(s), Some(b'{' | b'[' | b'<')) {
            let end = b
                .get(s)
                .filter(|&&c| c == b'{' || c == b'[')
                .and_then(|_| find_json_end(b, s))
                .unwrap_or_else(|| truncated_block_end(b, inner_start));
            return Some((end, MarkupReplacement::ToolResult));
        }
        return None;
    }
    if starts_with_ci(rest_b, b"[TOOL_RESULTS]") {
        let inner_start = i + b"[TOOL_RESULTS]".len();
        if let Some(close) = find_closing_outside_fence(b, inner_start, b"[/TOOL_RESULTS]") {
            let inner = text.get(inner_start..close).unwrap_or_default();
            if closed_pair_is_result(inner) {
                return Some((
                    close + b"[/TOOL_RESULTS]".len(),
                    MarkupReplacement::ToolResult,
                ));
            }
            return None;
        }
        let s = skip_hspace(b, inner_start);
        if matches!(b.get(s), Some(b'{' | b'[')) {
            let end = find_json_end(b, s).unwrap_or_else(|| truncated_block_end(b, inner_start));
            return Some((end, MarkupReplacement::ToolResult));
        }
        if skip_ws(b, inner_start) == b.len() {
            return Some((b.len(), MarkupReplacement::ToolResult));
        }
        return None;
    }

    // 2. Paired XML / token delimiters: `<tool_call>`, `<|tool_call>`, `<|tool_call|>`, `<function_call>`.
    let paired: [(&[u8], &[u8]); 4] = [
        (b"<tool_call>", b"</tool_call>"),
        (b"<|tool_call>", b"<tool_call|>"),
        (b"<|tool_call|>", b"<|/tool_call|>"),
        (b"<function_call>", b"</function_call>"),
    ];
    for (open, close_tag) in paired {
        if starts_with_ci(rest_b, open) {
            let inner_start = i + open.len();
            if let Some(close) = find_closing_outside_fence(b, inner_start, close_tag) {
                let end = close + close_tag.len();
                let inner = text.get(inner_start..close).unwrap_or_default();
                if closed_pair_is_call(inner) {
                    return Some((
                        end,
                        MarkupReplacement::ToolCall(extract_tool_name_from_inner(inner)),
                    ));
                }
                return None;
            }
            // Unclosed: require real call syntax via `chat_template_caps::markup::has_call`
            // (so prose like "Models emit <tool_call> tags when they call tools." is untouched).
            let after_ws = skip_ws(b, inner_start);
            let is_call =
                after_ws == b.len() || chat_template_caps::markup::has_call(rest, markers);
            if !is_call {
                return None;
            }
            let end = if matches!(b.get(after_ws), Some(b'{' | b'[')) {
                find_json_end(b, after_ws).unwrap_or_else(|| truncated_block_end(b, inner_start))
            } else {
                truncated_block_end(b, inner_start)
            };
            let inner = text.get(inner_start..end).unwrap_or_default();
            return Some((
                end,
                MarkupReplacement::ToolCall(extract_tool_name_from_inner(inner)),
            ));
        }
    }

    // 3. Truncated `<tool_call` cut before `>` at EOF.
    if starts_with_ci(rest_b, b"<tool_call") {
        let after = i + b"<tool_call".len();
        if skip_ws(b, after) == b.len() {
            return Some((b.len(), MarkupReplacement::ToolCall(None)));
        }
    }

    // 4. Llama 3.1/3.2 `<|python_tag|>...`.
    if starts_with_ci(rest_b, b"<|python_tag|>") {
        let inner_start = i + b"<|python_tag|>".len();
        for close_tag in [b"<|eom_id|>".as_slice(), b"<|eot_id|>".as_slice()] {
            if let Some(close) = find_closing_outside_fence(b, inner_start, close_tag) {
                let end = close + close_tag.len();
                let inner = text.get(inner_start..close).unwrap_or_default();
                if closed_python_tag_is_call(inner) {
                    return Some((
                        end,
                        MarkupReplacement::ToolCall(extract_tool_name_from_inner(inner)),
                    ));
                }
                return None;
            }
        }
        let after_ws = skip_ws(b, inner_start);
        if after_ws == b.len() || chat_template_caps::markup::has_call(rest, markers) {
            let end = if matches!(b.get(after_ws), Some(b'{' | b'[')) {
                find_json_end(b, after_ws).unwrap_or_else(|| truncated_block_end(b, inner_start))
            } else {
                truncated_block_end(b, inner_start)
            };
            let inner = text.get(inner_start..end).unwrap_or_default();
            return Some((
                end,
                MarkupReplacement::ToolCall(extract_tool_name_from_inner(inner)),
            ));
        }
        return None;
    }

    // 5. `<function=name>...` and `<function name="...">...`.
    let is_fn_eq = starts_with_ci(rest_b, b"<function=")
        && rest_b
            .get(b"<function=".len())
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_');
    let is_fn_attr = starts_with_ci(rest_b, b"<function")
        && matches!(rest_b.get(b"<function".len()), Some(b' ' | b'\t'))
        && starts_with_ci(
            rest_b
                .get(skip_hspace(rest_b, b"<function".len())..)
                .unwrap_or_default(),
            b"name=",
        );
    if is_fn_eq || is_fn_attr {
        if let Some(close) = find_closing_outside_fence(b, i + 9, b"</function>") {
            let block = text.get(i..close).unwrap_or_default();
            if closed_function_pair_is_call(block) {
                return Some((
                    close + b"</function>".len(),
                    MarkupReplacement::ToolCall(extract_tool_name_from_inner(block)),
                ));
            }
            return None;
        }
        let line_end = line_end_offset(b, i);
        let gt_rel = b
            .get(i..line_end)
            .and_then(|s| s.iter().position(|&c| c == b'>'));
        match gt_rel {
            None => {
                // Truncated mid-opening-tag (e.g. `<function=tavily_s` at EOF).
                if is_fn_eq {
                    let ns = i + b"<function=".len();
                    let name_len = b
                        .get(ns..line_end)
                        .unwrap_or_default()
                        .iter()
                        .take_while(|&&c| is_ident_byte(c))
                        .count();
                    if skip_ws(b, ns + name_len) == b.len() {
                        let block = text.get(i..).unwrap_or_default();
                        return Some((
                            b.len(),
                            MarkupReplacement::ToolCall(extract_tool_name_from_inner(block)),
                        ));
                    }
                }
                return None;
            }
            Some(rel) => {
                let after_gt = i + rel + 1;
                let s = skip_ws(b, after_gt);
                // Only treat unclosed `<function=foo>` as a truncated call when followed by
                // `<parameter`, JSON `{`, or EOF (never inline prose like "Write <function=foo> in your prompt.").
                let looks_like_truncated_call = s == b.len()
                    || starts_with_ci(b.get(s..).unwrap_or_default(), b"<parameter")
                    || b.get(s) == Some(&b'{');
                if !looks_like_truncated_call {
                    return None;
                }
                let end = if b.get(s) == Some(&b'{') {
                    find_json_end(b, s).unwrap_or_else(|| truncated_block_end(b, after_gt))
                } else {
                    truncated_block_end(b, after_gt)
                };
                let block = text.get(i..end).unwrap_or_default();
                return Some((
                    end,
                    MarkupReplacement::ToolCall(extract_tool_name_from_inner(block)),
                ));
            }
        }
    }

    // 6. `[TOOL_CALLS]` (line-start OR mid-line):
    //    - `[TOOL_CALLS] [{...}]` or `[TOOL_CALLS] {...}` (same line only — never skips `\n` into Markdown `[link](url)`)
    //    - Mistral/Devstral `[TOOL_CALLS] name[ARGS]{...}`
    //    - Truncated trailing `[TOOL_CALLS]` at EOF
    if starts_with_ci(rest_b, b"[TOOL_CALLS]") {
        let after_tag = i + b"[TOOL_CALLS]".len();
        let s = skip_hspace(b, after_tag);
        if skip_ws(b, after_tag) == b.len() {
            return Some((b.len(), MarkupReplacement::ToolCall(None)));
        }
        if matches!(b.get(s), Some(b'[' | b'{')) {
            if b.get(s) == Some(&b'[') {
                let inner_s = skip_ws(b, s + 1);
                if let Some(&inner_b) = b.get(inner_s) {
                    if !matches!(inner_b, b'{' | b']' | b'"') {
                        return None;
                    }
                }
            }
            let end = find_json_end(b, s).unwrap_or_else(|| truncated_block_end(b, s));
            let payload = text.get(s..end).unwrap_or_default();
            return Some((
                end,
                MarkupReplacement::ToolCall(extract_json_tool_name(payload)),
            ));
        }
        let ident_len = b
            .get(s..)
            .unwrap_or_default()
            .iter()
            .take(64)
            .take_while(|&&c| is_ident_byte(c))
            .count();
        if ident_len > 0 {
            let after_ident = s + ident_len;
            if starts_with_ci(b.get(after_ident..).unwrap_or_default(), b"[ARGS]") {
                let name = text
                    .get(s..after_ident)
                    .filter(|n| is_valid_tool_name(n))
                    .map(str::to_owned);
                let args_start = skip_hspace(b, after_ident + b"[ARGS]".len());
                let end = if matches!(b.get(args_start), Some(b'{' | b'[')) {
                    find_json_end(b, args_start)
                        .unwrap_or_else(|| truncated_block_end(b, args_start))
                } else {
                    truncated_block_end(b, args_start)
                };
                return Some((end, MarkupReplacement::ToolCall(name)));
            }
        }
    }

    None
}

/// #4108: strips raw internal tool-call and echoed tool-result markup from exported assistant
/// replies and renders each as a neutral Markdown line, preserving CommonMark fenced code blocks,
/// 4-space indented code blocks, inline code spans, and legitimate prose mentions.
fn sanitize_assistant_tool_markup(text: &str) -> Result<Cow<'_, str>, Error> {
    let b = text.as_bytes();
    if !b.contains(&b'<') && !b.contains(&b'[') {
        return Ok(Cow::Borrowed(text));
    }
    let markers = known_export_markers();
    let mut out: Option<Buffer> = None;
    let mut last = 0usize;
    let mut i = 0usize;
    let mut mid_line = false;
    let mut prev_blank = true;
    let mut in_indented_code = false;
    let mut fence: Option<(u8, usize)> = None;
    let mut no_close_before: HashMap<usize, usize> = HashMap::new();

    while let Some(&c) = b.get(i) {
        if !mid_line {
            let line_end = line_end_offset(b, i);
            let line = b.get(i..line_end).unwrap_or_default();
            let line_no_cr = line.strip_suffix(b"\r").unwrap_or(line);
            let is_blank_line = line_no_cr.iter().all(|&x| x == b' ' || x == b'\t');

            if let Some((f, run, only_ws, fe)) = parse_fence_line(b, i) {
                if !in_indented_code {
                    match fence {
                        None => {
                            fence = Some((f, run));
                            prev_blank = false;
                            i = fe;
                            mid_line = true;
                            continue;
                        }
                        Some((open, len)) if open == f && run >= len && only_ws => {
                            fence = None;
                            prev_blank = false;
                            i = fe;
                            mid_line = true;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            if fence.is_none() {
                if is_blank_line {
                    prev_blank = true;
                    no_close_before.clear();
                    i = line_end;
                    mid_line = true;
                    continue;
                }
                let leading_spaces = line_no_cr.iter().take_while(|&&x| x == b' ').count();
                let is_indented = leading_spaces >= 4 || line_no_cr.first() == Some(&b'\t');
                if is_indented && (prev_blank || in_indented_code) {
                    in_indented_code = true;
                    prev_blank = false;
                    i = line_end;
                    mid_line = true;
                    continue;
                }
                in_indented_code = false;
                prev_blank = false;
            }
            mid_line = true;
        }
        if c == b'\n' {
            mid_line = false;
            i += 1;
            continue;
        }
        if fence.is_some() {
            i += 1;
            continue;
        }
        if c == b'`' {
            let run = b
                .get(i..)
                .map_or(0, |s| s.iter().take_while(|&&x| x == b'`').count());
            if let Some(close_end) = find_inline_code_close(b, i, run, &mut no_close_before) {
                i = close_end;
            } else {
                // CommonMark §6.1: unmatched backticks are literal characters, not an unclosed span.
                i += run;
            }
            continue;
        }
        if c == b'<' || c == b'[' {
            if let Some((end, replacement)) = match_raw_tool_markup(text, i, &markers) {
                let buf = out.get_or_insert_with(Buffer::new);
                if let Some(before) = text.get(last..i) {
                    buf.push(before)?;
                }
                let line_start = buf.0.rfind('\n').map_or(0, |p| p + 1);
                let tail_line = &buf.0[line_start..];
                let quote_prefix = if !tail_line.is_empty()
                    && tail_line.bytes().all(|x| matches!(x, b'>' | b' ' | b'\t'))
                    && tail_line.contains('>')
                {
                    let prefix = tail_line.trim_end_matches([' ', '\t']).to_owned();
                    buf.0.truncate(line_start);
                    Some(prefix)
                } else {
                    None
                };
                if quote_prefix.is_none() {
                    let trimmed_len = buf.0.trim_end_matches(is_space).len();
                    buf.0.truncate(trimmed_len);
                    if !buf.0.is_empty() {
                        buf.push("\n\n")?;
                    }
                } else if let Some(ref qp) = quote_prefix {
                    buf.push(qp)?;
                    buf.push(" ")?;
                }
                match replacement {
                    MarkupReplacement::ToolCall(Some(tool)) => {
                        buf.push("_(Tool call: `")?;
                        buf.push(&tool)?;
                        buf.push("`)_")?;
                    }
                    MarkupReplacement::ToolCall(None) => {
                        buf.push("_(Tool call)_")?;
                    }
                    MarkupReplacement::ToolResult => {
                        buf.push("_(Tool result)_")?;
                    }
                }
                let mut next = end;
                while matches!(b.get(next), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                    next += 1;
                }
                if next < b.len() {
                    buf.push(if quote_prefix.is_some() { "\n" } else { "\n\n" })?;
                }
                last = next;
                i = next;
                mid_line = false;
                prev_blank = true;
                in_indented_code = false;
                no_close_before.clear();
                continue;
            }
        }
        i += 1;
    }

    match out {
        None => Ok(Cow::Borrowed(text)),
        Some(mut buf) => {
            if let Some(tail) = text.get(last..) {
                buf.push(tail)?;
            }
            Ok(Cow::Owned(buf.0))
        }
    }
}

fn write(
    chat: &JValue,
    history: &JValue,
    date: impl Fn(&JValue) -> Result<String, Error>,
) -> Result<String, Error> {
    let mut out = Buffer::new();
    let mut scratch = Buffer::new();
    write_head(chat, date, &mut out)?;
    match history {
        JValue::Arr(items) => {
            for message in items {
                write_message(message, &mut out, &mut scratch)?;
            }
        }
        JValue::Str(_) => {} // String's iterable characters never have user/assistant role.
        _ => return Err(Error::Type),
    }
    Ok(out.0)
}

fn write_head(
    chat: &JValue,
    date: impl Fn(&JValue) -> Result<String, Error>,
    out: &mut Buffer,
) -> Result<(), Error> {
    if chat.is_nullish() {
        return Err(Error::Type);
    }
    out.push("# ")?;
    let title = chat.get("title");
    if title.truthy() {
        coerce(title, out)?;
    } else {
        out.push("Untitled chat")?;
    }
    out.push("\n")?;
    let updated = chat.get("updatedAt");
    if updated.truthy() {
        out.push("\n_Last updated ")?;
        out.push(&date(updated)?)?;
        out.push("_\n")?;
    }
    Ok(())
}

fn write_message(message: &JValue, out: &mut Buffer, scratch: &mut Buffer) -> Result<(), Error> {
    if message.is_nullish() {
        return Err(Error::Type);
    }
    let role = message.get("role").as_str();
    if role != Some("user") && role != Some("assistant") {
        return Ok(());
    }
    out.push(if role == Some("user") {
        "\n## You\n\n"
    } else {
        "\n## Assistant\n\n"
    })?;
    scratch.clear();
    let content = message.get("content");
    if content.truthy() {
        coerce(content, scratch)?;
    }
    let sanitized = if role == Some("assistant") {
        sanitize_assistant_tool_markup(&scratch.0)?
    } else {
        Cow::Borrowed(scratch.0.as_str())
    };
    let trimmed = sanitized.trim_matches(is_space);
    // sbstndalton/noevia#2116: an assistant turn with a non-empty `failure` string is a reply that failed, not an
    // answer. core's chatMarkdown (chat-export.cjs) says the same words.
    let failed = role == Some("assistant")
        && message
            .get("failure")
            .as_str()
            .is_some_and(|f| !f.trim_matches(is_space).is_empty());
    if failed {
        if trimmed.is_empty() {
            out.push("_(The reply failed; no answer was written.)_")?;
        } else {
            out.push(trimmed)?;
            out.push("\n\n_(The reply failed before it finished.)_")?;
        }
    } else if role == Some("assistant") && message.get("stopped") == &JValue::Bool(true) {
        // sbstndalton/noevia#4714: a reply that Stop cut off says so too.
        if trimmed.is_empty() {
            out.push("_(The reply was stopped; no answer was written.)_")?;
        } else {
            out.push(trimmed)?;
            out.push("\n\n_(The reply was stopped before it finished.)_")?;
        }
    } else {
        out.push(if trimmed.is_empty() {
            "_(no text)_"
        } else {
            trimmed
        })?;
    }
    out.push("\n")?;
    let tools = message.get("toolCalls");
    if tools.truthy() {
        let JValue::Arr(items) = tools else {
            return Err(Error::Type);
        };
        scratch.clear();
        let mut any = false;
        for tool in items {
            if !tool.truthy() {
                continue;
            }
            let name = tool.get("name");
            if !name.truthy() {
                continue;
            }
            if any {
                scratch.push(", ")?;
            }
            coerce(name, scratch)?;
            any = true;
        }
        if any {
            out.push("\n_Tools used: ")?;
            out.push(&scratch.0)?;
            out.push("_\n")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_output_does_not_reserve_the_maximum() -> Result<(), Error> {
        let mut out = Buffer::new();
        out.push("tiny")?;
        assert!(out.0.capacity() < MAX_RENDER_BYTES);
        for _ in 0..1000 {
            out.push("abc")?;
        }
        assert!(out.0.capacity() >= out.0.len());
        assert!(out.0.capacity() <= out.0.len() * 2 + 64);
        Ok(())
    }
    fn obj(items: Vec<(&str, JValue)>) -> JValue {
        JValue::Obj(items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }
    fn user(content: &str) -> JValue {
        obj(vec![
            ("role", JValue::Str("user".into())),
            ("content", JValue::Str(content.into())),
        ])
    }
    #[test]
    fn node_render_ignores_deep_unused_fields() -> Result<(), Error> {
        let mut deep = JValue::Null;
        for _ in 0..(MAX_DEPTH + 8) {
            deep = obj(vec![("x", deep)]);
        }
        let chat = obj(vec![
            ("title", JValue::Str("T".into())),
            ("meta", deep.clone()),
        ]);
        let mut message = user("needle");
        if let JValue::Obj(items) = &mut message {
            items.push(("meta".into(), deep));
        }
        let history = JValue::Arr(vec![message]);
        assert_eq!(render(&chat, &history), Err(Error::Limit));
        assert_eq!(
            render_as_node(&chat, &history)?,
            "# T\n\n## You\n\nneedle\n"
        );
        Ok(())
    }
    #[test]
    fn node_render_writes_every_date_node_does() -> Result<(), Error> {
        let history = JValue::Arr(vec![]);
        let at = |v: JValue| {
            render_as_node(
                &obj(vec![("title", JValue::Str("T".into())), ("updatedAt", v)]),
                &history,
            )
        };
        assert_eq!(
            at(JValue::Num(253_402_300_800_000.0))?,
            "# T\n\n_Last updated +010000-01-01T00:00:00.000Z_\n"
        );
        assert_eq!(
            at(JValue::Str("2026-01-01".into()))?,
            "# T\n\n_Last updated 2026-01-01T00:00:00.000Z_\n"
        );
        assert_eq!(at(JValue::Num(8.64e15 + 1.0)), Err(Error::Date));
        assert_eq!(at(JValue::Str("soon".into())), Err(Error::Date));
        assert_eq!(
            at(obj(vec![("toString", JValue::Num(1.0))])),
            Err(Error::Type)
        );
        Ok(())
    }
    #[test]
    fn output_and_arithmetic_limits_refuse() -> Result<(), Error> {
        let mut out = Buffer::new();
        out.push(&"x".repeat(MAX_RENDER_BYTES))?;
        assert_eq!(out.push("x"), Err(Error::Limit));
        let mut budget = Budget {
            nodes: usize::MAX,
            bytes: usize::MAX,
            most_bytes: MAX_INPUT_BYTES,
        };
        assert_eq!(budget.nodes(1), Err(Error::Limit));
        assert_eq!(budget.bytes(1), Err(Error::Limit));
        Ok(())
    }
    fn assistant(content: &str) -> JValue {
        obj(vec![
            ("role", JValue::Str("assistant".into())),
            ("content", JValue::Str(content.into())),
        ])
    }
    #[test]
    fn export_sanitizes_raw_tool_call_markup_into_neutral_lines_4108() -> Result<(), Error> {
        let chat = obj(vec![("title", JValue::Str("SQLite check".into()))]);

        // 1. Exact #4108 truncated <tool_call><function=tavily_s... repro
        let truncated = JValue::Arr(vec![
            user("Search for SQLite"),
            assistant("<tool_call>\n<function=tavily_s"),
        ]);
        let md = render_as_node(&chat, &truncated)?;
        assert!(!md.contains("<tool_call>"), "raw tag leaked: {md}");
        assert!(!md.contains("<function="), "raw function tag leaked: {md}");
        assert!(
            md.contains("## Assistant\n\n_(Tool call: `tavily_s`)_\n"),
            "expected neutral tool-call line: {md}"
        );

        // 2. Complete XML block + prose around it
        let full = JValue::Arr(vec![assistant(
            "Checking now.\n<tool_call>\n<function=tavily_search>\n<parameter=query>sqlite</parameter>\n</function>\n</tool_call>\nDone.",
        )]);
        let md_full = render(&chat, &full)?;
        assert!(!md_full.contains("<tool_call>") && !md_full.contains("<parameter="));
        assert!(
            md_full.contains("Checking now.\n\n_(Tool call: `tavily_search`)_\n\nDone."),
            "prose around raw tool call must stay clean: {md_full}"
        );

        // 3. JSON tool-call payload inside <tool_call> — top-level "name" wins over nested arguments.name
        let nested_name = JValue::Arr(vec![assistant(
            "<tool_call>{\"arguments\": {\"name\": \"Sebastians_Diary\"}, \"name\": \"diary_search\"}</tool_call>",
        )]);
        let md_nested = render_as_node(&chat, &nested_name)?;
        assert!(
            md_nested.contains("_(Tool call: `diary_search`)_"),
            "{md_nested}"
        );
        assert!(
            !md_nested.contains("Sebastians_Diary"),
            "argument value leaked as tool name: {md_nested}"
        );

        // 4. HIGH 1: prose mentions without closing tags MUST NOT truncate the rest of the answer
        let prose_tc =
            "Models emit <tool_call> tags when they call tools.\n\nHere is the rest of the answer.";
        let md_prose_tc = render_as_node(&chat, &JValue::Arr(vec![assistant(prose_tc)]))?;
        assert!(
            md_prose_tc.contains(prose_tc),
            "prose <tool_call> truncated: {md_prose_tc}"
        );

        let prose_fn = "Write <function=foo> in your prompt.\n\nSecond paragraph.";
        let md_prose_fn = render_as_node(&chat, &JValue::Arr(vec![assistant(prose_fn)]))?;
        assert!(
            md_prose_fn.contains(prose_fn),
            "prose <function=foo> truncated: {md_prose_fn}"
        );

        // [TOOL_CALLS] followed by prose must preserve the final answer
        let tc_then_prose =
            "[TOOL_CALLS] [{\"name\":\"web_search\",\"arguments\":{}}]\n\nFinal answer: SQLite is a library.";
        let md_tc_prose = render_as_node(&chat, &JValue::Arr(vec![assistant(tc_then_prose)]))?;
        assert!(
            md_tc_prose.contains("_(Tool call: `web_search`)_"),
            "{md_tc_prose}"
        );
        assert!(
            md_tc_prose.contains("Final answer: SQLite is a library."),
            "final answer erased: {md_tc_prose}"
        );
        assert!(!md_tc_prose.contains("[TOOL_CALLS]"), "{md_tc_prose}");

        // [TOOL_CALLS] followed by newline + Markdown link must NOT falsely truncate
        let tc_link = "[TOOL_CALLS]\n[link](https://example.com)";
        let md_tc_link = render_as_node(&chat, &JValue::Arr(vec![assistant(tc_link)]))?;
        assert!(
            md_tc_link.contains("[link](https://example.com)"),
            "markdown link truncated: {md_tc_link}"
        );

        // Closing tag inside a later fenced code block must NOT swallow prose + fence
        let fence_close = "The <tool_call> tag opens a call.\n```xml\n</tool_call>\n```\nAfter";
        let md_fence_close = render_as_node(&chat, &JValue::Arr(vec![assistant(fence_close)]))?;
        assert!(
            md_fence_close.contains(fence_close),
            "fence corrupted: {md_fence_close}"
        );

        // 5. HIGH 2: unmatched inline backtick (single LF and CRLF blank line) must NOT disable sanitization
        let stray_bt =
            "Use `foo\n<tool_call>{\"name\":\"diary_search\",\"arguments\":{\"query\":\"private\"}}</tool_call>";
        let md_stray = render_as_node(&chat, &JValue::Arr(vec![assistant(stray_bt)]))?;
        assert!(
            !md_stray.contains("private"),
            "stray backtick leaked private args: {md_stray}"
        );
        assert!(
            md_stray.contains("_(Tool call: `diary_search`)_"),
            "{md_stray}"
        );

        let crlf_bt =
            "Use `foo\r\n\r\n<tool_call>{\"name\":\"diary_search\",\"arguments\":{\"query\":\"secret\"}}</tool_call>";
        let md_crlf = render_as_node(&chat, &JValue::Arr(vec![assistant(crlf_bt)]))?;
        assert!(
            !md_crlf.contains("secret"),
            "CRLF stray backtick leaked secret: {md_crlf}"
        );
        assert!(
            md_crlf.contains("_(Tool call: `diary_search`)_"),
            "{md_crlf}"
        );

        // 6. HIGH 3: Gemma 4, Mistral/Devstral, Llama python_tag, XML attrs, truncated tags, echoed tool results
        let gemma = "<|tool_call>call:diary_search{query:<|\"|>private<|\"|>}<tool_call|>";
        let md_gemma = render_as_node(&chat, &JValue::Arr(vec![assistant(gemma)]))?;
        assert!(
            md_gemma.contains("_(Tool call: `diary_search`)_"),
            "{md_gemma}"
        );
        assert!(!md_gemma.contains("private"), "{md_gemma}");

        let mistral = "Checking [TOOL_CALLS] web_search[ARGS]{\"q\":\"rust\"}\n\nResult summary.";
        let md_mistral = render_as_node(&chat, &JValue::Arr(vec![assistant(mistral)]))?;
        assert!(
            md_mistral.contains("_(Tool call: `web_search`)_"),
            "{md_mistral}"
        );
        assert!(md_mistral.contains("Result summary."), "{md_mistral}");
        assert!(!md_mistral.contains("[ARGS]"), "{md_mistral}");

        let trailing_tc = "Working...\n[TOOL_CALLS]";
        let md_trailing = render_as_node(&chat, &JValue::Arr(vec![assistant(trailing_tc)]))?;
        assert!(
            md_trailing.contains("_(Tool call)_") && !md_trailing.contains("[TOOL_CALLS]"),
            "{md_trailing}"
        );

        let trunc_open = "Wait <tool_call";
        let md_trunc_open = render_as_node(&chat, &JValue::Arr(vec![assistant(trunc_open)]))?;
        assert!(
            md_trunc_open.contains("_(Tool call)_") && !md_trunc_open.contains("<tool_call"),
            "{md_trunc_open}"
        );

        let llama = "<|python_tag|>web_search(query=\"sqlite\")<|eom_id|>";
        let md_llama = render_as_node(&chat, &JValue::Arr(vec![assistant(llama)]))?;
        assert!(
            md_llama.contains("_(Tool call: `web_search`)_") && !md_llama.contains("python_tag"),
            "{md_llama}"
        );

        let fn_attr = "<function name=\"read_file\">{\"path\":\"a.txt\"}</function>";
        let md_fn_attr = render_as_node(&chat, &JValue::Arr(vec![assistant(fn_attr)]))?;
        assert!(
            md_fn_attr.contains("_(Tool call: `read_file`)_") && !md_fn_attr.contains("a.txt"),
            "{md_fn_attr}"
        );

        let tool_resp = "Hi\n<tool_response>{\"diary\":\"private entry\"}</tool_response>\nBye";
        let md_resp = render_as_node(&chat, &JValue::Arr(vec![assistant(tool_resp)]))?;
        assert!(
            md_resp.contains("_(Tool result)_") && !md_resp.contains("private entry"),
            "{md_resp}"
        );

        let tool_res_br = "[TOOL_RESULTS] [{\"content\":\"secret\"}] [/TOOL_RESULTS]\nDone";
        let md_res_br = render_as_node(&chat, &JValue::Arr(vec![assistant(tool_res_br)]))?;
        assert!(
            md_res_br.contains("_(Tool result)_")
                && !md_res_br.contains("secret")
                && md_res_br.contains("Done"),
            "{md_res_br}"
        );

        // 7. MED 1: CommonMark fenced & indented code blocks
        let nested_fence_info =
            "```\n```xml\n<tool_call>{\"name\":\"keep\",\"arguments\":{}}</tool_call>\n```";
        let md_nfi = render_as_node(&chat, &JValue::Arr(vec![assistant(nested_fence_info)]))?;
        assert!(
            md_nfi.contains("<tool_call>"),
            "closing fence with info string broke code block: {md_nfi}"
        );

        let inline_triple =
            "```code```\n<tool_call>{\"name\":\"web_search\",\"arguments\":{}}</tool_call>";
        let md_it = render_as_node(&chat, &JValue::Arr(vec![assistant(inline_triple)]))?;
        assert!(
            md_it.contains("```code```") && md_it.contains("_(Tool call: `web_search`)_"),
            "{md_it}"
        );

        let indented =
            "Example:\n\n    <tool_call>{\"name\":\"x\",\"arguments\":{}}</tool_call>\n\nDone.";
        let md_ind = render_as_node(&chat, &JValue::Arr(vec![assistant(indented)]))?;
        assert!(
            md_ind.contains("    <tool_call>"),
            "4-space indented code block stripped: {md_ind}"
        );

        // 8. LOW: underscore tool name wrapped in backticks + blockquote + user message untouched
        let underscore_name = "<function=_x_></function>";
        let md_us = render_as_node(&chat, &JValue::Arr(vec![assistant(underscore_name)]))?;
        assert!(md_us.contains("_(Tool call: `_x_`)_"), "{md_us}");

        let quoted =
            "> <tool_call>{\"name\":\"web_search\",\"arguments\":{}}</tool_call>\n> Next line";
        let md_q = render_as_node(&chat, &JValue::Arr(vec![assistant(quoted)]))?;
        assert!(
            md_q.contains("> _(Tool call: `web_search`)_\n> Next line"),
            "{md_q}"
        );

        let md_user = render_as_node(&chat, &JValue::Arr(vec![user("<tool_call><function=x>")]))?;
        assert!(md_user.contains("<tool_call><function=x>"), "{md_user}");

        // 10. L0 delta MED: closed paired tags in prose (multi-paragraph AND same-line without call syntax)
        // must be preserved verbatim so explaining tool-call syntax never wipes paragraphs.
        let multi_para_prose = concat!(
            "Models wrap calls in <tool_call> tags.\n\n",
            "Paragraph 2 explains arguments in detail.\n\n",
            "Paragraph 3 explains streaming.\n\n",
            "Finally, they close with </tool_call>."
        );
        let md_mp = render_as_node(&chat, &JValue::Arr(vec![assistant(multi_para_prose)]))?;
        assert!(
            md_mp.contains("Paragraph 2 explains arguments in detail.")
                && md_mp.contains("Paragraph 3 explains streaming.")
                && md_mp.contains("<tool_call>")
                && md_mp.contains("</tool_call>")
                && !md_mp.contains("_(Tool call"),
            "multi-paragraph prose mentioning <tool_call> and </tool_call> must stay verbatim: {md_mp}"
        );

        let same_line_prose = concat!(
            "Wrap calls in <tool_call> ... </tool_call> tags, ",
            "results in <tool_response> plain text </tool_response>, ",
            "and functions in <function=foo> body </function>."
        );
        let md_sl = render_as_node(&chat, &JValue::Arr(vec![assistant(same_line_prose)]))?;
        assert!(
            md_sl.contains("<tool_call> ... </tool_call>")
                && md_sl.contains("<tool_response> plain text </tool_response>")
                && md_sl.contains("<function=foo> body </function>")
                && !md_sl.contains("_(Tool call")
                && !md_sl.contains("_(Tool result"),
            "same-line prose pairs without call syntax must stay verbatim: {md_sl}"
        );

        Ok(())
    }
}
