//! Outgoing egress scrubbing for queries and URLs.
//!
//! Ensures anything resembling a secret, credential, API key, bearer token, JWT, cookie,
//! PEM block, or the service's own `WEB_TOOLS_MCP_TOKEN` is never transmitted in outgoing
//! search queries or URL fetches.
//!
//! URL policy (M6 + L4):
//! - Checks raw, single percent-decoded, double percent-decoded, and form-decoded (`+` -> space)
//!   URL representations so encoded secrets (e.g. `sk%2Dproj%2D...`, `sk%252Dproj%252D...`, or
//!   `Bearer+<token>`) cannot bypass detection.
//! - Standalone 40+ hex strings in URL **path** segments (such as Git commit SHAs like
//!   `/commit/<40-hex>`) are permitted, while recognized secret shapes anywhere in the URL
//!   and standalone 40+ hex strings in query/fragment segments remain blocked.

use regex::Regex;
use std::sync::OnceLock;
use url::Url;

const REDACTED: &str = "[REDACTED]";

struct ScrubPattern {
    regex: Option<Regex>,
}

fn secret_shape_patterns() -> &'static [ScrubPattern] {
    static PATS: OnceLock<Vec<ScrubPattern>> = OnceLock::new();
    PATS.get_or_init(|| {
        [
            // PEM private key markers
            r"(?is)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            r"(?i)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----",
            // Authorization / Bearer / Basic headers
            r"(?i)\b(?:authorization\s*[:=]\s*)?bearer\s+[A-Za-z0-9._~+/=-]{8,}",
            r"(?i)\bauthorization\s*[:=]\s*basic\s+[A-Za-z0-9+/=]{8,}",
            // Cookie headers
            r"(?i)\b(?:set-)?cookie\s*[:=]\s*[^\s;&]{4,}",
            // Common vendor API key & token prefixes (synthetic patterns only)
            r"\bsk-(?:proj-|ant-|live-|test-)?[A-Za-z0-9_-]{16,}",
            r"\b(?:pk|rk)_(?:live|test)_[A-Za-z0-9]{16,}",
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}",
            r"\bgithub_pat_[A-Za-z0-9_]{22,}",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\bASIA[0-9A-Z]{16}\b",
            r"\bAIza[0-9A-Za-z_-]{20,}",
            r"\bxox[bpars]-[0-9A-Za-z-]{10,}",
            r"\btvly-[A-Za-z0-9_-]{16,}",
            r"\bhf_[A-Za-z0-9]{20,}",
            r"\bnpm_[A-Za-z0-9]{20,}",
            r"\bglpat-[A-Za-z0-9_-]{20,}",
            // JWTs (header.payload.signature)
            r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
            // Explicit key=value secret assignments
            r"(?i)\b(?:api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|client[_-]?secret|password|passwd|secret[_-]?key|session(?:[_-]?id)?|x-amz-signature|x-goog-signature|web_tools_mcp_token|crawl4ai_api_token|diary_auth_token|token|sig|signature)\s*[:=]\s*[^\s&;]+",
        ]
        .into_iter()
        .map(|p| ScrubPattern {
            regex: Regex::new(p).ok(),
        })
        .collect()
    })
}

fn long_hex_pattern() -> Option<&'static Regex> {
    static HEX: OnceLock<Option<Regex>> = OnceLock::new();
    HEX.get_or_init(|| Regex::new(r"\b[0-9a-fA-F]{40,}\b").ok())
        .as_ref()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes `%XX` sequences once (lossy UTF-8), leaving malformed `%` sequences literal.
pub fn percent_decode_once(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i).copied() == Some(b'%') {
            if let (Some(h1), Some(h2)) = (
                bytes.get(i + 1).copied().and_then(hex_nibble),
                bytes.get(i + 2).copied().and_then(hex_nibble),
            ) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        if let Some(b) = bytes.get(i).copied() {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Result of scrubbing an outgoing search query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrubResult {
    pub text: String,
    pub scrubbed: bool,
}

/// Scrubs secret-like substrings (including standalone 40+ hex strings and `own_token`) from an
/// outgoing search query.
pub fn scrub_query(input: &str, own_token: &str) -> ScrubResult {
    let mut text = input.to_owned();
    let mut scrubbed = false;

    if !own_token.is_empty() && text.contains(own_token) {
        text = text.replace(own_token, REDACTED);
        scrubbed = true;
    }

    for pat in secret_shape_patterns() {
        if let Some(re) = &pat.regex {
            if re.is_match(&text) {
                text = re.replace_all(&text, REDACTED).into_owned();
                scrubbed = true;
            }
        }
    }

    if let Some(hex_re) = long_hex_pattern() {
        if hex_re.is_match(&text) {
            text = hex_re.replace_all(&text, REDACTED).into_owned();
            scrubbed = true;
        }
    }

    ScrubResult { text, scrubbed }
}

fn matches_secret_shape(text: &str, own_token: &str) -> bool {
    if !own_token.is_empty() && text.contains(own_token) {
        return true;
    }
    secret_shape_patterns()
        .iter()
        .any(|p| p.regex.as_ref().is_some_and(|re| re.is_match(text)))
}

fn matches_query_or_fragment_hex(url_str: &str) -> bool {
    let Some(hex_re) = long_hex_pattern() else {
        return false;
    };
    if let Ok(parsed) = Url::parse(url_str) {
        let q_hit = parsed.query().is_some_and(|q| hex_re.is_match(q));
        let f_hit = parsed.fragment().is_some_and(|f| hex_re.is_match(f));
        return q_hit || f_hit;
    }
    if let Some((_, rest)) = url_str.split_once('?') {
        if hex_re.is_match(rest) {
            return true;
        }
    }
    if let Some((_, frag)) = url_str.split_once('#') {
        if hex_re.is_match(frag) {
            return true;
        }
    }
    false
}

/// Returns `true` if `raw_url` (or its single/double percent-decoded or `+`-as-space form-decoded
/// representation) contains any recognized secret shape, `own_token`, or a 40+ hex value inside
/// query/fragment segments.
///
/// Standalone 40-hex commit SHAs in URL path segments (e.g. `/commit/<sha>`) are allowed (L4).
pub fn url_contains_secret(raw_url: &str, own_token: &str) -> bool {
    let decoded_once = percent_decode_once(raw_url);
    let decoded_twice = percent_decode_once(&decoded_once);
    let form_once = decoded_once.replace('+', " ");
    let form_twice = decoded_twice.replace('+', " ");

    for candidate in [
        raw_url,
        decoded_once.as_str(),
        decoded_twice.as_str(),
        form_once.as_str(),
        form_twice.as_str(),
    ] {
        if matches_secret_shape(candidate, own_token) {
            return true;
        }
        if matches_query_or_fragment_hex(candidate) {
            return true;
        }
    }
    false
}
