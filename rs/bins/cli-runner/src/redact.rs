//! What the runner lets out of a CLI's terminal (plan §E2): token shapes are replaced with
//! `[redacted]` before PTY output reaches anyone, and URLs are found in the text a terminal would
//! show (escape sequences removed; an OSC 8 hyperlink's target kept on its own line).

use regex::Regex;
use std::sync::OnceLock;

const MARK: &str = "[redacted]";

fn shapes() -> &'static [Regex] {
    static SHAPES: OnceLock<Vec<Regex>> = OnceLock::new();
    SHAPES.get_or_init(|| {
        [
            // Anthropic keys and OAuth tokens.
            r"sk-ant-[A-Za-z0-9_\-]+",
            // Google access and refresh tokens.
            r"ya29\.[A-Za-z0-9_\-\.]+",
            r"1//[A-Za-z0-9_\-]{8,}",
            // OpenAI keys (`sk-…`, `sk-proj-…`); `sk-ant-` is caught above first.
            r"sk-[A-Za-z0-9_\-]{20,}",
            // OpenAI OAuth refresh tokens (`rt_…`), in case an upstream error ever echoes one.
            r"rt_[A-Za-z0-9_\-\.]{20,}",
            // A bearer header.
            r"(?i)bearer\s+[A-Za-z0-9_\-\.=+/]{8,}",
            // A JWT.
            r"eyJ[A-Za-z0-9_\-]{4,}\.[A-Za-z0-9_\-]{4,}\.[A-Za-z0-9_\-]*",
            // Credentials in a URL (`//user:secret@`), e.g. the egress grant in a proxy URL a CLI prints.
            r"//[^\s/@:]+:[^\s/@]{8,}@",
        ]
        .iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect()
    })
}

/// `text` with every token shape replaced.
pub fn redact(text: &str) -> String {
    let mut out = text.to_owned();
    for re in shapes() {
        if re.is_match(&out) {
            out = re.replace_all(&out, MARK).into_owned();
        }
    }
    out
}

/// How many bytes at the end of `text` might be the start of a token cut by a read: the last
/// run without whitespace, when it is short enough to still be growing.
pub fn held_tail(text: &str) -> usize {
    match text.rfind(|c: char| c.is_whitespace()) {
        Some(i) => {
            text.len()
                - (i + text
                    .get(i..)
                    .and_then(|s| s.chars().next())
                    .map_or(1, char::len_utf8))
        }
        None => text.len(),
    }
}

/// The text a terminal shows for `raw`: CSI and OSC sequences removed, an OSC 8 hyperlink's target
/// added as its own line (so a link whose visible text is shortened is still found).
pub fn visible_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                // CSI: parameters, then one final byte in @..~.
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                let mut body = String::new();
                while let Some(n) = chars.next() {
                    if n == '\x07' {
                        break;
                    }
                    if n == '\x1b' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                    body.push(n);
                }
                if let Some(rest) = body.strip_prefix("8;") {
                    if let Some((_, target)) = rest.split_once(';') {
                        if !target.is_empty() {
                            out.push('\n');
                            out.push_str(target);
                            out.push('\n');
                        }
                    }
                }
            }
            _ => {
                chars.next();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_shapes_are_redacted() {
        let s = "a sk-ant-oat01-ABCdef_123 b ya29.a0Abc-def c 1//0gAbcdefgh d Bearer abcdefgh123 e eyJhbGciOi.eyJzdWIiOi.sig f";
        let r = redact(s);
        for t in ["sk-ant-", "ya29.", "1//0g", "abcdefgh123", "eyJ"] {
            assert!(!r.contains(t), "{t} in {r}");
        }
        assert!(r.starts_with("a [redacted] b"));
        assert_eq!(redact("Paste code here > "), "Paste code here > ");
    }

    #[test]
    fn openai_key_and_refresh_token_shapes_are_redacted() {
        let s = "k sk-proj-AbCdEf0123456789_xyz-ABCDEFGH o sk-0123456789abcdefghijKL r rt_0123456789abcdef.ghij-KLMN e";
        let r = redact(s);
        for t in ["sk-proj-", "sk-0123", "rt_0123"] {
            assert!(!r.contains(t), "{t} in {r}");
        }
        assert_eq!(r.matches(MARK).count(), 3, "{r}");
        // Short look-alikes and the device code stay readable.
        for keep in [
            "sk-short",
            "rt_short",
            "SYNT-H3TIC",
            "https://auth.openai.com/codex/device",
        ] {
            assert_eq!(redact(keep), keep);
        }
    }

    #[test]
    fn the_tail_after_the_last_space_is_held() {
        assert_eq!(held_tail("Paste code > "), 0);
        assert_eq!(held_tail("token sk-ant-o"), 8);
        assert_eq!(held_tail("abc"), 3);
    }

    #[test]
    fn escapes_are_removed_and_osc8_targets_kept() {
        let raw =
            "\x1b[1mBold\x1b[0m \x1b]8;;https://claude.ai/oauth?x=1\x1b\\click\x1b]8;;\x1b\\ end";
        let v = visible_text(raw);
        assert!(v.contains("Bold "));
        assert!(v.contains("\nhttps://claude.ai/oauth?x=1\n"));
        assert!(v.contains("click"));
        assert!(!v.contains('\x1b'));
    }
}

#[cfg(test)]
mod url_credential_tests {
    #[test]
    fn a_proxy_url_s_grant_token_is_redacted() {
        let tok = "0123456789abcdef".repeat(4);
        let out = super::redact(&format!("proxy http://cli:{tok}@cli-egress:8041 ok"));
        assert!(!out.contains(&tok), "{out}");
        assert!(out.contains("[redacted]cli-egress:8041"), "{out}");
        // A sign-in URL without credentials is untouched.
        let url = "https://claude.ai/oauth/authorize?code=true&state=s1";
        assert_eq!(super::redact(url), url);
    }
}
