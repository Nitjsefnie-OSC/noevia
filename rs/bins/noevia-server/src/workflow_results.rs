//! Turns one n8n execution record (`includeData=true`) into what the Workflows page shows: the
//! result as short text and the failure in plain words. Never node names, raw JSON or stack traces.
//! Pure functions, no network; `workflows_routes.rs` does the fetching.

use serde_json::{Map, Value};

const MAX_RESULT_CHARS: usize = 4000;
const MAX_ERROR_CHARS: usize = 300;
const MAX_FIELDS: usize = 12;
/// Keys that carry the answer of a workflow, in order of preference (the starters use these).
const RESULT_KEYS: [&str; 8] = [
    "answer", "note", "summary", "result", "reply", "message", "output", "text",
];
const HIDDEN_KEY_PARTS: [&str; 8] = [
    "authorization",
    "cookie",
    "password",
    "token",
    "secret",
    "apikey",
    "api_key",
    "api-key",
];
const SECRET_PREFIXES: [&str; 9] = [
    "nvs_", "nva_", "sk-", "sk_", "ghp_", "github_pat_", "glpat-", "hf_", "eyj",
];

/// The last step's output as short text, or `None` when there is nothing readable to show.
pub fn result_text(execution: &Value, secrets: &[&str]) -> Option<String> {
    let result = execution.get("data")?.get("resultData")?;
    let last = result.get("lastNodeExecuted")?.as_str()?;
    let run = result.get("runData")?.get(last)?.as_array()?.last()?;
    let items = run
        .get("data")?
        .get("main")?
        .as_array()?
        .iter()
        .filter_map(Value::as_array)
        .find(|branch| !branch.is_empty())?;
    let first = items.first()?.get("json")?;
    let mut text = describe(first)?;
    if items.len() > 1 {
        text.push_str(&format!("\n(and {} more items)", items.len() - 1));
    }
    Some(cap(&scrub(&text, secrets), MAX_RESULT_CHARS))
}

fn describe(item: &Value) -> Option<String> {
    let map = match item {
        Value::String(s) => return non_empty(s),
        Value::Object(map) => map,
        _ => return None,
    };
    // A webhook trigger's own output is the incoming request, not a result.
    if map.contains_key("headers") && (map.contains_key("webhookUrl") || map.contains_key("query")) {
        return None;
    }
    for key in RESULT_KEYS {
        if let Some(found) = map.get(key).and_then(Value::as_str).and_then(non_empty) {
            return Some(found);
        }
    }
    if let Some(status) = map.get("status").and_then(Value::as_str).and_then(non_empty) {
        return Some(with_details(status, map));
    }
    let lines: Vec<String> = map
        .iter()
        .filter(|(key, _)| !is_hidden(key))
        .filter_map(|(key, value)| match value {
            Value::String(s) => non_empty(s).map(|s| format!("{key}: {s}")),
            Value::Number(n) => Some(format!("{key}: {n}")),
            Value::Bool(b) => Some(format!("{key}: {}", if *b { "yes" } else { "no" })),
            _ => None,
        })
        .take(MAX_FIELDS)
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn with_details(status: String, map: &Map<String, Value>) -> String {
    let details = match map.get("details") {
        Some(Value::String(s)) => non_empty(s),
        Some(Value::Array(list)) => non_empty(
            &list
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    };
    match details {
        Some(details) => format!("{status}\n{details}"),
        None => status,
    }
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn is_hidden(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    HIDDEN_KEY_PARTS.iter().any(|part| lower.contains(part))
}

/// Why a run failed, in one plain line.
pub fn error_text(execution: &Value, secrets: &[&str]) -> Option<String> {
    let raw = execution
        .get("data")
        .and_then(|d| d.get("resultData"))
        .and_then(|r| r.get("error"))
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| execution.get("error").and_then(Value::as_str))?;
    Some(plain_error(raw, secrets))
}

fn plain_error(raw: &str, secrets: &[&str]) -> String {
    let lower = raw.to_ascii_lowercase();
    let known = if lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("etimedout")
        || lower.contains("econnaborted")
    {
        Some("It took too long to answer. The model may be busy; try again in a few minutes.")
    } else if lower.contains("econnrefused")
        || lower.contains("enotfound")
        || lower.contains("eai_again")
        || lower.contains("econnreset")
    {
        Some("A service this workflow needs could not be reached.")
    } else if lower.contains("model_not_loaded") || lower.contains("model_not_found") {
        Some("The model this workflow asks for is not available right now.")
    } else if lower.contains("authorization failed") || lower.contains("status code 401") {
        Some("A sign-in key was refused.")
    } else {
        None
    };
    if let Some(known) = known {
        return known.to_string();
    }
    // First line only, without n8n's "[line N]" suffix or an embedded JSON dump.
    let mut line = raw.lines().next().unwrap_or("").trim();
    if let Some(at) = line.rfind(" [line ") {
        if line.ends_with(']') {
            line = line.get(..at).unwrap_or(line);
        }
    }
    if let Some(at) = line.find(['{', '<']) {
        line = line.get(..at).unwrap_or(line);
    }
    let line = line.trim().trim_end_matches(':').trim();
    if line.is_empty() {
        return "The workflow failed. Open it in n8n for details.".to_string();
    }
    cap(&scrub(line, secrets), MAX_ERROR_CHARS)
}

/// Removes the server's own secrets and anything shaped like a bearer value or API key,
/// keeping the text's line breaks.
fn scrub(text: &str, secrets: &[&str]) -> String {
    let mut text = text.to_string();
    for secret in secrets.iter().filter(|s| s.len() >= 8) {
        text = text.replace(secret, "[hidden]");
    }
    let mut out = String::with_capacity(text.len());
    let mut after_bearer = false;
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end_matches(char::is_whitespace);
        let tail = piece.get(word.len()..).unwrap_or("");
        let core = word.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'));
        let lower = core.to_ascii_lowercase();
        let looks_secret =
            core.len() >= 16 && SECRET_PREFIXES.iter().any(|p| lower.starts_with(p));
        if !core.is_empty() && (looks_secret || (after_bearer && core.len() >= 16)) {
            out.push_str(&word.replace(core, "[hidden]"));
        } else {
            out.push_str(word);
        }
        out.push_str(tail);
        after_bearer = lower == "bearer";
    }
    out
}

fn cap(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn execution(item: Value) -> Value {
        json!({"data":{"resultData":{"lastNodeExecuted":"Answer","runData":{"Answer":[{"data":{"main":[[{"json":item}]]}}]}}}})
    }

    #[test]
    fn picks_the_answer_key_then_status_then_scalar_fields() {
        for (item, expected) in [
            (json!({"answer":" Hello. ","model":"x"}), "Hello."),
            (json!({"note":"line one\nline two"}), "line one\nline two"),
            (
                json!({"status":"All good","details":["OK web","OK gateway"],"checkedAt":"t"}),
                "All good\nOK web\nOK gateway",
            ),
            (json!({"count":3,"ok":true,"nested":{"a":1}}), "count: 3\nok: yes"),
        ] {
            assert_eq!(result_text(&execution(item), &[]).as_deref(), Some(expected));
        }
    }

    #[test]
    fn shows_nothing_for_trigger_envelopes_nested_only_or_missing_data() {
        let envelope = json!({"headers":{"host":"n8n"},"query":{},"body":{}});
        assert_eq!(result_text(&execution(envelope), &[]), None);
        assert_eq!(result_text(&execution(json!({"rows":[1,2]})), &[]), None);
        assert_eq!(result_text(&json!({"status":"success"}), &[]), None);
    }

    #[test]
    fn hides_secret_keys_secret_shaped_words_and_the_servers_own_key() {
        let shown = result_text(
            &execution(json!({"apiToken":"abc","user":"ada","password":"p"})),
            &[],
        );
        assert_eq!(shown.as_deref(), Some("user: ada"));
        let shown = result_text(
            &execution(json!({"answer":"Bearer abcdefghijklmnopqrstu and (nvs_0123456789abcdef)\nkey synth-server-key-value"})),
            &["synth-server-key-value"],
        );
        assert_eq!(
            shown.as_deref(),
            Some("Bearer [hidden] and ([hidden])\nkey [hidden]")
        );
    }

    #[test]
    fn counts_extra_items_and_caps_long_output() {
        let mut ex = execution(json!({"answer":"first"}));
        ex["data"]["resultData"]["runData"]["Answer"][0]["data"]["main"][0] =
            json!([{"json":{"answer":"first"}},{"json":{"answer":"second"}}]);
        assert_eq!(
            result_text(&ex, &[]).as_deref(),
            Some("first\n(and 1 more items)")
        );
        let long = result_text(&execution(json!({"answer":"é".repeat(5000)})), &[]).unwrap();
        assert_eq!(long.chars().count(), MAX_RESULT_CHARS);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn errors_come_out_as_one_plain_line() {
        let failed = |message: &str| {
            error_text(
                &json!({"data":{"resultData":{"error":{"message":message,"stack":"at x"}}}}),
                &[],
            )
            .unwrap()
        };
        assert!(failed("timeout of 300000ms exceeded").starts_with("It took too long"));
        assert!(failed("connect ECONNREFUSED 192.0.2.1:80").starts_with("A service"));
        assert_eq!(
            failed("Noevia could not answer: {\"code\":\"x\"} [line 5]"),
            "Noevia could not answer"
        );
        assert_eq!(
            failed("That is not a web address. [line 4]"),
            "That is not a web address."
        );
        assert!(failed("{\"raw\":1}").starts_with("The workflow failed"));
        assert_eq!(error_text(&json!({"status":"success"}), &[]), None);
    }
}
