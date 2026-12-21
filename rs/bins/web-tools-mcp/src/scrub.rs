//! Outgoing egress scrubbing for queries and URLs.
//!
//! Ensures anything resembling a secret, credential, API key, bearer token, JWT, cookie,
//! PEM block, or the service's own `WEB_TOOLS_MCP_TOKEN` is never transmitted in outgoing
//! search queries or URL fetches.

use regex::Regex;
use std::sync::OnceLock;

const REDACTED: &str = "[REDACTED]";

struct ScrubPattern {
    regex: Option<Regex>,
}

fn patterns() -> &'static [ScrubPattern] {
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
            // Standalone long hex secrets (40+ hex chars, e.g. tokens / private keys / hashes)
            r"\b[0-9a-fA-F]{40,}\b",
        ]
        .into_iter()
        .map(|p| ScrubPattern {
            regex: Regex::new(p).ok(),
        })
        .collect()
    })
}

/// Result of scrubbing an outgoing search query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrubResult {
    pub text: String,
    pub scrubbed: bool,
}

/// Scrubs secret-like substrings (and `own_token` if present) from an outgoing search query.
pub fn scrub_query(input: &str, own_token: &str) -> ScrubResult {
    let mut text = input.to_owned();
    let mut scrubbed = false;

    if !own_token.is_empty() && text.contains(own_token) {
        text = text.replace(own_token, REDACTED);
        scrubbed = true;
    }

    for pat in patterns() {
        if let Some(re) = &pat.regex {
            if re.is_match(&text) {
                text = re.replace_all(&text, REDACTED).into_owned();
                scrubbed = true;
            }
        }
    }

    ScrubResult { text, scrubbed }
}

/// Returns `true` if `raw_url` contains any secret-like substring or `own_token`.
/// Outgoing URL fetches fail closed when this returns `true` rather than mutating URLs silently.
pub fn url_contains_secret(raw_url: &str, own_token: &str) -> bool {
    if !own_token.is_empty() && raw_url.contains(own_token) {
        return true;
    }
    patterns()
        .iter()
        .any(|p| p.regex.as_ref().is_some_and(|re| re.is_match(raw_url)))
}
