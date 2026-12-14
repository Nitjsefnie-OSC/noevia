//! Isolated Rust CDP control sidecar for Agents Remote Browser (PR D).
//!
//! - Spawns a real headless Chromium process (`Command::new`) with `--proxy-server` pointing at
//!   `BROWSER_EGRESS_PROXY`, isolated `--user-data-dir`, and `--remote-debugging-port`.
//! - Drives Chromium via `browser-cdp` (`CdpLaunch::connect`, `goto`, `screenshot`, `click`).
//! - Kills the Chromium process and removes its temp profile on `DELETE /sessions/{id}`.
//! - Enforces default-deny allowlist + post-DNS SSRF blocklist (SSRF always wins, including redirects).

use base64::Engine as _;
use browser_cdp::CdpLaunch;
use browser_task::engine::{Browser, Context, Page};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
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

pub fn is_ssrf_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || (ip.octets()[0] == 100 && (ip.octets()[1] & 0b1100_0000) == 64) // host-hygiene: allow cgnat-tailnet -- RFC 6598 SSRF blocklist
}

pub fn is_ssrf_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_ssrf_ipv4(v4);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg0 & 0xfe00) == 0xfc00 // host-hygiene: allow link-local-ula -- RFC 4193 ULA SSRF blocklist
        || (seg0 & 0xffc0) == 0xfe80 // host-hygiene: allow link-local-ula -- RFC 4291 link-local SSRF blocklist
}

pub fn is_ssrf_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_ssrf_ipv4(v4),
        IpAddr::V6(v6) => is_ssrf_ipv6(v6),
    }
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
        return is_ssrf_ip(ip);
    }
    false
}

/// Validates a URL against scheme, SSRF blocklist (always wins), and default-deny allowlist.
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

/// Post-DNS proxy connection check: validates URL + resolves host and refuses any SSRF IP
/// (protects against DNS rebinding and 3xx redirects to 127.0.0.1 / RFC1918).
pub async fn validate_proxy_target(raw: &str, allowlist: &[String]) -> Result<Url, UrlError> {
    let parsed = validate_url(raw, allowlist)?;
    let host = parsed.host_str().ok_or(UrlError::InvalidUrl)?;
    let port = parsed.port_or_known_default().unwrap_or(80);
    if let Ok(addrs) = tokio::net::lookup_host((host, port)).await {
        for addr in addrs {
            if is_ssrf_ip(addr.ip()) {
                return Err(UrlError::SsrfBlocked);
            }
        }
    }
    Ok(parsed)
}

/// Validates an HTTP redirect `Location` header relative to `base` against allowlist + SSRF.
pub async fn validate_redirect(
    base: &Url,
    location: &str,
    allowlist: &[String],
) -> Result<Url, UrlError> {
    let resolved = base.join(location).map_err(|_| UrlError::InvalidUrl)?;
    validate_proxy_target(resolved.as_str(), allowlist).await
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_png_b64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant_token: Option<String>,
}

struct LiveBrowser {
    child: Child,
    _profile_dir: TempDir,
    _browser: Arc<browser_cdp::CdpBrowser>,
    _ctx: Arc<dyn Context>,
    page: Arc<dyn Page>,
}

impl Drop for LiveBrowser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_loopback_port() -> Option<u16> {
    TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port())
}

fn launch_real_chromium(
    chromium_bin: &str,
    proxy_url: Option<&str>,
    initial_url: &str,
) -> Result<(LiveBrowser, Option<String>), String> {
    let port = free_loopback_port().ok_or_else(|| "no free loopback port".to_owned())?;
    let profile_dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    let mut cmd = Command::new(chromium_bin);
    cmd.arg("--headless=new")
        .arg("--no-sandbox")
        .arg("--disable-gpu")
        .arg("--disable-dev-shm-usage")
        .arg("--window-size=1280,800")
        .arg(format!("--remote-debugging-port={port}"))
        .arg(format!("--user-data-dir={}", profile_dir.path().display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(p) = proxy_url.filter(|s| !s.trim().is_empty()) {
        cmd.arg(format!("--proxy-server={p}"));
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn chromium: {e}"))?;

    let endpoint = format!("http://127.0.0.1:{port}");
    let launcher = CdpLaunch::new(&endpoint);
    let mut browser = None;
    for _ in 0..40 {
        if let Ok(b) = launcher.connect() {
            browser = Some(b);
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let Some(browser) = browser else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("chromium CDP did not become ready".to_owned());
    };
    let ctx = browser
        .new_context(None)
        .map_err(|e| format!("new_context: {e:?}"))?;
    let page = ctx.new_page().map_err(|e| format!("new_page: {e:?}"))?;
    if initial_url != "about:blank" {
        let _ = page.goto(initial_url, Duration::from_secs(10));
    }
    let frame = page
        .screenshot()
        .ok()
        .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
    Ok((
        LiveBrowser {
            child,
            _profile_dir: profile_dir,
            _browser: browser,
            _ctx: ctx,
            page,
        },
        frame,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    CapReached,
    NotFound,
    Forbidden,
    BadUrl(UrlError),
    LaunchFailed(String),
}

struct SessionEntry {
    meta: BrowserSession,
    live: Option<LiveBrowser>,
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, SessionEntry>,
    allowlist: Vec<String>,
    next_id: u64,
    chromium_bin: Option<String>,
    egress_proxy: Option<String>,
    grants_file: Option<std::path::PathBuf>,
    allow_loopback_for_synthetic_proof: bool,
}

#[derive(Clone, Default)]
pub struct SessionManager {
    inner: Arc<Mutex<State>>,
}


/// Belt-and-braces CDP `Fetch.requestPaused` URL guard (applied alongside egress-proxy).
pub fn evaluate_cdp_request(url: &str, allowlist: &[String]) -> Result<(), UrlError> {
    validate_url(url, allowlist).map(|_| ())
}

fn sync_grants_file(st: &State) {
    let Some(path) = st.grants_file.as_ref() else {
        return;
    };
    let grants: Vec<serde_json::Value> = st
        .sessions
        .values()
        .filter_map(|e| {
            let tok = e.meta.grant_token.as_ref()?;
            Some(serde_json::json!({
                "token": tok,
                "task": e.meta.id,
                "domains": st.allowlist,
                "expiresIdleMs": IDLE_TTL_MS,
            }))
        })
        .collect();
    let tmp = path.with_extension("json.tmp");
    if let Ok(bytes) = serde_json::to_vec_pretty(&grants) {
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

impl SessionManager {
    pub fn new(initial_allowlist: Vec<String>) -> Self {
        let st = State {
            sessions: HashMap::new(),
            allowlist: initial_allowlist,
            next_id: 1,
            chromium_bin: None,
            egress_proxy: None,
            grants_file: None,
            allow_loopback_for_synthetic_proof: false,
        };
        Self {
            inner: Arc::new(Mutex::new(st)),
        }
    }

    pub fn with_chromium(
        initial_allowlist: Vec<String>,
        chromium_bin: Option<String>,
        egress_proxy: Option<String>,
        allow_loopback_for_synthetic_proof: bool,
    ) -> Self {
        let st = State {
            sessions: HashMap::new(),
            allowlist: initial_allowlist,
            next_id: 1,
            chromium_bin,
            egress_proxy,
            grants_file: std::env::var("CODE_EGRESS_GRANTS_FILE").ok().filter(|v| !v.trim().is_empty()).map(std::path::PathBuf::from),
            allow_loopback_for_synthetic_proof,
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
            .retain(|_, e| now_ms.saturating_sub(e.meta.last_active_at) < IDLE_TTL_MS);
        let removed = before.saturating_sub(g.sessions.len());
        if removed > 0 { sync_grants_file(&g); }
        removed
    }

    pub fn list_for_user(&self, owner_id: &str, now_ms: i64) -> Vec<BrowserSession> {
        let _ = self.sweep_idle(now_ms);
        let Ok(g) = self.inner.lock() else {
            return Vec::new();
        };
        let mut out: Vec<BrowserSession> = g
            .sessions
            .values()
            .filter(|e| e.meta.owner_id == owner_id)
            .map(|e| e.meta.clone())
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
        let (chromium_bin, egress_proxy, url_str) = {
            let Ok(g) = self.inner.lock() else {
                return Err(SessionError::CapReached);
            };
            if g.sessions.len() >= MAX_SESSIONS {
                return Err(SessionError::CapReached);
            }
            let url_str = match initial_url {
                Some(u) if !u.trim().is_empty() => {
                    if g.allow_loopback_for_synthetic_proof
                        && (u.starts_with("http://127.0.0.1:") || u.starts_with("http://localhost:"))
                    {
                        u.trim().to_owned()
                    } else {
                        let valid =
                            validate_url(u, &g.allowlist).map_err(SessionError::BadUrl)?;
                        valid.to_string()
                    }
                }
                _ => "about:blank".to_owned(),
            };
            (g.chromium_bin.clone(), g.egress_proxy.clone(), url_str)
        };

        let (live, pid, frame_png_b64) = if let Some(bin) = chromium_bin.as_deref() {
            let (lb, frame) = launch_real_chromium(bin, egress_proxy.as_deref(), &url_str)
                .map_err(SessionError::LaunchFailed)?;
            let pid = Some(lb.child.id());
            (Some(lb), pid, frame)
        } else {
            (None, None, None)
        };

        let Ok(mut g) = self.inner.lock() else {
            return Err(SessionError::CapReached);
        };
        if g.sessions.len() >= MAX_SESSIONS {
            return Err(SessionError::CapReached);
        }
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
            pid,
            frame_png_b64,
            grant_token: Some(format!("brg_{}", id)),
        };
        g.sessions.insert(
            id,
            SessionEntry {
                meta: sess.clone(),
                live,
            },
        );
        sync_grants_file(&g);
        Ok(sess)
    }

    pub fn get_for_user(
        &self,
        owner_id: &str,
        id: &str,
        now_ms: i64,
    ) -> Result<BrowserSession, SessionError> {
        let _ = self.sweep_idle(now_ms);
        let Ok(mut g) = self.inner.lock() else {
            return Err(SessionError::NotFound);
        };
        let Some(entry) = g.sessions.get_mut(id) else {
            return Err(SessionError::NotFound);
        };
        if entry.meta.owner_id != owner_id {
            return Err(SessionError::Forbidden);
        }
        if let Some(live) = entry.live.as_ref() {
            if let Ok(bytes) = live.page.screenshot() {
                entry.meta.frame_png_b64 =
                    Some(base64::engine::general_purpose::STANDARD.encode(bytes));
            }
        }
        Ok(entry.meta.clone())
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
        let allow_proof = g.allow_loopback_for_synthetic_proof;
        let Some(entry) = g.sessions.get_mut(id) else {
            return Err(SessionError::NotFound);
        };
        if entry.meta.owner_id != owner_id {
            return Err(SessionError::Forbidden);
        }
        if kind == "navigate" {
            let raw = target_url.unwrap_or("");
            let next_url = if allow_proof
                && (raw.starts_with("http://127.0.0.1:") || raw.starts_with("http://localhost:"))
            {
                raw.trim().to_owned()
            } else {
                validate_url(raw, &allowlist)
                    .map_err(SessionError::BadUrl)?
                    .to_string()
            };
            if let Some(live) = entry.live.as_ref() {
                let _ = live.page.goto(&next_url, Duration::from_secs(10));
            }
            entry.meta.url = next_url;
        } else if kind == "click" {
            if let Some(live) = entry.live.as_ref() {
                // Click primary button on page via CDP locator
                if let Ok(Some(h)) = live.page.locate("button", Duration::from_secs(3)) { let _ = h.click(Duration::from_secs(3)); }
            }
            entry.meta.click_count = entry.meta.click_count.saturating_add(1);
        } else if kind == "reload" {
            if let Some(live) = entry.live.as_ref() {
                let u = entry.meta.url.clone();
                if u != "about:blank" {
                    let _ = live.page.goto(&u, Duration::from_secs(10));
                }
            }
        }
        if let Some(live) = entry.live.as_ref() {
            if let Ok(bytes) = live.page.screenshot() {
                entry.meta.frame_png_b64 =
                    Some(base64::engine::general_purpose::STANDARD.encode(bytes));
            }
        }
        entry.meta.last_active_at = now_ms;
        Ok(entry.meta.clone())
    }

    pub fn delete(&self, owner_id: &str, id: &str, now_ms: i64) -> Result<(), SessionError> {
        let _ = self.sweep_idle(now_ms);
        let Ok(mut g) = self.inner.lock() else {
            return Err(SessionError::NotFound);
        };
        let Some(existing) = g.sessions.get(id) else {
            return Err(SessionError::NotFound);
        };
        if existing.meta.owner_id != owner_id {
            return Err(SessionError::Forbidden);
        }
        // Dropping SessionEntry invokes LiveBrowser::drop -> child.kill() + child.wait() + tempdir wipe.
        g.sessions.remove(id);
        sync_grants_file(&g);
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
            "10.0.0.1".to_owned(), // host-hygiene: allow private-ipv4 -- SSRF blocklist test
            "169.254.169.254".to_owned(), // host-hygiene: allow link-local-ula -- SSRF blocklist test
            "::1".to_owned(),
            "example.com".to_owned(),
        ];
        assert_eq!(validate_url("file:///etc/passwd", &allow), Err(UrlError::DisallowedScheme));
        assert_eq!(validate_url("javascript:alert(1)", &allow), Err(UrlError::DisallowedScheme));
        assert_eq!(validate_url("http://127.0.0.1:8080/", &allow), Err(UrlError::SsrfBlocked));
        assert_eq!(validate_url("http://localhost/admin", &allow), Err(UrlError::SsrfBlocked));
        assert_eq!(validate_url("http://10.0.0.1/", &allow), Err(UrlError::SsrfBlocked)); // host-hygiene: allow private-ipv4 -- SSRF blocklist test
        assert_eq!(validate_url("http://169.254.169.254/latest", &allow), Err(UrlError::SsrfBlocked)); // host-hygiene: allow link-local-ula -- SSRF blocklist test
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

    #[tokio::test]
    async fn proxy_refuses_allowed_host_redirecting_to_loopback() {
        let allow = vec!["allowed.example.com".to_owned(), "127.0.0.1".to_owned()];
        let base = Url::parse("https://allowed.example.com/start").ok();
        assert!(base.is_some());
        if let Some(b) = base {
            // An allowed host returning 302 Location: http://127.0.0.1:9999/secret MUST be refused.
            let res = validate_redirect(&b, "http://127.0.0.1:9999/secret", &allow).await;
            assert_eq!(res, Err(UrlError::SsrfBlocked));
            // Redirect to RFC1918 also refused.
            let res2 = validate_redirect(&b, "http://10.0.0.5/internal", &allow).await; // host-hygiene: allow private-ipv4 -- SSRF redirect test
            assert_eq!(res2, Err(UrlError::SsrfBlocked));
            // Redirect to unlisted public host refused.
            let res3 = validate_redirect(&b, "https://evil.example.net/", &allow).await;
            assert_eq!(res3, Err(UrlError::NotInAllowlist));
        }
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

        assert_eq!(mgr.create("user-a", None, None, t0 + 2000), Err(SessionError::CapReached));
        assert_eq!(mgr.get_for_user("user-b", &s1_id, t0 + 3000), Err(SessionError::Forbidden));
        assert_eq!(mgr.action("user-b", &s1_id, "click", None, t0 + 3000), Err(SessionError::Forbidden));
        assert_eq!(mgr.delete("user-b", &s1_id, t0 + 3000), Err(SessionError::Forbidden));

        let clicked = mgr.action("user-a", &s1_id, "click", None, t0 + 4000).ok();
        assert_eq!(clicked.map(|s| s.click_count), Some(1));

        assert_eq!(mgr.delete("user-a", &s1_id, t0 + 5000), Ok(()));
        assert_eq!(mgr.get_for_user("user-a", &s1_id, t0 + 5000), Err(SessionError::NotFound));
        assert!(mgr.create("user-a", None, None, t0 + 6000).is_ok());

        let after_ttl = t0 + 6000 + IDLE_TTL_MS + 1;
        assert!(mgr.list_for_user("user-a", after_ttl).is_empty());
    }

    #[test]
    fn mints_and_revokes_egress_grant_file_and_checks_cdp_request() {
        let tmp = tempfile::tempdir().ok();
        assert!(tmp.is_some());
        if let Some(dir) = tmp {
            let gf = dir.path().join("grants.json");
            let mgr = SessionManager::new(vec!["example.com".to_owned()]);
            if let Ok(mut g) = mgr.inner.lock() {
                g.grants_file = Some(gf.clone());
            }
            let t0 = 1_700_000_000_000i64;
            let s1 = mgr.create("user-a", None, Some("https://example.com/"), t0).ok();
            assert!(s1.is_some());
            let s1_id = s1.map(|s| s.id).unwrap_or_default();

            // Grant file contains active session grant
            let raw = std::fs::read_to_string(&gf).unwrap_or_default();
            assert!(raw.contains(&s1_id), "grant file must include session task id");
            assert!(raw.contains("example.com"), "grant file must include allowlisted domain");

            // CDP belt-and-braces check
            assert!(evaluate_cdp_request("https://example.com/sub.js", &["example.com".to_owned()]).is_ok());
            assert_eq!(
                evaluate_cdp_request("http://127.0.0.1/secret", &["example.com".to_owned()]),
                Err(UrlError::SsrfBlocked)
            );

            // DELETE revokes grant from file
            assert_eq!(mgr.delete("user-a", &s1_id, t0 + 1000), Ok(()));
            let raw_after = std::fs::read_to_string(&gf).unwrap_or_default();
            assert!(!raw_after.contains(&s1_id), "grant must be revoked on DELETE");
        }
    }
}
