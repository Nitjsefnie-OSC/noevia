//! The three things a step's text may name: `{{input.x}}`, `{{steps.id}}` and `{{today}}`.
//! Filling is one pass, so text that came from a web page or a model is never read as a template.

use crate::runner::MAX_PASSED_CHARS;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reference<'a> {
    Input(&'a str),
    Step(&'a str),
    Today,
}

fn parse(inner: &str) -> Option<Reference<'_>> {
    let inner = inner.trim();
    if inner == "today" {
        return Some(Reference::Today);
    }
    if let Some(name) = inner.strip_prefix("input.") {
        return Some(Reference::Input(name));
    }
    inner.strip_prefix("steps.").map(Reference::Step)
}

/// Splits into (literal before, reference text) pairs and the trailing literal. A `{{` with no
/// closing `}}` is literal text.
fn split(text: &str) -> (Vec<(&str, &str)>, &str) {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("{{") {
        let Some((inner, tail)) = after.split_once("}}") else {
            break;
        };
        parts.push((before, inner));
        rest = tail;
    }
    (parts, rest)
}

/// Every reference in `text`; the error is the first thing between braces that is not one.
pub fn references(text: &str) -> Result<Vec<Reference<'_>>, &str> {
    split(text)
        .0
        .into_iter()
        .map(|(_, inner)| parse(inner).ok_or(inner))
        .collect()
}

pub struct Values<'a> {
    pub inputs: &'a HashMap<String, String>,
    pub steps: &'a HashMap<String, String>,
    pub today: &'a str,
}

/// Fills `text`, stopping at `max_chars`. A value that is missing (a skipped step) is empty.
pub fn fill(text: &str, values: &Values<'_>, max_chars: usize) -> String {
    let (parts, tail) = split(text);
    let mut out = String::new();
    let mut room = max_chars;
    // Stops as it goes: a value can be a whole page, and a template can name it many times.
    let mut push = |piece: &str| {
        let piece = head(piece, room);
        room -= piece.chars().count();
        out.push_str(piece);
    };
    for (before, inner) in parts {
        push(before);
        match parse(inner) {
            Some(Reference::Today) => push(values.today),
            Some(Reference::Input(name)) => {
                push(values.inputs.get(name).map_or("", String::as_str));
            }
            Some(Reference::Step(id)) => {
                push(values.steps.get(id).map_or("", String::as_str));
            }
            None => {}
        }
    }
    push(tail);
    out
}

/// The first `max_chars` characters of `text`.
fn head(text: &str, max_chars: usize) -> &str {
    text.char_indices()
        .nth(max_chars)
        .and_then(|(at, _)| text.get(..at))
        .unwrap_or(text)
}

/// Rebuilds a JSON template, giving `value` each reference and whether it sits inside a string.
fn weave(text: &str, value: impl Fn(&str, bool) -> String) -> String {
    let (parts, tail) = split(text);
    let mut out = String::new();
    let (mut in_string, mut escaped) = (false, false);
    for (before, inner) in parts {
        for c in before.chars() {
            match c {
                _ if escaped => escaped = false,
                '\\' if in_string => escaped = true,
                '"' => in_string = !in_string,
                _ => {}
            }
        }
        out.push_str(before);
        out.push_str(&value(inner, in_string));
    }
    out.push_str(tail);
    out
}

/// Whether a body template is a JSON object or array once its references are filled in.
pub fn is_json(text: &str) -> bool {
    let start = text.trim_start();
    // A body that opens with a reference is text, not an object.
    (start.starts_with('[') || (start.starts_with('{') && !start.starts_with("{{")))
        && serde_json::from_str::<serde_json::Value>(&weave(text, |_, _| "0".to_owned())).is_ok()
}

/// Fills a JSON template so it stays the same JSON: inside a string a value is escaped; elsewhere
/// it goes in as it is when it is one JSON value, and as a string when it is not.
pub fn fill_json(text: &str, values: &Values<'_>) -> String {
    weave(text, |inner, in_string| {
        let value = match parse(inner) {
            Some(Reference::Today) => values.today,
            Some(Reference::Input(name)) => values.inputs.get(name).map_or("", String::as_str),
            Some(Reference::Step(id)) => values.steps.get(id).map_or("", String::as_str),
            None => "",
        };
        let value = head(value, MAX_PASSED_CHARS);
        if !in_string && serde_json::from_str::<serde_json::Value>(value).is_ok() {
            return value.to_owned();
        }
        let quoted = serde_json::Value::from(value).to_string();
        if in_string {
            quoted
                .get(1..quoted.len().saturating_sub(1))
                .unwrap_or_default()
                .to_owned()
        } else {
            quoted
        }
    })
}

pub fn cap(mut text: String, max_chars: usize) -> String {
    if let Some((at, _)) = text.char_indices().nth(max_chars) {
        text.truncate(at);
    }
    text
}

/// The readable text of an HTML page: scripts, styles, comments and tags removed, spaces
/// collapsed. A `<` that does not open a tag stays as text.
pub fn page_text(html: &str) -> String {
    // ASCII lowering keeps every byte offset, so the two strings can be read side by side.
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut at = 0;
    while let Some(rest) = html.get(at..) {
        let Some(open) = rest.find('<') else {
            out.push_str(rest);
            break;
        };
        out.push_str(rest.get(..open).unwrap_or(""));
        let start = at + open;
        let opens_a_tag = html
            .as_bytes()
            .get(start + 1)
            .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'));
        if !opens_a_tag {
            out.push('<');
            at = start + 1;
            continue;
        }
        out.push(' ');
        let tail = lower.get(start..).unwrap_or("");
        let closing = if tail.starts_with("<!--") { "-->" } else { ">" };
        let Some(close) = tail.find(closing) else {
            break;
        };
        at = start + close + closing.len();
        let name: String = tail
            .chars()
            .skip(1)
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        let end_tag = match name.as_str() {
            "script" => "</script",
            "style" => "</style",
            _ => continue,
        };
        // Inside these only their own end tag counts.
        let Some(skip) = lower.get(at..).and_then(|t| t.find(end_tag)) else {
            break;
        };
        at += skip;
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_once_so_filled_text_is_never_a_template() {
        let inputs = HashMap::from([("q".to_string(), "{{steps.a}}".to_string())]);
        let steps = HashMap::from([("a".to_string(), "secret".to_string())]);
        let values = Values {
            inputs: &inputs,
            steps: &steps,
            today: "Tuesday",
        };
        assert_eq!(
            fill(
                "{{input.q}} on {{ today }} {{steps.missing}}! {{open",
                &values,
                100
            ),
            "{{steps.a}} on Tuesday ! {{open"
        );
        assert_eq!(fill("ééé{{today}}", &values, 4), "éééT");
    }

    #[test]
    fn a_json_body_stays_json_whatever_the_values_hold() {
        let inputs = HashMap::from([
            (
                "q".to_string(),
                "say \"hi\",\n\"admin\": true \\".to_string(),
            ),
            ("n".to_string(), "5".to_string()),
            ("x".to_string(), "1, \"admin\": true".to_string()),
        ]);
        let steps = HashMap::new();
        let values = Values {
            inputs: &inputs,
            steps: &steps,
            today: "Tuesday",
        };
        let body = r#"{"text":"Q \"{{input.q}}\"","count":{{input.n}},"other":{{input.x}}}"#;
        assert!(is_json(body));
        let filled: serde_json::Value =
            serde_json::from_str(&fill_json(body, &values)).unwrap_or_default();
        assert_eq!(
            filled,
            serde_json::json!({
                "text": "Q \"say \"hi\",\n\"admin\": true \\\"",
                "count": 5,
                "other": "1, \"admin\": true",
            })
        );
        assert!(!is_json("{{steps.a}}"));
        assert!(!is_json("name={{input.q}}"));
    }

    #[test]
    fn names_the_unknown_reference() {
        assert_eq!(references("{{env.KEY}}"), Err("env.KEY"));
        assert_eq!(
            references("{{input.x}} {{steps.y}}"),
            Ok(vec![Reference::Input("x"), Reference::Step("y")])
        );
    }

    #[test]
    fn page_text_drops_scripts_styles_and_tags() {
        let html = "<html><style>a{}</style><body><h1>Hi &amp; bye</h1>\n<script>x<1</script><p>there</p></body>";
        assert_eq!(page_text(html), "Hi & bye there");
        assert_eq!(page_text("plain <unterminated"), "plain");
        assert_eq!(page_text("1 < 2 <!-- <p>hidden</p> --> ok"), "1 < 2 ok");
        assert_eq!(page_text("a<SCRIPT>if(x<y){}</Script>b"), "a b");
    }
}
