//! Isolated Rust CDP control sidecar for Agents Remote Browser (PR D).
//!
//! Security invariants:
//! - Only `http://` and `https://` URLs are accepted (`file://`, `data:`, `javascript:`, etc. rejected).
//! - SSRF blocklist (loopback, RFC1918, link-local, `.local`/`.internal`, IPv6 loopback/ULA) ALWAYS wins
//!   over any owner-configured allowlist entry.
//! - Egress allowlist is default-deny (empty allowlist denies all hosts).
//! - Max 2 concurrent sessions; 15-minute idle TTL; per-user ownership enforced (cross-user -> 403).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use url::Url;

pub const MAX_SESSIONS: usize = 2;
pub const IDLE_TTL_MS: i64 = 15 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlError {
    InvalidUrl,
    DisallowedScheme,
    SsrfBlocked,
    NotInAllowlist,
}

impl UrlError {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidUrl => "invalid URL",
            Self::DisallowedScheme => "only http and https URLs are allowed",
            Self::SsrfBlocked => "address is blocked by SSRF policy",
            Self::NotInAllowlist => "host is not in the browser egress allowlist",
        }
    }
}

fn is_ssrf_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.octets()[0] == 100 && (ip.octets()[1] & 0b1100_0000) == 64 // CGNAT 100.64.0.0/10
}

fn is_ssrf_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_ssrf_ipv4(v4);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 ULA
        || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 link-local
}

pub fn is_ssrf_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty()
        || h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".lan")
    {
        return true;
    }
    let stripped = h.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = stripped.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_ssrf_ipv4(v4),
            IpAddr::V6(v6) => is_ssrf_ipv6(v6),
        };
    }
    false
}

/// Validates a target URL against scheme, SSRF blocklist (always wins), and default-deny allowlist.
pub fn validate_url(raw: &str, allowlist: &[String]) -> Result<Url, UrlError> {
    let parsed = Url::parse(raw.trim()).map_err(|_| UrlError::InvalidUrl)?;
    match parsed.scheme() {
        "http" | "https" => {}
        _ => return Err(UrlError::DisallowedScheme),
    }
    let host = parsed.host_str().ok_or(UrlError::InvalidUrl)?;
    if is_ssrf_host(host) {
        return Err(UrlError::SsrfBlocked);
    }
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    let permitted = allowlist.iter().any(|entry| {
        let e = entry.trim().trim_end_matches('.').to_ascii_lowercase();
        if e.is_empty() {
            return false;
        }
        if let Some(suffix) = e.strip_prefix("*.") {
            h == suffix || h.ends_with(&format!(".{suffix}"))
        } else {
            h == e
        }
    });
    if !permitted {
        return Err(UrlError::NotInAllowlist);
    }
    Ok(parsed)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BrowserSession {
    pub id: String,
    pub owner_id: String,
    pub run_id: Option<String>,
    pub url: String,
    pub title: String,
    pub status: String,
    pub created_at: i64,
    pub last_active_at: i64,
    pub click_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    CapReached,
    NotFound,
    Forbidden,
    BadUrl(UrlError),
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, BrowserSession>,
    allowlist: Vec<String>,
    next_id: u64,
}

#[derive(Clone, Default)]
pub struct SessionManager {
    inner: Arc<Mutex<State>>,
}

impl SessionManager {
    pub fn new(initial_allowlist: Vec<String>) -> Self {
        let st = State {
            sessions: HashMap::new(),
            allowlist: initial_allowlist,
            next_id: 1,
        };
        Self {
            inner: Arc::new(Mutex::new(st)),
        }
    }

    pub fn allowlist(&self) -> Vec<String> {
        self.inner
            .lock()
            .map(|g| g.allowlist.clone())
            .unwrap_or_default()
    }

    pub fn set_allowlist(&self, entries: Vec<String>) -> Vec<String> {
        let mut seen = HashSet::new();
        let clean: Vec<String> = entries
            .into_iter()
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty() && e.len() <= 253 && seen.insert(e.clone()))
            .collect();
        if let Ok(mut g) = self.inner.lock() {
            g.allowlist = clean.clone();
        }
        clean
    }

    pub fn sweep_idle(&self, now_ms: i64) -> usize {
        let Ok(mut g) = self.inner.lock() else {
            return 0;
        };
        let before = g.sessions.len();
        g.sessions
            .retain(|_, s| now_ms.saturating_sub(s.last_active_at) < IDLE_TTL_MS);
        before.saturating_sub(g.sessions.len())
    }

    pub fn list_for_user(&self, owner_id: &str, now_ms: i64) -> Vec<BrowserSession> {
        let _ = self.sweep_idle(now_ms);
        let Ok(g) = self.inner.lock() else {
            return Vec::new();
        };
        let mut out: Vec<BrowserSession> = g
            .sessions
            .values()
            .filter(|s| s.owner_id == owner_id)
            .cloned()
            .collect();
        out.sort_by_key(|s| s.created_at);
        out
    }

    pub fn create(
        &self,
        owner_id: &str,
        run_id: Option<String>,
        initial_url: Option<&str>,
        now_ms: i64,
    ) -> Result<BrowserSession, SessionError> {
        let _ = self.sweep_idle(now_ms);
        let Ok(mut g) = self.inner.lock() else {
            return Err(SessionError::CapReached);
        };
        if g.sessions.len() >= MAX_SESSIONS {
            return Err(SessionError::CapReached);
        }
        let url_str = match initial_url {
            Some(u) if !u.trim().is_empty() => {
                let valid = validate_url(u, &g.allowlist).map_err(SessionError::BadUrl)?;
                valid.to_string()
            }
            _ => "about:blank".to_owned(),
        };
        let id = format!("bs_{}", g.next_id);
        g.next_id = g.next_id.saturating_add(1);
        let sess = BrowserSession {
            id: id.clone(),
            owner_id: owner_id.to_owned(),
            run_id,
            url: url_str,
            title: "Remote browser".to_owned(),
            status: "active".to_owned(),
            created_at: now_ms,
            last_active_at: now_ms,
            click_count: 0,
        };
        g.sessions.insert(id, sess.clone());
        Ok(sess)
    }

    pub fn get_for_user(
        &self,
        owner_id: &str,
        id: &str,
        now_ms: i64,
    ) -> Result<BrowserSession, SessionError> {
        let _ = self.sweep_idle(now_ms);
        let Ok(g) = self.inner.lock() else {
            return Err(SessionError::NotFound);
        };
        let Some(s) = g.sessions.get(id) else {
            return Err(SessionError::NotFound);
        };
        if s.owner_id != owner_id {
            return Err(SessionError::Forbidden);
        }
        Ok(s.clone())
    }

    pub fn action(
        &self,
        owner_id: &str,
        id: &str,
        kind: &str,
        target_url: Option<&str>,
        now_ms: i64,
    ) -> Result<BrowserSession, SessionError> {
        let _ = self.sweep_idle(now_ms);
        let Ok(mut g) = self.inner.lock() else {
            return Err(SessionError::NotFound);
        };
        let allowlist = g.allowlist.clone();
        let Some(s) = g.sessions.get_mut(id) else {
            return Err(SessionError::NotFound);
        };
        if s.owner_id != owner_id {
            return Err(SessionError::Forbidden);
        }
        if kind == "navigate" {
            let raw = target_url.unwrap_or("");
            let valid = validate_url(raw, &allowlist).map_err(SessionError::BadUrl)?;
            s.url = valid.to_string();
        } else if kind == "click" {
            s.click_count = s.click_count.saturating_add(1);
        }
        s.last_active_at = now_ms;
        Ok(s.clone())
    }

    pub fn delete(&self, owner_id: &str, id: &str, now_ms: i64) -> Result<(), SessionError> {
        let _ = self.sweep_idle(now_ms);
        let Ok(mut g) = self.inner.lock() else {
            return Err(SessionError::NotFound);
        };
        let Some(existing) = g.sessions.get(id) else {
            return Err(SessionError::NotFound);
        };
        if existing.owner_id != owner_id {
            return Err(SessionError::Forbidden);
        }
        g.sessions.remove(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_http_schemes_and_ssrf_even_when_allowlisted() {
        let allow = vec![
            "127.0.0.1".to_owned(),
            "localhost".to_owned(),
            "10.0.0.1".to_owned(),
            "169.254.169.254".to_owned(),
            "::1".to_owned(),
            "example.com".to_owned(),
        ];
        assert_eq!(validate_url("file:///etc/passwd", &allow), Err(UrlError::DisallowedScheme));
        assert_eq!(validate_url("javascript:alert(1)", &allow), Err(UrlError::DisallowedScheme));
        assert_eq!(validate_url("http://127.0.0.1:8080/", &allow), Err(UrlError::SsrfBlocked));
        assert_eq!(validate_url("http://localhost/admin", &allow), Err(UrlError::SsrfBlocked));
        assert_eq!(validate_url("http://10.0.0.1/", &allow), Err(UrlError::SsrfBlocked));
        assert_eq!(validate_url("http://169.254.169.254/latest", &allow), Err(UrlError::SsrfBlocked));
        assert_eq!(validate_url("http://[::1]/", &allow), Err(UrlError::SsrfBlocked));
        assert!(validate_url("https://example.com/docs", &allow).is_ok());
    }

    #[test]
    fn default_deny_allowlist_blocks_unlisted_hosts() {
        assert_eq!(validate_url("https://example.com/", &[]), Err(UrlError::NotInAllowlist));
        let allow = vec!["*.example.org".to_owned()];
        assert!(validate_url("https://docs.example.org/a", &allow).is_ok());
        assert_eq!(validate_url("https://other.org/", &allow), Err(UrlError::NotInAllowlist));
    }

    #[test]
    fn enforces_session_cap_2_idle_ttl_cross_user_403_and_delete_teardown() {
        let mgr = SessionManager::new(vec!["example.com".to_owned()]);
        let t0 = 1_700_000_000_000i64;

        let s1 = mgr.create("user-a", Some("run-1".into()), Some("https://example.com/"), t0).ok();
        assert!(s1.is_some());
        let s1_id = s1.map(|s| s.id).unwrap_or_default();

        let s2 = mgr.create("user-a", None, None, t0 + 1000).ok();
        assert!(s2.is_some());

        // Cap = 2 -> 3rd session rejected
        assert_eq!(mgr.create("user-a", None, None, t0 + 2000), Err(SessionError::CapReached));

        // Cross-user access -> Forbidden (403)
        assert_eq!(mgr.get_for_user("user-b", &s1_id, t0 + 3000), Err(SessionError::Forbidden));
        assert_eq!(mgr.action("user-b", &s1_id, "click", None, t0 + 3000), Err(SessionError::Forbidden));
        assert_eq!(mgr.delete("user-b", &s1_id, t0 + 3000), Err(SessionError::Forbidden));

        // Owner action succeeds
        let clicked = mgr.action("user-a", &s1_id, "click", None, t0 + 4000).ok();
        assert_eq!(clicked.map(|s| s.click_count), Some(1));

        // DELETE teardown frees slot
        assert_eq!(mgr.delete("user-a", &s1_id, t0 + 5000), Ok(()));
        assert_eq!(mgr.get_for_user("user-a", &s1_id, t0 + 5000), Err(SessionError::NotFound));
        assert!(mgr.create("user-a", None, None, t0 + 6000).is_ok());

        // Idle TTL (15m) expires inactive sessions
        let after_ttl = t0 + 6000 + IDLE_TTL_MS + 1;
        assert!(mgr.list_for_user("user-a", after_ttl).is_empty());
    }
}
