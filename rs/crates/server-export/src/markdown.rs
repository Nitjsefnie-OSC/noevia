//! Actual core965 `chatMarkdown` policy for explicitly admitted plain-data values.
//! No parser, clock, filesystem, history ownership, or HTTP route lives here.
use chrono::{Datelike, NaiveDate, Timelike, Utc};
use js_json::JValue;
use std::borrow::Cow;
use std::collections::HashSet;

// Per chat (meta and history together). Sized for the export route (#1315), whose whole payload
// is bounded at 64 MiB and whose history files are read up to 12 MiB each (#1824, #1830).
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

struct Budget {
    nodes: usize,
    bytes: usize,
}
impl Budget {
    fn nodes(&mut self, n: usize) -> Result<(), Error> {
        self.nodes = self.nodes.checked_add(n).ok_or(Error::Limit)?;
        if self.nodes > MAX_NODES {
            return Err(Error::Limit);
        }
        Ok(())
    }
    fn bytes(&mut self, n: usize) -> Result<(), Error> {
        self.bytes = self.bytes.checked_add(n).ok_or(Error::Limit)?;
        if self.bytes > MAX_INPUT_BYTES {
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
    let mut budget = Budget { nodes: 2, bytes: 0 };
    preflight(chat, 0, &mut budget)?;
    preflight(history, 0, &mut budget)?;
    write(chat, history, |v| {
        std::str::from_utf8(&iso(v)?)
            .map(str::to_owned)
            .map_err(|_| Error::UnsupportedDate)
    })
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

/// Case-insensitive ASCII substring search returning the byte offset of the first match.
fn find_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

/// Extracts a safe tool/function name (`[A-Za-z0-9_.:-]`, up to 64 bytes) from a raw tool-call
/// markup block (e.g. `<function=tavily_search>` or `"name": "web_search"`).
fn extract_tool_name(block: &str) -> Option<&str> {
    const MAX_NAME: usize = 64;
    let b = block.as_bytes();
    if let Some(pos) = find_ci(b, b"<function=") {
        let start = pos + b"<function=".len();
        let rest = b.get(start..)?;
        let len = rest
            .iter()
            .take(MAX_NAME)
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
            .count();
        if len > 0 {
            return block.get(start..start + len);
        }
    }
    if let Some(pos) = find_ci(b, b"\"name\"") {
        let mut i = pos + b"\"name\"".len();
        while matches!(b.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            i += 1;
        }
        if b.get(i) == Some(&b':') {
            i += 1;
            while matches!(b.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                i += 1;
            }
            if b.get(i) == Some(&b'"') {
                let start = i + 1;
                let rest = b.get(start..)?;
                let len = rest
                    .iter()
                    .take(MAX_NAME)
                    .take_while(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':')
                    })
                    .count();
                if len > 0 {
                    return block.get(start..start + len);
                }
            }
        }
    }
    None
}

/// Matches a raw internal tool-call block starting at byte offset `i` in `text`, returning
/// `(end_offset, optional_tool_name)` when matched. Truncated blocks with no closing tag consume
/// through the end of `text` so partial internal markup never leaks into exported Markdown.
fn match_raw_tool_call(text: &str, i: usize, at_line_start: bool) -> Option<(usize, Option<&str>)> {
    let b = text.as_bytes();
    let rest = b.get(i..)?;
    if starts_with_ci(rest, b"<tool_call>") {
        let end =
            find_ci(rest, b"</tool_call>").map_or(b.len(), |rel| i + rel + b"</tool_call>".len());
        let block = text.get(i..end)?;
        return Some((end, extract_tool_name(block)));
    }
    if starts_with_ci(rest, b"<function=") {
        let after = rest.get(b"<function=".len()).copied();
        if after.is_some_and(|c| c.is_ascii_alphabetic() || c == b'_') {
            let end =
                find_ci(rest, b"</function>").map_or(b.len(), |rel| i + rel + b"</function>".len());
            let block = text.get(i..end)?;
            return Some((end, extract_tool_name(block)));
        }
    }
    if at_line_start && starts_with_ci(rest, b"[TOOL_CALLS]") {
        let after = rest.get(b"[TOOL_CALLS]".len()..).unwrap_or_default();
        let ws = after
            .iter()
            .take_while(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
            .count();
        if matches!(after.get(ws), Some(b'[' | b'{')) {
            let block = text.get(i..)?;
            return Some((b.len(), extract_tool_name(block)));
        }
    }
    None
}

/// #4108: strips raw internal tool-call markup (`<tool_call>...</tool_call>`,
/// `<function=...>...</function>`, `[TOOL_CALLS] [...]`, including truncated blocks) from
/// exported assistant replies and renders each as a neutral Markdown line, leaving fenced code
/// blocks and inline code spans intact.
fn sanitize_assistant_tool_markup(text: &str) -> Cow<'_, str> {
    let b = text.as_bytes();
    if !b.contains(&b'<') && !b.contains(&b'[') {
        return Cow::Borrowed(text);
    }
    let mut out: Option<String> = None;
    let mut last = 0usize;
    let mut i = 0usize;
    let mut mid_line = false;
    let mut line_text = false;
    let mut prev_newline = false;
    let mut fence: Option<(u8, usize)> = None;
    let mut inline: Option<usize> = None;

    while let Some(&c) = b.get(i) {
        if !mid_line {
            let mut j = i;
            while j < i + 3 && b.get(j) == Some(&b' ') {
                j += 1;
            }
            if let Some(&f) = b.get(j).filter(|f| **f == b'`' || **f == b'~') {
                let run = b.iter().skip(j).take_while(|x| **x == f).count();
                if run >= 3 {
                    match fence {
                        None if inline.is_none() => fence = Some((f, run)),
                        Some((open, len)) if open == f && run >= len => fence = None,
                        _ => {}
                    }
                    let line_end = b
                        .iter()
                        .skip(j + run)
                        .position(|x| *x == b'\n')
                        .map_or(b.len(), |p| j + run + p);
                    i = line_end;
                    mid_line = true;
                    line_text = true;
                    continue;
                }
            }
            mid_line = true;
        }
        if c == b'\n' {
            if prev_newline {
                inline = None;
            }
            prev_newline = true;
            mid_line = false;
            line_text = false;
            i += 1;
            continue;
        }
        prev_newline = false;
        if fence.is_some() {
            i += 1;
            continue;
        }
        if c == b'`' {
            let run = b.iter().skip(i).take_while(|x| **x == b'`').count();
            match inline {
                None => inline = Some(run),
                Some(open) if open == run => inline = None,
                _ => {}
            }
            i += run;
            line_text = true;
            continue;
        }
        if inline.is_none() && (c == b'<' || c == b'[') {
            if let Some((end, name)) = match_raw_tool_call(text, i, !line_text) {
                let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
                if let Some(before) = text.get(last..i) {
                    buf.push_str(before);
                }
                let trimmed_len = buf.trim_end_matches(is_space).len();
                buf.truncate(trimmed_len);
                if !buf.is_empty() {
                    buf.push_str("\n\n");
                }
                if let Some(tool) = name {
                    buf.push_str("_(Tool call: ");
                    buf.push_str(tool);
                    buf.push_str(")_");
                } else {
                    buf.push_str("_(Tool call)_");
                }
                let mut next = end;
                while matches!(b.get(next), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                    next += 1;
                }
                if next < b.len() {
                    buf.push_str("\n\n");
                }
                last = next;
                i = next;
                mid_line = false;
                line_text = false;
                prev_newline = false;
                continue;
            }
        }
        if c != b' ' && c != b'\t' {
            line_text = true;
        }
        i += 1;
    }

    match out {
        None => Cow::Borrowed(text),
        Some(mut buf) => {
            if let Some(tail) = text.get(last..) {
                buf.push_str(tail);
            }
            Cow::Owned(buf)
        }
    }
}

fn write(
    chat: &JValue,
    history: &JValue,
    date: impl Fn(&JValue) -> Result<String, Error>,
) -> Result<String, Error> {
    if chat.is_nullish() {
        return Err(Error::Type);
    }
    let mut out = Buffer::new();
    let mut scratch = Buffer::new();
    out.push("# ")?;
    let title = chat.get("title");
    if title.truthy() {
        coerce(title, &mut out)?;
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
    let messages = match history {
        JValue::Arr(items) => Some(items),
        JValue::Str(_) => None, // String's iterable characters never have user/assistant role.
        _ => return Err(Error::Type),
    };
    if let Some(messages) = messages {
        for message in messages {
            if message.is_nullish() {
                return Err(Error::Type);
            }
            let role = message.get("role").as_str();
            if role != Some("user") && role != Some("assistant") {
                continue;
            }
            out.push(if role == Some("user") {
                "\n## You\n\n"
            } else {
                "\n## Assistant\n\n"
            })?;
            scratch.clear();
            let content = message.get("content");
            if content.truthy() {
                coerce(content, &mut scratch)?;
            }
            let sanitized = if role == Some("assistant") {
                sanitize_assistant_tool_markup(&scratch.0)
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
                    coerce(name, &mut scratch)?;
                    any = true;
                }
                if any {
                    out.push("\n_Tools used: ")?;
                    out.push(&scratch.0)?;
                    out.push("_\n")?;
                }
            }
        }
    }
    Ok(out.0)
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
        // Exact #4108 truncated <tool_call><function=tavily_s... repro
        let truncated = JValue::Arr(vec![
            user("Search for SQLite"),
            assistant("<tool_call>\n<function=tavily_s"),
        ]);
        let md = render_as_node(&chat, &truncated)?;
        assert!(!md.contains("<tool_call>"), "raw tag leaked: {md}");
        assert!(!md.contains("<function="), "raw function tag leaked: {md}");
        assert!(
            md.contains("## Assistant\n\n_(Tool call: tavily_s)_\n"),
            "expected neutral tool-call line: {md}"
        );

        // Complete XML block + JSON block + prose around it
        let full = JValue::Arr(vec![assistant(
            "Checking now.\n<tool_call>\n<function=tavily_search>\n<parameter=query>sqlite</parameter>\n</function>\n</tool_call>\nDone.",
        )]);
        let md_full = render(&chat, &full)?;
        assert!(!md_full.contains("<tool_call>") && !md_full.contains("<parameter="));
        assert!(
            md_full.contains("Checking now.\n\n_(Tool call: tavily_search)_\n\nDone."),
            "prose around raw tool call must stay clean: {md_full}"
        );

        // JSON tool-call payload inside <tool_call>
        let json_call = JValue::Arr(vec![assistant(
            "<tool_call>{\"name\": \"web_search\", \"arguments\": {\"query\": \"sqlite\"}}</tool_call>",
        )]);
        let md_json = render_as_node(&chat, &json_call)?;
        assert!(md_json.contains("_(Tool call: web_search)_"), "{md_json}");
        assert!(!md_json.contains("<tool_call>"));

        // Unnamed tool call
        let unnamed = JValue::Arr(vec![assistant("<tool_call>malformed</tool_call>")]);
        let md_unnamed = render_as_node(&chat, &unnamed)?;
        assert!(md_unnamed.contains("_(Tool call)_"), "{md_unnamed}");

        // Fenced code blocks and inline code spans remain intact
        let code_example = "Example:\n```xml\n<tool_call>\n<function=tavily_search>\n</function>\n</tool_call>\n```\nInline `<tool_call>` stays.";
        let md_code = render_as_node(&chat, &JValue::Arr(vec![assistant(code_example)]))?;
        assert!(
            md_code.contains(code_example),
            "code examples must not be stripped: {md_code}"
        );

        // User messages are never altered
        let md_user = render_as_node(&chat, &JValue::Arr(vec![user("<tool_call><function=x>")]))?;
        assert!(md_user.contains("<tool_call><function=x>"), "{md_user}");
        Ok(())
    }
}
