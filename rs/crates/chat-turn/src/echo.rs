//! #3567: detect when an answering model repeats the user's message word for word
//! (observed on Auto after a decision-model timeout) instead of answering it.
//! Mirrors `core/server/prompt-echo.cjs` (verified by `core/tests/fixtures/prompt-echo-3567.v1.json`).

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
    "echo the",
    "say back",
    "copy verbatim",
    "quote back",
    "word for word",
];

// Explicit shared Unicode whitespace classification matching core/server/prompt-echo.cjs
// so Node and Rust agree on \u{0085} (NEL), \u{FEFF} (BOM), and all other space/break characters.
fn is_line_break(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')
}

fn is_horizontal_space(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t' | '\u{000b}' | '\u{000c}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn is_any_space(ch: char) -> bool {
    is_line_break(ch) || is_horizontal_space(ch)
}

fn normalize_line_breaks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            out.push('\n');
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
        } else if is_line_break(ch) {
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

fn count_leading_backticks(s: &str) -> usize {
    s.bytes().take_while(|&b| b == b'`').count()
}

/// Strip at most ONE outer fenced code block, and only when the entire string is a single
/// fenced block (no interior fence delimiter line with `>= opening_backticks`).
pub fn strip_outer_fence(s: &str) -> &str {
    let lines: Vec<&str> = s.split('\n').collect();
    if lines.len() < 2 {
        return s;
    }
    let Some(&open) = lines.first() else {
        return s;
    };
    let fence_len = count_leading_backticks(open);
    if fence_len < 3 {
        return s;
    }
    if open.get(fence_len..).is_some_and(|info| info.contains('`')) {
        return s;
    }
    let Some(&close) = lines.last() else {
        return s;
    };
    let close_trimmed = close.trim_matches(is_horizontal_space);
    if close_trimmed.len() < fence_len
        || count_leading_backticks(close_trimmed) != close_trimmed.len()
    {
        return s;
    }
    if let Some(interior) = lines.get(1..lines.len() - 1) {
        for &line in interior {
            let line_trimmed = line.trim_matches(is_horizontal_space);
            if count_leading_backticks(line_trimmed) >= fence_len {
                return s;
            }
        }
    }
    let Some(start) = s.find('\n').map(|i| i + 1) else {
        return s;
    };
    let Some(end) = s.rfind('\n') else {
        return s;
    };
    if end < start {
        return "";
    }
    s.get(start..end)
        .map_or(s, |inner| inner.trim_matches(is_any_space))
}

fn collapse_horizontal_runs_per_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (idx, line) in s.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let mut line_out = String::with_capacity(line.len());
        let mut in_space = false;
        for ch in line.chars() {
            if is_horizontal_space(ch) {
                if !in_space {
                    line_out.push(' ');
                    in_space = true;
                }
            } else {
                line_out.push(ch);
                in_space = false;
            }
        }
        // Strip trailing horizontal space on each line, while preserving leading indentation
        // (collapsed to a single space) so indented lines never equal unindented lines.
        if line_out.ends_with(' ') {
            line_out.pop();
        }
        out.push_str(&line_out);
    }
    out
}

pub fn normalize(text: &str) -> String {
    let unified = normalize_line_breaks(text);
    let trimmed = unified.trim_matches(is_any_space);
    if trimmed.is_empty() {
        return String::new();
    }
    let unfenced = strip_outer_fence(trimmed);
    if unfenced.is_empty() {
        return String::new();
    }
    collapse_horizontal_runs_per_line(unfenced)
}

pub fn requests_verbatim_repeat(norm_user: &str) -> bool {
    let mut lower = String::with_capacity(norm_user.len());
    let mut prev_nl = false;
    for ch in norm_user.chars() {
        if ch == '\n' {
            if !prev_nl {
                lower.push(' ');
                prev_nl = true;
            }
        } else {
            lower.push(ch.to_ascii_lowercase());
            prev_nl = false;
        }
    }
    REPEAT_REQUEST_PHRASES
        .iter()
        .any(|phrase| lower.contains(phrase))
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
    fn catches_exact_issue_3567_echo_and_single_fenced_echo() {
        assert!(is_user_message_echo(ISSUE_3567_PROMPT, ISSUE_3567_PROMPT));
        let spaced = ISSUE_3567_PROMPT.replace(" ", "   ");
        assert!(is_user_message_echo(&spaced, ISSUE_3567_PROMPT));
        let fenced = format!("```text\n{ISSUE_3567_PROMPT}\n```");
        assert!(is_user_message_echo(&fenced, ISSUE_3567_PROMPT));
    }

    #[test]
    fn allows_reformat_uppercase_quote_wrap_and_two_fenced_blocks() {
        // Reformatting 1-line SQL into a multi-line fenced block must NOT be flagged as an echo.
        let sql_prompt = "SELECT id, name, email FROM users WHERE active = 1;";
        let sql_reply = "```sql\nSELECT id, name, email\nFROM users\nWHERE active = 1;\n```";
        assert!(!is_user_message_echo(sql_reply, sql_prompt));

        // Indenting an already multi-line snippet must NOT be flagged as an echo.
        let js_prompt = "function add(a, b) {\nreturn a + b;\n}";
        let js_reply = "function add(a, b) {\n  return a + b;\n}";
        assert!(!is_user_message_echo(js_reply, js_prompt));

        // Case conversion (UPPERCASE / Title Case) must NOT be flagged as an echo.
        let lower = "quarterly budget review for north america operations";
        assert!(!is_user_message_echo(&lower.to_uppercase(), lower));
        assert!(!is_user_message_echo(
            "Quarterly Budget Review For North America Operations",
            lower
        ));

        // Quote-wrapping and backtick-wrapping must NOT be flagged as an echo.
        let cmd = "git status --short --branch";
        assert!(!is_user_message_echo(&format!("\"{cmd}\""), cmd));
        assert!(!is_user_message_echo(&format!("`{cmd}`"), cmd));

        // Two separate fenced blocks must NOT be corrupted by strip_outer_fence.
        let two_blocks = "```js\nconst alpha = 1;\n```\nand\n```js\nconst beta = 2;\n```";
        assert_eq!(strip_outer_fence(two_blocks), two_blocks);
        let broken_interior = "const alpha = 1;\n```\nand\n```js\nconst beta = 2;";
        assert!(!is_user_message_echo(broken_interior, two_blocks));
    }

    #[test]
    fn ignores_real_answers_short_prompts_and_repeat_requests() {
        assert!(!is_user_message_echo(
            "Here are three facts about the moon: it orbits Earth, has phases, and drives tides.",
            ISSUE_3567_PROMPT
        ));
        assert!(!is_user_message_echo("Hello there!", "Hello there!"));
        assert!(!is_user_message_echo("", ISSUE_3567_PROMPT));
        let ask = "Please repeat this back to me verbatim: synthetic alpha beta gamma.";
        assert!(!is_user_message_echo(ask, ask));
    }
}
