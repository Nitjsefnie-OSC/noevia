//! RFC 9309 `robots.txt` parser and bounded per-origin cache.
//!
//! Security & RFC 9309 compliance (M2):
//! - Strips a leading UTF-8 BOM (`\u{FEFF}`) before parsing.
//! - Uses **exact** case-insensitive `User-agent` product-token matching (never substring match,
//!   so `User-agent: web` cannot match `noevia-web-tools` and override `User-agent: *`).
//! - Normalizes unreserved percent-encoded path/pattern octets per RFC 9309 §2.2.2 before matching.
//! - Longest-match precedence (`Allow` beats `Disallow` on tie), `*` and `$` pattern wildcards,
//!   and `Crawl-delay` (capped at 60 s).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const OUR_AGENT_TOKEN: &str = "noevia-web-tools";
pub const MAX_ROBOTS_BYTES: usize = 64 * 1024;
pub const MAX_CACHE_ENTRIES: usize = 256;
pub const MAX_CRAWL_DELAY_SECS: u64 = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    allow: bool,
    pattern: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RobotsPolicy {
    rules: Vec<Rule>,
    crawl_delay: Option<Duration>,
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_rfc3986_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// Normalizes percent-encoding per RFC 9309 §2.2.2: unreserved `%XX` octets are decoded to their
/// literal ASCII byte, while reserved/other `%XX` escapes are uppercased.
pub fn normalize_robots_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(b) = bytes.get(i).copied() else {
            break;
        };
        if b == b'%' {
            if let (Some(h1), Some(h2)) = (
                bytes.get(i + 1).copied().and_then(hex_digit),
                bytes.get(i + 2).copied().and_then(hex_digit),
            ) {
                let decoded = (h1 << 4) | h2;
                if is_rfc3986_unreserved(decoded) {
                    out.push(decoded as char);
                } else {
                    out.push('%');
                    out.push(
                        bytes
                            .get(i + 1)
                            .copied()
                            .unwrap_or(b'0')
                            .to_ascii_uppercase() as char,
                    );
                    out.push(
                        bytes
                            .get(i + 2)
                            .copied()
                            .unwrap_or(b'0')
                            .to_ascii_uppercase() as char,
                    );
                }
                i += 3;
                continue;
            }
        }
        if let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            i += 1;
        }
    }
    out
}

impl RobotsPolicy {
    /// Allows all paths (used when `robots.txt` returns 404/410).
    pub fn allow_all() -> Self {
        Self::default()
    }

    /// Parses a `robots.txt` document for `agent_token` (falling back to `*` if no specific
    /// group matches). Strips a leading UTF-8 BOM and uses exact case-insensitive product-token
    /// matching.
    pub fn parse(body: &str, agent_token: &str) -> Self {
        let body = body.strip_prefix('\u{feff}').unwrap_or(body);
        let target = agent_token.trim().to_ascii_lowercase();
        let mut specific_rules: Vec<Rule> = Vec::new();
        let mut specific_delay: Option<Duration> = None;
        let mut specific_seen = false;
        let mut wildcard_rules: Vec<Rule> = Vec::new();
        let mut wildcard_delay: Option<Duration> = None;

        let mut in_specific = false;
        let mut in_wildcard = false;
        let mut last_was_ua = false;

        for raw_line in body.lines() {
            // Strip comments.
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((raw_field, raw_val)) = line.split_once(':') else {
                continue;
            };
            let field = raw_field.trim().to_ascii_lowercase();
            let val = raw_val.trim();

            if field == "user-agent" {
                if !last_was_ua {
                    in_specific = false;
                    in_wildcard = false;
                }
                last_was_ua = true;
                let ua = val.to_ascii_lowercase();
                if ua == "*" {
                    in_wildcard = true;
                } else if !ua.is_empty() && ua == target {
                    in_specific = true;
                    specific_seen = true;
                }
                continue;
            }

            last_was_ua = false;
            if !in_specific && !in_wildcard {
                continue;
            }

            match field.as_str() {
                "allow" | "disallow" => {
                    if val.is_empty() {
                        // Empty Disallow allows everything; ignore empty Allow.
                        continue;
                    }
                    let rule = Rule {
                        allow: field == "allow",
                        pattern: normalize_robots_path(val),
                    };
                    if in_specific {
                        specific_rules.push(rule.clone());
                    }
                    if in_wildcard {
                        wildcard_rules.push(rule);
                    }
                }
                "crawl-delay" => {
                    if let Ok(secs) = val.parse::<f64>() {
                        if secs.is_finite() && secs >= 0.0 {
                            let capped = secs.min(MAX_CRAWL_DELAY_SECS as f64);
                            let dur = Duration::from_secs_f64(capped);
                            if in_specific {
                                specific_delay = Some(dur);
                            }
                            if in_wildcard {
                                wildcard_delay = Some(dur);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if specific_seen {
            Self {
                rules: specific_rules,
                crawl_delay: specific_delay,
            }
        } else {
            Self {
                rules: wildcard_rules,
                crawl_delay: wildcard_delay,
            }
        }
    }

    /// Returns `true` if `path_and_query` is allowed by this policy.
    pub fn is_allowed(&self, path_and_query: &str) -> bool {
        let norm = normalize_robots_path(path_and_query);
        let mut best_len: usize = 0;
        let mut best_allow = true;
        let mut matched = false;
        for rule in &self.rules {
            if pattern_matches(&rule.pattern, &norm) {
                let len = rule.pattern.len();
                if !matched || len > best_len || (len == best_len && rule.allow) {
                    matched = true;
                    best_len = len;
                    best_allow = rule.allow;
                }
            }
        }
        best_allow
    }

    pub fn crawl_delay(&self) -> Option<Duration> {
        self.crawl_delay
    }
}

/// RFC 9309 wildcard matching supporting `*` (any sequence) and trailing `$` (end anchor).
fn pattern_matches(pattern: &str, text: &str) -> bool {
    let (pat_body, anchor_end) = match pattern.strip_suffix('$') {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    let pat_bytes = pat_body.as_bytes();
    let txt_bytes = text.as_bytes();
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < txt_bytes.len() {
        if !anchor_end && pi == pat_bytes.len() {
            return true;
        }
        match pat_bytes.get(pi).copied() {
            Some(b'*') => {
                star_pi = Some(pi);
                star_ti = ti;
                pi += 1;
            }
            Some(pb) if txt_bytes.get(ti).copied() == Some(pb) => {
                pi += 1;
                ti += 1;
            }
            _ => {
                if let Some(sp) = star_pi {
                    star_ti += 1;
                    ti = star_ti;
                    pi = sp + 1;
                } else {
                    return false;
                }
            }
        }
    }

    while pat_bytes.get(pi).copied() == Some(b'*') {
        pi += 1;
    }

    pi == pat_bytes.len()
}

struct CachedPolicy {
    policy: RobotsPolicy,
    expires_at: Instant,
}

/// Bounded TTL cache for parsed `robots.txt` policies keyed by origin.
pub struct RobotsCache {
    ttl: Duration,
    max_entries: usize,
    entries: Mutex<HashMap<String, CachedPolicy>>,
}

impl RobotsCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            max_entries: MAX_CACHE_ENTRIES,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, origin: &str) -> Option<RobotsPolicy> {
        let now = Instant::now();
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = map.get(origin)?;
        if entry.expires_at > now {
            Some(entry.policy.clone())
        } else {
            map.remove(origin);
            None
        }
    }

    pub fn insert(&self, origin: String, policy: RobotsPolicy) {
        let now = Instant::now();
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !map.contains_key(&origin) && map.len() >= self.max_entries {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, v)| v.expires_at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(
            origin,
            CachedPolicy {
                policy,
                expires_at: now + self.ttl,
            },
        );
    }
}
