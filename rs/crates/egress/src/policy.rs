//! Host and target rules from `code-egress.cjs` (`hostAllowed`, `parseTarget`, `ALLOWED_PORTS`).
//!
//! Domain allowlist entries support two forms:
//! - Plain domain (`"chatgpt.com"`): legacy suffix semantics matching the domain or any subdomain.
//! - Exact host (`"=chatgpt.com"`): matches ONLY that exact normalized ASCII DNS hostname and
//!   never subdomains (`"ab.chatgpt.com"` is denied). See [`EXACT_HOST_PREFIX`] and
//!   [`parse_exact_host`]. Malformed exact-host entries fail closed.

use crate::grant::MAX_HOST_LEN;

/// Only the web ports. Anything else (SSH, a database, a mail relay) is refused.
pub const ALLOWED_PORTS: [u16; 2] = [80, 443];

/// Prefix marking an exact-host rule in a domain allowlist (`"=chatgpt.com"`).
///
/// A leading `=` cannot appear in a DNS hostname, IPv4/IPv6 literal, URL scheme, or legacy suffix
/// rule. Exact-host entries match ONLY the exact normalized ASCII hostname (case-insensitive, at
/// most one trailing dot normalized) and never subdomains (`ab.chatgpt.com` is denied by
/// `"=chatgpt.com"`).
///
/// Rollout (noevia#4071):
/// 1. Support `=host` here and validate it in `egress-proxy` static grant parsing.
/// 2. Bump `deploy/egress-proxy/Dockerfile` (`NOEVIA_RS_REF`) to a commit with this support.
/// 3. Switch CLI grants (`rs/bins/cli-runner/src/egress.rs`) to `=`-prefixed hosts.
pub const EXACT_HOST_PREFIX: char = '=';

/// Maximum length of a single DNS label (RFC 1035 §2.3.4).
const MAX_LABEL_LEN: usize = 63;

/// A proxy target: lower-cased host (brackets removed for IPv6) and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
}

/// Parse, validate, and normalize an exact-host allowlist entry (`"=<hostname>"`, optionally with
/// one trailing dot).
///
/// Returns the lowercase ASCII DNS hostname without the leading `=` or trailing dot, or `None`
/// when the entry is malformed (fail closed). Rejects:
/// - missing `=` prefix or double `==` prefix
/// - empty host (`"="`, `"=."`)
/// - leading dot, double trailing dot, or empty labels (`"=.a.com"`, `"=a.com.."`, `"=a..b.com"`)
/// - wildcards, whitespace, ports, paths, schemes, underscores, control chars, or non-ASCII bytes
/// - labels over 63 bytes, total length over 253 bytes, or labels starting/ending with `-`
/// - IPv4/IPv6 literals and RFC 3696 all-numeric TLDs (e.g. `"=127.0.0.1"`, `"=127.1"`,
///   `"=2130706433"`, `"=::1"`)
pub fn parse_exact_host(entry: &str) -> Option<String> {
    let raw = entry.strip_prefix(EXACT_HOST_PREFIX)?;
    let host = raw.strip_suffix('.').unwrap_or(raw);
    if host.is_empty() || host.len() > MAX_HOST_LEN {
        return None;
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    let mut last_label = "";
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > MAX_LABEL_LEN
            || label.starts_with('-')
            || label.ends_with('-')
        {
            return None;
        }
        last_label = label;
    }
    if crate::ip::is_ip(host) != 0 || last_label.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// Checks whether `host` is allowed by `domains`.
///
/// Entries starting with [`EXACT_HOST_PREFIX`] (`"="`) are exact-host rules: they are parsed via
/// [`parse_exact_host`] (failing closed if malformed) and match ONLY the exact ASCII hostname
/// (case-insensitive, at most one trailing dot stripped), never subdomains. Non-ASCII candidate
/// hosts never match exact-host rules so Unicode case-folding cannot bypass the match.
///
/// All other entries retain the legacy JS suffix semantics: exact host or a subdomain of the
/// granted domain (a lookalike suffix like `notexample.com` is refused). As in the JS, the host
/// loses one trailing dot, a domain loses one leading and one trailing dot, both are lower-cased
/// (full Unicode lowering, like `String.prototype.toLowerCase`), and empty domains never match.
pub fn host_allowed<S: AsRef<str>>(host: &str, domains: &[S]) -> bool {
    let lowered = host.to_lowercase();
    let name = lowered.strip_suffix('.').unwrap_or(&lowered);
    domains.iter().any(|d| {
        let rule = d.as_ref();
        if rule.starts_with(EXACT_HOST_PREFIX) {
            let Some(exact) = parse_exact_host(rule) else {
                return false;
            };
            if !host.is_ascii() {
                return false;
            }
            let candidate = host.strip_suffix('.').unwrap_or(host);
            return candidate.eq_ignore_ascii_case(&exact);
        }
        let lowered = rule.to_lowercase();
        let domain = lowered.strip_prefix('.').unwrap_or(&lowered);
        let domain = domain.strip_suffix('.').unwrap_or(domain);
        !domain.is_empty()
            && (name == domain
                || name
                    .strip_suffix(domain)
                    .is_some_and(|rest| rest.ends_with('.')))
    })
}

/// `host`, `host:port`, `[v6]` or `[v6]:port`; the port defaults to `default_port` and must be
/// 1-65535. Mirrors the two JS regexes `^\[([^\]]+)\](?::(\d+))?$` and
/// `^([^:/?#]+)(?::(\d+))?$` exactly, including `Number()` of a zero-padded port.
pub fn parse_target(raw: &str, default_port: u16) -> Option<Target> {
    let (host, port_text) = if let Some(rest) = raw.strip_prefix('[') {
        let (inner, after) = rest.split_once(']')?;
        if inner.is_empty() {
            return None;
        }
        (inner, optional_port(after)?)
    } else {
        let (host, after) = match raw.find(':') {
            Some(i) => (raw.get(..i)?, raw.get(i..)?),
            None => (raw, ""),
        };
        if host.is_empty() || host.contains(['/', '?', '#']) {
            return None;
        }
        (host, optional_port(after)?)
    };
    let port = match port_text {
        Some(digits) => port_number(digits)?,
        None => default_port,
    };
    if port == 0 {
        return None;
    }
    Some(Target {
        host: host.to_lowercase(),
        port,
    })
}

/// `(?::(\d+))?$` applied to what follows the host: `Some(None)` for nothing, `Some(Some(d))`
/// for `:digits`, `None` when it does not match.
fn optional_port(after: &str) -> Option<Option<&str>> {
    if after.is_empty() {
        return Some(None);
    }
    let digits = after.strip_prefix(':')?;
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(Some(digits))
}

/// `Number(digits)` restricted to 1..=65535; leading zeros are allowed, as in JS.
fn port_number(digits: &str) -> Option<u16> {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.len() > 5 {
        return None;
    }
    if trimmed.is_empty() {
        return None; // 0
    }
    trimmed
        .parse::<u32>()
        .ok()
        .and_then(|n| u16::try_from(n).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookalikes_do_not_match() {
        assert!(host_allowed("api.example.com", &["example.com"]));
        assert!(host_allowed("EXAMPLE.com.", &[".example.com."]));
        assert!(!host_allowed("notexample.com", &["example.com"]));
        assert!(!host_allowed("example.com.evil", &["example.com"]));
        assert!(!host_allowed("example.com", &[".", ""]));
    }

    #[test]
    fn exact_host_matches_only_exact_name() {
        let rules = ["=chatgpt.com", "=auth.openai.com"];
        assert!(host_allowed("chatgpt.com", &rules));
        assert!(host_allowed("auth.openai.com", &rules));
        for denied in [
            "ab.chatgpt.com",
            "a.b.chatgpt.com",
            "notchatgpt.com",
            "chatgpt.com.evil.example",
            ".chatgpt.com",
            "sub.auth.openai.com",
            "openai.com",
            "",
            ".",
        ] {
            assert!(
                !host_allowed(denied, &rules),
                "expected denial for {denied:?}"
            );
        }
    }

    #[test]
    fn exact_host_case_and_trailing_dot_normalization() {
        assert_eq!(
            parse_exact_host("=ChatGPT.COM."),
            Some("chatgpt.com".into())
        );
        assert_eq!(
            parse_exact_host("=a-b.xn--bcher-kva.example"),
            Some("a-b.xn--bcher-kva.example".into())
        );
        for host in [
            "chatgpt.com",
            "CHATGPT.COM",
            "ChatGPT.Com",
            "chatgpt.com.",
            "CHATGPT.COM.",
        ] {
            assert!(host_allowed(host, &["=chatgpt.com"]), "failed for {host:?}");
            assert!(
                host_allowed(host, &["=CHATGPT.COM."]),
                "failed for {host:?}"
            );
        }
        assert!(!host_allowed("chatgpt.com..", &["=chatgpt.com"]));
        assert!(!host_allowed("chatgpt.com..", &["=chatgpt.com."]));
        assert!(!host_allowed("ab.chatgpt.com.", &["=chatgpt.com."]));
        // Unicode Kelvin sign (U+212A) lowercases to ASCII k under full Unicode lowering;
        // exact-host rules require ASCII candidates and reject it.
        assert!(!host_allowed("\u{212A}.example", &["=k.example"]));
    }

    #[test]
    fn exact_host_rejects_malformed_and_fails_closed() {
        let malformed = [
            "",
            "chatgpt.com",
            "=",
            "=.",
            "=..",
            "==chatgpt.com",
            "=.chatgpt.com",
            "=..chatgpt.com",
            "=chatgpt.com..",
            "=a..chatgpt.com",
            "=*.chatgpt.com",
            "=chatgpt.*",
            "=chat?gpt.com",
            "= chatgpt.com",
            "=chatgpt.com ",
            " =chatgpt.com",
            "=chat gpt.com",
            "=chatgpt.com\t",
            "=chatgpt.com\n",
            "=chatgpt.com:443",
            "=chatgpt.com:80",
            "=https://chatgpt.com",
            "=http://chatgpt.com/",
            "=chatgpt.com/path",
            "=chatgpt.com?a=1",
            "=chatgpt.com#frag",
            "=user@chatgpt.com",
            "=-chatgpt.com",
            "=chatgpt-.com",
            "=chatgpt.-com",
            "=chatgpt.com-",
            "=chat_gpt.com",
            "=chatgpt.com\0",
            "=caf\u{00E9}.example",
            "=\u{212A}.example",
            "=127.0.0.1",
            "=127.0.0.1.",
            "=198.51.100.1",
            "=0177.0.0.1",
            "=127.1",
            "=2130706433",
            "=0x7f.0.0.1",
            "=::1",
            "=[::1]",
            "=2001:db8::1",
        ];
        for bad in malformed {
            assert_eq!(parse_exact_host(bad), None, "expected None for {bad:?}");
        }
        assert!(!host_allowed("ab.chatgpt.com", &["=*.chatgpt.com"]));
        assert!(!host_allowed("*.chatgpt.com", &["=*.chatgpt.com"]));
        assert!(!host_allowed("chatgpt.com", &["=.chatgpt.com"]));
        assert!(!host_allowed("chatgpt.com", &["= chatgpt.com"]));
        assert!(!host_allowed("chatgpt.com", &[" =chatgpt.com"]));
        assert!(!host_allowed("127.0.0.1", &["=127.0.0.1"]));
        assert!(!host_allowed("::1", &["=::1"]));

        // RFC 1035 label (63) and total hostname (253) bounds.
        let label_63 = "a".repeat(63);
        let label_64 = "a".repeat(64);
        assert!(parse_exact_host(&format!("={label_63}.example")).is_some());
        assert!(parse_exact_host(&format!("={label_64}.example")).is_none());

        let exact_253 = format!(
            "{}.{}.{}.{}.com",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(57)
        );
        assert_eq!(exact_253.len(), 253);
        assert!(parse_exact_host(&format!("={exact_253}")).is_some());
        assert!(parse_exact_host(&format!("={exact_253}x")).is_none());
    }

    #[test]
    fn exact_host_coexists_with_suffix_entries() {
        let mixed = ["=chatgpt.com", "auth.openai.com"];
        assert!(host_allowed("chatgpt.com", &mixed));
        assert!(host_allowed("CHATGPT.COM.", &mixed));
        assert!(!host_allowed("ab.chatgpt.com", &mixed));
        assert!(host_allowed("auth.openai.com", &mixed));
        assert!(host_allowed("sub.auth.openai.com", &mixed));
        assert!(!host_allowed("openai.com", &mixed));

        // A malformed exact rule fails closed without disabling sibling suffix entries.
        let with_bad = ["=.chatgpt.com", "auth.openai.com"];
        assert!(!host_allowed("chatgpt.com", &with_bad));
        assert!(!host_allowed("ab.chatgpt.com", &with_bad));
        assert!(host_allowed("auth.openai.com", &with_bad));
        assert!(host_allowed("sub.auth.openai.com", &with_bad));

        // Explicitly retaining a plain domain preserves legacy suffix matching.
        let both = ["=chatgpt.com", "chatgpt.com"];
        assert!(host_allowed("chatgpt.com", &both));
        assert!(host_allowed("ab.chatgpt.com", &both));
    }

    #[test]
    fn targets() {
        assert_eq!(
            parse_target("[::1]:443", 80),
            Some(Target {
                host: "::1".into(),
                port: 443
            })
        );
        assert_eq!(parse_target("x:0", 80), None);
        assert_eq!(parse_target("x:65536", 80), None);
        assert_eq!(parse_target("x:0080", 443).map(|t| t.port), Some(80));
        assert_eq!(parse_target("a/b", 80), None);
    }
}
