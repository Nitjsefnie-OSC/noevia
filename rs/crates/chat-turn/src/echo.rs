//! #3567: detect when an answering model repeats the user's message word for word
//! (observed on Auto after a decision-model timeout) instead of answering it.
//! Mirrors `core/server/prompt-echo.cjs`.

pub const MIN_USER_CHARS: usize = 24;

pub const ECHO_RETRY_NOTE: &str = "Your previous response repeated the user's message instead of answering it. Answer the user's request directly without repeating their message.";
pub const ECHO_FALLBACK_NOTE: &str =
    "The model repeated your message instead of answering. Please try again.";

const REPEAT_REQUEST_PHRASES: &[&str] = &[
    "repeat back",
    "repeat this",
    "repeat after me",
    "repeat the following",
    "repeat my message",
    "repeat verbatim",
    "echo back",
    "echo this",
    "say back",
    "copy verbatim",
    "quote back",
    "word for word",
];

const QUOTE_PAIRS: &[(&str, &str)] = &[
    ("\"", "\""),
    ("'", "'"),
    ("\u{201c}", "\u{201d}"),
    ("\u{2018}", "\u{2019}"),
    ("`", "`"),
];

fn strip_outer_fence(s: &str) -> &str {
    let Some(rest) = s.strip_prefix("```") else {
        return s;
    };
    let Some(without_end) = rest.strip_suffix("```") else {
        return s;
    };
    let Some((_, body)) = without_end.split_once('\n') else {
        return s;
    };
    body.trim()
}

fn strip_outer_quotes(s: &str) -> &str {
    for &(open, close) in QUOTE_PAIRS {
        if let Some(inner) = s.strip_prefix(open).and_then(|t| t.strip_suffix(close)) {
            if !inner.is_empty() {
                return inner.trim();
            }
        }
    }
    s
}

pub fn normalize(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let unfenced = strip_outer_fence(trimmed);
    let unquoted = strip_outer_quotes(unfenced);
    let mut out = String::with_capacity(unquoted.len());
    let mut prev_ws = false;
    for ch in unquoted.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub fn requests_verbatim_repeat(norm_user: &str) -> bool {
    REPEAT_REQUEST_PHRASES
        .iter()
        .any(|phrase| norm_user.contains(phrase))
}

pub fn is_user_message_echo(reply: &str, user_message: &str) -> bool {
    let norm_user = normalize(user_message);
    if norm_user.chars().count() < MIN_USER_CHARS {
        return false;
    }
    if requests_verbatim_repeat(&norm_user) {
        return false;
    }
    let norm_reply = normalize(reply);
    if norm_reply.is_empty() {
        return false;
    }
    norm_reply == norm_user
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISSUE_3567_PROMPT: &str = "QA keyboard test line one about the weather today.\n\
Line two: please list three facts about the moon.\n\
Line three keeps going so the composer grows taller than usual.\n\
Line four is here.\n\
Line five checks the send button stays reachable.\n\
Line six for extra height.";

    #[test]
    fn catches_exact_issue_3567_echo() {
        assert!(is_user_message_echo(ISSUE_3567_PROMPT, ISSUE_3567_PROMPT));
    }

    #[test]
    fn catches_whitespace_case_and_quoted_echo() {
        let collapsed = ISSUE_3567_PROMPT.replace('\n', "   ").to_uppercase();
        assert!(is_user_message_echo(&collapsed, ISSUE_3567_PROMPT));
        let quoted = format!("\"{ISSUE_3567_PROMPT}\"");
        assert!(is_user_message_echo(&quoted, ISSUE_3567_PROMPT));
        let fenced = format!("```text\n{ISSUE_3567_PROMPT}\n```");
        assert!(is_user_message_echo(&fenced, ISSUE_3567_PROMPT));
    }

    #[test]
    fn ignores_real_answers_and_short_prompts() {
        assert!(!is_user_message_echo(
            "Here are three facts about the moon: it orbits Earth, has phases, and drives tides.",
            ISSUE_3567_PROMPT
        ));
        assert!(!is_user_message_echo("Hello there!", "Hello there!"));
        assert!(!is_user_message_echo("", ISSUE_3567_PROMPT));
    }

    #[test]
    fn respects_explicit_repeat_requests() {
        let ask = "Please repeat this back to me verbatim: synthetic alpha beta gamma.";
        assert!(!is_user_message_echo(ask, ask));
    }
}
